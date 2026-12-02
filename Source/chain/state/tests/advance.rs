//! The collected state carried forward by the blocks of a real chain of
//! the Grin node's own code, and back. Run with
//! `cargo test --features testkit`.
#![cfg(feature = "testkit")]

#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

use fly_chain_state::advance::{Applied, Check, Live, Maturity, Rejected};
use fly_chain_state::blocks::{AddError, Blocks, BlocksError, Reopened, FILE_NAME};
use fly_chain_state::testkit::Temp;
use fly_chain_state::testkit::Source;
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::{Block, BlockHeader, Inputs, OutputFeatures};
use grin_core::global::{self, ChainTypes};

/// The chain of 236 blocks the state tests use: the archive header is 210.
fn shared() -> &'static Source {
    static SOURCE: std::sync::OnceLock<Source> = std::sync::OnceLock::new();
    let source = SOURCE.get_or_init(|| Source::mine(236));
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    source
}

fn verified(source: &Source, height: u64) -> Option<BlockHeader> {
    source.blocks.get(usize::try_from(height).ok()?).map(|block| block.header.clone())
}

fn maturity(source: &Source, block: &Block) -> Maturity {
    Maturity::at(block.header.height, |height| verified(source, height))
}

fn live_at(source: &Source, height: u64) -> TestResult<Live> {
    let mut live = Live::new(source.collect()).checked()?;
    let height = usize::try_from(height).checked()?;
    for b in source.blocks.get(211..=height).checked()? {
        live.apply(b, &b.header, Check::Kept, maturity(source, b)).checked()?;
    }
    Ok(live)
}

/// Everything about a state that can be compared.
fn picture(live: &Live, source: &Source) -> (Hash, (Hash, Hash, Hash), usize, Vec<Option<u64>>) {
    let known: Vec<Option<u64>> = source
        .blocks
        .iter()
        .flat_map(|b| b.outputs().iter().map(|o| live.unspent(&o.commitment().0).map(|u| u.pos)).collect::<Vec<_>>())
        .collect();
    (live.header().hash(), live.roots(), live.unspent_count(), known)
}

/// Block after block from the archive header to the tip: each one passes
/// the node's block check and gives the roots its header commits to, and
/// at the end the unspent outputs are the chain's.
#[test]
fn blocks_carry_the_state_forward() -> TestResult {
    let source = shared();
    let mut live = Live::new(source.collect()).checked()?;
    assert_eq!((live.header().height, live.depth()), (210, 0));
    for b in source.blocks.get(211..).checked()? {
        let before = live.unspent_count();
        // a coinbase output is spendable three blocks on: the size of the
        // output MMR three blocks back is where the mature ones end
        let maturity_height = usize::try_from(b.header.height).checked()?.checked_sub(3).checked()?;
        let mature_below = source.blocks.get(maturity_height).checked()?.header.output_mmr_size;
        let applied = live.apply(b, &b.header, Check::Arrived, Maturity::KnownBelow(mature_below)).checked()?;
        let inputs: Vec<grin_core::core::CommitWrapper> = b.inputs().into();
        assert_eq!(applied, Applied { spent: inputs.len(), created: b.outputs().len() });
        assert_eq!(live.unspent_count(), before + applied.created - applied.spent);
        assert_eq!(live.roots(), (b.header.output_root, b.header.range_proof_root, b.header.kernel_root));
    }
    assert_eq!((live.header().height, live.depth()), (236, 26));
    let expected = source.unspent_at(236);
    assert_eq!(live.unspent_count(), expected.len());
    for (commitment, id) in &expected {
        let found = live.unspent(commitment.as_slice().try_into().checked()?).checked()?;
        assert!(found.features == id.features);
    }
    // an output that was spent on the way is not there
    let spent: Vec<grin_core::core::CommitWrapper> = source.blocks.get(230).checked()?.inputs().into();
    assert!(live.unspent(&spent.first().checked()?.commitment().0).is_none());
    Ok(())
}

