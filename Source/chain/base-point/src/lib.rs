//! Verifier of `base.gszkr`: one succinct RISC Zero 3.2.0 receipt that says
//! that headers, kernels and outputs of Grin Mainnet follow the rules from
//! genesis to a block, and that the unspent outputs balance with them.
//!
//! The program knows no block but genesis, so a private branch has valid
//! receipts too. A [`BasePoint`] is therefore a candidate: whoever takes it
//! must first find its block on the best chain it has checked by itself
//! ([`BasePoint::is_block`]). That chain must not begin at the point.
//!
//! Not said by the receipt, and still to be checked by the wallet: that the
//! branch is the best one, old spends, and the age of rewards.
#![forbid(unsafe_code)]

#[cfg(all(feature = "testkit", not(debug_assertions)))]
compile_error!("grin-base-point: the `testkit` feature is not allowed in a release build");

mod file;

pub use file::MAX_FILE;
use fly_chain_headers::{genesis::GenesisVerifier, hash_bytes, rules::ahead_of, write_header, Net};
use gpu_point::{resume, succinct::Succinct, VerifiedEndpoint, CUT_HASH, CUT_HEIGHT, CUT_WORK};
use grin_core::core::BlockHeader;
use grin_rangeproof_verify::Continuation;
use sha2::{Digest, Sha256};
use std::fmt;

/// `balance_root`: the only program whose receipts are taken.
pub const IMAGE: [u8; 32] = [
    0x2c, 0xc6, 0x4e, 0xeb, 0x28, 0x72, 0x28, 0xbe, 0xe3, 0x19, 0xb6, 0xcd, 0xc2, 0x17, 0x6e, 0xbd,
    0x2e, 0x6c, 0x80, 0xfb, 0xe7, 0xcd, 0x1d, 0x10, 0xf2, 0xed, 0x0a, 0xa2, 0x77, 0x21, 0x79, 0x47,
];
const TAG: &[u8; 8] = b"GSFUL001";
/// `unified_root`: the same point without the balance.
const UNBALANCED: &[u8; 8] = b"GSALL001";

// The journal: tag 8 | program 32 | end of the header history 112 | digest of
// the last header 32 | kernels 8 | size of their MMR 8 | its root 32 | digest
// of its peaks 32 | sum of excesses 33 | state of the outputs 144.
const HEAD: usize = 40;
const SAID: usize = 401;
const JOURNAL: usize = HEAD + SAID;
const PEAKS_DOMAIN: &[u8] = b"GRIN kernel checkpoint v1";

/// Why a file is not a point.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refused {
    /// Damaged, cut short, too long, or not a `.gszkr` of this kind.
    File,
    /// A file of the earlier formats. The wallet took those with receipts of
    /// RISC Zero 3.1.0, which can be forged.
    Retired,
    /// The receipt is not a complete succinct one.
    Receipt,
    /// The journal has another form.
    Journal,
    /// The point of `unified_root`: it does not prove the amount of coins.
    Unbalanced,
    /// Another program.
    Program,
    /// Below the known Mainnet block, or with no more work than it.
    Floor,
    /// The receipt does not verify.
    Proof,
    /// The headers next to the receipt are not the ones it names.
    Headers,
    /// The same of the kernels.
    Kernels,
    /// The same of the outputs.
    Outputs,
}

impl fmt::Display for Refused {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::File => "not a complete point file",
            Self::Retired => "a point of an earlier format, which is no longer accepted",
            Self::Receipt => "a complete succinct receipt is required",
            Self::Journal => "the journal of the receipt has another form",
            Self::Unbalanced => "the point does not prove the amount of coins",
            Self::Program => "the receipt names another program",
            Self::Floor => "the point does not reach the known Mainnet work",
            Self::Proof => "the receipt does not verify",
            Self::Headers => "the headers do not match the receipt",
            Self::Kernels => "the kernels do not match the receipt",
            Self::Outputs => "the outputs do not match the receipt",
        })
    }
}

impl std::error::Error for Refused {}

/// All kernels up to the block of the point.
#[derive(Clone, Debug)]
pub struct Kernels {
    count: u64,
    root: [u8; 32],
    sum: [u8; 33],
    peaks: Vec<[u8; 32]>,
}

impl Kernels {
    pub fn count(&self) -> u64 {
        self.count
    }
    pub fn root(&self) -> [u8; 32] {
        self.root
    }
    /// Sum of the excesses, a compressed curve point.
    pub fn sum(&self) -> [u8; 33] {
        self.sum
    }
    /// Peaks of the kernel MMR, left to right.
    pub fn peaks(&self) -> &[[u8; 32]] {
        &self.peaks
    }
}

/// A point whose receipt and parts agree. See the note of the crate: it is not
/// accepted until its block is found on the wallet's own chain.
#[derive(Clone)]
pub struct BasePoint {
    digest: [u8; 32],
    endpoint: VerifiedEndpoint,
    headers: GenesisVerifier,
    kernels: Kernels,
    outputs: Continuation,
}

impl BasePoint {
    pub fn open(file: &[u8]) -> Result<Self, Refused> {
        let [receipt, headers, outputs] = file::unpack(file)?;
        let receipt = Succinct::decode(&receipt).map_err(|_| Refused::Receipt)?;
        let said = named(receipt.journal())?;
        receipt.verify(IMAGE).map_err(|_| Refused::Proof)?;
        Self::bind(Sha256::digest(file).into(), &said, &headers, &outputs)
    }

