//! The search for outputs that are older than the wallet's blocks
//! (specification 7.19): a wallet made from an existing seed, or one that
//! was away for longer than the chain layer keeps blocks, is handed what is
//! unspent piece by piece and keeps what its seed opens.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};
#[path = "support/signing.rs"]
mod signing;
use signing::FixtureSigning;

use fly_paycore_keys::path::KeyPath;
use fly_paycore_store::sim::{Sim, SimDir, SimGuard};
use fly_paycore_store::{Identity, RootKey};
use fly_paycore_wallet::{Advance, ChainState, Core, CoreError, OldPiece, OldProgress, Row, SendStatus};
use grin_core::global::{self, ChainTypes};
use grin_core::libtx::proof::{self, ProofBuilder};
use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};
use grin_util::secp::pedersen::{Commitment, RangeProof};

type C = Core<SimDir, SimGuard, ExtKeychain>;
const MATURITY: u64 = 3;
const GRIN: u64 = 1_000_000_000;
/// Outputs in one stretch of the toy output MMR.
const STRETCH: u64 = 4;

fn net() {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
}
fn id() -> Identity {
    Identity {
        network: 2,
        genesis: [7; 32],
        instance: [9; 16],
    }
}
fn kc(seed: u8) -> TestResult<ExtKeychain> {
    Ok(ExtKeychain::from_seed(&[seed; 32], true).checked()?)
}
fn create(sim: &Sim, seed: u8) -> TestResult<C> {
    Ok(Core::create(sim.dir(), sim.guard(), &RootKey::new([0x42; 32]), id(), kc(seed)?, 0, MATURITY).checked()?)
}
fn open(sim: &Sim, seed: u8) -> TestResult<C> {
    Ok(Core::open(sim.dir(), sim.guard(), &RootKey::new([0x42; 32]), id(), kc(seed)?, MATURITY).checked()?.0)
}

#[derive(Clone)]
struct Out {
    commit: Commitment,
    proof: RangeProof,
    coinbase: bool,
    born: u64,
    died: Option<u64>,
}

/// A toy chain that knows everything: every output, when it was created
/// and when it was spent. Position of an output is its number.
#[derive(Clone)]
struct World {
    height: u64,
    branch: u8,
    outs: Vec<Out>,
    blocks: Vec<Advance>,
    paths: u32,
}
fn fixture_hash(height: u64) -> [u8; 32] {
    let [low, high, ..] = height.to_le_bytes();
    let mut result = [low; 32];
    let [_, second, ..] = &mut result;
    *second = high;
    result
}

impl World {
    fn new() -> World {
        World {
            height: 0,
            branch: 0,
            outs: Vec::new(),
            blocks: Vec::new(),
            paths: 0,
        }
    }
    fn hash(&self, height: u64) -> TestResult<[u8; 32]> {
        let offset = height.checked_sub(1).checked()?;
        Ok(self.blocks.get(usize::try_from(offset).checked()?).checked()?.hash)
    }
    /// The next block: it pays `(seed, value, coinbase)` and spends `spend`.
    fn block(&mut self, pay: &[(u8, u64, bool)], spend: &[Commitment]) -> TestResult<Vec<Commitment>> {
        self.height = self.height.checked_add(1).checked()?;
        let mut a = Advance {
            height: self.height,
            hash: fixture_hash(self.height),
            ..Advance::default()
        };
        a.hash[2] = self.branch;
        let mut made = Vec::new();
        for (seed, value, coinbase) in pay {
            let k = kc(*seed)?;
            let key = KeyPath::Legacy { account: 0, index: self.paths }.to_identifier();
            self.paths = self.paths.checked_add(1).checked()?;
            let commit = k.commit(*value, &key, SwitchCommitmentType::Regular).checked()?;
            let rp = proof::create(&k, &ProofBuilder::new(&k), *value, &key, SwitchCommitmentType::Regular, commit, None).checked()?;
            a.outputs.push((commit, rp, self.outs.len() as u64, *coinbase));
            self.outs.push(Out {
                commit,
                proof: rp,
                coinbase: *coinbase,
                born: self.height,
                died: None,
            });
            made.push(commit);
        }
        for c in spend {
            let out = self.outs.iter_mut().find(|o| o.commit == *c && o.died.is_none()).checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "spends what is unspent")))?;
            out.died = Some(self.height);
            a.inputs.push(*c);
        }
        self.blocks.push(a);
        Ok(made)
    }
    /// The next block: it holds this transaction and nothing else.
    fn mine_tx(&mut self, tx: &[u8]) -> TestResult<Vec<Commitment>> {
        let tx: grin_core::core::Transaction =
            grin_core::ser::deserialize(&mut &tx[..], grin_core::ser::ProtocolVersion::local(), grin_core::ser::DeserializationMode::default()).checked()?;
        self.height = self.height.checked_add(1).checked()?;
        let mut a = Advance {
            height: self.height,
            hash: fixture_hash(self.height),
            ..Advance::default()
        };
        a.hash[2] = self.branch;
        let mut made = Vec::new();
        for o in tx.outputs() {
            a.outputs.push((o.commitment(), o.proof(), self.outs.len() as u64, false));
            self.outs.push(Out {
                commit: o.commitment(),
                proof: o.proof(),
                coinbase: false,
                born: self.height,
                died: None,
            });
            made.push(o.commitment());
        }
        let inputs: Vec<grin_core::core::transaction::CommitWrapper> = tx.inputs().into();
        for i in inputs {
            let c = i.commitment();
            self.outs.iter_mut().find(|o| o.commit == c && o.died.is_none()).checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "spends what is unspent")))?.died = Some(self.height);
            a.inputs.push(c);
        }
        a.kernels = tx.kernels().iter().map(|k| k.excess).collect();
        self.blocks.push(a);
        Ok(made)
    }
    /// Put a spent output's commitment and proof at a new live leaf.
    fn repeat_spent_leaf(&mut self, commit: Commitment) -> TestResult {
        assert!(self.outs.iter().filter(|o| o.commit == commit).all(|o| o.died.is_some()));
        let mut output = self.outs.iter().find(|o| o.commit == commit).checked()?.clone();
        self.block(&[], &[])?;
        output.born = self.height;
        output.died = None;
        self.blocks.last_mut().checked()?.outputs.push((commit, output.proof, self.outs.len() as u64, output.coinbase));
        self.outs.push(output);
        Ok(())
    }
    fn empty(&mut self, count: u64) -> TestResult {
        for _ in 0..count {
            self.block(&[], &[])?;
        }
        Ok(())
    }
    /// Give the wallet every block above its position.
    fn feed(&self, w: &mut C) -> TestResult {
        let from = w.tip_height().unwrap_or(0);
        for a in self.blocks.get(usize::try_from(from).checked()?..).checked()? {
            w.chain_advance(a).checked()?;
        }
        Ok(())
    }
    fn pieces(&self, before: u64) -> u64 {
        (self.outs.iter().filter(|o| o.born <= before).count() as u64).div_ceil(STRETCH).max(1)
    }
    /// Piece `i` as an honest chain layer gives it while it stands at the
    /// tip: complete up to `before`.
    fn piece(&self, i: u64, before: u64) -> TestResult<OldPiece> {
        let pieces = self.pieces(before);
        let mut p = OldPiece {
            piece: i,
            last: i.checked_add(1).checked()? == pieces,
            pieces,
            before,
            at: (self.height, self.hash(self.height)?),
            outputs: Vec::new(),
            bare: None,
        };
        for (pos, o) in self.outs.iter().enumerate() {
            if pos as u64 / STRETCH == i && o.born <= before && o.died.is_none() {
                p.outputs.push((o.commit, o.proof, pos as u64, o.coinbase));
            }
        }
        Ok(p)
    }
    /// The same piece without range proofs: what is unspent in it.
    fn bare(&self, i: u64, before: u64) -> TestResult<OldPiece> {
        let mut p = self.piece(i, before)?;
        p.bare = Some(p.outputs.drain(..).map(|(commit, _, pos, _)| (commit.0, pos)).collect());
        Ok(p)
    }
    /// Piece `i` as an honest chain layer gives it to a wallet that says
    /// it knew its outputs up to the block `since`: without range proofs
    /// if the stretch was full by that block and the block is of this
    /// chain, whole otherwise.
    fn piece_since(&self, i: u64, before: u64, since: (u64, [u8; 32])) -> TestResult<OldPiece> {
        let on_chain = since.0 >= 1 && since.0 <= self.height && self.hash(since.0)? == since.1;
        let there = self.outs.iter().filter(|o| o.born <= since.0).count() as u64;
        Ok(if on_chain && i.checked_add(1).and_then(|n| n.checked_mul(STRETCH)).checked()? <= there {
            self.bare(i, before)?
        } else {
            self.piece(i, before)?
        })
    }
    /// Read every piece that is left the way the handler does: with the
    /// block the search names, if it names one. Returns how many pieces
    /// came without range proofs and how many whole.
    fn search_since(&self, w: &mut C, before: u64) -> TestResult<(u64, u64)> {
        let (mut bare, mut whole) = (0u64, 0u64);
        while let Some(s) = w.old_search().filter(|s| s.next.is_some()) {
            let i = s.next.checked()?;
            let piece = match s.since {
                Some(since) => self.piece_since(i, before, since)?,
                None => self.piece(i, before)?,
            };
            if piece.bare.is_some() {
                bare = bare.checked_add(1).checked()?;
            } else {
                whole = whole.checked_add(1).checked()?;
            }
            w.old_apply(&piece).checked()?;
        }
        Ok((bare, whole))
    }
    /// Read every piece that is left, complete up to `before`.
    fn search(&self, w: &mut C, before: u64) -> TestResult {
        while let Some(i) = w.old_search().and_then(|s| s.next) {
            w.old_apply(&self.piece(i, before)?).checked()?;
        }
        Ok(())
    }
    /// What `seed` holds unspent, as the chain has it.
    fn holds(&self, seed: u8) -> TestResult<Vec<([u8; 33], u64)>> {
        let k = kc(seed)?;
        let mut all = Vec::new();
        for output in self.outs.iter().filter(|output| output.died.is_none()) {
            if let Some(owned) = fly_paycore_keys::scan::rewind(&k, output.commit, output.proof).checked()? {
                all.push((output.commit.0, owned.amount));
            }
        }
        all.sort();
        Ok(all)
    }
}

fn held(w: &C) -> Vec<([u8; 33], u64)> {
    let mut all = w.unspent();
    all.sort();
    all
}
fn refused(r: Result<usize, CoreError>, why: &str) -> TestResult {
    let Err(CoreError::Refused(said)) = r else {
        return Err(TestFailure::new(format_args!("expected refusal {why:?}, got {r:?}")));
    };
    assert_eq!(said, why);
    Ok(())
}
/// Where the search stands, without the block it began with.
fn search_of(w: &C) -> Option<(Option<u64>, u64, u64, u64)> {
    w.old_search().map(|s: OldProgress| (s.next, s.pieces, s.found, s.gone))
}
fn progress(next: Option<u64>, pieces: u64, found: u64, gone: u64) -> Option<(Option<u64>, u64, u64, u64)> {
    Some((next, pieces, found, gone))
}
fn since_of(w: &C) -> Option<u64> {
    w.old_search().and_then(|s| s.since).map(|(height, _)| height)
}

/// Real proofs from the two wallet codecs. The archived piece contains no
/// creation heights, even when the anchor is many years past the fork.
#[test]
fn legacy_and_modern_proofs_reach_the_same_balance_via_blocks_and_a_late_archive() -> TestResult {
    use grin_core::consensus::{HARD_FORK_INTERVAL, TESTNET_FIRST_HARD_FORK, WEEK_HEIGHT};
    use grin_core::libtx::proof::LegacyProofBuilder;
    global::set_local_chain_type(ChainTypes::Mainnet);
    let mut mixed = Vec::new();
    for (i, (seed, legacy, value)) in [(1, true, 5), (1, false, 7), (2, true, 13), (2, false, 19)]
        .into_iter()
        .enumerate()
    {
        let k = kc(seed)?;
        let path = KeyPath::Legacy {
            account: 0,
            index: u32::try_from(i).checked()?,
        }
        .to_identifier();
        let amount = value * GRIN;
        let kind = SwitchCommitmentType::Regular;
        let c = k.commit(amount, &path, kind).checked()?;
        let rp = if legacy {
            proof::create(
                &k,
                &LegacyProofBuilder::new(&k),
                amount,
                &path,
                kind,
                c,
                None,
            )
            .checked()?
        } else {
            proof::create(&k, &ProofBuilder::new(&k), amount, &path, kind, c, None).checked()?
        };
        mixed.push((c, rp, i as u64, false));
    }
    for (network, fork) in [(1, HARD_FORK_INTERVAL), (2, TESTNET_FIRST_HARD_FORK)] {
        let cutoff = fork + 2 * WEEK_HEIGHT;
        for (height, value) in [(fork - 1, 12), (cutoff - 1, 12), (cutoff, 7)] {
            let sim = Sim::new();
            let ident = Identity { network, ..id() };
            let mut w = Core::create(
                sim.dir(),
                sim.guard(),
                &RootKey::new([0x42; 32]),
                ident,
                kc(1)?,
                0,
                MATURITY,
            )
            .checked()?;
            w.chain_reanchor(height - 1, [1; 32]).checked()?;
            w.chain_advance(&Advance {
                height,
                hash: [2; 32],
                outputs: mixed.clone(),
                ..Advance::default()
            })
            .checked()?;
            assert_eq!(
                w.balance().spendable,
                value * GRIN,
                "network {network}, birth height {height}"
            );
        }
    }
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    let anchor = (4_000_000, [3; 32]);
    w.chain_reanchor(anchor.0, anchor.1).checked()?;
    let piece = OldPiece {
        piece: 0,
        last: true,
        pieces: 1,
        before: anchor.0,
        at: anchor,
        outputs: mixed,
        bare: None,
    };
    for _ in 0..2 {
        w.old_search_start().checked()?;
        assert_eq!(w.old_apply(&piece).checked()?, 2);
        assert_eq!(w.balance().spendable, 12 * GRIN);
        assert_eq!(w.unspent().len(), 2);
    }
    drop(w);
    assert_eq!(open(&sim, 1)?.balance().spendable, 12 * GRIN);
    Ok(())
}

#[test]
fn archive_batch_matches_serial_recovery_across_worker_boundaries() -> TestResult {
    use grin_core::libtx::proof::LegacyProofBuilder;
    use std::time::Instant;
    net();
    let keys = kc(1)?;
    let foreign = kc(2)?;
    let sim = Sim::new();
    let mut wallet = create(&sim, 1)?;
    let at = (4_000_000, [3; 32]);
    wallet.chain_reanchor(at.0, at.1).checked()?;
    wallet.old_search_start().checked()?;
    let mut outputs = Vec::new();
    for pos in 0..256u32 {
        let mine = matches!(pos, 0 | 63 | 64 | 127 | 128 | 255);
        let k = if mine { &keys } else { &foreign };
        let path = KeyPath::Legacy { account: 0, index: pos }.to_identifier();
        let amount = (u64::from(pos) + 1) * GRIN;
        let kind = SwitchCommitmentType::Regular;
        let c = k.commit(amount, &path, kind).checked()?;
        let proof = if pos % 2 == 0 {
            proof::create(k, &LegacyProofBuilder::new(k), amount, &path, kind, c, None)
        } else {
            proof::create(k, &ProofBuilder::new(k), amount, &path, kind, c, None)
        }.checked()?;
        outputs.push((c, proof, u64::from(pos), false));
    }
    let start = Instant::now();
    let serial = fly_paycore_keys::scan::OutputRewinder::new(&keys, None);
    let mut expected = Vec::new();
    for (commit, proof, _, _) in &outputs {
        if let Some(found) = serial.rewind(*commit, *proof).checked()? {
            expected.push(found.amount);
        }
    }
    let serial_time = start.elapsed();
    let start = Instant::now();
    let piece = OldPiece { piece: 0, last: true, pieces: 1, before: at.0, at, outputs, bare: None };
    assert_eq!(wallet.old_apply(&piece).checked()?, expected.len());
    let elapsed = start.elapsed();
    assert_eq!(expected.len(), 6);
    assert_eq!(wallet.balance().spendable, expected.iter().sum::<u64>());
    drop(wallet);
    assert_eq!(open(&sim, 1)?.balance().spendable, expected.iter().sum::<u64>());
    eprintln!("256 archive proofs: serial {:.3}s, wallet batch and journal {:.3}s", serial_time.as_secs_f64(), elapsed.as_secs_f64());
    Ok(())
}