/// Taking blocks back gives exactly the state there was, and going forward
/// again exactly the state there would have been.
#[test]
fn blocks_are_taken_back() -> TestResult {
    let source = shared();
    let at_220 = picture(&live_at(source, 220)?, source);
    let at_236 = picture(&live_at(source, 236)?, source);
    assert_ne!(at_220, at_236);
    let mut live = live_at(source, 236)?;
    for _ in 0..16 {
        assert!(live.undo());
    }
    assert_eq!(picture(&live, source), at_220);
    for b in source.blocks.get(221..).checked()? {
        live.apply(b, &b.header, Check::Arrived, maturity(source, b)).checked()?;
    }
    assert_eq!(picture(&live, source), at_236);
    // back to the archive header and no further
    let at_210 = picture(&Live::new(source.collect()).checked()?, source);
    for _ in 0..26 {
        assert!(live.undo());
    }
    assert_eq!(picture(&live, source), at_210);
    assert!(!live.undo());
    assert_eq!(picture(&live, source), at_210);
    // The bitmap as it was at any height on the way - without taking
    // anything back.
    let live = live_at(source, 236)?;
    for height in [210u64, 211, 220, 235, 236] {
        assert_eq!(live.bitmap_at(height).as_ref(), Some(live_at(source, height)?.bitmap()), "at {height}");
    }
    assert!(live.bitmap_at(209).is_none() && live.bitmap_at(237).is_none());
    assert_eq!(picture(&live, source), at_236, "asking changes nothing");
    let by_position = live.unspent_between(0, u64::MAX);
    assert_eq!(by_position.len(), live.unspent_count());
    assert!(by_position.iter().zip(by_position.iter().skip(1)).all(|(left, right)| left.0 < right.0));
    // a stretch of positions: those in it, both ends included
    let (first, last) = (by_position.get(10).checked()?.0, by_position.get(40).checked()?.0);
    assert_eq!(live.unspent_between(first, last), by_position.get(10..=40).checked()?.to_vec());
    assert_eq!(live.unspent_between(first.checked_add(1).checked()?, last.checked_sub(1).checked()?), by_position.get(11..40).checked()?.to_vec());
    // what is forgotten cannot be taken back
    let mut live = live_at(source, 236)?;
    live.forget_before(3);
    assert_eq!(live.depth(), 3);
    assert!(live.bitmap_at(232).is_none() && live.bitmap_at(233).is_some());
    assert!(live.undo() && live.undo() && live.undo() && !live.undo());
    assert_eq!(live.header().height, 233);
    Ok(())
}

fn with_inputs(block: &Block, change: impl FnOnce(&mut Vec<grin_core::core::CommitWrapper>) -> TestResult) -> TestResult<Block> {
    let mut inputs: Vec<grin_core::core::CommitWrapper> = block.inputs().into();
    change(&mut inputs)?;
    let mut other = block.clone();
    other.body.inputs = Inputs::CommitOnly(inputs);
    Ok(other)
}

/// A block is applied only if it is the next one, comes with the verified
/// header itself, spends what is unspent, and gives the roots the header
/// commits to. Whatever is refused leaves the state as it was.
#[test]
fn a_block_that_does_not_fit_is_refused() -> TestResult {
    let source = shared();
    let mut live = live_at(source, 229)?;
    let before = picture(&live, source);
    let good = source.blocks.get(230).checked()?;
    let before_good = source.blocks.get(229).checked()?;
    let after_good = source.blocks.get(231).checked()?;
    let header: &BlockHeader = &good.header;
    // Keep independent input and root checks focused on their own rules.
    let known = Maturity::KnownBelow(u64::MAX);
    let refused = |live: &mut Live, block: &Block, verified: &BlockHeader, check: Check, mature: Maturity, why: Rejected| {
        assert_eq!(live.apply(block, verified, check, mature), Err(why));
        assert_eq!(picture(live, source), before, "after {why:?}");
    };

    // not the next block: the one after it, and the one already applied
    refused(&mut live, after_good, &after_good.header, Check::Kept, known, Rejected::NotNext);
    refused(&mut live, before_good, &before_good.header, Check::Kept, known, Rejected::NotNext);

    // The right contents under a header that has the verified header's
    // hash and says something else: the hash of a header is the hash of its
    // proof of work alone.
    let mut other = good.clone();
    other.header.total_kernel_offset = before_good.header.total_kernel_offset.clone();
    assert_eq!(other.header.hash(), header.hash());
    refused(&mut live, &other, header, Check::Arrived, known, Rejected::Header);
    // and another block's contents with the verified header put on top
    let mut other = after_good.clone();
    other.header = header.clone();
    refused(&mut live, &other, header, Check::Kept, known, Rejected::Roots);

    // an input that spends what is not there: never made, and spent before
    let never = source.forged_next().outputs().first().checked()?.commitment();
    let fake = with_inputs(good, |inputs| {
        *inputs.first_mut().checked()? = grin_core::core::CommitWrapper::from(never);
        Ok(())
    })?;
    refused(&mut live, &fake, header, Check::Kept, known, Rejected::Input);
    let gone: Vec<grin_core::core::CommitWrapper> = before_good.inputs().into();
    let again = with_inputs(good, |inputs| {
        *inputs.first_mut().checked()? = *gone.first().checked()?;
        Ok(())
    })?;
    refused(&mut live, &again, header, Check::Kept, known, Rejected::Input);
    // the same output spent twice in one block
    let twice = with_inputs(good, |inputs| {
        inputs.push(*inputs.first().checked()?);
        Ok(())
    })?;
    refused(&mut live, &twice, header, Check::Kept, known, Rejected::Input);
    // an input left out, one more spent: the bitmap would not be the header's
    let fewer = with_inputs(good, |inputs| {
        inputs.pop().checked()?;
        Ok(())
    })?;
    refused(&mut live, &fewer, header, Check::Kept, known, Rejected::Roots);
    let unspent_other = before_good.outputs().first().checked()?.commitment();
    assert!(live.unspent(&unspent_other.0).is_some());
    let more = with_inputs(good, |inputs| {
        inputs.push(grin_core::core::CommitWrapper::from(unspent_other));
        Ok(())
    })?;
    refused(&mut live, &more, header, Check::Kept, known, Rejected::Roots);

    // one thing in the contents changed: an output, a range proof, a
    // kernel; an output or a kernel left out
    let mut bent = good.clone();
    bent.body.outputs.first_mut().checked()?.identifier.commit.0[4] ^= 1;
    refused(&mut live, &bent, header, Check::Kept, known, Rejected::Roots);
    refused(&mut live, &bent, header, Check::Arrived, known, Rejected::Body);
    let mut bent = good.clone();
    bent.body.outputs.get_mut(1).checked()?.proof.proof[40] ^= 1;
    refused(&mut live, &bent, header, Check::Kept, known, Rejected::Roots);
    let mut bent = good.clone();
    bent.body.kernels.first_mut().checked()?.excess_sig = before_good.kernels().first().checked()?.excess_sig;
    refused(&mut live, &bent, header, Check::Kept, known, Rejected::Roots);
    let mut bent = good.clone();
    bent.body.outputs.pop();
    refused(&mut live, &bent, header, Check::Kept, known, Rejected::Roots);
    let mut bent = good.clone();
    bent.body.kernels.pop();
    refused(&mut live, &bent, header, Check::Kept, known, Rejected::Roots);

    // an output with the commitment of one that is unspent already
    let mut bent = good.clone();
    *bent.body.outputs.first_mut().checked()? = *before_good.outputs().first().checked()?;
    refused(&mut live, &bent, header, Check::Kept, known, Rejected::Duplicate);

    // A coinbase output spent too young. Block 230 spends the reward of
    // block 226; were the mature ones to end with block 225, it would be
    // too young. The caller must supply the verified boundary.
    let reward = good.inputs();
    let reward: Vec<grin_core::core::CommitWrapper> = reward.into();
    let mut coinbase = false;
    for input in &reward {
        if live.unspent(&input.commitment().0).checked()?.features == OutputFeatures::Coinbase {
            coinbase = true;
            break;
        }
    }
    assert!(coinbase);
    let ends_225 = source.blocks.get(225).checked()?.header.output_mmr_size;
    refused(&mut live, good, header, Check::Kept, Maturity::KnownBelow(ends_225), Rejected::Immature);

    // after all that, the block itself goes in
    let ends_227 = source.blocks.get(227).checked()?.header.output_mmr_size;
    live.apply(good, header, Check::Arrived, Maturity::KnownBelow(ends_227)).checked()?;
    Ok(())
}