    /// The parts of the file against what a verified receipt says.
    fn bind(digest: [u8; 32], said: &[u8; SAID], headers: &[u8], outputs: &[u8]) -> Result<Self, Refused> {
        let mut peaks = headers;
        let context = field(&mut peaks).ok_or(Refused::Headers)?;
        let endpoint = VerifiedEndpoint::from_authenticated(array(&said[..112]).ok_or(Refused::Journal)?);
        let headers = resume::continue_from(&endpoint, context).map_err(|_| Refused::Headers)?;
        let tip = headers.tip();
        if write_header(tip).is_none_or(|wire| blake(&[&wire]) != said[112..144]) {
            return Err(Refused::Headers);
        }
        let kernels = kernels(&said[144..257], peaks, tip).ok_or(Refused::Kernels)?;
        let mut bitmap = outputs;
        let body = field(&mut bitmap).ok_or(Refused::Outputs)?;
        let state = array(&said[257..]).ok_or(Refused::Journal)?;
        let outputs = Continuation::from_authenticated(state, body, bitmap).map_err(|_| Refused::Outputs)?;
        let same = |a: [u8; 32], b: grin_core::core::hash::Hash| a.as_slice() == b.as_bytes();
        if outputs.outputs().output_mmr_size() != tip.output_mmr_size
            || !same(outputs.outputs().output_root(), tip.output_root)
            || !same(outputs.outputs().range_proof_root(), tip.range_proof_root)
        {
            return Err(Refused::Outputs);
        }
        Ok(Self { digest, endpoint, headers, kernels, outputs })
    }

    /// SHA-256 of the file: a name for it, never a reason to trust it.
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
    pub fn height(&self) -> u64 {
        self.endpoint.height()
    }
    pub fn hash(&self) -> [u8; 32] {
        self.endpoint.header_hash()
    }
    pub fn work(&self) -> u64 {
        self.endpoint.total_work()
    }
    /// The block of the point.
    pub fn header(&self) -> &BlockHeader {
        self.headers.tip()
    }
    pub fn kernels(&self) -> &Kernels {
        &self.kernels
    }
    pub fn outputs(&self) -> &Continuation {
        &self.outputs
    }

    /// Whether the block is dated later than Grin allows, 5 minutes after
    /// `now` (Unix seconds). Such a point waits: the clock may be wrong.
    pub fn is_ahead(&self, now: u64) -> bool {
        Net::Main.enter();
        ahead_of(self.header(), now)
    }

    /// Whether the block of the point is this one, which the caller has on its
    /// own best chain at the same height.
    pub fn is_block(&self, own: &BlockHeader) -> bool {
        own.height == self.height()
            && hash_bytes(own) == self.hash()
            && own.total_difficulty().to_num() == self.work()
            && write_header(own).is_some_and(|wire| write_header(self.header()) == Some(wire))
    }
}

/// What the journal says after its names, if they are the ones expected.
fn named(journal: &[u8]) -> Result<[u8; SAID], Refused> {
    if journal.len() != JOURNAL {
        return Err(Refused::Journal);
    }
    let (head, said) = journal.split_at(HEAD);
    if head.starts_with(UNBALANCED) {
        return Err(Refused::Unbalanced);
    }
    if !head.starts_with(TAG) {
        return Err(Refused::Journal);
    }
    if head[8..] != IMAGE {
        return Err(Refused::Program);
    }
    let said: [u8; SAID] = array(said).ok_or(Refused::Journal)?;
    let (height, work) = (number(&said[..8]), number(&said[40..48]));
    // Not a proof of the branch. It makes a private one as costly as Mainnet
    // was up to this block, before anything expensive is done with the file.
    let known = height == CUT_HEIGHT && work == CUT_WORK && said[8..40] == CUT_HASH;
    if !known && (height <= CUT_HEIGHT || work <= CUT_WORK) {
        return Err(Refused::Floor);
    }
    Ok(said)
}

/// `said`: count 8 | size 8 | root 32 | digest of the peaks 32 | sum 33.
fn kernels(said: &[u8], peaks: &[u8], tip: &BlockHeader) -> Option<Kernels> {
    let (count, size) = (number(&said[..8]), number(&said[8..16]));
    let root = array(&said[16..48])?;
    let nodes = count.checked_mul(2)?.checked_sub(u64::from(count.count_ones()))?;
    let (list, rest) = peaks.as_chunks::<32>();
    let bound = count > 0
        && size == nodes
        && size == tip.kernel_mmr_size
        && tip.kernel_root.as_bytes() == root
        && rest.is_empty()
        && u32::try_from(list.len()) == Ok(count.count_ones())
        && blake(&[PEAKS_DOMAIN, peaks]) == said[48..80]
        && mmr_root(size, list)? == root;
    let sum: [u8; 33] = array(&said[80..])?;
    (bound && matches!(sum[0], 2 | 3)).then(|| Kernels { count, root, sum, peaks: list.to_vec() })
}

fn mmr_root(size: u64, peaks: &[[u8; 32]]) -> Option<[u8; 32]> {
    let (last, left) = peaks.split_last()?;
    Some(left.iter().rev().fold(*last, |right, peak| blake(&[&size.to_be_bytes(), peak, &right])))
}

fn blake(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = blake2::blake2b::Blake2b::new(32);
    for part in parts {
        hasher.update(part);
    }
    let mut out = [0; 32];
    out.copy_from_slice(hasher.finalize().as_bytes());
    out
}

fn number(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |sum, byte| sum << 8 | u64::from(*byte))
}

fn array<const N: usize>(bytes: &[u8]) -> Option<[u8; N]> {
    bytes.try_into().ok()
}

fn field<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (length, rest) = bytes.split_first_chunk::<4>()?;
    let (value, rest) = rest.split_at_checked(u32::from_be_bytes(*length) as usize)?;
    *bytes = rest;
    Some(value)
}

#[cfg(any(test, feature = "testkit"))]
pub mod testkit;
#[cfg(test)]
mod tests;