/// A history in which seed 1 was paid before the wallet's blocks begin:
/// two outputs it still has, one it spent early, one it spends later, and
/// outputs of somebody else all around. Blocks 1..=10.
fn history() -> TestResult<(World, Vec<Commitment>)> {
    net();
    let mut w = World::new();
    let mut own = Vec::new();
    w.block(&[(2, 7 * GRIN, false), (2, GRIN, true)], &[])?;
    own.extend(w.block(&[(1, 5 * GRIN, false), (2, 3 * GRIN, false)], &[])?.drain(..1));
    own.extend(w.block(&[(2, 2 * GRIN, false), (1, 4 * GRIN, false), (1, 6 * GRIN, false)], &[])?.drain(1..));
    own.extend(w.block(&[(1, 9 * GRIN, false)], &[])?);
    // seed 1 spends its 4: gone before the wallet is restored
    w.block(&[(2, 4 * GRIN, false)], &[(*own.get(1).checked()?)])?;
    w.empty(5)?;
    Ok((w, own))
}

/// A wallet made from a seed that already has a history starts at the block
/// the chain layer gives it and knows nothing of what the seed was paid
/// before. The search finds exactly what is still unspent: not what was
/// spent before, not what belongs to others. From then on the wallet holds
/// what a wallet that followed the chain from its first block holds, and
/// the journal brings the same state back.
#[test]
fn a_restored_wallet_finds_what_the_seed_holds() -> TestResult {
    let (mut world, own) = history()?;
    let sim_all = Sim::new();
    let mut all_along = create(&sim_all, 1)?;
    world.feed(&mut all_along)?;

    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    assert_eq!(w.old_search(), None, "nobody asked for a search");
    w.old_search_start().checked()?;
    assert_eq!(search_of(&w), progress(Some(0), 0, 0, 0));
    // the first position of a new wallet is not a gap: the search is as it was
    w.chain_reanchor(8, world.hash(8)?).checked()?;
    assert_eq!(search_of(&w), progress(Some(0), 0, 0, 0));
    world.feed(&mut w)?;
    assert_eq!(held(&w), Vec::new(), "nothing is known before the search");

    assert_eq!(world.pieces(8), 3);
    assert_eq!(w.old_apply(&world.piece(0, 8)?).checked()?, 1);
    assert_eq!(search_of(&w), progress(Some(1), 3, 1, 0));
    assert_eq!(w.old_apply(&world.piece(1, 8)?).checked()?, 2);
    assert_eq!(w.old_apply(&world.piece(2, 8)?).checked()?, 0);
    assert_eq!(search_of(&w), progress(None, 3, 3, 0));
    assert_eq!(held(&w), world.holds(1)?);
    assert_eq!(held(&w), held(&all_along));
    assert_eq!(w.balance().spendable, 20 * GRIN);
    assert_eq!(w.balance(), all_along.balance());

    // what happens to the found outputs later the blocks tell
    world.block(&[(1, GRIN, false)], &[(*own.get(3).checked()?)])?;
    world.feed(&mut w)?;
    world.feed(&mut all_along)?;
    assert_eq!(held(&w), world.holds(1)?);
    assert_eq!(held(&w), held(&all_along));
    assert_eq!(w.balance().spendable, 12 * GRIN);

    // the journal brings the same state back, and so does a snapshot
    let before = (held(&w), w.balance(), w.old_search(), w.tip());
    drop(w);
    let mut w = open(&sim, 1)?;
    assert_eq!((held(&w), w.balance(), w.old_search(), w.tip()), before);
    w.checkpoint().checked()?;
    drop(w);
    let w = open(&sim, 1)?;
    assert_eq!((held(&w), w.balance(), w.old_search(), w.tip()), before);
    Ok(())
}

/// `x` and `mu` of a range proof: all a quick search has of it (ADR-094).
fn short(commit: &Commitment, proof: &RangeProof) -> TestResult<RangeProof> {
    use grin_util::secp::constants::{GENERATOR_H, MAX_PROOF_SIZE};
    use sha2::{Digest, Sha256};
    let link = |before: [u8; 32], signs: u8, points: &[&[u8]]| -> [u8; 32] {
        points.iter().fold(Sha256::new().chain_update(before).chain_update([signs]), |hash, point| hash.chain_update(point)).finalize().into()
    };
    let part = |from: usize, to: usize| proof.proof.get(from..to).checked();
    let signs = *proof.proof.get(64).checked()?;
    let pair = |one: u8, two: u8| (u8::from(signs & one != 0) << 1) | u8::from(signs & two != 0);
    let (prefix, point) = commit.0.split_first().checked()?;
    let first = link([0; 32], ((prefix & 1) << 1) | 1, &[point, GENERATOR_H.get(..32).checked()?]);
    let y = link(first, pair(1, 2), &[part(65, 129)?]);
    let z = link(y, pair(1, 2), &[part(65, 129)?]);
    let x = link(z, pair(4, 8), &[part(129, 193)?]);
    let mut bytes = [0; MAX_PROOF_SIZE];
    bytes.get_mut(..32).checked()?.copy_from_slice(&x);
    bytes.get_mut(32..64).checked()?.copy_from_slice(part(32, 64)?);
    Ok(RangeProof { proof: bytes, plen: 64 })
}

/// The quick search and the one by range proofs leave the same wallet behind.
/// A search asked for later is by range proofs, and says no to a quick piece.
#[test]
fn a_quick_search_finds_what_the_whole_one_finds() -> TestResult {
    let (world, _) = history()?;
    let quick = |i: u64| -> TestResult<OldPiece> {
        let mut piece = world.piece(i, 8)?;
        for (commit, proof, _, _) in &mut piece.outputs { *proof = short(commit, proof)?; }
        Ok(piece)
    };
    let (one, two) = (Sim::new(), Sim::new());
    let (mut by_proofs, mut by_file) = (create(&one, 1)?, create(&two, 1)?);
    for w in [&mut by_proofs, &mut by_file] {
        w.old_search_start().checked()?;
        w.chain_reanchor(8, world.hash(8)?).checked()?;
        world.feed(w)?;
        assert!(!w.old_search().checked()?.whole);
    }
    for i in 0..world.pieces(8) {
        assert_eq!(by_proofs.old_apply(&world.piece(i, 8)?).checked()?, by_file.old_apply(&quick(i)?).checked()?, "piece {i}");
    }
    assert_eq!(held(&by_file), world.holds(1)?);
    assert_eq!((held(&by_file), by_file.balance(), by_file.old_search()), (held(&by_proofs), by_proofs.balance(), by_proofs.old_search()));
    // another seed finds its own and nothing of this one
    let three = Sim::new();
    let mut other = create(&three, 2)?;
    other.old_search_start().checked()?;
    other.chain_reanchor(8, world.hash(8)?).checked()?;
    world.feed(&mut other)?;
    for i in 0..world.pieces(8) { other.old_apply(&quick(i)?).checked()?; }
    assert_eq!(held(&other), world.holds(2)?);
    // on the owner's word: by range proofs only, also after a restart
    by_file.old_search_start().checked()?;
    drop(by_file);
    let mut by_file = open(&two, 1)?;
    assert!(by_file.old_search().checked()?.whole);
    refused(by_file.old_apply(&quick(0)?), "a quick piece in a search by whole range proofs")?;
    by_file.old_apply(&world.piece(0, 8)?).checked()?;
    // blocks taken back or a new starting point begin it anew, and it is still that search
    by_file.chain_rollback(world.height - 1).checked()?;
    world.feed(&mut by_file)?;
    assert!(by_file.old_search().checked()?.whole);
    let (height, hash) = (world.height, world.hash(world.height)?);
    by_file.chain_reanchor(height, hash).checked()?;
    assert_eq!(by_file.old_search().map(|s| (s.next, s.whole)), Some((Some(0), true)));
    for i in 0..world.pieces(height) { by_file.old_apply(&world.piece(i, height)?).checked()?; }
    let done = by_file.old_search().checked()?;
    assert_eq!((done.next, done.whole), (None, false), "over: nothing of it is left for a snapshot");
    assert_eq!(held(&by_file).iter().map(|(commit, _)| *commit).collect::<Vec<_>>(), held(&by_proofs).iter().map(|(commit, _)| *commit).collect::<Vec<_>>());
    // a block never comes so short
    let mut block = Advance { height: world.height + 1, hash: [3; 32], ..Advance::default() };
    let made = world.blocks.iter().flat_map(|b| &b.outputs).next().checked()?;
    block.outputs.push((made.0, short(&made.0, &made.1)?, 1_000, false));
    assert!(by_proofs.chain_advance(&block).is_err());
    Ok(())
}

/// 0.5.2 drew the full 32 bits for a branch. A wallet listing accounts
/// shows m/0/0/3801014264 as the parent, not the complete output path.
#[test]
fn a_self_payment_on_a_32_bit_branch_survives_reopen_and_full_search() -> TestResult {
    use fly_paycore_store::Store;
    const BRANCH: u32 = 3_801_014_264;
    net();
    let sim = Sim::new();
    // Reproduce the Init frame of 0.5.2. New journals draw only 31 bits.
    let mut store = Store::create(sim.dir(), sim.guard(), &RootKey::new([0x42; 32]), id()).checked()?;
    let init = serde_json::json!({"Init": {
        "account": 0, "branch": BRANCH, "archive_conflict_undo": true, "archive_instances": true
    }});
    store.commit_sealed(fly_paycore_wallet::KIND_EVENT, &serde_json::to_vec(&init).checked()?).checked()?;
    drop(store);
    let mut wallet = open(&sim, 1)?;
    assert_eq!(wallet.branches().peek(), Some((BRANCH, 0)));
    assert!(!wallet.standard_keys_ready());

    let mut world = World::new();
    let other = Sim::new();
    let mut sender = create(&other, 2)?;
    world.block(&[(2, 8 * GRIN, false)], &[])?;
    world.empty(MATURITY)?;
    world.feed(&mut sender)?;
    world.feed(&mut wallet)?;
    let incoming = sender.send_prepare(5 * GRIN, 0).checked()?;
    let reply = wallet.receive_draft(&incoming.s1, None).checked()?;
    world.mine_tx(&sender.send_finalize(&incoming.op, &reply).checked()?.tx)?;
    world.empty(MATURITY)?;
    world.feed(&mut wallet)?;
    assert_eq!(wallet.balance().spendable, 5 * GRIN);
    assert_eq!(wallet.branches().peek(), Some((BRANCH, 1)));

    // Spend the incoming output. Both the payment and its change are ours.
    let p = wallet.send_prepare(2 * GRIN, 0).checked()?;
    let reply = wallet.receive_draft(&p.s1, None).checked()?;
    let tx = wallet.send_finalize(&p.op, &reply).checked()?;
    // A signed self-payment is not necessarily mined. The whole input,
    // not just the amount, stays reserved across a restart and rescan.
    drop(wallet);
    let mut wallet = open(&sim, 1)?;
    wallet.old_search_start().checked()?;
    world.search(&mut wallet, world.height)?;
    assert_eq!(wallet.send_status(&p.op), Some(SendStatus::Finalized));
    assert_eq!((wallet.balance().spendable, wallet.balance().reserved), (0, 5 * GRIN));
    let made = world.mine_tx(&tx.tx)?;
    let mut paths = Vec::new();
    let keychain = kc(1)?;
    for output in world.outs.iter().filter(|o| made.contains(&o.commit)) {
        let owned = fly_paycore_keys::scan::rewind(&keychain, output.commit, output.proof).checked()?.checked()?;
        let parent = grin_wallet_libwallet::output_parent_key_id(&owned.key_id);
        assert_eq!(parent.to_bip_32_string(), "m/0/0", "the main account of grin-wallet");
        paths.push(owned.path.checked()?);
    }
    assert!(paths.len() == 2 && paths.iter().all(KeyPath::is_drawn), "{paths:?}");
    world.empty(MATURITY)?;
    world.feed(&mut wallet)?;
    assert_eq!(wallet.send_status(&p.op), Some(SendStatus::Confirmed));
    let expected = 5 * GRIN - fin_fee(&wallet, &p.op)?;
    assert_eq!(wallet.balance().spendable, expected);
    let outputs = held(&wallet);
    assert_eq!(outputs.len(), 2);
    drop(wallet);

    let mut reopened = open(&sim, 1)?;
    assert_eq!(held(&reopened), outputs);
    assert_eq!(reopened.balance().spendable, expected);
    assert_eq!(reopened.balance().reserved, 0);
    assert!(reopened.standard_keys_settle().checked()?);
    // The device missed 11,761 blocks. Use the wallet's gap recovery
    // path and the same verified unspent set as a fresh restore.
    world.empty(11_761)?;
    reopened.chain_reanchor(world.height, world.hash(world.height)?).checked()?;
    let clean = Sim::new();
    let mut restored = create(&clean, 1)?;
    restored.chain_reanchor(world.height, world.hash(world.height)?).checked()?;
    for w in [&mut reopened, &mut restored] {
        w.old_search_start().checked()?;
        world.search(w, world.height)?;
        assert_eq!(held(w), outputs);
        assert_eq!(w.balance().spendable, expected);
    }

    // A clean restore can sign with both old keys and move to a standard one.
    assert!(restored.standard_keys_settle().checked()?);
    let (p, amount, fee, count) = restored.collect_prepare(None, false, 100).checked()?;
    assert_eq!((count, amount + fee), (2, expected));
    let reply = restored.receive_draft(&p.s1, None).checked()?;
    let collected = restored.send_finalize(&p.op, &reply).checked()?;
    world.mine_tx(&collected.tx)?;
    let output = world.outs.last().checked()?.clone();
    let owned = fly_paycore_keys::scan::rewind(&keychain, output.commit, output.proof).checked()?.checked()?;
    assert_eq!(grin_wallet_libwallet::output_parent_key_id(&owned.key_id).to_bip_32_string(), "m/0/0");
    world.empty(MATURITY)?;
    world.feed(&mut restored)?;
    assert_eq!(held(&restored), [(output.commit.0, amount)]);
    assert_eq!(restored.balance().spendable, amount);
    Ok(())
}

