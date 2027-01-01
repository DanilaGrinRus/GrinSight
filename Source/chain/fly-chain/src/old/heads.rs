//! What a wallet needs of the range proof of every output unspent at one block
//! to know its own ones (ADR-094): 64 bytes of 675.
//!
//! The file comes inside the program, so a search asks nobody for it and tells
//! nobody where the coins are. The hash of every piece is checked as the piece is
//! read: a damaged one is read by range proofs instead.
//!
//! Layout, numbers little-endian: `GSOLD001`, height 8, block hash 32, number
//! of pieces 4; for every piece the number of its outputs 2 and SHA-256 32;
//! then the pieces: for every output its leaf within the piece 2, the
//! challenge `x` of its proof 32 and `mu` 32.
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects, clippy::cast_possible_truncation, clippy::unwrap_used)]
use sha2::{Digest, Sha256};

/// `x` and `mu`. The amount and the key number stand in `mu + alpha + rho * x`,
/// where `alpha` and `rho` follow from the wallet's nonce. `x` is a hash of the
/// commitment and of four points of the proof: whoever makes the file works it out.
pub const HEAD: usize = 64;
/// Outputs ever created in one piece, spent or not.
pub const LEAVES: u16 = 2_048;
const MAGIC: &[u8; 8] = b"GSOLD001";
const FRONT: usize = 52;
const ROW: usize = 34;
const ENTRY: usize = 66;
/// More pieces than the chain can have for decades: 134 million outputs.
const MOST_PIECES: usize = 65_536;

/// What is needed of the range proof of one output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    /// Its leaf, counted from the first one of the piece.
    pub leaf: u16,
    /// `x`, then `mu`.
    pub proof: [u8; HEAD],
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    from: usize,
    length: usize,
    hash: [u8; 32],
}

/// The file with its list of pieces read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heads<'a> {
    bytes: &'a [u8],
    rows: Vec<Row>,
    /// The block the outputs are unspent after.
    pub height: u64,
    /// Hash of its header.
    pub hash: [u8; 32],
}

/// How long the list of a file with this front is; `None` if it is not one.
fn list_length(front: &[u8]) -> Option<usize> {
    if front.get(..8)? != MAGIC { return None; }
    let pieces = usize::try_from(u32::from_le_bytes(front.get(48..FRONT)?.try_into().ok()?)).ok()?;
    if pieces == 0 || pieces > MOST_PIECES { return None; }
    pieces.checked_mul(ROW)?.checked_add(FRONT)
}

impl<'a> Heads<'a> {
    /// `None` if this is not such a file or it is not whole.
    pub fn read(bytes: &'a [u8]) -> Option<Heads<'a>> {
        let list = bytes.get(..list_length(bytes)?)?;
        let mut from = list.len();
        let mut rows = Vec::new();
        for row in list.get(FRONT..)?.chunks_exact(ROW) {
            let (count, hash) = row.split_at_checked(2)?;
            let count = u16::from_le_bytes(count.try_into().ok()?);
            if count > LEAVES { return None; }
            let length = usize::from(count).checked_mul(ENTRY)?;
            rows.push(Row { from, length, hash: hash.try_into().ok()? });
            from = from.checked_add(length)?;
        }
        if from != bytes.len() { return None; }
        Some(Heads { bytes, rows, height: u64::from_le_bytes(list.get(8..16)?.try_into().ok()?), hash: list.get(16..48)?.try_into().ok()? })
    }

    /// How many pieces the file has.
    pub fn pieces(&self) -> usize { self.rows.len() }

    /// The records of piece `index`; `None` if they are not as they were written.
    pub fn piece(&self, index: usize) -> Option<Vec<Head>> {
        let row = self.rows.get(index)?;
        let bytes = self.bytes.get(row.from..)?.get(..row.length)?;
        if <[u8; 32]>::from(Sha256::digest(bytes)) != row.hash { return None; }
        let mut heads: Vec<Head> = Vec::new();
        for entry in bytes.chunks_exact(ENTRY) {
            let (leaf, proof) = entry.split_at_checked(2)?;
            let leaf = u16::from_le_bytes(leaf.try_into().ok()?);
            if leaf >= LEAVES || heads.last().is_some_and(|last| last.leaf >= leaf) { return None; }
            heads.push(Head { leaf, proof: proof.try_into().ok()? });
        }
        Some(heads)
    }
}

#[cfg(with_old_coins)]
const BUILT_IN: Option<&[u8]> = Some(include_bytes!("../../point/old-coins.bin"));
#[cfg(not(with_old_coins))]
const BUILT_IN: Option<&[u8]> = None;

/// The file of this program. Builds that are not for people go without it, and
/// a trial may bring one in its own folder.
pub(crate) fn built_in(_folder: &std::path::Path, main: bool) -> Option<Heads<'static>> {
    #[cfg(feature = "qa-tools")]
    if let Ok(bytes) = std::fs::read(_folder.join("old-coins.bin")) { return Heads::read(bytes.leak()); }
    BUILT_IN.filter(|_| main).and_then(Heads::read)
}