#[test]
fn missing_coinbase_maturity_keeps_live_state_and_saved_blocks_untouched() -> TestResult {
    let source = shared();
    let dir = Temp::new("missing-maturity");
    let header = |height| verified(source, height);
    let with_gap = |height| (height >= 210).then(|| header(height)).flatten();
    let (fresh, _) = Blocks::open(&dir.0, source.collect(), false, header).checked()?;
    drop(fresh);
    let file = dir.0.join(FILE_NAME);
    let bytes = std::fs::read(&file).checked()?;
    let (mut blocks, _) = Blocks::open(&dir.0, source.collect(), false, header).checked()?;
    let block = source.blocks.get(211).checked()?;
    let unknown = Maturity::at(block.header.height, with_gap);
    assert_eq!(unknown, Maturity::Unknown);
    let before = picture(blocks.live(), source);
    assert!(matches!(blocks.add(block, &block.header, unknown), Err(AddError::Rejected(Rejected::MaturityUnknown))));
    assert_eq!(picture(blocks.live(), source), before);
    assert_eq!(blocks.live().depth(), 0);
    drop(blocks);
    assert_eq!(std::fs::read(&file).checked()?, bytes);

    // The same ordinary, mature spend can be saved when its context is present.
    let (mut blocks, _) = Blocks::open(&dir.0, source.collect(), false, header).checked()?;
    blocks.add(block, &block.header, maturity(source, block)).checked()?;
    blocks.sync().checked()?;
    drop(blocks);

    let saved = std::fs::read(&file).checked()?;
    assert!(matches!(Blocks::open(&dir.0, source.collect(), false, with_gap), Err(BlocksError::MaturityUnknown(211))));
    assert_eq!(std::fs::read(&file).checked()?, saved);
    let (mut blocks, reopened) = Blocks::open(&dir.0, source.collect(), false, header).checked()?;
    assert_eq!(reopened.kept, 1);
    assert_eq!(blocks.live().header().height, 211);
    assert!(blocks.back().checked()?);
    assert_eq!(picture(blocks.live(), source), before);
    Ok(())
}