/// A piece says what is unspent after one block. It is taken only by a
/// wallet that stands at that very block, as the piece that is next, and
/// only if it reaches the blocks the wallet has. A refused piece changes
/// nothing.
#[test]
fn a_piece_is_taken_only_where_it_is_true() -> TestResult {
    let (mut world, own) = history()?;
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    refused(w.old_apply(&world.piece(0, 8)?), "no search for old outputs is under way")?;
    w.old_search_start().checked()?;
    refused(w.old_apply(&world.piece(0, 8)?), "the piece is for another block")?;
    w.chain_reanchor(8, world.hash(8)?).checked()?;
    // the wallet is behind the block the piece is for: a spend in between
    // it has not seen yet would be lost
    refused(w.old_apply(&world.piece(0, 8)?), "the piece is for another block")?;
    world.feed(&mut w)?;

    let good = world.piece(0, 8)?;
    let change = |f: &dyn Fn(&mut OldPiece)| {
        let mut p = good.clone();
        f(&mut p);
        p
    };
    refused(w.old_apply(&world.piece(1, 8)?), "not the piece that is next")?;
    refused(w.old_apply(&change(&|p| p.at.0 = 9)), "the piece is for another block")?;
    refused(w.old_apply(&change(&|p| p.at.0 = 11)), "the piece is for another block")?;
    refused(w.old_apply(&change(&|p| p.at.1[5] ^= 1)), "the piece is for another block")?;
    refused(w.old_apply(&change(&|p| p.before = 11)), "the piece does not reach the wallet's blocks")?;
    // complete only up to a block below the wallet's first: what was
    // created in between neither the piece nor the blocks would show
    refused(w.old_apply(&change(&|p| p.before = 7)), "the piece does not reach the wallet's blocks")?;
    refused(w.old_apply(&change(&|p| p.last = true)), "the piece does not fit the number of pieces")?;
    refused(w.old_apply(&change(&|p| p.pieces = 1)), "the piece does not fit the number of pieces")?;
    refused(w.old_apply(&change(&|p| p.pieces = 0)), "the piece does not fit the number of pieces")?;
    assert_eq!(search_of(&w), progress(Some(0), 0, 0, 0));
    assert_eq!(held(&w), Vec::new());

    w.old_apply(&good).checked()?;
    refused(w.old_apply(&good), "not the piece that is next")?;
    refused(w.old_apply(&world.piece(2, 8)?), "not the piece that is next")?;
    // a block arrives: a piece read before it is no longer for the wallet's block
    let stale = world.piece(1, 8)?;
    world.block(&[], &[(*own.get(2).checked()?)])?;
    world.feed(&mut w)?;
    refused(w.old_apply(&stale), "the piece is for another block")?;
    // the last piece must be the last
    refused(w.old_apply(&OldPiece { last: true, ..world.piece(1, 8)? }), "the piece does not fit the number of pieces")?;
    refused(w.old_apply(&OldPiece { last: false, ..world.piece(2, 8)? }), "not the piece that is next")?;
    w.old_apply(&world.piece(1, 8)?).checked()?;
    refused(w.old_apply(&OldPiece { last: false, ..world.piece(2, 8)? }), "the piece does not fit the number of pieces")?;
    refused(w.old_apply(&OldPiece { pieces: 4, ..world.piece(2, 8)? }), "the piece does not fit the number of pieces")?;
    w.old_apply(&world.piece(2, 8)?).checked()?;
    refused(w.old_apply(&world.piece(2, 8)?), "not the piece that is next")?;
    assert_eq!(held(&w), world.holds(1)?);

    // nothing of the refused pieces is in the journal
    let before = (held(&w), w.old_search());
    drop(w);
    let w = open(&sim, 1)?;
    assert_eq!((held(&w), w.old_search()), before);
    Ok(())
}

/// The archive point moves while the wallet reads: later pieces are
/// complete up to a higher block and there are more of them. Nothing is
/// lost and nothing is counted twice - what is young the wallet has from
/// its blocks.
#[test]
fn the_pieces_may_grow_while_they_are_read() -> TestResult {
    let (mut world, _) = history()?;
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    w.old_search_start().checked()?;
    w.chain_reanchor(8, world.hash(8)?).checked()?;
    world.feed(&mut w)?;
    w.old_apply(&world.piece(0, 8)?).checked()?;
    // five more outputs, two of them the wallet's, which it sees in the block
    world.block(&[(1, GRIN, false), (2, GRIN, false), (2, GRIN, false), (1, 2 * GRIN, false), (2, GRIN, false)], &[])?;
    world.feed(&mut w)?;
    assert_eq!((world.pieces(8), world.pieces(11)), (3, 4));
    w.old_apply(&world.piece(1, 11)?).checked()?;
    w.old_apply(&world.piece(2, 11)?).checked()?;
    assert_eq!(search_of(&w), progress(Some(3), 4, 3, 0));
    w.old_apply(&world.piece(3, 11)?).checked()?;
    assert_eq!(search_of(&w), progress(None, 4, 3, 0), "the young outputs were known already");
    assert_eq!(held(&w), world.holds(1)?);
    assert_eq!(w.balance().spendable, 23 * GRIN);

    // And the other way round: the chain layer starts anew in the middle
    // and its later pieces are complete only up to a lower block. An
    // output younger than that is missing from them; it is the wallet's
    // from its block and is not given up for being missing.
    w.old_search_start().checked()?;
    w.old_apply(&world.piece(0, 11)?).checked()?;
    w.old_apply(&world.piece(1, 11)?).checked()?;
    let low = world.piece(2, 8)?;
    assert!(low.last && low.outputs.len() == 1, "of this stretch only somebody's output of block 5; those of block 11 are too young");
    w.old_apply(&low).checked()?;
    assert_eq!(search_of(&w), progress(None, 3, 0, 0));
    assert_eq!(held(&w), world.holds(1)?);
    assert_eq!(w.balance().spendable, 23 * GRIN);
    Ok(())
}

/// A wallet that was away for longer than the chain layer keeps blocks is
/// put at a new block. What it held may have been spent in between, and
/// what it was paid there it has not seen. The search starts by itself
/// and settles both; an operation that counted on a spent output is
/// contested.
#[test]
fn a_wallet_that_missed_blocks_learns_what_is_gone_and_what_came() -> TestResult {
    net();
    let mut world = World::new();
    let own = world.block(&[(1, 5 * GRIN, false), (1, 3 * GRIN, false), (2, GRIN, false), (1, 2 * GRIN, false)], &[])?;
    world.empty(4)?;
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    w.chain_reanchor(0, [0; 32]).checked()?;
    assert_eq!(w.old_search(), None, "the first position of a wallet is not a gap");
    world.feed(&mut w)?;
    assert_eq!(w.balance().spendable, 10 * GRIN);
    // an operation that reserves all three
    let p = w.send_prepare(9 * GRIN, 0).checked()?;
    assert_eq!(w.send_status(&p.op), Some(SendStatus::Prepared));

    // the blocks the wallet does not get: its 3 is spent, a 7 comes in
    let came = world.block(&[(2, GRIN, false), (1, 7 * GRIN, false)], &[(*own.get(1).checked()?)])?;
    assert_eq!(world.holds(1)?.len(), 3);
    world.empty(8)?;
    w.chain_reanchor_extending(12, world.hash(12)?).checked()?;
    assert_eq!(search_of(&w), progress(Some(0), 0, 0, 0), "the search starts with the gap");
    world.feed(&mut w)?;
    // until the search is over the wallet shows what it knew
    assert_eq!(w.balance().reserved, 10 * GRIN);
    assert_eq!(w.send_status(&p.op), Some(SendStatus::Prepared));

    assert_eq!(world.pieces(12), 2);
    w.old_apply(&world.piece(0, 12)?).checked()?;
    assert_eq!(search_of(&w), progress(Some(1), 2, 0, 0));
    assert_eq!(w.balance().reserved, 10 * GRIN, "nothing is given up before every piece is read");
    w.old_apply(&world.piece(1, 12)?).checked()?;
    assert_eq!(search_of(&w), progress(None, 2, 1, 1));
    assert_eq!(held(&w), world.holds(1)?);
    let checked_commit = came.get(1).checked()?.0;
    assert!(held(&w).iter().any(|(c, v)| *c == checked_commit && *v == 7 * GRIN));
    let checked_commit = own.get(1).checked()?.0;
    assert!(!held(&w).iter().any(|(c, _)| *c == checked_commit));
    assert_eq!(w.send_status(&p.op), Some(SendStatus::Contested));

    let before = (held(&w), w.balance(), w.old_search(), w.send_status(&p.op));
    drop(w);
    let mut w = open(&sim, 1)?;
    assert_eq!((held(&w), w.balance(), w.old_search(), w.send_status(&p.op)), before);

    // a second search on the user's word finds nothing new and gives up nothing
    w.old_search_start().checked()?;
    assert_eq!(search_of(&w), progress(Some(0), 0, 0, 0));
    world.search(&mut w, 12)?;
    assert_eq!(search_of(&w), progress(None, 2, 0, 0));
    assert_eq!(held(&w), before.0);
    // an output created after the pieces were complete is not given up
    // for not being in them
    world.block(&[(1, GRIN, false)], &[])?;
    world.feed(&mut w)?;
    w.old_search_start().checked()?;
    world.search(&mut w, 12)?;
    assert_eq!(search_of(&w), progress(None, 2, 0, 0));
    assert_eq!(held(&w), world.holds(1)?);
    Ok(())
}

/// What a piece said was true on the branch the wallet stood on. When
/// blocks are taken back, the pieces read above them are read again: an
/// output spent on the abandoned branch, and so missing from its piece, is
/// alive on the other one.
#[test]
fn pieces_read_on_an_abandoned_branch_are_read_again() -> TestResult {
    let (mut world, own) = history()?;
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    w.old_search_start().checked()?;
    w.chain_reanchor(8, world.hash(8)?).checked()?;
    world.feed(&mut w)?;
    w.old_apply(&world.piece(0, 8)?).checked()?;
    let fork = world.clone();
    // on this branch the seed's 6 is spent in block 11
    world.block(&[], &[(*own.get(2).checked()?)])?;
    world.feed(&mut w)?;
    w.old_apply(&world.piece(1, 8)?).checked()?;
    assert_eq!(search_of(&w), progress(Some(2), 3, 2, 0));
    assert_eq!(w.balance().spendable, 14 * GRIN);

    // the other branch: block 11 spends nothing
    let mut world = fork;
    world.branch = 1;
    w.chain_rollback(10).checked()?;
    assert_eq!(w.old_search().checked()?.next, Some(1), "the piece read at block 11 is read again");
    world.empty(1)?;
    world.feed(&mut w)?;
    world.search(&mut w, 8)?;
    assert_eq!(held(&w), world.holds(1)?);
    assert_eq!(w.balance().spendable, 20 * GRIN);
    assert_eq!(search_of(&w), progress(None, 3, 3, 0));

    // the same after the search was over: read again, and nothing the
    // wallet holds is given up for not being in the pieces read again
    let fork = world.clone();
    let mut w2 = create(&Sim::new(), 1)?;
    w2.old_search_start().checked()?;
    w2.chain_reanchor(8, world.hash(8)?).checked()?;
    world.feed(&mut w2)?;
    w2.old_apply(&world.piece(0, 8)?).checked()?;
    world.block(&[], &[(*own.get(3).checked()?)])?;
    world.feed(&mut w2)?;
    world.search(&mut w2, 8)?;
    assert_eq!(search_of(&w2), progress(None, 3, 2, 0));
    assert_eq!(w2.balance().spendable, 11 * GRIN);
    let mut world = fork;
    world.branch = 2;
    w2.chain_rollback(11).checked()?;
    assert_eq!(w2.old_search().checked()?.next, Some(1));
    world.empty(1)?;
    world.feed(&mut w2)?;
    world.search(&mut w2, 8)?;
    assert_eq!(held(&w2), world.holds(1)?);
    assert_eq!(w2.balance().spendable, 20 * GRIN);
    assert_eq!(search_of(&w2), progress(None, 3, 3, 0));

    // a step back that does not reach the block a piece was read at changes nothing
    world.empty(2)?;
    world.feed(&mut w2)?;
    w2.chain_rollback(13).checked()?;
    assert_eq!(search_of(&w2), progress(None, 3, 3, 0));
    Ok(())
}

/// An output the search added is known to have existed by the block the
/// piece was complete up to. Taken back below that block, the wallet no
/// longer knows that it exists: the output goes and the search starts
/// over. And a coinbase output found by the search matures from that
/// block, never earlier.
#[test]
fn a_found_output_is_as_old_as_its_piece_says_and_no_older() -> TestResult {
    net();
    let mut world = World::new();
    world.block(&[(1, 5 * GRIN, false), (1, 60 * GRIN, true)], &[])?;
    world.empty(1)?;
    let mut w = create(&Sim::new(), 1)?;
    w.old_search_start().checked()?;
    w.chain_reanchor(1, world.hash(1)?).checked()?;
    world.feed(&mut w)?;
    // complete up to block 2, where the wallet stands
    world.search(&mut w, 2)?;
    assert_eq!(search_of(&w), progress(None, 1, 2, 0));
    assert_eq!((w.balance().spendable, w.balance().immature), (5 * GRIN, 60 * GRIN));
    world.empty(2)?;
    world.feed(&mut w)?;
    assert_eq!(w.balance().immature, 60 * GRIN, "block 4: two blocks after the piece");
    world.empty(1)?;
    world.feed(&mut w)?;
    assert_eq!((w.balance().spendable, w.balance().immature), (65 * GRIN, 0));

    // back to block 1: below the block the piece was complete up to
    for to in [4, 3, 2] {
        w.chain_rollback(to).checked()?;
        assert_eq!(search_of(&w), progress(None, 1, 2, 0), "block {to} is not below the piece");
    }
    w.chain_rollback(1).checked()?;
    assert_eq!(search_of(&w), progress(Some(0), 0, 0, 0));
    assert_eq!(held(&w), Vec::new());
    Ok(())
}

#[test]
fn a_reorg_can_make_a_reserved_coinbase_immature_before_the_first_signature() -> TestResult {
    net();
    let mut world = World::new();
    world.block(&[(1, 60 * GRIN, true)], &[])?;
    world.empty(MATURITY)?;
    let mut payer = create(&Sim::new(), 1)?;
    let mut payee = create(&Sim::new(), 2)?;
    world.feed(&mut payer)?;
    world.feed(&mut payee)?;
    let prepared = payer.send_prepare(GRIN, 0).checked()?;
    let reply = payee.receive_draft(&prepared.s1, None).checked()?;
    payer.send_hold_reply(&prepared.op, &reply).checked()?;

    payer.chain_rollback(MATURITY).checked()?;
    let before = (payer.journal_tail(), payer.balance());
    assert_eq!(
        payer.send_finalize_held_if_current(&prepared.op, payer.tip(), || true),
        Err(CoreError::Refused("the reserved inputs are not available on the selected chain")),
    );
    assert_eq!((payer.journal_tail(), payer.balance()), before);
    assert_eq!(payer.armed_at(&prepared.op), None);
    assert_eq!(payer.signatures_made(), 0);

    world.feed(&mut payer)?;
    payer.send_finalize_held_if_current(&prepared.op, payer.tip(), || true).checked()?;
    assert_eq!(payer.signatures_made(), 1);
    Ok(())
}