/// `x` and `mu` of a whole range proof. The commitment, the generator and the
/// points go into the hashes as in `secp256k1_bulletproof_rangeproof_verify`.
pub fn shorten(commit: &[u8; 33], proof: &[u8]) -> Option<[u8; HEAD]> {
    if proof.len() != grin_util::secp::constants::SINGLE_BULLET_PROOF_SIZE { return None; }
    let link = |before: [u8; 32], signs: u8, points: &[&[u8]]| -> [u8; 32] {
        let begun = Sha256::new().chain_update(before).chain_update([signs]);
        points.iter().fold(begun, |hash, point| hash.chain_update(point)).finalize().into()
    };
    let (prefix, point) = commit.split_first()?;
    let signs = *proof.get(64)?;
    let pair = |one: u8, two: u8| match (signs & one != 0, signs & two != 0) { (false, false) => 0, (false, true) => 1, (true, false) => 2, (true, true) => 3 };
    // the sign of H itself: its y is not a square
    let first = link([0; 32], if prefix & 1 == 0 { 1 } else { 3 }, &[point, grin_util::secp::constants::GENERATOR_H.get(..32)?]);
    let y = link(first, pair(1, 2), &[proof.get(65..129)?]);
    let z = link(y, pair(1, 2), &[proof.get(65..129)?]);
    let x = link(z, pair(4, 8), &[proof.get(129..193)?]);
    let mut out = [0; HEAD];
    out.get_mut(..32)?.copy_from_slice(&x);
    out.get_mut(32..)?.copy_from_slice(proof.get(32..64)?);
    Some(out)
}

/// The records of a piece of range proofs, as the node hands it over.
pub fn of_piece(piece: u64, old: &fly_paycore_chain_port::OldOutputs) -> Option<Vec<Head>> {
    let base = piece.checked_mul(u64::from(LEAVES))?;
    old.outputs.iter().map(|output| {
        let leaf = grin_core::core::pmmr::pmmr_leaf_to_insertion_index(output.pos)?.checked_sub(base)?;
        Some(Head { leaf: u16::try_from(leaf).ok()?, proof: shorten(&output.commit, &output.proof)? })
    }).collect()
}