#[test]
fn unknown_maturity_does_not_prevent_a_block_with_no_coinbase_spend() -> TestResult {
    let mut source = Source::thin(40);
    source.grow(20);
    let mut live = Live::new(source.collect()).checked()?;
    let block = source.blocks.get(41).checked()?;
    assert_eq!(live.header().height, 40);
    let applied = live.apply(block, &block.header, Check::Arrived, Maturity::Unknown).checked()?;
    assert_eq!(applied.spent, 0);
    assert_eq!(live.header().height, 41);
    Ok(())
}

/// The roots tell that a block is the one its header is about - not that
/// it is a valid block. A block that pays its miner more than a block may
/// has a header in perfect order; only the node's block check finds it.
#[test]
fn a_block_no_node_would_take_is_refused_when_it_arrives() -> TestResult {
    let source = shared();
    let forged = source.forged_next();
    assert_eq!(forged.header.height, 237);
    let mut live = live_at(source, 236)?;
    assert_eq!(live.apply(&forged, &forged.header, Check::Arrived, Maturity::Unknown), Err(Rejected::Body));
    assert_eq!(live.header().height, 236);
    // the roots alone would have let it through
    assert!(live.apply(&forged, &forged.header, Check::Kept, Maturity::Unknown).is_ok());
    Ok(())
}