#[test]
fn invoice_inputs_are_chosen_again_after_a_spend_or_a_reorg() -> TestResult {
    net();
    for spent in [false, true] {
        let mut world = World::new();
        let funding = world.block(&[(1, 60 * GRIN, true)], &[])?;
        world.empty(MATURITY)?;
        let mut payer = create(&Sim::new(), 1)?;
        let mut issuer = create(&Sim::new(), 2)?;
        world.feed(&mut payer)?;
        world.feed(&mut issuer)?;
        let (_, invoice) = issuer.invoice_issue(GRIN, None).checked()?;
        let limits = payer.invoice_review(&invoice).checked()?;
        if spent {
            world.block(&[], &funding)?;
            world.feed(&mut payer)?;
        } else {
            payer.chain_rollback(MATURITY).checked()?;
        }

        let before = (payer.journal_tail(), payer.balance());
        let mut checks = 0_u8;
        let result = payer.invoice_pay_agreed_if_current(&invoice, limits.amount, limits.fee, payer.tip(), || {
            checks = checks.saturating_add(1);
            true
        });
        assert!(matches!(result, Err(CoreError::InsufficientFunds)));
        assert_eq!(checks, 0);
        assert_eq!(payer.signatures_made(), 0);
        assert_eq!((payer.journal_tail(), payer.balance()), before);
    }
    Ok(())
}

/// A history for a wallet that follows the chain from its first block:
/// seed 1 is paid in blocks 1..=5 among outputs of others - enough of
/// them for several stretches. Returns the outputs of seed 1.
fn followed() -> TestResult<(World, Vec<Commitment>)> {
    net();
    let mut w = World::new();
    let mut own = Vec::new();
    own.extend(w.block(&[(1, 5 * GRIN, false), (2, GRIN, false), (2, GRIN, false), (1, 3 * GRIN, false)], &[])?.into_iter().step_by(3));
    w.block(&[(2, GRIN, false), (2, GRIN, false), (2, GRIN, false)], &[])?;
    own.extend(w.block(&[(2, GRIN, false), (1, 2 * GRIN, false), (2, GRIN, false)], &[])?.drain(1..2));
    w.block(&[(2, GRIN, false), (2, GRIN, false)], &[])?;
    own.extend(w.block(&[(1, 4 * GRIN, false)], &[])?);
    Ok((w, own))
}

/// A wallet that knew every output of its own and then missed blocks does
/// not search what it had already seen: below the block it stood at
/// there is nothing to find, only to learn which of its outputs are still
/// unspent. It says which block that was; an honest chain layer gives
/// the stretches that were full by then without range proofs, and the
/// wallet looks its own outputs up in them. What came later is searched
/// as ever. The wallet ends up holding what a search for everything
/// gives it.
#[test]
fn a_wallet_that_was_away_searches_only_what_is_new() -> TestResult {
    let (mut world, own) = followed()?;
    assert_eq!(world.outs.len(), 13, "three stretches full, a fourth begun");
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    w.chain_reanchor(0, [0; 32]).checked()?;
    world.feed(&mut w)?;
    assert_eq!(w.balance().spendable, 14 * GRIN);
    assert_eq!(w.old_search(), None);
    let stood = (5, world.hash(5)?);
    // the same wallet, to be searched for everything
    let sim2 = Sim::new();
    let mut twin = create(&sim2, 1)?;
    twin.chain_reanchor(0, [0; 32]).checked()?;
    world.feed(&mut twin)?;

    // The blocks neither wallet gets: the 3 is spent, a 7 and a 6 come
    // in - one in the stretch that was begun, one in a new stretch.
    let came = world.block(&[(1, 7 * GRIN, false), (2, GRIN, false), (2, GRIN, false), (2, GRIN, false), (1, 6 * GRIN, false)], &[(*own.get(1).checked()?)])?;
    world.empty(6)?;
    assert_eq!(world.pieces(12), 5);
    w.chain_reanchor_extending(12, world.hash(12)?).checked()?;
    assert_eq!(w.old_search().checked()?.since, Some(stood), "the search is told where the wallet stood");
    assert_eq!(search_of(&w), progress(Some(0), 0, 0, 0));
    // Until the search is over the wallet does not know what it holds -
    // its 3 is spent, and it counts it: nothing is prepared for sending.
    let counted = w.balance();
    assert!(matches!(w.send_prepare(GRIN, 0), Err(CoreError::Refused("the search for old outputs is not over"))));
    assert_eq!(w.balance(), counted, "and nothing is reserved");
    // the journal keeps it
    drop(w);
    let mut w = open(&sim, 1)?;
    assert_eq!(w.old_search().checked()?.since, Some(stood));

    // three stretches were full by block 5: those come bare
    let (bare, whole) = world.search_since(&mut w, 12)?;
    assert_eq!((bare, whole), (3, 2));
    assert_eq!(search_of(&w), progress(None, 5, 2, 1), "two found, one gone");
    assert_eq!(held(&w), world.holds(1)?);
    // the search is over: the wallet sends from what it has
    let p = w.send_prepare(GRIN, 0).checked()?;
    w.send_cancel(&p.op).checked()?;
    let checked_commit = came.get(0).checked()?.0;
    assert!(held(&w).iter().any(|(c, v)| *c == checked_commit && *v == 7 * GRIN));
    let checked_commit = came.get(4).checked()?.0;
    assert!(held(&w).iter().any(|(c, v)| *c == checked_commit && *v == 6 * GRIN));
    let checked_commit = own.get(1).checked()?.0;
    assert!(!held(&w).iter().any(|(c, _)| *c == checked_commit));
    assert_eq!(w.balance().spendable, 24 * GRIN);

    // the search for everything ends at the same
    twin.chain_reanchor_extending(12, world.hash(12)?).checked()?;
    twin.old_search_start().checked()?;
    assert_eq!(twin.old_search().checked()?.since, None, "on the user's word everything is searched");
    assert_eq!(world.search_since(&mut twin, 12)?, (0, 5));
    assert_eq!(held(&twin), held(&w));
    assert_eq!(twin.balance(), w.balance());

    // and the journal brings the same state back
    let before = (held(&w), w.balance(), w.old_search());
    drop(w);
    let w = open(&sim, 1)?;
    assert_eq!((held(&w), w.balance(), w.old_search()), before);
    Ok(())
}

/// A piece without range proofs is taken only by a search that began with
/// a block the wallet knew its outputs up to. A search for everything
/// refuses it: nothing can be found in it, and "nothing found" would
/// stand for "nothing of mine". Refused, it changes nothing.
#[test]
fn a_piece_without_range_proofs_is_not_taken_by_a_search_for_everything() -> TestResult {
    let (world, own) = history()?;
    // restored from the seed: everything is searched
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    w.old_search_start().checked()?;
    w.chain_reanchor(8, world.hash(8)?).checked()?;
    world.feed(&mut w)?;
    assert_eq!(w.old_search().checked()?.since, None);
    let state = (held(&w), w.old_search());
    refused(w.old_apply(&world.bare(0, 8)?), "a piece without range proofs in a search for everything")?;
    assert_eq!((held(&w), w.old_search()), state);
    // no search at all
    let sim3 = Sim::new();
    let mut fresh = create(&sim3, 1)?;
    fresh.chain_reanchor(8, world.hash(8)?).checked()?;
    world.feed(&mut fresh)?;
    refused(fresh.old_apply(&world.bare(0, 8)?), "a piece without range proofs in a search for everything")?;
    // read whole, the same piece gives the wallet its outputs
    w.old_apply(&world.piece(0, 8)?).checked()?;
    let checked_commit = own.get(0).checked()?.0;
    assert!(held(&w).iter().any(|(c, _)| *c == checked_commit));

    // In a search that takes bare pieces, a piece is one or the other.
    let (mut world, _) = followed()?;
    let sim2 = Sim::new();
    let mut w = create(&sim2, 1)?;
    w.chain_reanchor(0, [0; 32]).checked()?;
    world.feed(&mut w)?;
    world.empty(7)?;
    w.chain_reanchor_extending(12, world.hash(12)?).checked()?;
    assert_eq!(since_of(&w), Some(5));
    let mut both = world.bare(0, 12)?;
    both.outputs = world.piece(0, 12)?.outputs;
    let state = (held(&w), w.old_search());
    refused(w.old_apply(&both), "a piece without range proofs that has some")?;
    assert_eq!((held(&w), w.old_search()), state);
    // the rules of a piece hold for a bare one as well
    refused(w.old_apply(&world.bare(1, 12)?), "not the piece that is next")?;
    let mut other = world.bare(0, 12)?;
    other.at.1[5] ^= 1;
    refused(w.old_apply(&other), "the piece is for another block")?;
    assert_eq!((held(&w), w.old_search()), state);
    // a bare piece shows only what the wallet knows: an output of its
    // seed that it has no record of is not found in one
    w.old_apply(&world.bare(0, 12)?).checked()?;
    assert_eq!(search_of(&w), progress(Some(1), 4, 0, 0));
    Ok(())
}

/// A restored wallet told when its words were made reads what is older without
/// range proofs. A wrong date leaves money out, the wallet keeps saying from
/// where it searched, and a search for everything finds the rest.
#[test]
fn a_date_shortens_the_search_and_a_search_for_everything_mends_a_wrong_one() -> TestResult {
    let (world, own) = history()?;
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    assert_eq!(w.searched_from(), None);
    w.old_search_start_from(202_502, 2, world.hash(2)?).checked()?;
    // the date is given once, before anything is known
    assert!(w.old_search_start_from(202_502, 3, world.hash(3)?).is_err());
    w.chain_reanchor(8, world.hash(8)?).checked()?;
    world.feed(&mut w)?;
    assert!(w.old_search_start_from(202_502, 3, world.hash(3)?).is_err());
    assert_eq!(since_of(&w), Some(2));
    // the first stretch was full by block 2: nobody is asked for its proofs
    assert_eq!(world.search_since(&mut w, 8)?, (1, 2));
    let missed = own.first().checked()?.0;
    assert!(!held(&w).iter().any(|(c, _)| *c == missed));
    assert_eq!(w.balance().spendable, 15 * GRIN);
    // over, and still not a search for everything: also after a reopening and a fold
    assert_eq!(w.searched_from(), Some((202_502, 2)));
    drop(w);
    let mut w = open(&sim, 1)?;
    w.checkpoint().checked()?;
    drop(w);
    let mut w = open(&sim, 1)?;
    assert_eq!(w.searched_from(), Some((202_502, 2)));
    // keys used before the date were not seen: the next ones start far from them
    assert!(w.standard_keys_settle().checked()?);
    assert!(w.branches().legacy_next().is_some_and(|next| next > 8_000));

    w.old_search_start().checked()?;
    assert_eq!((w.searched_from(), since_of(&w)), (None, None));
    world.search(&mut w, 8)?;
    assert_eq!(held(&w), world.holds(1)?);
    assert_eq!(w.balance().spendable, 20 * GRIN);
    assert_eq!(w.searched_from(), None);
    Ok(())
}

/// "Nothing found since" is said of a wallet that met no money at all: not of
/// one whose latest search had nothing to add, nor of one paid since.
#[test]
fn only_a_wallet_that_never_had_money_doubts_its_date() -> TestResult {
    let (mut world, _) = history()?;
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    w.old_search_start_from(202_502, 2, world.hash(2)?).checked()?;
    assert!(w.never_had_money());
    w.chain_reanchor(8, world.hash(8)?).checked()?;
    world.feed(&mut w)?;
    world.search_since(&mut w, 8)?;
    assert!(!w.never_had_money());
    // away for long, then a search that adds nothing
    world.empty(7)?;
    w.chain_reanchor_extending(15, world.hash(15)?).checked()?;
    world.feed(&mut w)?;
    world.search_since(&mut w, 15)?;
    assert_eq!(w.old_search().checked()?.found, 0);
    assert_eq!((w.never_had_money(), w.searched_from()), (false, Some((202_502, 2))));
    // nor after its coins were spent elsewhere and the chain was begun anew
    let mine: Vec<Commitment> = world.outs.iter().filter(|o| o.died.is_none() && held(&w).iter().any(|(c, _)| *c == o.commit.0)).map(|o| o.commit).collect();
    world.block(&[], &mine)?;
    world.feed(&mut w)?;
    w.chain_reanchor(16, world.hash(16)?).checked()?;
    world.feed(&mut w)?;
    world.search_since(&mut w, 16)?;
    assert!(held(&w).is_empty() && !w.never_had_money());
    // the words of somebody never paid, until they are
    let sim = Sim::new();
    let mut w = create(&sim, 3)?;
    w.old_search_start_from(202_502, 2, world.hash(2)?).checked()?;
    w.chain_reanchor(16, world.hash(16)?).checked()?;
    world.feed(&mut w)?;
    world.search_since(&mut w, 16)?;
    assert!(w.never_had_money());
    world.block(&[(3, GRIN, false)], &[])?;
    world.feed(&mut w)?;
    assert!(!w.never_had_money());
    Ok(())
}

/// A new starting point of the program begins the search anew, and the date
/// holds for it as well: the whole chain is not fetched again.
#[test]
fn a_new_starting_point_keeps_the_date() -> TestResult {
    let (world, _) = history()?;
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    w.old_search_start_from(202_502, 2, world.hash(2)?).checked()?;
    w.chain_reanchor(8, world.hash(8)?).checked()?;
    world.feed(&mut w)?;
    world.search_since(&mut w, 8)?;
    w.chain_reanchor(9, world.hash(9)?).checked()?;
    world.feed(&mut w)?;
    assert_eq!((since_of(&w), w.searched_from()), (Some(2), Some((202_502, 2))));
    assert_eq!(world.search_since(&mut w, 9)?, (1, 2));
    assert_eq!(w.balance().spendable, 15 * GRIN);
    Ok(())
}

/// What the wallet knew before a gap it still knows after the next one.
/// A search that was not finished when another gap opened leaves the
/// wallet knowing no more than that search began with; a finished one
/// makes the block the wallet stands at the one it knows up to; a search
/// for everything that was cut short stays a search for everything; and
/// when blocks are taken back and the search starts over, it starts with
/// what it had.
#[test]
fn what_the_wallet_knew_is_carried_through_gaps() -> TestResult {
    let (mut world, _) = followed()?;
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    w.chain_reanchor(0, [0; 32]).checked()?;
    world.feed(&mut w)?;
    world.block(&[(1, 7 * GRIN, false)], &[])?;
    world.empty(6)?;
    // the first gap: the wallet stood at 5
    w.chain_reanchor_extending(12, world.hash(12)?).checked()?;
    assert_eq!(since_of(&w), Some(5));
    w.old_apply(&world.piece_since(0, 12, (5, world.hash(5)?))?).checked()?;
    assert_eq!(search_of(&w), progress(Some(1), 4, 0, 0));
    // a second gap before that search is over: still 5, not 12 - the 7
    // of block 6 has not been found yet
    world.empty(8)?;
    w.chain_reanchor_extending(20, world.hash(20)?).checked()?;
    assert_eq!(since_of(&w), Some(5));
    assert_eq!(search_of(&w), progress(Some(0), 0, 0, 0), "from the first piece");
    world.feed(&mut w)?;
    assert_eq!(world.search_since(&mut w, 20)?, (3, 1));
    assert_eq!(held(&w), world.holds(1)?);
    assert_eq!(w.balance().spendable, 21 * GRIN);
    // the search is over; the wallet follows to 23 and misses blocks again:
    // now it knows everything up to 23
    world.empty(3)?;
    world.feed(&mut w)?;
    world.block(&[(2, GRIN, false), (2, GRIN, false), (1, 9 * GRIN, false)], &[])?;
    world.empty(5)?;
    w.chain_reanchor_extending(27, world.hash(27)?).checked()?;
    assert_eq!(w.old_search().checked()?.since, Some((23, world.hash(23)?)));
    // blocks are taken back below what a piece was complete up to: the
    // search starts over and still knows where the wallet stood
    world.feed(&mut w)?;
    w.old_apply(&world.piece_since(0, 29, (23, world.hash(23)?))?).checked()?;
    assert_eq!(search_of(&w), progress(Some(1), 5, 0, 0));
    w.chain_rollback(28).checked()?;
    assert_eq!(search_of(&w), progress(Some(0), 0, 0, 0));
    assert_eq!(since_of(&w), Some(23));
    world.height = 28;
    world.blocks.truncate(28);
    world.branch = 1;
    world.empty(2)?;
    world.feed(&mut w)?;
    assert_eq!(world.search_since(&mut w, 28)?, (3, 2));
    assert_eq!(held(&w), world.holds(1)?);
    assert_eq!(w.balance().spendable, 30 * GRIN);

    // The search is over. A block is taken back, above what the pieces
    // were complete up to: the pieces are read again for what they find.
    // Until they are, the wallet may lack an output that was spent in
    // the block taken back; a gap now leaves it knowing what it knew
    // when that search began.
    w.chain_rollback(29).checked()?;
    assert_eq!(search_of(&w), progress(Some(0), 5, 1, 0));
    world.empty(9)?;
    w.chain_reanchor_extending(37, world.hash(37)?).checked()?;
    assert_eq!(since_of(&w), Some(23), "not 29");
    world.feed(&mut w)?;
    assert_eq!(world.search_since(&mut w, 37)?, (3, 2));
    assert_eq!(held(&w), world.holds(1)?);

    // A wallet restored from its seed, cut off in the middle of its
    // search for everything: the next search is for everything too.
    let (mut world, _) = history()?;
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    w.old_search_start().checked()?;
    w.chain_reanchor(8, world.hash(8)?).checked()?;
    world.feed(&mut w)?;
    w.old_apply(&world.piece(0, 8)?).checked()?;
    world.empty(10)?;
    w.chain_reanchor_extending(20, world.hash(20)?).checked()?;
    assert_eq!(w.old_search().checked()?.since, None);
    assert_eq!(search_of(&w), progress(Some(0), 0, 0, 0));
    assert_eq!(world.search_since(&mut w, 20)?, (0, 3));
    assert_eq!(held(&w), world.holds(1)?);
    // finished; from here on the wallet knows all it has
    world.empty(10)?;
    w.chain_reanchor_extending(30, world.hash(30)?).checked()?;
    assert_eq!(w.old_search().checked()?.since, Some((20, world.hash(20)?)));
    Ok(())
}