/// The file of `pieces`. `None` if a piece has its outputs out of order or
/// there are too many.
pub fn write(height: u64, hash: [u8; 32], pieces: &[Vec<Head>]) -> Option<Vec<u8>> {
    if pieces.is_empty() || pieces.len() > MOST_PIECES { return None; }
    let mut list = MAGIC.to_vec();
    list.extend_from_slice(&height.to_le_bytes());
    list.extend_from_slice(&hash);
    list.extend_from_slice(&u32::try_from(pieces.len()).ok()?.to_le_bytes());
    let mut bodies = Vec::new();
    for heads in pieces {
        let mut body = Vec::new();
        let mut last = None;
        for head in heads {
            if head.leaf >= LEAVES || last.is_some_and(|last| last >= head.leaf) { return None; }
            last = Some(head.leaf);
            body.extend_from_slice(&head.leaf.to_le_bytes());
            body.extend_from_slice(&head.proof);
        }
        list.extend_from_slice(&u16::try_from(heads.len()).ok()?.to_le_bytes());
        list.extend_from_slice(&Sha256::digest(&body));
        bodies.append(&mut body);
    }
    list.append(&mut bodies);
    Some(list)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::arithmetic_side_effects)]
    use super::*;

    /// Proofs made and opened by Grin's own library (`paycore/keys`, `quick.rs`).
    #[test]
    fn a_proof_is_shortened_to_what_the_wallet_opens() {
        let bytes = |text: &str| -> Vec<u8> { (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap()).collect() };
        let mut seen = 0;
        for line in include_str!("../../../../paycore/keys/tests/quick-proofs.txt").lines() {
            let parts: Vec<Vec<u8>> = line.split_whitespace().map(bytes).collect();
            let commit: [u8; 33] = parts[0].as_slice().try_into().unwrap();
            assert_eq!(shorten(&commit, &parts[1]).unwrap()[..], parts[2][..]);
            assert!(shorten(&commit, &parts[1][1..]).is_none());
            seen += 1;
        }
        assert_eq!(seen, 24);
    }

    fn sample() -> (Vec<Vec<Head>>, Vec<u8>) {
        let head = |leaf: u16| Head { leaf, proof: [u8::try_from(leaf % 251).unwrap(); HEAD] };
        let pieces = vec![vec![head(0), head(7), head(2_047)], Vec::new(), vec![head(5)]];
        let file = write(4_170_000, [9; 32], &pieces).unwrap();
        (pieces, file)
    }

    #[test]
    fn a_file_is_read_back_piece_by_piece() {
        let (pieces, file) = sample();
        let heads = Heads::read(&file).unwrap();
        assert_eq!((heads.height, heads.hash, heads.pieces()), (4_170_000, [9; 32], 3));
        for (index, piece) in pieces.iter().enumerate() { assert_eq!(heads.piece(index).as_ref(), Some(piece)); }
        assert!(heads.piece(3).is_none());
    }

    /// Every changed byte is noticed, or names another block, which the wallet
    /// then does not find on its chain.
    #[test]
    fn a_damaged_file_never_gives_a_wrong_piece() {
        let (pieces, file) = sample();
        for at in 0..file.len() {
            let mut bad = file.clone();
            bad[at] ^= 1;
            let Some(heads) = Heads::read(&bad) else { continue };
            assert_eq!((heads.height, heads.hash) == (4_170_000, [9; 32]), !(8..48).contains(&at), "byte {at}");
            let read: Vec<_> = (0..3).map(|index| heads.piece(index)).collect();
            for (index, piece) in read.iter().enumerate() { assert!(piece.as_ref().is_none_or(|piece| *piece == pieces[index]), "byte {at}"); }
            if at >= 48 { assert!(read.iter().any(Option::is_none), "byte {at}"); }
        }
        for length in 0..file.len() { assert!(Heads::read(&file[..length]).is_none(), "{length}"); }
        assert!(Heads::read(&[file, vec![0]].concat()).is_none());
    }

    #[test]
    fn outputs_out_of_order_are_not_written() {
        let head = |leaf| Head { leaf, proof: [1; HEAD] };
        for wrong in [vec![head(3), head(3)], vec![head(4), head(3)], vec![head(LEAVES)]] { assert!(write(1, [1; 32], &[wrong]).is_none()); }
        assert!(write(1, [1; 32], &[]).is_none());
    }

    /// The file that goes into a release is whole and of a block the program
    /// checks for itself.
    #[test]
    fn the_file_of_the_release_is_whole() {
        let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/point/old-coins.bin")).unwrap();
        let heads = Heads::read(&bytes).unwrap();
        let outputs: usize = (0..heads.pieces()).map(|index| heads.piece(index).unwrap().len()).sum();
        assert!(heads.pieces() >= 4_624 && outputs > 300_000, "{outputs}");
        let start = fly_chain_headers::checkpoint::check(fly_chain_headers::baked_point(fly_chain_headers::Net::Main).unwrap().record, fly_chain_headers::Net::Main).unwrap();
        assert!(heads.height >= start.height());
    }
}