/// The blocks are kept in a file, and the file is believed no more than a
/// peer: at every opening its blocks are applied again under the verified
/// headers, and it ends where one does not fit.
#[test]
fn the_blocks_are_kept_and_checked_again() -> TestResult {
    let source = shared();
    let dir = Temp::new("blocks");
    let path = dir.0.join(FILE_NAME);
    let verified = |height: u64| source.blocks.get(usize::try_from(height).ok()?).map(|b| b.header.clone());
    let at_236 = picture(&live_at(source, 236)?, source);

    let (mut blocks, reopened) = Blocks::open(&dir.0, source.collect(), false, verified).checked()?;
    assert_eq!(reopened, Reopened { kept: 0, cut_bytes: 0 });
    assert!(matches!(Blocks::open(&dir.0, source.collect(), false, verified), Err(BlocksError::Busy)));
    // a block that is refused is not written
    let forged_early = source.blocks.get(212).checked()?;
    assert!(matches!(blocks.add(forged_early, &forged_early.header, maturity(source, forged_early)), Err(AddError::Rejected(Rejected::NotNext))));
    assert_eq!(blocks.file_len(), 48);
    let mut ends = vec![48u64];
    for b in source.blocks.get(211..).checked()? {
        blocks.add(b, &b.header, maturity(source, b)).checked()?;
        ends.push(blocks.file_len());
    }
    let forged = source.forged_next();
    assert!(matches!(blocks.add(&forged, &forged.header, maturity(source, &forged)), Err(AddError::Rejected(Rejected::Body))));
    let final_end = *ends.get(26).checked()?;
    assert_eq!(blocks.file_len(), final_end);
    assert_eq!(picture(blocks.live(), source), at_236);
    drop(blocks);
    let full = std::fs::read(&path).checked()?;
    assert_eq!(full.len() as u64, final_end);

    // A temporary read failure for either the body's header or its maturity
    // boundary leaves the verified body cache intact for the next attempt.
    for unreadable in [208, 216] {
        let header = |height| {
            if height == unreadable {
                return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock));
            }
            Ok(verified(height))
        };
        let attempt = Blocks::open_with_state(&dir.0, || Ok(source.collect()), false, header);
        assert!(matches!(attempt, Err(BlocksError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock));
        assert_eq!(std::fs::read(&path).checked()?, full);
    }

    // the next process has the state from the file, and can go back
    let (mut blocks, reopened) = Blocks::open(&dir.0, source.collect(), false, verified).checked()?;
    assert_eq!(reopened, Reopened { kept: 26, cut_bytes: 0 });
    assert_eq!(picture(blocks.live(), source), at_236);
    assert_eq!(blocks.live().depth(), 26);
    // any of them can be read back; nothing below or above them
    assert_eq!(blocks.base().height, 210);
    for height in [211u64, 220, 236] {
        let block = blocks.read(height).checked()?.checked()?;
        let expected = source.blocks.get(usize::try_from(height).checked()?).checked()?;
        assert_eq!(block.header, expected.header);
        assert_eq!(block.outputs(), expected.outputs());
    }
    assert!(blocks.read(210).checked()?.is_none() && blocks.read(237).checked()?.is_none() && blocks.read(0).checked()?.is_none());
    for _ in 0..6 {
        assert!(blocks.back().checked()?);
    }
    let at_230 = picture(&live_at(source, 230)?, source);
    assert_eq!(picture(blocks.live(), source), at_230);
    drop(blocks);
    let end_at_230 = *ends.get(20).checked()?;
    assert_eq!(std::fs::read(&path).checked()?, full.get(..usize::try_from(end_at_230).checked()?).checked()?, "the file went back with the state");
    let (mut blocks, reopened) = Blocks::open(&dir.0, source.collect(), false, verified).checked()?;
    assert_eq!(reopened, Reopened { kept: 20, cut_bytes: 0 });
    for b in source.blocks.get(231..).checked()? {
        blocks.add(b, &b.header, maturity(source, b)).checked()?;
    }
    drop(blocks);
    assert_eq!(std::fs::read(&path).checked()?, full);

    // a torn end; one byte of a block in the middle changed; a block and
    // one byte more: the file ends before it, and the rest is added again
    let end_at_219 = usize::try_from(*ends.get(9).checked()?).checked()?;
    let mut longer = full.get(..end_at_219).checked()?.to_vec();
    longer.push(0);
    longer.extend_from_slice(full.get(end_at_219..).checked()?);
    let end_at_218 = usize::try_from(*ends.get(8).checked()?).checked()?;
    let encoded_length = longer.get_mut(end_at_218..end_at_218.checked_add(4).checked()?).checked()?;
    let length = u32::from_be_bytes((&*encoded_length).try_into().checked()?).checked_add(1).checked()?;
    encoded_length.copy_from_slice(&length.to_be_bytes());
    let mut bent = full.clone();
    let end_at_222 = usize::try_from(*ends.get(12).checked()?).checked()?;
    *bent.get_mut(end_at_222.checked_add(150).checked()?).checked()? ^= 1;
    let cut = full.get(..full.len().checked_sub(9).checked()?).checked()?.to_vec();
    for (bytes, kept) in [(cut, 25usize), (bent, 12), (longer, 8)] {
        std::fs::write(&path, &bytes).checked()?;
        let (mut blocks, reopened) = Blocks::open(&dir.0, source.collect(), false, verified).checked()?;
        let cut_bytes = (bytes.len() as u64).checked_sub(*ends.get(kept).checked()?).checked()?;
        assert_eq!(reopened, Reopened { kept: kept as u64, cut_bytes }, "{kept} kept");
        assert_eq!(blocks.live().header().height, 210u64.checked_add(kept as u64).checked()?);
        for b in source.blocks.get(211usize.checked_add(kept).checked()?..).checked()? {
            blocks.add(b, &b.header, maturity(source, b)).checked()?;
        }
        drop(blocks);
        assert_eq!(std::fs::read(&path).checked()?, full);
    }

    // The verified chain has changed while the program was not running:
    // from 231 on it has other headers, or none. The file ends at 230.
    let other = source.forged_next().header;
    for changed in [Some(other), None] {
        std::fs::write(&path, &full).checked()?;
        let moved = |height: u64| if height >= 231 { changed.clone() } else { verified(height) };
        let (blocks, reopened) = Blocks::open(&dir.0, source.collect(), false, moved).checked()?;
        assert_eq!(reopened, Reopened { kept: 20, cut_bytes: final_end.checked_sub(end_at_230).checked()? });
        assert_eq!(picture(blocks.live(), source), at_230);
    }

    // a file that is not a file of blocks is never written over; a file
    // for another archive header only when told to start over
    std::fs::write(&path, b"somebody else's notes, longer than a start of ours would be").checked()?;
    assert!(matches!(Blocks::open(&dir.0, source.collect(), true, verified), Err(BlocksError::NotOurs)));
    std::fs::write(&path, &full).checked()?;
    let mut elsewhere = source.collect();
    elsewhere.header = source.blocks.get(209).checked()?.header.clone();
    match Blocks::open(&dir.0, elsewhere, false, verified) {
        Err(BlocksError::Other(height, hash)) => assert_eq!((height, hash), (210, source.blocks.get(210).checked()?.header.hash())),
        _ => return Err(TestFailure::new("the file must be for another archive header")),
    }
    assert_eq!(std::fs::read(&path).checked()?, full);
    let mut elsewhere = source.collect();
    elsewhere.header = source.blocks.get(209).checked()?.header.clone();
    let (blocks, reopened) = Blocks::open(&dir.0, elsewhere, true, verified).checked()?;
    assert_eq!((reopened, blocks.file_len()), (Reopened { kept: 0, cut_bytes: 0 }, 48));
    Ok(())
}

/// 0.4.9A: the accumulator kept in chunks is a faster way to the same root.
/// If it is lost or wrong, the node's own accumulator decides: valid blocks
/// are still applied and the roots are the chain's; a block that does not
/// fit is still refused.
#[test]
fn a_faulty_accumulator_costs_time_not_blocks() -> TestResult {
    let source = shared();
    let mut live = live_at(source, 220)?;
    live.spoil_accumulator();
    for b in source.blocks.get(221..=230).checked()? {
        live.apply(b, &b.header, Check::Kept, maturity(source, b)).checked()?;
    }
    assert_eq!(picture(&live, source), picture(&live_at(source, 230)?, source));
    live.spoil_accumulator();
    let wrong = source.blocks.get(232).checked()?;
    assert_eq!(live.apply(wrong, &wrong.header, Check::Kept, maturity(source, wrong)), Err(Rejected::NotNext));
    let next = source.blocks.get(231).checked()?;
    let mut other = next.clone();
    other.body.outputs.first_mut().checked()?.identifier.commit = source.blocks.get(236).checked()?.outputs().first().checked()?.commitment();
    assert_eq!(live.apply(&other, &next.header, Check::Kept, maturity(source, next)), Err(Rejected::Roots));
    live.apply(next, &next.header, Check::Kept, maturity(source, next)).checked()?;
    assert_eq!(picture(&live, source), picture(&live_at(source, 231)?, source));
    Ok(())
}