/// The block a wallet says it knew its outputs up to may not be of the
/// chain any more: the wallet stood on a branch that was abandoned while
/// it was away. An honest chain layer then gives every piece whole, and
/// the search for everything sets right what the wallet had seen on that
/// branch.
#[test]
fn a_wallet_that_stood_on_an_abandoned_branch_is_searched_whole() -> TestResult {
    let (mut world, own) = followed()?;
    let sim = Sim::new();
    let mut w = create(&sim, 1)?;
    w.chain_reanchor(0, [0; 32]).checked()?;
    world.feed(&mut w)?;
    // The branch the wallet saw is abandoned from block 5 on: on the
    // other one its 4 of block 5 never existed, and a 2 comes instead.
    let seen = world.hash(5)?;
    world.height = 4;
    world.blocks.truncate(4);
    world.outs.truncate(12);
    world.branch = 1;
    world.block(&[(1, 2 * GRIN, false)], &[])?;
    assert_ne!(world.hash(5)?, seen);
    world.empty(7)?;
    w.chain_reanchor(12, world.hash(12)?).checked()?;
    assert_eq!(w.old_search().checked()?.since, None);
    assert_eq!(world.search_since(&mut w, 12)?, (0, 4), "no piece comes bare");
    assert_eq!(held(&w), world.holds(1)?);
    let checked_commit = own.get(3).checked()?.0;
    assert!(!held(&w).iter().any(|(c, _)| *c == checked_commit), "what the abandoned branch paid is gone");
    assert_eq!(w.balance().spendable, 12 * GRIN);
    Ok(())
}

/// A payment the wallet sent and then did not see confirmed, because it
/// was away when the block came. Its inputs are gone when the wallet is
/// back - and its change output is on the chain. Only this operation's
/// transaction could have put it there, so the operation is confirmed, by
/// a height not later than the pieces were complete up to, and not
/// contested. The same from a search for everything. Where there is no
/// such evidence - the change was spent before the wallet looked - the
/// operation is contested, as before: the wallet cannot tell who spent
/// its inputs.
#[test]
fn a_payment_confirmed_while_the_wallet_was_away_is_confirmed() -> TestResult {
    let (mut world, sim, mut w, op, tx) = sent()?;
    assert!(w.balance().reserved >= 6 * GRIN);

    // the block with the payment, and more, while the wallet is away
    let made = world.mine_tx(&tx)?;
    assert_eq!(made.len(), 2, "the payment and the change");
    world.empty(6)?;
    w.chain_reanchor_extending(12, world.hash(12)?).checked()?;
    assert_eq!(since_of(&w), Some(5));
    world.feed(&mut w)?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Finalized), "nothing is concluded before the search");
    assert!(!w.send_kernel_height_bound(&op));
    world.search_since(&mut w, 12)?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Confirmed));
    assert!(w.send_kernel_height_bound(&op), "the archive finds the change, not the original block");
    assert_eq!(held(&w), world.holds(1)?);
    assert_eq!(w.balance().reserved, 0);
    assert_eq!(w.balance().spendable + w.balance().immature, 14 * GRIN - 6 * GRIN - fin_fee(&w, &op)?);
    // the journal brings it back
    let state = (held(&w), w.balance(), w.send_status(&op), w.old_search());
    drop(w);
    let mut w = open(&sim, 1)?;
    assert_eq!((held(&w), w.balance(), w.send_status(&op), w.old_search()), state);
    // a search for everything says the same
    w.old_search_start().checked()?;
    world.search_since(&mut w, 12)?;
    assert_eq!((held(&w), w.balance(), w.send_status(&op)), (state.0.clone(), state.1, state.2));

    // The same payment, but the change was spent by the time the wallet
    // looked - a copy of the wallet elsewhere did it. Nothing on the
    // chain says whose transaction took the inputs: contested.
    let (mut world, _sim, mut w, op, tx) = sent()?;
    let made = world.mine_tx(&tx)?;
    let owned = world.holds(1)?;
    let change = *made.iter().find(|c| owned.iter().any(|(held, _)| *held == c.0)).checked()?;
    world.block(&[], &[change])?;
    world.empty(5)?;
    w.chain_reanchor_extending(12, world.hash(12)?).checked()?;
    world.feed(&mut w)?;
    world.search_since(&mut w, 12)?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Contested));
    assert_eq!(held(&w), world.holds(1)?);
    Ok(())
}

/// What a search concluded about an operation holds as long as what it
/// read holds. A step back below the height the pieces were complete up
/// to takes the conclusion away with the found outputs, and the pieces
/// read again bring it back if the payment is still in the chain. And if
/// the wallet is later put on a chain where the operation's inputs are
/// unspent, the operation is not in that chain: it is in flight again.
#[test]
fn a_confirmation_by_search_holds_while_what_was_read_holds() -> TestResult {
    let (mut world, _sim, mut w, op, tx) = sent()?;
    let excess = w.send_kernel_excess(&op).checked()?;
    world.empty(3)?;
    // The payment is in block 10. The wallet is put at block 10: it has
    // not seen that block. A chain that parts at block 9 is kept aside.
    let mut other = world.clone();
    world.empty(1)?;
    world.mine_tx(&tx)?;
    world.empty(2)?;
    w.chain_reanchor_extending(10, world.hash(10)?).checked()?;
    world.feed(&mut w)?;
    world.search_since(&mut w, 12)?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Confirmed));
    assert_eq!(w.balance().reserved, 0);

    // A step back to block 11, below what the pieces were complete up to:
    // the search starts over, and until it has read the pieces again the
    // operation is in flight.
    w.chain_rollback(11).checked()?;
    assert_eq!(w.send_kernel_excess(&op), Some(excess));
    assert_eq!(w.send_kernel_height(&op), None);
    assert!(!w.send_kernel_height_bound(&op));
    assert_eq!(w.send_status(&op), Some(SendStatus::Finalized));
    world.height = 11;
    world.blocks.truncate(11);
    world.branch = 2;
    world.empty(2)?;
    world.feed(&mut w)?;
    world.search_since(&mut w, 13)?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Confirmed), "block 10 is still in the chain");
    assert_eq!(held(&w), world.holds(1)?);

    // The chain turns below block 10, deeper than the wallet can step
    // back: it is put on the other branch, where the payment is not in a
    // block and its inputs are unspent.
    other.branch = 1;
    other.empty(5)?;
    w.chain_reanchor(11, other.hash(11)?).checked()?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Finalized), "the previous inclusion is unproven on this branch");
    other.feed(&mut w)?;
    assert_eq!(other.search_since(&mut w, 13)?.0, 0, "the wallet stood on another branch: every piece whole");
    assert_eq!(w.send_status(&op), Some(SendStatus::Finalized), "its inputs are unspent: it may yet be mined");
    assert_eq!(held(&w), other.holds(1)?);
    assert!(w.balance().reserved >= 6 * GRIN);
    // and there it is mined, in a block the wallet sees
    other.mine_tx(&tx)?;
    other.feed(&mut w)?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Confirmed));
    assert_eq!(held(&w), other.holds(1)?);
    Ok(())
}

/// A payment the search of old outputs confirmed spent its inputs itself.
/// A search begun anew takes the block of its kernel away until the pieces
/// are read again; all that time its inputs are this wallet's own spending,
/// not money spent outside GrinSight.
#[test]
fn inputs_of_a_payment_confirmed_by_search_are_not_spent_elsewhere_while_the_search_runs_anew() -> TestResult {
    let (mut world, _sim, mut w, op, tx) = sent()?;
    world.empty(4)?;
    world.mine_tx(&tx)?;
    world.empty(2)?;
    w.chain_reanchor_extending(10, world.hash(10)?).checked()?;
    world.feed(&mut w)?;
    world.search_since(&mut w, 12)?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Confirmed));
    assert!(w.send_kernel_height(&op).is_some());
    assert!(w.outputs().iter().all(|o| !o.reserved), "the search saw the inputs gone");
    assert!(w.spent_elsewhere().is_empty(), "confirmed by the search: its own payment");

    // The search is begun anew: the height of the kernel is unknown again.
    w.old_search_start().checked()?;
    assert!(w.old_search_running());
    assert_eq!(w.send_kernel_height(&op), None);
    assert_eq!(w.send_status(&op), Some(SendStatus::Finalized));
    assert!(w.spent_elsewhere().is_empty(), "its own payment while the search runs anew");

    world.search(&mut w, 12)?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Confirmed));
    assert!(w.spent_elsewhere().is_empty());
    Ok(())
}

#[test]
fn a_repeated_leaf_across_a_gap_replaces_the_instance_and_keeps_the_reservation() -> TestResult {
    for in_archive in [true, false] {
        let (mut world, sim, mut wallet, op, tx) = sent()?;
        let input = Commitment(wallet.outputs().into_iter().find(|o| o.reserved).checked()?.commit.try_into().checked()?);
        let saved = wallet.send_result(&op).checked()?;
        assert_eq!(tx, saved.tx);
        world.block(&[], &[input])?;
        if in_archive { world.repeat_spent_leaf(input)?; }
        world.empty(2)?;
        let archive = world.height;
        wallet.chain_reanchor_extending(archive, world.hash(archive)?).checked()?;
        if in_archive { world.empty(1)?; } else { world.repeat_spent_leaf(input)?; }
        world.feed(&mut wallet)?;
        world.search_since(&mut wallet, archive)?;
        let row = wallet.outputs().into_iter().find(|o| o.commit == input.0).checked()?;
        assert!(row.reserved);
        assert_eq!(row.height, if in_archive { archive } else { archive + 1 });
        assert_eq!(row.old, in_archive);
        let pos = (world.outs.len() - 1) as u64;
        assert!(!wallet.archive_position_changed(&input.0, pos));
        assert_eq!(wallet.send_status(&op), Some(SendStatus::Finalized));
        wallet.chain_rollback(archive).checked()?;
        assert!(wallet.archive_position_changed(&input.0, pos));
        assert!(wallet.outputs().iter().any(|o| o.commit == input.0 && o.reserved));
        world.feed(&mut wallet)?;
        world.search_since(&mut wallet, archive)?;
        wallet.checkpoint().checked()?;
        drop(wallet);
        let wallet = open(&sim, 1)?;
        assert!(!wallet.archive_position_changed(&input.0, pos));
        assert_eq!(wallet.send_result(&op), Some(saved));
        assert!(wallet.outputs().iter().any(|o| o.commit == input.0 && o.reserved));
    }
    Ok(())
}

#[test]
fn simultaneous_change_and_live_input_keep_the_reserve_in_any_piece_order() -> TestResult {
    for layout in 0..3 {
        let (mut world, sim, mut wallet, op, tx) = sent()?;
        let held_input = wallet.outputs().into_iter().find(|o| o.reserved).checked()?;
        let input = Commitment(held_input.commit.try_into().checked()?);
        let saved = wallet.send_result(&op).checked()?;
        world.mine_tx(&tx)?;
        world.repeat_spent_leaf(input)?;
        let archive = world.height;
        wallet.chain_reanchor_extending(archive, world.hash(archive)?).checked()?;
        let mut leaves = Vec::new();
        for piece in 0..world.pieces(archive) {
            leaves.extend(world.piece(piece, archive)?.outputs);
        }
        let input_leaf = leaves.remove(leaves.iter().position(|o| o.0 == input).checked()?);
        let pieces = match layout {
            0 => vec![vec![input_leaf], leaves],
            1 => vec![leaves, vec![input_leaf]],
            _ => { leaves.push(input_leaf); vec![leaves] }
        };
        let n = pieces.len() as u64;
        for (i, outputs) in pieces.into_iter().enumerate() {
            let i = i as u64;
            wallet.old_apply(&OldPiece {
                piece: i, pieces: n, last: i + 1 == n, at: (archive, world.hash(archive)?), before: archive, outputs, bare: None,
            }).checked()?;
            assert_eq!(wallet.send_status(&op), Some(SendStatus::Finalized));
            assert!(wallet.balance().reserved >= held_input.value);
            if i + 1 < n {
                wallet.checkpoint().checked()?;
                drop(wallet);
                wallet = open(&sim, 1)?;
                assert_eq!(wallet.old_search().checked()?.next, Some(i + 1));
                assert_eq!(wallet.send_status(&op), Some(SendStatus::Finalized));
            }
        }
        drop(wallet);
        let mut wallet = open(&sim, 1)?;
        world.empty(fly_paycore_wallet::R_UNDO)?;
        world.feed(&mut wallet)?;
        assert_eq!(wallet.send_status(&op), Some(SendStatus::Finalized));
        assert_eq!(wallet.send_result(&op), Some(saved));
        assert!(wallet.outputs().iter().any(|o| o.commit == input.0 && o.reserved));
    }
    Ok(())
}

#[test]
fn a_folded_change_only_confirmation_is_rechecked_once_on_upgrade() -> TestResult {
    use fly_paycore_store::Store;
    let (mut world, sim, mut wallet, op, tx) = sent()?;
    let input = Commitment(wallet.outputs().into_iter().find(|o| o.reserved).checked()?.commit.try_into().checked()?);
    world.mine_tx(&tx)?;
    world.repeat_spent_leaf(input)?;
    let archive = world.height;
    wallet.chain_reanchor_extending(archive, world.hash(archive)?).checked()?;
    world.search_since(&mut wallet, archive)?;
    assert_eq!(wallet.send_status(&op), Some(SendStatus::Finalized));
    let reserved = wallet.balance().reserved;
    assert!(reserved > 0);
    wallet.checkpoint().checked()?;
    drop(wallet);
    let mut old = Store::open(sim.dir(), sim.guard(), &RootKey::new([0x42; 32]), id()).checked()?;
    let mut snapshot: serde_json::Value = serde_json::from_slice(old.snapshot.as_ref().checked()?).checked()?;
    snapshot.as_object_mut().checked()?.remove("archive_instances").checked()?;
    let send = (*snapshot.get_mut("sends").checked()?).as_object_mut().checked()?.values_mut().next().checked()?;
    send["kernel_height"] = archive.into();
    send["by_search"] = true.into();
    old.store.checkpoint(&serde_json::to_vec(&snapshot).checked()?).checked()?;
    drop(old);
    let mut wallet = open(&sim, 1)?;
    assert_eq!(wallet.tip(), Some((archive, world.hash(archive)?)));
    assert_eq!(wallet.send_status(&op), Some(SendStatus::Finalized));
    assert_eq!(wallet.send_result(&op).checked()?.tx, tx);
    assert_eq!(wallet.old_search().checked()?.next, Some(0));
    assert_eq!(wallet.balance().reserved, reserved);
    world.search(&mut wallet, archive)?;
    assert_eq!(wallet.send_status(&op), Some(SendStatus::Finalized));
    assert_eq!(wallet.balance().reserved, reserved);
    let tail = wallet.journal_tail();
    drop(wallet);
    assert_eq!(open(&sim, 1)?.journal_tail(), tail);
    Ok(())
}

/// COIN-3: a payment without change leaves nothing the search of old outputs
/// could find. Mined while the wallet was away it is taken for dead after
/// `R_UNDO` blocks, though it may have been paid: new payments are still
/// refused until its kernel was looked for.
#[test]
fn a_payment_only_taken_for_dead_holds_new_ones_until_its_kernel_was_looked_for() -> TestResult {
    let (mut world, own) = followed()?;
    let (sim, sim_b) = (Sim::new(), Sim::new());
    let mut w = create(&sim, 1)?;
    let mut b = create(&sim_b, 2)?;
    for c in [&mut w, &mut b] {
        c.chain_reanchor(0, [0; 32]).checked()?;
        world.feed(c)?;
    }
    let whole = 5 * GRIN - grin_core::libtx::tx_fee(1, 1, 1);
    let p = w.send_prepare_chosen(whole, 0, vec![own.first().checked()?.0], false, None, None).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = w.send_finalize(&p.op, &s2).checked()?;
    assert_eq!(world.mine_tx(&fin.tx)?.len(), 1, "no change");
    world.empty(6)?;
    w.chain_reanchor_extending(12, world.hash(12)?).checked()?;
    world.search_since(&mut w, 12)?;
    assert_eq!(w.send_status(&p.op), Some(SendStatus::Contested));
    assert!(!w.send_death_inferred(&p.op));

    world.empty(fly_paycore_wallet::R_UNDO)?;
    world.feed(&mut w)?;
    assert_eq!(w.send_status(&p.op), Some(SendStatus::Dead));
    assert!(w.send_death_inferred(&p.op));
    assert!(matches!(w.send_prepare(GRIN, 0), Err(CoreError::Refused(_))));

    // looked for to the end, or found: nothing is held
    w.set_history_checked([p.op]);
    let next = w.send_prepare(GRIN, 0).checked()?;
    w.send_cancel(&next.op).checked()?;
    w.set_history_checked([]);
    w.set_mined_in_history([p.op]);
    assert!(!w.send_death_inferred(&p.op));
    let next = w.send_prepare(GRIN, 0).checked()?;
    w.send_cancel(&next.op).checked()?;

    // neither is remembered over a restart
    drop(w);
    let mut w = open(&sim, 1)?;
    assert!(w.send_death_inferred(&p.op));
    assert!(matches!(w.send_prepare(GRIN, 0), Err(CoreError::Refused(_))));
    Ok(())
}

/// COIN-4: the block with an incoming payment passed while the wallet was
/// away. The search finds its output, and the record says by which block it
/// was in the chain. The record is not given up for its age, goes into a
/// transfer, and loses the evidence with the chain it was read from.
#[test]
fn a_receipt_found_by_the_search_is_known_by_its_block_at_the_latest() -> TestResult {
    let (mut world, _) = followed()?;
    let (sim, sim_b) = (Sim::new(), Sim::new());
    let mut a = create(&sim, 1)?;
    let mut b = create(&sim_b, 2)?;
    for c in [&mut a, &mut b] {
        c.chain_reanchor(0, [0; 32]).checked()?;
        world.feed(c)?;
    }
    let p = a.send_prepare(6 * GRIN, 0).checked()?;
    let s2 = b.receive_draft(&p.s1, Some(1_000)).checked()?;
    let id = fly_paycore_wallet::slate_summary(&p.s1).checked()?.id;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    let mut other = world.clone();
    world.mine_tx(&fin.tx)?;
    world.empty(6)?;
    b.chain_reanchor_extending(12, world.hash(12)?).checked()?;
    assert_eq!(b.incoming_found_by(&id), None, "nothing is concluded before the search");
    world.search_since(&mut b, 12)?;
    assert_eq!(held(&b), world.holds(2)?);
    assert_eq!(b.incoming_found_by(&id), Some(12));
    assert_eq!(b.incoming_kernel_height(&id), None, "the exact block is not claimed");
    assert_eq!(b.drafts_expire(Some(u64::MAX)).checked()?, 0, "its money is here");

    let copy = b.transfer_snapshot(|_| None, std::iter::empty())?;
    let paid = copy.payments.first().checked()?;
    assert!(paid.incoming && paid.height == 12 && paid.height_bound && paid.output_bound == Some(false));
    assert_eq!(b.transfer_changes(&copy).checked()?.payments, 0);

    // a new anchor on the same chain: known again once the search is over
    world.empty(1)?;
    b.chain_reanchor(13, world.hash(13)?).checked()?;
    assert_eq!(b.incoming_found_by(&id), None);
    world.search(&mut b, 13)?;
    assert_eq!(b.incoming_found_by(&id), Some(13));
    // a chain without the payment
    other.branch = 1;
    other.empty(9)?;
    b.chain_reanchor(14, other.hash(14)?).checked()?;
    other.search(&mut b, 14)?;
    assert_eq!(b.incoming_found_by(&id), None);
    assert_eq!(b.drafts_expire(Some(u64::MAX)).checked()?, 1);
    Ok(())
}

/// A payment that came and was spent keeps its record over a new anchor: while
/// the search runs nothing is given up for its age, and after it neither.
#[test]
fn a_spent_receipt_is_not_given_up_after_a_new_anchor() -> TestResult {
    let (mut world, _) = followed()?;
    let (sim, sim_b) = (Sim::new(), Sim::new());
    let mut a = create(&sim, 1)?;
    let mut b = create(&sim_b, 2)?;
    for c in [&mut a, &mut b] {
        c.chain_reanchor(0, [0; 32]).checked()?;
        world.feed(c)?;
    }
    let p = a.send_prepare(6 * GRIN, 0).checked()?;
    let s2 = b.receive_draft(&p.s1, Some(1_000)).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    world.mine_tx(&fin.tx)?;
    world.empty(12)?;
    for c in [&mut a, &mut b] { world.feed(c)?; }
    // more than the rest of it holds: the received output is spent
    let back = b.send_prepare(9 * GRIN, 0).checked()?;
    let reply = a.receive_draft(&back.s1, Some(1_000)).checked()?;
    let sent = b.send_finalize(&back.op, &reply).checked()?;
    world.mine_tx(&sent.tx)?;
    world.empty(1)?;
    world.feed(&mut b)?;
    let tip = b.tip_height().checked()?;
    b.chain_reanchor(tip, world.hash(tip)?).checked()?;
    assert!(b.old_search_running());
    assert_eq!(b.drafts_expire(Some(u64::MAX)).checked()?, 0, "nothing is concluded before the search");
    world.search(&mut b, tip)?;
    assert_eq!(held(&b), world.holds(2)?);
    assert_eq!(b.drafts_expire(Some(u64::MAX)).checked()?, 0, "its money came, and is spent");
    Ok(())
}

/// A program with a newer starting point begins its headers above the block the
/// wallet stood at. Payments settled long before stay confirmed on both sides,
/// though their coins are spent, and nothing keeps the next payment back.
#[test]
fn settled_payments_stay_confirmed_over_a_new_starting_point() -> TestResult {
    let (mut world, _) = followed()?;
    let (sim, sim_b) = (Sim::new(), Sim::new());
    let mut a = create(&sim, 1)?;
    let mut b = create(&sim_b, 2)?;
    for c in [&mut a, &mut b] {
        c.chain_reanchor(0, [0; 32]).checked()?;
        world.feed(c)?;
    }
    let p = a.send_prepare(6 * GRIN, 0).checked()?;
    let id = fly_paycore_wallet::slate_summary(&p.s1).checked()?.id;
    let s2 = b.receive_draft(&p.s1, Some(1_000)).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    world.mine_tx(&fin.tx)?;
    world.empty(12)?;
    for c in [&mut a, &mut b] { world.feed(c)?; }
    // both spend what that payment gave them: the change of one, the money of the other
    let mut later = Vec::new();
    for (from, to) in [(0, 1), (1, 0)] {
        let (payer, payee) = if from < to { (&mut a, &mut b) } else { (&mut b, &mut a) };
        let all = payer.balance().spendable;
        let next = payer.send_prepare(all - GRIN, 0).checked()?;
        let reply = payee.receive_draft(&next.s1, Some(1_000)).checked()?;
        let done = payer.send_finalize(&next.op, &reply).checked()?;
        world.mine_tx(&done.tx)?;
        world.empty(12)?;
        for c in [&mut a, &mut b] { world.feed(c)?; }
        later.push(next.op);
    }
    world.empty(fly_paycore_wallet::R_UNDO)?;
    for c in [&mut a, &mut b] { world.feed(c)?; }
    let (sent, came) = (a.send_status(&p.op), b.incoming_kernel_height(&id));
    assert!(sent == Some(SendStatus::Confirmed) && came.is_some(), "{sent:?} {came:?}");
    world.empty(5)?;
    let tip = world.height;
    for c in [&mut a, &mut b] {
        c.chain_reanchor(tip, world.hash(tip)?).checked()?;
        assert_eq!(c.drafts_expire(Some(u64::MAX)).checked()?, 0);
        world.search(c, tip)?;
        assert_eq!(c.drafts_expire(Some(u64::MAX)).checked()?, 0);
    }
    assert_eq!((a.send_status(&p.op), b.incoming_kernel_height(&id)), (sent, came), "said as before");
    assert_eq!((held(&a), held(&b)), (world.holds(1)?, world.holds(2)?));
    assert!(!a.coin_returned() && !b.coin_returned());
    for (c, op) in [(&mut a, later[0]), (&mut b, later[1])] {
        assert_eq!(c.send_status(&op), Some(SendStatus::Confirmed));
        let next = c.send_prepare(GRIN / 10, 0).checked()?;
        c.send_cancel(&next.op).checked()?;
    }
    // the journal brings the same back
    drop(a);
    let a = open(&sim, 1)?;
    assert_eq!(a.send_status(&p.op), sent);
    Ok(())
}

/// The same for payments of the last hours, which are looked at again. One came
/// and was spent, by a payment that left no change: the search of unspent outputs
/// can show neither. The wallet had read both in blocks, and says so again. A
/// payment to the till must not turn unpaid, and nothing keeps the next one back.
#[test]
fn recent_payments_without_a_trace_stay_confirmed_over_a_new_starting_point() -> TestResult {
    for (above, known) in [(12u64, true), (3, false)] {
        let (mut world, _) = followed()?;
        let (sim, sim_b) = (Sim::new(), Sim::new());
        let mut a = create(&sim, 1)?;
        let mut b = create(&sim_b, 2)?;
        for c in [&mut a, &mut b] {
            c.chain_reanchor(0, [0; 32]).checked()?;
            world.feed(c)?;
        }
        let p = a.send_prepare(6 * GRIN, 0).checked()?;
        let id = fly_paycore_wallet::slate_summary(&p.s1).checked()?.id;
        let s2 = b.receive_draft(&p.s1, Some(1_000)).checked()?;
        let fin = a.send_finalize(&p.op, &s2).checked()?;
        world.mine_tx(&fin.tx)?;
        world.empty(2)?;
        for c in [&mut a, &mut b] { world.feed(c)?; }
        // everything it has, with nothing left for a change
        let (coins, amount, _) = b.collect_plan(None, 100).checked()?;
        let next = b.send_prepare_chosen(amount, 0, coins, false, None, None).checked()?;
        assert!(b.balance().spendable == 0, "all of it goes");
        let reply = a.receive_draft(&next.s1, Some(1_000)).checked()?;
        let done = b.send_finalize(&next.op, &reply).checked()?;
        world.mine_tx(&done.tx)?;
        world.empty(above)?;
        for c in [&mut a, &mut b] { world.feed(c)?; }
        let (sent, came) = (b.send_kernel_height(&next.op), b.incoming_kernel_height(&id));
        assert!(sent.is_some() && came.is_some());
        world.empty(5)?;
        let tip = world.height;
        b.chain_reanchor(tip, world.hash(tip)?).checked()?;
        // while the search runs the evidence is gone, and what was seen can be shown
        assert_eq!((b.send_kernel_height(&next.op), b.incoming_kernel_height(&id)), (None, None));
        assert_eq!(b.send_seen_at(&next.op), sent.filter(|_| known));
        world.search(&mut b, tip)?;
        assert_eq!((b.send_seen_at(&next.op), b.incoming_seen_at(&id)), (None, None));
        if !known {
            // the last few blocks may have been replaced since: its kernel is asked for, as before
            assert_eq!(b.send_status(&next.op), Some(SendStatus::Contested));
            assert!(b.spent_elsewhere().is_empty(), "its own payment is not another copy of the words");
            continue;
        }
        assert_eq!((b.send_kernel_height(&next.op), b.incoming_kernel_height(&id)), (sent, came), "said as before");
        assert!(!b.send_kernel_height_bound(&next.op), "the very block");
        assert_eq!(b.send_status(&next.op), Some(SendStatus::Confirmed));
        assert_eq!(b.incoming_row(&id, ChainState::AtTip, 10), Some(Row::S8));
        // a search the owner asks for says the same
        b.old_search_start().checked()?;
        world.search(&mut b, tip)?;
        assert_eq!((b.send_kernel_height(&next.op), b.incoming_kernel_height(&id)), (sent, came));
        // and so does the journal
        drop(b);
        let b = open(&sim_b, 2)?;
        assert_eq!((b.send_kernel_height(&next.op), b.incoming_kernel_height(&id)), (sent, came));
        assert!(b.balance().reserved == 0, "nothing is held back");
    }
    Ok(())
}