/// Block 223 with the commitment of one of its outputs replaced by that of
/// an output made later (at 236), so that nothing but the root of the
/// outputs tells.
/// A state collected later at a newer archive header takes the blocks
/// above it over from the file that led there from the older one: the
/// same state results, the blocks are in the new file, and a restart
/// finds them there.
#[test]
fn a_newer_state_takes_over_the_blocks_that_follow_it() -> TestResult {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let mut source = Source::thin(40);
    let old_base = source.archive().height;
    let (old_state, older_again) = (source.collect(), source.collect());
    source.grow(27);
    let new_base = source.archive().height;
    assert!(new_base > old_base && new_base < 67, "{old_base} {new_base}");
    let headers = source.headers();
    let verified = |height: u64| headers.get(usize::try_from(height).ok()?).cloned();
    let read = |height: u64| Ok(verified(height));

    let (old_dir, new_dir) = (Temp::new("carry-old"), Temp::new("carry-new"));
    let (mut old, _) = Blocks::open(&old_dir.0, old_state, false, verified).checked()?;
    for b in source.blocks.iter().filter(|b| b.header.height > old_base) {
        old.add(b, &b.header, Maturity::at(b.header.height, verified)).checked()?;
    }
    assert_eq!(old.live().header().height, 67);

    let (mut new, _) = Blocks::open(&new_dir.0, source.collect(), false, verified).checked()?;
    assert_eq!(new.base().height, new_base);
    // a few at a time, as the program does between its other work
    let mut calls = 0;
    while !new.carry_from(&mut old, 5, read).checked()? {
        calls += 1;
        assert!(calls < 20);
    }
    assert!(calls >= 1);
    assert_eq!(new.live().header(), old.live().header());
    assert_eq!((new.live().roots(), new.live().unspent_count()), (old.live().roots(), old.live().unspent_count()));
    for height in new_base + 1..=67 {
        assert_eq!(new.read(height).checked()?.checked()?.hash(), old.read(height).checked()?.checked()?.hash());
    }
    assert!(new.read(new_base).checked()?.is_none(), "the archive block itself is not kept");
    // once level, there is nothing more to take
    assert!(new.carry_from(&mut old, 5, read).checked()?);
    let roots = new.live().roots();
    drop(new);
    let (new, reopened) = Blocks::open(&new_dir.0, source.collect(), false, verified).checked()?;
    assert_eq!(reopened, Reopened { kept: 67 - new_base, cut_bytes: 0 });
    assert_eq!(new.live().roots(), roots);

    // A file whose blocks begin above this state has nothing that follows
    // it: refused, and nothing is written. One that is behind gives nothing.
    let (lag_dir, empty_dir) = (Temp::new("carry-lagging"), Temp::new("carry-empty"));
    let (mut lagging, _) = Blocks::open(&lag_dir.0, older_again, false, verified).checked()?;
    let (mut empty, _) = Blocks::open(&empty_dir.0, source.collect(), false, verified).checked()?;
    assert!(matches!(lagging.carry_from(&mut empty, 5, read), Err(AddError::Rejected(Rejected::NotNext))));
    assert_eq!(lagging.file_len(), 48);
    assert!(matches!(old.carry_from(&mut empty, 5, read), Ok(false)));
    Ok(())
}

fn swapped_output(source: &Source) -> TestResult<Block> {
    let mut block = source.blocks.get(223).checked()?.clone();
    let later = source.blocks.get(236).checked()?.outputs().first().checked()?.commitment();
    let output = block.body.outputs.first_mut().checked()?;
    output.identifier.commit = later;
    Ok(block)
}