/// Money that came hours ago and is still there: received in its own block, as
/// before, not "found by a search" and not in doubt. And the money of an
/// unattended receipt keeps its line, spent or not.
#[test]
fn a_recent_unspent_receipt_keeps_its_block_over_a_new_starting_point() -> TestResult {
    let (mut world, _) = followed()?;
    let (sim, sim_b) = (Sim::new(), Sim::new());
    let mut a = create(&sim, 1)?;
    let mut b = create(&sim_b, 2)?;
    for c in [&mut a, &mut b] {
        c.chain_reanchor(0, [0; 32]).checked()?;
        world.feed(c)?;
    }
    let p = a.send_prepare(6 * GRIN, 0).checked()?;
    let id = fly_paycore_wallet::slate_summary(&p.s1).checked()?.id;
    let s2 = b.receive_draft(&p.s1, Some(1_000)).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    world.mine_tx(&fin.tx)?;
    world.empty(12)?;
    world.feed(&mut b)?;
    let came = b.incoming_kernel_height(&id);
    let lines = |c: &C| c.unrecorded_outputs().iter().map(|o| (o.commit.clone(), o.value, o.height, o.old)).collect::<Vec<_>>();
    let found = lines(&b);
    assert!(came.is_some());
    world.empty(5)?;
    let tip = world.height;
    b.chain_reanchor(tip, world.hash(tip)?).checked()?;
    let deep = |rows: &[(Vec<u8>, u64, u64, bool)]| rows.iter().filter(|row| row.2 <= tip.saturating_sub(17)).cloned().collect::<Vec<_>>();
    assert_eq!((b.incoming_seen_at(&id), deep(&lines(&b))), (came, deep(&found)), "nothing leaves the history while the search runs");
    assert_eq!(b.balance().spendable, 0, "and nothing of it can be spent on that word");
    world.search(&mut b, tip)?;
    assert_eq!((b.incoming_kernel_height(&id), b.incoming_found_by(&id)), (came, None));
    assert_eq!(b.incoming_row(&id, ChainState::AtTip, 10), Some(Row::S8));
    assert_eq!(deep(&lines(&b)), deep(&found));
    assert_eq!(held(&b), world.holds(2)?);
    Ok(())
}

/// The same when the record is not tied to the money: the wait was given up and
/// the payment came late, or it was answered before one new starting point and
/// paid before the next. The history has it, as received, whatever is done next.
#[test]
fn a_payment_whose_record_is_not_bound_stays_in_the_history_over_a_new_starting_point() -> TestResult {
    for given_up in [true, false] {
        let (mut world, _) = followed()?;
        let (sim, sim_b) = (Sim::new(), Sim::new());
        let mut a = create(&sim, 1)?;
        let mut b = create(&sim_b, 2)?;
        for c in [&mut a, &mut b] {
            c.chain_reanchor(0, [0; 32]).checked()?;
            world.feed(c)?;
        }
        let p = a.send_prepare(6 * GRIN, 0).checked()?;
        let id = fly_paycore_wallet::slate_summary(&p.s1).checked()?.id;
        let s2 = b.receive_draft(&p.s1, Some(1_000)).checked()?;
        let fin = a.send_finalize(&p.op, &s2).checked()?;
        if given_up { b.draft_abandon(&id).checked()?; } else {
            world.empty(1)?;
            let tip = world.height;
            b.chain_reanchor(tip, world.hash(tip)?).checked()?;
            world.search(&mut b, tip)?;
        }
        world.mine_tx(&fin.tx)?;
        world.empty(12)?;
        world.feed(&mut b)?;
        assert!(b.incoming_kernel_height(&id).is_some());
        assert!(b.incoming_late_settled(&id, 10), "received, though the record is not bound");
        let told = |c: &C| c.incoming_kernel_height(&id).or(c.incoming_found_by(&id));
        let came = told(&b);
        world.empty(5)?;
        let tip = world.height;
        b.chain_reanchor(tip, world.hash(tip)?).checked()?;
        assert_eq!(told(&b), came, "given up: {given_up}, while the search runs");
        world.search(&mut b, tip)?;
        assert_eq!(told(&b), came, "given up: {given_up}");
        assert!(b.incoming_settled_by(&id, tip, 10));
        assert_eq!(held(&b), world.holds(2)?);
    }
    Ok(())
}

/// A payment that was seen in a block, and whose coins are there after all, is not
/// remembered any longer: were another payment to take them, both would be confirmed.
#[test]
fn a_payment_that_was_seen_is_forgotten_when_its_coins_are_there() -> TestResult {
    let (mut world, _) = followed()?;
    let (sim, sim_b) = (Sim::new(), Sim::new());
    let mut a = create(&sim, 1)?;
    let mut b = create(&sim_b, 2)?;
    for c in [&mut a, &mut b] {
        c.chain_reanchor(0, [0; 32]).checked()?;
        world.feed(c)?;
    }
    let (coins, amount, _) = a.collect_plan(None, 100).checked()?;
    let first = a.send_prepare_chosen(amount, 0, coins.clone(), false, None, None).checked()?;
    let reply = b.receive_draft(&first.s1, Some(1_000)).checked()?;
    let fin = a.send_finalize(&first.op, &reply).checked()?;
    // the wallet reads it on a branch the chain layer never tells it was left
    let excess = fin.excess;
    let at = a.tip_height().checked()?;
    for height in at + 1..=at + 15 {
        let mut block = fly_paycore_wallet::Advance { height, hash: [0x77; 32], ..Default::default() };
        if height == at + 1 {
            coins.iter().for_each(|c| block.push_input(c));
            block.push_kernel(&excess);
        }
        a.chain_advance(&block).checked()?;
    }
    assert_eq!(a.send_status(&first.op), Some(SendStatus::Confirmed));
    world.empty(20)?;
    let tip = world.height;
    a.chain_reanchor(tip, world.hash(tip)?).checked()?;
    assert_eq!(a.send_seen_at(&first.op), Some(at + 1));
    world.search(&mut a, tip)?;
    assert_ne!(a.send_status(&first.op), Some(SendStatus::Confirmed), "its coins are there");
    // now it is mined for good elsewhere in the chain by nobody, and the next anchor says nothing of it
    world.empty(5)?;
    world.feed(&mut a)?;
    let tip = world.height;
    a.chain_reanchor(tip, world.hash(tip)?).checked()?;
    assert_eq!(a.send_seen_at(&first.op), None);
    Ok(())
}

/// The chain layer follows a change of branch up to twice as deep as a wallet can
/// undo. A payment mined only on the branch that was left is not confirmed by it,
/// whichever way the wallet is told to begin anew.
#[test]
fn a_payment_of_a_branch_left_deep_is_not_confirmed() -> TestResult {
    use fly_paycore_wallet::R_UNDO;
    for (above, kept) in [(R_UNDO.saturating_add(5), false), (R_UNDO.saturating_mul(2), true)] {
        let (mut world, _) = followed()?;
        let (sim, sim_b) = (Sim::new(), Sim::new());
        let mut a = create(&sim, 1)?;
        let mut b = create(&sim_b, 2)?;
        for c in [&mut a, &mut b] {
            c.chain_reanchor(0, [0; 32]).checked()?;
            world.feed(c)?;
        }
        let p = a.send_prepare(6 * GRIN, 0).checked()?;
        let id = fly_paycore_wallet::slate_summary(&p.s1).checked()?.id;
        let s2 = b.receive_draft(&p.s1, Some(1_000)).checked()?;
        let fin = a.send_finalize(&p.op, &s2).checked()?;
        world.mine_tx(&fin.tx)?;
        world.empty(above)?;
        for c in [&mut a, &mut b] { world.feed(c)?; }
        assert_eq!(a.send_status(&p.op), Some(SendStatus::Confirmed));
        assert!(b.incoming_kernel_height(&id).is_some());
        for c in [&mut a, &mut b] { c.chain_reanchor_forked(world.height, [0xEE; 32]).checked()?; }
        assert_eq!(a.send_status(&p.op) == Some(SendStatus::Confirmed), kept, "{above} above");
        assert_eq!(b.incoming_kernel_height(&id).is_some(), kept, "{above} above");
        // and the journal says the same
        drop(a);
        assert_eq!(open(&sim, 1)?.send_status(&p.op) == Some(SendStatus::Confirmed), kept);
    }
    Ok(())
}

/// A payment that came long ago and was never spent is as received over a new
/// starting point, while the search runs and after it.
#[test]
fn an_old_unspent_receipt_stays_received_over_a_new_starting_point() -> TestResult {
    let (mut world, _) = followed()?;
    let (sim, sim_b) = (Sim::new(), Sim::new());
    let mut a = create(&sim, 1)?;
    let mut b = create(&sim_b, 2)?;
    for c in [&mut a, &mut b] {
        c.chain_reanchor(0, [0; 32]).checked()?;
        world.feed(c)?;
    }
    let p = a.send_prepare(6 * GRIN, 0).checked()?;
    let id = fly_paycore_wallet::slate_summary(&p.s1).checked()?.id;
    let s2 = b.receive_draft(&p.s1, Some(1_000)).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    world.mine_tx(&fin.tx)?;
    world.empty(fly_paycore_wallet::R_UNDO.saturating_add(5))?;
    world.feed(&mut b)?;
    let row = |c: &C| c.incoming_row(&id, ChainState::AtTip, 10);
    assert_eq!(row(&b), Some(Row::S8));
    let tip = world.height;
    b.chain_reanchor(tip, world.hash(tip)?).checked()?;
    assert!(b.old_search_running());
    assert_eq!(row(&b), Some(Row::S8), "while the search runs");
    world.search(&mut b, tip)?;
    assert_eq!(row(&b), Some(Row::S8), "found again");
    assert_eq!(held(&b), world.holds(2)?);
    drop(b);
    assert_eq!(row(&open(&sim_b, 2)?), Some(Row::S8), "from the journal");
    Ok(())
}

/// The wallet of seed 1 on the chain of `followed`, at block 5, with a
/// payment of 6 to seed 2 signed and not yet in a block: the chain, the
/// wallet's machine, the wallet, the operation and its transaction.
fn sent() -> TestResult<(World, Sim, C, fly_paycore_wallet::OpId, Vec<u8>)> {
    sent_of(6 * GRIN)
}

fn sent_of(amount: u64) -> TestResult<(World, Sim, C, fly_paycore_wallet::OpId, Vec<u8>)> {
    let (world, _) = followed()?;
    let (sim, sim_b) = (Sim::new(), Sim::new());
    let mut w = create(&sim, 1)?;
    let mut b = create(&sim_b, 2)?;
    for c in [&mut w, &mut b] {
        c.chain_reanchor(0, [0; 32]).checked()?;
        world.feed(c)?;
    }
    assert_eq!(w.balance().spendable, 14 * GRIN);
    let p = w.send_prepare(amount, 0).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = w.send_finalize(&p.op, &s2).checked()?;
    assert_eq!(w.send_status(&p.op), Some(SendStatus::Finalized));
    Ok((world, sim, w, p.op, fin.tx))
}

/// The fee of an operation, from the history.
fn fin_fee(w: &C, op: &fly_paycore_wallet::OpId) -> TestResult<u64> {
    Ok(w.sends().into_iter().find(|(o, ..)| o == op).map(|(_, _, _, fee)| fee).checked()?)
}

#[test]
fn rollback_revokes_an_archive_conflict_and_keeps_the_signed_payment_reserved() -> TestResult {
    let (mut chain, sim, mut wallet, op, bytes) = sent()?;
    let reserved = wallet.balance().reserved;
    let tx: grin_core::core::Transaction = grin_core::ser::deserialize(
        &mut &bytes[..], grin_core::ser::ProtocolVersion::local(), grin_core::ser::DeserializationMode::default(),
    ).checked()?;
    let inputs: Vec<grin_core::core::transaction::CommitWrapper> = tx.inputs().into();
    chain.empty(5)?;
    let common = chain.height;
    let mut other = chain.clone();
    // The input is unknown to the wallet until its archive scan completes.
    wallet.chain_reanchor(common, chain.hash(common)?).checked()?;
    chain.block(&[], &[(*inputs.get(0).checked()?).commitment()])?;
    chain.feed(&mut wallet)?;
    chain.search(&mut wallet, common)?;
    assert_eq!(wallet.send_status(&op), Some(SendStatus::Contested));

    wallet.checkpoint().checked()?;
    drop(wallet);
    let mut wallet = open(&sim, 1)?;
    wallet.chain_rollback(common).checked()?;
    assert_eq!(wallet.send_status(&op), Some(SendStatus::Finalized));
    assert_eq!(wallet.old_search().checked()?.next, Some(0));
    drop(wallet);
    let mut wallet = open(&sim, 1)?;
    other.branch = 1;
    other.empty(1)?;
    other.feed(&mut wallet)?;
    other.search(&mut wallet, common)?;
    assert_eq!(wallet.balance().reserved, reserved);
    other.empty(fly_paycore_wallet::R_UNDO)?;
    other.feed(&mut wallet)?;
    assert_eq!(wallet.send_status(&op), Some(SendStatus::Finalized));
    assert_eq!(wallet.balance().reserved, reserved);
    Ok(())
}

#[test]
fn older_folded_archive_conflicts_are_rechecked_before_releasing_live_inputs() -> TestResult {
    use fly_paycore_store::Store;
    let (chain, sim, mut wallet, op, _) = sent()?;
    let reserved = wallet.balance().reserved;
    wallet.old_search_start().checked()?;
    chain.search(&mut wallet, chain.height)?;
    wallet.checkpoint().checked()?;
    drop(wallet);
    let mut old = Store::open(sim.dir(), sim.guard(), &RootKey::new([0x42; 32]), id()).checked()?;
    let mut snapshot: serde_json::Value = serde_json::from_slice(old.snapshot.as_ref().checked()?).checked()?;
    snapshot.as_object_mut().checked()?.remove("archive_conflict_undo").checked()?;
    // Shape of a previously folded state with a conflict from an abandoned archive.
    let send = (*snapshot.get_mut("sends").checked()?).as_object_mut().checked()?.values_mut().next().checked()?;
    send["conflict_height"] = 4.into();
    send["dead"] = true.into();
    old.store.checkpoint(&serde_json::to_vec(&snapshot).checked()?).checked()?;
    drop(old);

    let mut wallet = open(&sim, 1)?;
    assert_eq!(wallet.send_status(&op), Some(SendStatus::Finalized));
    assert_eq!(wallet.balance().reserved, reserved);
    assert_eq!(wallet.old_search().checked()?.next, Some(0));
    chain.search(&mut wallet, chain.height)?;
    let tail = wallet.journal_tail();
    drop(wallet);
    let wallet = open(&sim, 1)?;
    assert_eq!(wallet.journal_tail(), tail);
    assert_eq!(wallet.balance().reserved, reserved);
    assert_eq!(wallet.old_search().checked()?.next, None);
    Ok(())
}

#[test]
fn a_detached_payment_loses_both_chain_confirmations() -> TestResult {
    let (mut world, _) = followed()?;
    let mut other = world.clone();
    let (sa, sb) = (Sim::new(), Sim::new());
    let mut a = create(&sa, 1)?;
    let mut b = create(&sb, 2)?;
    world.feed(&mut a)?;
    world.feed(&mut b)?;
    let p = a.send_prepare(6 * GRIN, 0).map_err(|_| "prepare")?;
    let s2 = b.receive_draft(&p.s1, None).map_err(|_| "receive")?;
    let id = fly_paycore_wallet::slate_summary(&s2).map_err(|_| "slate")?.id;
    let fin = a.send_finalize(&p.op, &s2).map_err(|_| "finalize")?;
    world.mine_tx(&fin.tx)?;
    world.feed(&mut a)?;
    world.feed(&mut b)?;
    assert_eq!(b.incoming_row(&id, ChainState::AtTip, 1), Some(Row::S8));
    assert_eq!(a.send_status(&p.op), Some(SendStatus::Confirmed));
    other.branch = 1;
    other.empty(8)?;
    for wallet in [&mut a, &mut b] {
        wallet.chain_reanchor(other.height, other.hash(other.height)?).map_err(|_| "new anchor")?;
        other.search(wallet, other.height)?;
    }
    drop(a);
    drop(b);
    let (mut a, mut b) = (open(&sa, 1)?, open(&sb, 2)?);
    assert_eq!(b.incoming_row(&id, ChainState::AtTip, 1), Some(Row::S4));
    assert_eq!(a.send_status(&p.op), Some(SendStatus::Finalized));
    assert!(a.balance().reserved >= 6 * GRIN);
    other.mine_tx(&fin.tx)?;
    other.feed(&mut a)?;
    other.feed(&mut b)?;
    assert_eq!(a.send_status(&p.op), Some(SendStatus::Confirmed));
    assert_eq!(b.incoming_row(&id, ChainState::AtTip, 1), Some(Row::S7a));
    Ok(())
}

#[test]
fn old_reanchors_and_folded_snapshots_recheck_chain_facts_once() -> TestResult {
    use fly_paycore_store::Store;
    for folded in [false, true] {
        let (mut world, sim, mut wallet, op, tx) = sent()?;
        world.mine_tx(&tx)?;
        world.feed(&mut wallet)?;
        assert_eq!(wallet.send_status(&op), Some(SendStatus::Confirmed));
        if folded {
            wallet.old_search_start().checked()?;
            world.search(&mut wallet, world.height)?;
            wallet.checkpoint().checked()?;
        }
        drop(wallet);
        let mut old = Store::open(sim.dir(), sim.guard(), &RootKey::new([0x42; 32]), id()).checked()?;
        if folded {
            let mut snapshot: serde_json::Value = serde_json::from_slice(old.snapshot.as_ref().checked()?).checked()?;
            snapshot.as_object_mut().checked()?.remove("legacy_chain_evidence").checked()?;
            old.store.checkpoint(&serde_json::to_vec(&snapshot).checked()?).checked()?;
        } else {
            let event = serde_json::json!({"Reanchor":{"height":world.height+10, "hash":vec![17u8;32], "since":null}});
            old.store.commit(fly_paycore_wallet::KIND_EVENT, &serde_json::to_vec(&event).checked()?).checked()?;
        }
        drop(old);
        let wallet = open(&sim, 1)?;
        assert_eq!(wallet.send_status(&op), Some(SendStatus::Finalized));
        assert!(wallet.tip().is_none());
        let progress = wallet.old_search().checked()?;
        assert_eq!((progress.next, progress.since), (Some(0), None));
        let tip = wallet.journal_tail();
        drop(wallet);
        let wallet = open(&sim, 1)?;
        assert_eq!(wallet.journal_tail(), tip, "migration must not repeat");
        assert_eq!(wallet.send_status(&op), Some(SendStatus::Finalized));
    }
    Ok(())
}

/// The wallet of `sent`, after somebody else spent the coin of its signed
/// payment and `R_UNDO` blocks went by: the chain, the chain without that
/// spend, the wallet's machine, the wallet, the payment and its coin.
fn died() -> TestResult<(World, World, Sim, C, fly_paycore_wallet::OpId, Commitment)> {
    let (mut world, sim, mut w, op, _) = sent_of(3 * GRIN)?;
    let without = world.clone();
    let coin = Commitment(w.outputs().into_iter().find(|o| o.reserved).checked()?.commit.try_into().checked()?);
    world.block(&[], &[coin])?;
    world.empty(fly_paycore_wallet::R_UNDO)?;
    world.feed(&mut w)?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Dead));
    assert!(w.pending_transactions().is_empty(), "a dead payment is not sent");
    Ok((world, without, sim, w, op, coin))
}

/// The owner saw the payment fail and paid once more, with another coin.
fn paid_again(w: &mut C) -> TestResult<fly_paycore_wallet::OpId> {
    let sim = Sim::new();
    let mut b = create(&sim, 2)?;
    let (height, hash) = w.tip().checked()?;
    b.chain_reanchor(height, hash).checked()?;
    let p = w.send_prepare(GRIN, 0).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    w.send_finalize(&p.op, &s2).checked()?;
    Ok(p.op)
}

/// The network could take both payments: they spend different coins.
fn apart(w: &C, one: &fly_paycore_wallet::OpId, two: &fly_paycore_wallet::OpId) -> TestResult {
    let mut spent = std::collections::BTreeSet::new();
    for op in [one, two] {
        let bytes = w.send_result(op).checked()?.tx;
        let tx: grin_core::core::Transaction = grin_core::ser::deserialize(
            &mut &bytes[..], grin_core::ser::ProtocolVersion::local(), grin_core::ser::DeserializationMode::default(),
        ).checked()?;
        let inputs: Vec<grin_core::core::transaction::CommitWrapper> = tx.inputs().into();
        for input in inputs {
            assert!(spent.insert(input.commitment().0), "both spend one coin");
        }
    }
    Ok(())
}

/// A stopped payment keeps its coins and its transaction, stays stopped over
/// a restart and a folded journal, and goes out only when the owner says so.
fn only_at_the_owners_word(sim: &Sim, mut w: C, op: fly_paycore_wallet::OpId) -> TestResult {
    for fold in [false, true] {
        if fold { w.checkpoint().checked()?; }
        drop(w);
        w = open(sim, 1)?;
        assert_eq!(w.send_status(&op), Some(SendStatus::Finalized));
        assert!(w.send_stopped(&op));
        assert!(!w.pending_transactions().contains_key(&op));
        assert!(w.sends_with_reservations().iter().any(|(id, .., reserved)| *id == op && reserved.is_some_and(|n| n > 0)));
    }
    assert!(w.send_can_return_interrupted(&op));
    w.invoice_return_plan(&op).checked()?;
    let tx = w.send_result(&op).checked()?.tx;
    w.send_again(&op).checked()?;
    assert!(w.send_again(&op).is_err(), "said once");
    drop(w);
    let w = open(sim, 1)?;
    assert!(!w.send_stopped(&op) && !w.send_can_return_interrupted(&op));
    assert_eq!(w.pending_transactions().get(&op), Some(&tx.as_slice()), "the same transaction");
    Ok(())
}

/// A chain without the foreign spend takes the place of the one that had it.
#[test]
fn a_dead_payment_is_not_sent_by_itself_after_a_deep_change_of_chain() -> TestResult {
    let (world, mut other, sim, mut w, op, _) = died()?;
    let again = paid_again(&mut w)?;
    other.branch = 1;
    other.empty(world.height + 1 - other.height)?;
    w.chain_reanchor(other.height, other.hash(other.height)?).checked()?;
    other.search(&mut w, other.height)?;
    drop(w);
    let w = open(&sim, 1)?;
    apart(&w, &op, &again)?;
    assert!(w.pending_transactions().contains_key(&again), "the second payment goes on");
    assert!(!w.pending_transactions().contains_key(&op), "the dead payment is sent again beside the second one");
    only_at_the_owners_word(&sim, w, op)
}

/// The chain is the same. Somebody makes the spent coin once more, and the
/// wallet begins at a new anchor.
#[test]
fn a_dead_payment_is_not_sent_by_itself_when_its_coin_comes_back() -> TestResult {
    let (mut world, _, sim, mut w, op, coin) = died()?;
    let again = paid_again(&mut w)?;
    world.repeat_spent_leaf(coin)?;
    world.feed(&mut w)?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Dead));
    assert!(!w.pending_transactions().contains_key(&op), "before the new anchor");
    world.empty(1)?;
    w.chain_reanchor(world.height, world.hash(world.height)?).checked()?;
    world.search(&mut w, world.height)?;
    drop(w);
    let w = open(&sim, 1)?;
    apart(&w, &op, &again)?;
    assert!(w.pending_transactions().contains_key(&again), "the second payment goes on");
    assert!(!w.pending_transactions().contains_key(&op), "the dead payment is sent again beside the second one");
    only_at_the_owners_word(&sim, w, op)
}

/// The deepest change of chain the wallet can undo block by block.
#[test]
fn a_dead_payment_is_not_sent_by_itself_after_the_deepest_rollback() -> TestResult {
    let (mut world, sim, mut w, op, _) = sent_of(3 * GRIN)?;
    let mut other = world.clone();
    let coin = Commitment(w.outputs().into_iter().find(|o| o.reserved).checked()?.commit.try_into().checked()?);
    world.block(&[], &[coin])?;
    world.empty(fly_paycore_wallet::R_UNDO - 1)?;
    world.feed(&mut w)?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Dead));
    let again = paid_again(&mut w)?;
    w.chain_rollback(other.height).checked()?;
    other.branch = 1;
    other.empty(fly_paycore_wallet::R_UNDO + 1)?;
    other.feed(&mut w)?;
    drop(w);
    let w = open(&sim, 1)?;
    apart(&w, &op, &again)?;
    assert!(w.pending_transactions().contains_key(&again), "the second payment goes on");
    assert!(!w.pending_transactions().contains_key(&op), "the dead payment is sent again beside the second one");
    only_at_the_owners_word(&sim, w, op)
}

/// The coins of a stopped payment come back to the wallet: the payment to
/// itself is sent, the stopped one never is.
#[test]
fn a_stopped_payment_can_be_taken_back() -> TestResult {
    let (world, mut other, sim, mut w, op, _) = died()?;
    other.branch = 1;
    other.empty(world.height + 1 - other.height)?;
    w.chain_reanchor(other.height, other.hash(other.height)?).checked()?;
    other.search(&mut w, other.height)?;
    assert!(w.send_stopped(&op));
    let (_, amount, fee) = w.invoice_return_plan(&op).checked()?;
    let (back, fin) = w.invoice_return_if_current(&op, (amount, fee), w.tip(), || true).checked()?;
    drop(w);
    let mut w = open(&sim, 1)?;
    assert_eq!(w.pending_transactions().keys().collect::<Vec<_>>(), vec![&back]);
    assert!(!w.send_stopped(&op) && w.send_again(&op).is_err(), "it is being replaced");
    other.mine_tx(&fin.tx)?;
    other.feed(&mut w)?;
    assert_eq!(w.send_status(&back), Some(SendStatus::Confirmed));
    assert_eq!(w.send_status(&op), Some(SendStatus::Contested));
    assert!(w.pending_transactions().is_empty());
    Ok(())
}

/// A payment that was in a block is not sent once more when somebody makes
/// its coin anew. It left no change, so nothing on the chain speaks of it.
#[test]
fn a_paid_payment_is_not_repeated_when_its_coin_comes_back() -> TestResult {
    let (mut world, own) = followed()?;
    let (sim, sim_b) = (Sim::new(), Sim::new());
    let mut w = create(&sim, 1)?;
    let mut b = create(&sim_b, 2)?;
    for c in [&mut w, &mut b] {
        c.chain_reanchor(0, [0; 32]).checked()?;
        world.feed(c)?;
    }
    let coin = own.first().checked()?.0;
    let whole = 5 * GRIN - grin_core::libtx::tx_fee(1, 1, 1);
    let p = w.send_prepare_chosen(whole, 0, vec![coin], false, None, None).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = w.send_finalize(&p.op, &s2).checked()?;
    world.mine_tx(&fin.tx)?;
    world.feed(&mut w)?;
    assert_eq!(w.send_status(&p.op), Some(SendStatus::Confirmed));
    world.repeat_spent_leaf(Commitment(coin))?;
    world.empty(1)?;
    w.chain_reanchor(world.height, world.hash(world.height)?).checked()?;
    world.search(&mut w, world.height)?;
    assert!(w.send_stopped(&p.op));
    assert!(w.pending_transactions().is_empty(), "the recipient would be paid twice");
    // a payment made with that coin afterwards is an ordinary one
    let again = w.send_prepare_chosen(whole, 0, vec![coin], false, None, None);
    assert!(again.is_err(), "the coin is held for the owner's decision");
    Ok(())
}

/// An invoice that was paid is not sent again for the payer's coin made anew,
/// also after the wallet spent what it was paid.
#[test]
fn a_paid_invoice_is_not_repeated_after_its_money_was_spent() -> TestResult {
    let (mut world, _) = followed()?;
    let (sim, sim_b) = (Sim::new(), Sim::new());
    let mut payer = create(&sim, 1)?;
    let mut w = create(&sim_b, 2)?;
    for c in [&mut payer, &mut w] {
        c.chain_reanchor(0, [0; 32]).checked()?;
        world.feed(c)?;
    }
    let (id, i1) = w.invoice_issue(GRIN, None).checked()?;
    let at = payer.tip();
    let (_, i2) = payer.invoice_pay_agreed_if_current(&i1, GRIN, u64::MAX, at, || true).checked()?;
    let fin = w.invoice_finalize(&id, &i2).checked()?;
    let before = world.clone();
    assert!(w.pending_invoice_transactions().contains_key(&id));
    let made = world.mine_tx(&fin.tx)?;
    world.feed(&mut w)?;
    let paid = *made.iter().find(|c| w.unspent().iter().any(|(own, _)| *own == c.0)).checked()?;
    world.block(&[], &[paid])?;
    world.feed(&mut w)?;
    world.empty(1)?;
    w.chain_reanchor(world.height, world.hash(world.height)?).checked()?;
    world.search(&mut w, world.height)?;
    assert!(w.pending_invoice_transactions().is_empty());
    // one that fell out of the chain before its money was spent goes on
    let mut other = before;
    other.branch = 1;
    let sim_c = Sim::new();
    let mut c = create(&sim_c, 3)?;
    c.chain_reanchor(0, [0; 32]).checked()?;
    other.feed(&mut c)?;
    let (id, i1) = c.invoice_issue(GRIN, None).checked()?;
    let at = payer.tip();
    let (_, i2) = payer.invoice_pay_agreed_if_current(&i1, GRIN, u64::MAX, at, || true).checked()?;
    let fin = c.invoice_finalize(&id, &i2).checked()?;
    let mut with = other.clone();
    with.mine_tx(&fin.tx)?;
    with.feed(&mut c)?;
    assert!(c.pending_invoice_transactions().is_empty());
    other.branch = 2;
    other.empty(3)?;
    c.chain_reanchor(other.height, other.hash(other.height)?).checked()?;
    other.search(&mut c, other.height)?;
    assert_eq!(c.pending_invoice_transactions().get(&id), Some(&fin.tx.as_slice()));
    Ok(())
}

/// The owner's word holds over an ordinary rollback of the block with the
/// payment, and does not cover a coin that is made anew after it.
#[test]
fn the_owners_word_is_for_the_coin_as_it_was() -> TestResult {
    let (mut world, _, sim, mut w, op, coin) = died()?;
    world.repeat_spent_leaf(coin)?;
    world.empty(1)?;
    w.chain_reanchor(world.height, world.hash(world.height)?).checked()?;
    world.search(&mut w, world.height)?;
    assert!(w.send_stopped(&op));
    w.send_again(&op).checked()?;
    let tx = w.send_result(&op).checked()?.tx;
    let before = world.height;
    let mut other = world.clone();
    world.mine_tx(&tx)?;
    world.feed(&mut w)?;
    assert_eq!(w.send_status(&op), Some(SendStatus::Confirmed));
    w.chain_rollback(before).checked()?;
    other.branch = 1;
    other.empty(2)?;
    other.feed(&mut w)?;
    assert!(w.pending_transactions().contains_key(&op), "the owner wanted it sent");
    other.mine_tx(&tx)?;
    other.feed(&mut w)?;
    other.repeat_spent_leaf(coin)?;
    other.empty(1)?;
    w.chain_reanchor(other.height, other.hash(other.height)?).checked()?;
    other.search(&mut w, other.height)?;
    drop(w);
    let w = open(&sim, 1)?;
    assert!(!w.pending_transactions().contains_key(&op), "it was paid, and its coin is there once more");
    Ok(())
}