/// 0.4.9A: a file of blocks whose block 223 had an output swapped - its
/// sizes, range proofs and kernels fit, only the root of the outputs tells:
/// the start ends the file before 223 and the rest is added again.
#[test]
fn a_file_with_a_swapped_output_is_cut_where_it_was_swapped() -> TestResult {
    let source = shared();
    let dir = Temp::new("swapped");
    let path = dir.0.join(FILE_NAME);
    let verified = |height: u64| source.blocks.get(usize::try_from(height).ok()?).map(|b| b.header.clone());
    let (mut blocks, _) = Blocks::open(&dir.0, source.collect(), false, verified).checked()?;
    let mut ends = vec![48u64];
    for b in source.blocks.get(211..).checked()? {
        blocks.add(b, &b.header, maturity(source, b)).checked()?;
        ends.push(blocks.file_len());
    }
    drop(blocks);
    let full = std::fs::read(&path).checked()?;
    let swapped = grin_core::ser::ser_vec(&swapped_output(source)?, grin_core::ser::ProtocolVersion::local()).checked()?;
    let (start, end) = (usize::try_from(*ends.get(12).checked()?).checked()?, usize::try_from(*ends.get(13).checked()?).checked()?);
    let mut bytes = full.get(..start).checked()?.to_vec();
    bytes.extend_from_slice(&u32::try_from(swapped.len()).checked()?.to_be_bytes());
    bytes.extend_from_slice(&swapped);
    bytes.extend_from_slice(full.get(end..).checked()?);
    std::fs::write(&path, &bytes).checked()?;
    let (mut blocks, reopened) = Blocks::open(&dir.0, source.collect(), false, verified).checked()?;
    assert_eq!(reopened.kept, 12);
    assert_eq!(blocks.live().header().height, 222);
    assert_eq!(picture(blocks.live(), source), picture(&live_at(source, 222)?, source));
    for b in source.blocks.get(223..).checked()? {
        blocks.add(b, &b.header, maturity(source, b)).checked()?;
    }
    drop(blocks);
    assert_eq!(std::fs::read(&path).checked()?, full);
    Ok(())
}

/// The range proofs of the unspent outputs, segment by segment, under the
/// root of the rangeproof MMR in the header: every unspent output has its
/// proof, no spent one has, and a segment with a proof changed is refused.
/// The bitmap they are checked with may be one carried forward by blocks
/// and looked back at, not only one collected.
#[test]
fn the_range_proofs_of_unspent_outputs_are_given_out() -> TestResult {
    use fly_chain_state::archive::{rangeproof_segments, rangeproofs_of, Refused};
    use grin_core::core::SegmentIdentifier;
    let source = shared();
    let archive = source.archive();
    let segmenter = source.chain.segmenter().checked()?;
    // the bitmap at the archive header, from a state that has moved on
    let live = live_at(source, 236)?;
    let bitmap = live.bitmap_at(210).checked()?;
    let segments = rangeproof_segments(&archive);
    assert!(segments >= 2);
    let cut = |idx| segmenter.rangeproof_segment(SegmentIdentifier { height: 11, idx }).checked();
    let mut found = std::collections::BTreeMap::new();
    for idx in 0..segments {
        for (pos, proof) in rangeproofs_of(cut(idx)?, &archive, &bitmap).checked()? {
            assert!(found.insert(pos, proof).is_none());
        }
    }
    // exactly the outputs unspent at the archive header, each with the
    // proof it has in its block
    let at_210 = live_at(source, 210)?;
    let expected = at_210.unspent_between(0, u64::MAX);
    assert_eq!(found.keys().copied().collect::<Vec<u64>>(), expected.iter().map(|(pos, _, _)| *pos).collect::<Vec<u64>>());
    let in_blocks: std::collections::HashMap<[u8; 33], _> = source.blocks.iter().flat_map(|b| b.outputs().iter().map(|o| (o.commitment().0, o.proof()))).collect();
    for (pos, commitment, _) in &expected {
        assert!(found.get(pos).checked()? == in_blocks.get(commitment).checked()?, "the proof at {pos}");
    }
    // one proof changed; the bitmap of another height; a segment there is not
    let (id, hash_pos, hashes, leaf_pos, mut leaves, proof) = cut(1)?.parts();
    leaves.last_mut().checked()?.proof[9] ^= 1;
    let bent = grin_core::core::Segment::from_parts(id, hash_pos, hashes, leaf_pos, leaves, proof);
    assert_eq!(rangeproofs_of(bent, &archive, &bitmap).err(), Some(Refused::Invalid));
    // With another bitmap - the tip's - the check reads other leaves. This
    // node has pruned nothing and sent them all, so the segment passes; and
    // whatever is given out is still the proof at that position, bound to
    // the header's root. (A node that has pruned sends what the bitmap of
    // its archive header calls for, and only that bitmap fits.)
    let by_position: std::collections::HashMap<u64, [u8; 33]> = live.unspent_between(0, u64::MAX).into_iter().map(|(pos, commitment, _)| (pos, commitment)).collect();
    assert!(!rangeproofs_of(cut(1)?, &archive, live.bitmap()).checked()?.is_empty());
    for (pos, proof) in rangeproofs_of(cut(1)?, &archive, live.bitmap()).checked()? {
        let commitment = by_position.get(&pos).checked()?;
        assert!(&proof == in_blocks.get(commitment).checked()?, "the proof at {pos}");
    }
    let beyond = grin_core::core::Segment::from_parts(SegmentIdentifier { height: 11, idx: segments }, vec![], vec![], vec![], Vec::new(), cut(1)?.parts().5);
    assert_eq!(rangeproofs_of(beyond, &archive, &bitmap).err(), Some(Refused::NotWanted));
    // a segment of another height is not one of the pieces
    let (_, hash_pos, hashes, leaf_pos, leaves, proof) = cut(0)?.parts();
    let short = grin_core::core::Segment::from_parts(SegmentIdentifier { height: 10, idx: 0 }, hash_pos, hashes, leaf_pos, leaves, proof);
    assert_eq!(rangeproofs_of(short, &archive, &bitmap).err(), Some(Refused::NotWanted));
    // A segment that carries, after its own leaves, a leaf of the next
    // segment - an unspent output's position, with a proof that is not
    // that output's. The check does not read it. Whatever becomes of the
    // segment, that leaf is not given out.
    let (first_of_next, _) = cut(1)?.segment_pos_range(archive.output_mmr_size);
    let (foreign_pos, _, _) = *at_210.unspent_between(first_of_next, u64::MAX).first().checked()?;
    let (id, hash_pos, hashes, mut leaf_pos, mut leaves, proof) = cut(0)?.parts();
    leaf_pos.push(foreign_pos);
    leaves.push(*leaves.first().checked()?);
    let padded = grin_core::core::Segment::from_parts(id, hash_pos, hashes, leaf_pos, leaves, proof);
    match rangeproofs_of(padded, &archive, &bitmap) {
        Ok(given) => {
            assert!(given.iter().all(|(pos, _)| *pos != foreign_pos), "a leaf the check did not bind was given out");
            assert_eq!(given, rangeproofs_of(cut(0)?, &archive, &bitmap).checked()?);
        }
        Err(refused) => assert_eq!(refused, Refused::Invalid),
    }
    Ok(())
}

/// The state transition checks the sizes of its reconstructed trees even
/// when both copies of the header carry the same inconsistent metadata.
#[test]
fn reconstructed_kernel_size_is_checked_before_publication() -> Result<(), &'static str> {
    let source = shared();
    let mut live = Live::new(source.collect()).ok_or("fixture archive")?;
    let height = live.header().height;
    let mut next = source.blocks.iter()
        .find(|block| height.checked_add(1) == Some(block.header.height))
        .cloned().ok_or("fixture successor")?;
    next.header.kernel_mmr_size = next.header.kernel_mmr_size.checked_add(1).ok_or("fixture size")?;
    let before = picture(&live, source);
    assert_eq!(live.apply(&next, &next.header, Check::Arrived, maturity(source, &next)), Err(Rejected::Roots));
    assert_eq!(picture(&live, source), before);
    Ok(())
}

/// Independent proof checks plus ordered application must agree with Grin's
/// synchronous path, including mutations that change inputs and live roots.
#[test]
fn receipts_and_sequential_validation_agree_on_damaged_bodies() -> TestResult {
    use fly_chain_state::blocks::BodyReceipt;
    use grin_core::ser::{self, ProtocolVersion};
    let source = shared();
    let good = source.blocks.get(230).checked()?;
    let prev = source.blocks.get(229).checked()?;
    let directory = Temp::new("receipt-corpus");
    let verified = |h| source.blocks.get(usize::try_from(h).ok()?).map(|b| b.header.clone());
    let (mut blocks, _) = Blocks::open(&directory.0, source.collect(), false, verified).checked()?;
    for b in source.blocks.get(211..230).checked()? {
        blocks.add(b, &b.header, maturity(source, b)).checked()?;
    }
    let mut sequential = live_at(source, 229)?;
    let mut bad_rp = good.clone();
    *bad_rp.body.outputs.first_mut().checked()?.proof.proof.get_mut(30).checked()? ^= 1;
    let mut bad_sig = good.clone();
    bad_sig.body.kernels.first_mut().checked()?.excess_sig = prev.kernels().first().checked()?.excess_sig;
    let omitted = with_inputs(good, |inputs| { inputs.pop().checked()?; Ok(()) })?;
    let added = with_inputs(good, |inputs| {
        inputs.push(grin_core::core::CommitWrapper::from(prev.outputs().first().checked()?.commitment()));
        inputs.sort_unstable();
        Ok(())
    })?;
    for (b, valid, must_fail_in_worker) in [
        (&bad_rp, false, true), (&bad_sig, false, true), (&added, false, false),
        (&omitted, false, false), (good, true, false)
    ] {
        let bytes = ser::ser_vec(b, ProtocolVersion::local()).checked()?;
        let receipt = BodyReceipt::verify(&bytes, &good.header, prev.header.clone());
        if must_fail_in_worker {assert!(receipt.is_err(), "invalid proof left independent verification");}
        assert_eq!(sequential.apply(b, &good.header, Check::Arrived, maturity(source, good)).is_ok(), valid);
        assert_eq!(receipt.is_ok_and(|r|blocks.add_received(&bytes, r, &good.header, maturity(source, good)).is_ok()), valid);
        assert_eq!(picture(blocks.live(),source), picture(&sequential,source));
    }
    Ok(())
}
