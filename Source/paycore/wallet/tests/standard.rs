//! ADR-075: every new output takes a standard key `m/0/0/n` drawn at random,
//! which grin-wallet finds with the same words. The counter of the standard
//! keys stays: it tells whether another wallet of these words counts them.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};
#[path = "support/chain.rs"]
mod chain;
#[path = "support/signing.rs"]
mod signing;
use chain::{create, id, kc, net, open, parse, root, Chain, C, MATURITY};
use signing::FixtureSigning;

use fly_paycore_keys::ledger::legacy_after_search;
use fly_paycore_keys::path::KeyPath;
use fly_paycore_keys::scan::rewind;
use fly_paycore_store::sim::{DataLoss, Fault, Reboot, Sim};
use fly_paycore_wallet::{Advance, CoreError};

const GRIN: u64 = 1_000_000_000;

/// Plain outputs for `seed` on stateless paths: they move no counter, unlike
/// those of `Chain::fund`.
fn fund(chain: &mut Chain, wallets: &mut [&mut C], seed: u8, values: &[u64]) -> TestResult {
    let mut keys = vec![];
    for _ in values {
        chain.legacy = chain.legacy.checked_add(1).checked()?;
        keys.push(KeyPath::stateless(0, chain.legacy, 7, 7).checked()?);
    }
    chain.fund_on(wallets, seed, values, &keys)?;
    Ok(())
}

/// The paths of the outputs of `tx` that the words `seed` open, as anyone
/// with those words (grin-wallet included) finds them in the range proofs.
fn paths(tx: &[u8], seed: u8) -> TestResult<Vec<KeyPath>> {
    let k = kc(seed)?;
    let mut out = vec![];
    for o in parse(tx)?.outputs() {
        if let Some(found) = rewind(&k, o.commitment(), o.proof).checked()? {
            out.push(found.path.checked()?);
        }
    }
    Ok(out)
}

fn std_path(index: u32) -> KeyPath {
    KeyPath::Legacy { account: 0, index }
}

/// One output, on a standard key that was drawn.
fn drawn(tx: &[u8], seed: u8) -> TestResult<KeyPath> {
    let found = paths(tx, seed)?;
    let [path] = found.as_slice() else { return Err(format!("{found:?}")).checked() };
    assert!(path.is_drawn() && !path.is_automatic(), "{path:?}");
    Ok(*path)
}

fn pair(sa: &Sim, sb: &Sim) -> TestResult<(C, C, Chain)> {
    net();
    let mut a = create(sa, 1)?;
    let mut b = create(sb, 2)?;
    let mut chain = Chain::new();
    fund(&mut chain, &mut [&mut a, &mut b], 1, &[5 * GRIN, 4 * GRIN, 3 * GRIN])?;
    fund(&mut chain, &mut [&mut a, &mut b], 2, &[2 * GRIN])?;
    chain.empty(&mut [&mut a, &mut b], MATURITY)?;
    Ok((a, b, chain))
}

/// Every way of making an output takes a drawn standard key, a new one each
/// time: change of a send, a received payment, an issued invoice, change of a
/// paid invoice. No counter is needed for it, and
/// none moves. The journal replays to the same state.
#[test]
fn every_new_output_takes_a_drawn_standard_key() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, mut chain) = pair(&sa, &sb)?;
    assert_eq!(a.branches().legacy_next(), None);
    b.standard_keys_from(0).checked()?;
    let mut seen = vec![];

    let p = a.send_prepare(GRIN, 0).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    seen.push(drawn(&fin.tx, 1)?);
    seen.push(drawn(&fin.tx, 2)?);

    let (sid, i1) = b.invoice_issue(GRIN / 2, None).checked()?;
    let tip = a.tip();
    let (_, i2) = a.invoice_pay_agreed_if_current(&i1, GRIN / 2, u64::MAX, tip, || true).checked()?;
    let inv = b.invoice_finalize(&sid, &i2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &inv.tx)?;
    chain.empty(&mut [&mut a, &mut b], MATURITY)?;
    seen.push(drawn(&inv.tx, 1)?);
    seen.push(drawn(&inv.tx, 2)?);
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 4, "no key twice");
    assert_eq!((a.branches().legacy_next(), b.branches().legacy_next()), (None, Some(0)), "no counter moved");
    assert!(!b.standard_keys_used_elsewhere());
    assert_eq!(b.balance().spendable, 2 * GRIN + GRIN + GRIN / 2);

    // reopening, the snapshot, replay
    let before = (a.balance(), a.unspent(), a.branches().clone());
    drop(a);
    let (mut a, _) = open(&sa, 1)?;
    assert_eq!((a.balance(), a.unspent(), a.branches().clone()), before);
    a.checkpoint().checked()?;
    drop(a);
    let (a, _) = open(&sa, 1)?;
    assert_eq!((a.balance(), a.unspent(), a.branches().clone()), before);
    let replay = {
        let c = Sim::new();
        c.restore_disk(&sa.disk_image());
        c.set_guard_value(sa.guard_value());
        C::replay_state(c.dir(), c.guard(), &root(), id()).checked()?
    };
    assert!(replay == a.state_bytes().checked()?, "replay and the open wallet differ");
    Ok(())
}

/// Another wallet of the same words is noticed by its drawn keys as well: they
/// are in no record here. The wallet's own payments are not mistaken for it.
#[test]
fn a_second_wallet_of_the_same_words_is_noticed() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, mut chain) = pair(&sa, &sb)?;
    let p = a.send_prepare(GRIN, 0).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    // money received unattended has no record, and that is as it should be
    let automatic = KeyPath::Legacy { account: 0, index: 0x1234_5678 };
    assert!(automatic.is_automatic());
    chain.fund_on(&mut [&mut a], 1, &[GRIN], &[automatic])?;
    assert!(!a.standard_keys_used_elsewhere() && !b.standard_keys_used_elsewhere());
    let other = KeyPath::standard_random(0).map_err(|e| format!("{e:?}")).checked()?;
    chain.fund_on(&mut [&mut a], 1, &[GRIN], &[other])?;
    assert!(a.standard_keys_used_elsewhere());
    Ok(())
}

/// Two wallets of the same words, and one made again from an older copy, never
/// give out the same key: the numbers do not depend on what they remember.
#[test]
fn wallets_of_the_same_words_do_not_meet_on_a_key() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, _chain) = pair(&sa, &sb)?;
    a.standard_keys_from(0).checked()?;
    let image = sa.disk_image();
    let mut seen = vec![];
    for round in 0..4 {
        let p = a.send_prepare(GRIN / 2, 0).checked()?;
        let s2 = b.receive_draft(&p.s1, None).checked()?;
        let fin = a.send_finalize(&p.op, &s2).checked()?;
        seen.push(drawn(&fin.tx, 1)?);
        drop(a);
        // the copy knows nothing of the payment just made
        sa.restore_disk(&image);
        let (again, report) = open(&sa, 1)?;
        assert!(report.recovered, "round {round}");
        a = again;
    }
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 4);
    Ok(())
}

/// The counter is not made known while the search for old outputs runs.
#[test]
fn the_counter_waits_for_the_search() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, _b, _chain) = pair(&sa, &sb)?;
    a.old_search_start().checked()?;
    let tail = a.journal_tail();
    assert!(matches!(a.standard_keys_from(0), Err(CoreError::Refused(_))));
    assert_eq!(a.journal_tail(), tail, "a refusal writes nothing");
    assert_eq!(a.branches().legacy_next(), None);
    Ok(())
}

/// A wallet of 0.5.2B (no counter) or a restore: at the top of the chain,
/// with no search under way, the counter starts past the highest standard
/// key of the seed seen, with the margin; while the search runs it waits.
#[test]
fn the_counter_settles_past_what_the_words_were_given() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, mut chain) = pair(&sa, &sb)?;
    // nothing standard seen: the margin alone
    assert!(b.standard_keys_settle().checked()?);
    assert_eq!(b.branches().legacy_next(), Some(legacy_after_search(None)));
    assert!(!b.standard_keys_settle().checked()?, "once only");

    // grin-wallet gave these words m/0/0/7 and m/0/0/41 (spent or not, both count)
    chain.fund_on(&mut [&mut a], 1, &[GRIN, GRIN], &[std_path(7), std_path(41)])?;
    a.old_search_start().checked()?;
    assert!(!a.standard_keys_settle().checked()?, "not while the search runs");
    assert_eq!(a.branches().legacy_next(), None);
    let fresh = Sim::new();
    let mut c = create(&fresh, 1)?;
    let mut chain2 = Chain::new();
    assert!(!c.standard_keys_settle().checked()?, "no tip yet");
    chain2.fund_on(&mut [&mut c], 1, &[GRIN, GRIN], &[std_path(7), std_path(41)])?;
    assert!(c.standard_keys_settle().checked()?);
    assert_eq!(c.branches().legacy_next(), Some(42 + fly_paycore_keys::ledger::LEGACY_MARGIN));
    drop(c);
    let (c, _) = open(&fresh, 1)?;
    assert_eq!(c.branches().legacy_next(), Some(42 + fly_paycore_keys::ledger::LEGACY_MARGIN));
    Ok(())
}

/// The same words hand out standard keys elsewhere: an output on the chain
/// at or above the counter moves it past that key, with the margin. Own
/// outputs, below the counter, move nothing.
#[test]
fn standard_keys_used_elsewhere_move_the_counter() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, mut chain) = pair(&sa, &sb)?;
    a.standard_keys_from(0).checked()?;
    b.standard_keys_from(0).checked()?;
    let p = a.send_prepare(GRIN, 0).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    assert_eq!(a.branches().legacy_next(), Some(0), "its own change moves nothing");
    // another device with the same words used m/0/0/1 and m/0/0/5
    chain.fund_on(&mut [&mut a], 1, &[GRIN, GRIN], &[std_path(1), std_path(5)])?;
    assert_eq!(a.branches().legacy_next(), Some(legacy_after_search(Some(5))));
    let p = a.send_prepare(GRIN, 0).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    drawn(&fin.tx, 1)?;
    Ok(())
}

/// The machine stops at any write while a block shows a standard key used
/// elsewhere: once the block is taken, the counter is past that key.
#[test]
fn a_stop_between_a_block_and_the_counter_is_made_good_at_opening() -> TestResult {
    let mut taken = 0;
    for write in 0..60 {
        let (sa, sb) = (Sim::new(), Sim::new());
        let (mut a, _b, mut chain) = pair(&sa, &sb)?;
        a.standard_keys_from(0).checked()?;
        let before = a.tip_height();
        sa.set_fault(Some(Fault::CrashBefore(sa.ops() + write)));
        let done = chain.fund_on(&mut [&mut a], 1, &[GRIN], &[std_path(0)]);
        drop(a);
        if !sa.crashed() {
            assert!(done.is_ok() && taken > 0, "no stop after the block was tried");
            return Ok(());
        }
        sa.reboot(Reboot { data: DataLoss::LoseAll, keep_dir_changes: true });
        let (a, _) = open(&sa, 1)?;
        if a.tip_height() != before {
            taken += 1;
            assert_eq!(a.branches().legacy_next(), Some(legacy_after_search(Some(0))), "write {write}");
        }
    }
    panic!("the block was never taken whole")
}

/// Step 4: the wallet's own choice of inputs spends first what other
/// wallets cannot see, the largest first, and the standard outputs last;
/// the outputs list says which are which.
#[test]
fn outputs_seen_only_by_grinsight_are_spent_first() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, mut chain) = pair(&sa, &sb)?;
    // pair() gave a three stateless outputs (5, 4, 3) and b one; add a large standard one to a
    chain.fund_on(&mut [&mut a, &mut b], 1, &[20 * GRIN], &[std_path(9)])?;
    chain.empty(&mut [&mut a, &mut b], MATURITY)?;
    a.standard_keys_from(0).checked()?;
    b.standard_keys_settle().checked()?;
    let standard: Vec<_> = a.outputs().into_iter().filter(|o| o.main_account == Some(true)).map(|o| o.value).collect();
    assert_eq!(standard, [20 * GRIN]);
    assert_eq!(a.outputs().iter().filter(|o| o.main_account == Some(false)).count(), 3);
    // 6 GRIN: the stateless 5 and 4, not the standard 20 that alone would do
    let p = a.send_prepare(6 * GRIN, 0).checked()?;
    let held: Vec<u64> = a.outputs().into_iter().filter(|o| o.reserved).map(|o| o.value).collect();
    assert_eq!(held, [5 * GRIN, 4 * GRIN]);
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    chain.empty(&mut [&mut a, &mut b], MATURITY)?;
    // the change came back on a standard key; the stateless 3 goes before the standard ones
    let p = a.send_prepare(GRIN, 0).checked()?;
    let held: Vec<(u64, Option<bool>)> = a.outputs().into_iter().filter(|o| o.reserved).map(|o| (o.value, o.main_account)).collect();
    assert_eq!(held, [(3 * GRIN, Some(false))]);
    a.send_cancel(&p.op).checked()?;
    assert!(a.standard_keys_ready());
    Ok(())
}

/// 0.5.2B-ref: money of these words spent by no payment of this wallet (the
/// same words in grin-wallet) is listed by its block; money its own payments
/// spent is not.
#[test]
fn money_spent_elsewhere_is_listed_by_block() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, mut chain) = pair(&sa, &sb)?;
    assert!(a.spent_elsewhere().is_empty());
    // its own payment: not listed
    let p = a.send_prepare(GRIN, 0).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    assert!(a.spent_elsewhere().is_empty(), "its own payment is not spent elsewhere");
    // two outputs spent in one block by a transaction this wallet never made
    let left: Vec<([u8; 33], u64)> = a.unspent().into_iter().filter(|(_, v)| *v == 3 * GRIN || *v == 4 * GRIN).collect();
    assert_eq!(left.len(), 2);
    let mut spend = Advance::default();
    spend.inputs = left.iter().map(|(c, _)| grin_util::secp::pedersen::Commitment::from_vec(c.to_vec())).collect();
    chain.block(&mut spend)?;
    a.chain_advance(&spend).checked()?;
    assert_eq!(a.spent_elsewhere(), [(chain.height, 7 * GRIN, 2)]);
    drop(a);
    let (a, _) = open(&sa, 1)?;
    assert_eq!(a.spent_elsewhere(), [(chain.height, 7 * GRIN, 2)]);
    Ok(())
}

/// Words that another wallet gave standard keys
/// far above 65535 (m/0/0/27231054 was seen). Those indexes are the other
/// wallet's range and do not move the counter: it starts below, so the wallet
/// can collect such outputs onto a standard key of its own, pay with change,
/// and is not stopped when one more such output comes. Before, the counter
/// stood at its ceiling at once and every new output was refused.
#[test]
fn standard_keys_far_above_the_ceiling_do_not_use_up_the_counter() -> TestResult {
    net();
    let sim = Sim::new();
    let mut c = create(&sim, 1)?;
    let mut chain = Chain::new();
    chain.fund_on(&mut [&mut c], 1, &[10 * GRIN, 5 * GRIN], &[std_path(27_231_052), std_path(27_231_054)])?;
    chain.empty(&mut [&mut c], MATURITY)?;
    assert!(c.standard_keys_settle().checked()?);
    assert_eq!(c.balance().spendable, 15 * GRIN, "the money is seen and spendable");
    let first = legacy_after_search(None);
    assert_eq!(c.branches().legacy_next(), Some(first), "the counter starts below, with the margin alone");

    // collected into one: the wallet pays itself, the new output is on a drawn standard key
    let (p, amount, fee, count) = c.collect_prepare(None, false, 100).checked()?;
    assert_eq!((count, amount + fee), (2, 15 * GRIN));
    let s2 = c.receive_draft(&p.s1, None).checked()?;
    let fin = c.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut c], &fin.tx)?;
    chain.empty(&mut [&mut c], MATURITY)?;
    drawn(&fin.tx, 1)?;
    let next = c.branches().legacy_next();
    assert_eq!(c.balance().spendable, amount);

    // the other wallet hands out one more key up there: nothing moves here
    chain.fund_on(&mut [&mut c], 1, &[GRIN], &[std_path(27_231_060)])?;
    assert_eq!(c.branches().legacy_next(), next);
    assert!(!c.standard_keys_used_elsewhere());

    // a payment with change: the change takes the next standard key
    let other = Sim::new();
    let mut b = create(&other, 2)?;
    let mut chain_b = Chain::new();
    chain_b.empty(&mut [&mut b], 1)?;
    let p = c.send_prepare(GRIN, 0).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = c.send_finalize(&p.op, &s2).checked()?;
    drawn(&fin.tx, 1)?;

    // low and high keys together: the counter goes past the low one only
    let mixed = Sim::new();
    let mut d = create(&mixed, 1)?;
    let mut chain_d = Chain::new();
    chain_d.fund_on(&mut [&mut d], 1, &[GRIN, GRIN], &[std_path(7), std_path(27_231_054)])?;
    assert!(d.standard_keys_settle().checked()?);
    assert_eq!(d.branches().legacy_next(), Some(legacy_after_search(Some(7))));
    Ok(())
}

/// Replies without a record take their numbers from blocks written down first:
/// none comes twice, also after a restart, and without the record there is no reply.
#[test]
fn unrecorded_replies_never_take_a_number_twice() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, _chain) = pair(&sa, &sb)?;
    b.set_auto_receive(true, true).checked()?;
    let s1 = a.send_prepare(GRIN, 0).checked()?.s1;
    let mut seen = vec![];
    for opening in 1..=3u64 {
        // as a write cut short by a power loss leaves it
        if let Some(mut file) = sb.file("automatic-keys") {
            file.extend_from_slice(&[1, 2, 3]);
            sb.set_file("automatic-keys", &file);
        }
        for _ in 0..3 { seen.push(b.receive_stateless_with_output(&s1, 0).checked()?.1); }
        assert_eq!(sb.file("automatic-keys").checked()?.len() as u64, 8 * opening, "a block for each opening");
        drop(b);
        b = open(&sb, 2)?.0;
    }
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 9);
    sb.set_fault(Some(Fault::Fail(sb.ops())));
    assert!(matches!(b.receive_stateless_with_output(&s1, 0), Err(CoreError::Refused(_))));
    sb.set_fault(None);
    assert!(b.receive_stateless_with_output(&s1, 0).is_ok());
    Ok(())
}

/// A coin that was spent and appears again with the same key and amount can be
/// taken by the old transaction. The wallet says so, spends it first, and a
/// reorganisation takes the word back.
#[test]
fn a_spent_coin_that_comes_back_is_told_and_spent_first() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, mut chain) = pair(&sa, &sb)?;
    let key = KeyPath::Legacy { account: 0, index: 0x1234_5678 };
    let coin = *chain.fund_on(&mut [&mut a, &mut b], 1, &[GRIN], &[key])?.first().checked()?;
    chain.empty(&mut [&mut a, &mut b], MATURITY)?;
    let mut spend = Advance { inputs: vec![coin], ..Advance::default() };
    chain.block(&mut spend)?;
    for w in [&mut a, &mut b] { w.chain_advance(&spend).checked()?; }
    assert!(!a.coin_returned());
    let before = a.tip_height().checked()?;
    chain.fund_on(&mut [&mut a, &mut b], 1, &[GRIN], &[key])?;
    assert!(a.coin_returned() && !b.coin_returned());
    drop(a);
    let (mut a, _) = open(&sa, 1)?;
    assert!(a.coin_returned(), "kept in the journal");
    a.checkpoint().checked()?;
    drop(a);
    let (mut a, _) = open(&sa, 1)?;
    assert!(a.coin_returned(), "and in its snapshot");
    // larger coins are there, this one goes first
    let p = a.send_prepare(GRIN / 2, 0).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    let spent = chain.advance_of(&fin.tx)?;
    assert!(spent.inputs.contains(&coin));
    a.chain_advance(&spent).checked()?;
    assert!(!a.coin_returned());
    let mut copy = a.transfer_snapshot(|_| None, std::iter::empty()).checked()?;
    a.chain_rollback(before).checked()?;
    assert!(!a.coin_returned());
    // A wallet made from a copy knows it as well.
    assert!(copy.spent_before.iter().any(|c| c.commit == grin_util::ToHex::to_hex(&coin.0.to_vec())));
    // It holds so many of them and not one more.
    let kept = copy.spent_before.len();
    let mut number = 0u32;
    while copy.spent_before.len() < fly_paycore_wallet::transfer::MAX_SPENT_COINS {
        number += 1;
        copy.spent_before.push(fly_paycore_wallet::transfer::SpentCoin {
            commit: format!("{number:066x}"), key: "00".repeat(17), amount: 1, pos: 1, returned: false,
        });
    }
    assert_eq!((copy.spent_before.len(), copy.validate()), (16_384, Ok(())));
    let more = copy.spent_before.last().cloned().map(|last| fly_paycore_wallet::transfer::SpentCoin { commit: "ff".repeat(33), ..last });
    copy.spent_before.extend(more);
    assert!(copy.validate().is_err());
    copy.spent_before.truncate(kept);
    let sc = Sim::new();
    let mut c = create(&sc, 1)?;
    c.transfer_restore(&copy).checked()?;
    drop(c);
    let (mut c, _) = open(&sc, 1)?;
    assert!(c.outputs().is_empty() && c.unrecorded_outputs().is_empty() && !c.coin_returned());
    c.chain_reanchor(chain.height, [0xAA; 32]).checked()?;
    // Begun anew at another block the wallet shows nothing of it, and still
    // knows it when it comes back.
    let shown = a.outputs().len();
    a.chain_reanchor(chain.height, [0xAA; 32]).checked()?;
    assert!(shown > 0 && a.outputs().is_empty() && a.unrecorded_outputs().is_empty() && !a.coin_returned());
    drop(a);
    let (mut a, _) = open(&sa, 1)?;
    chain.fund_on(&mut [&mut a, &mut c], 1, &[GRIN], &[key])?;
    assert!(a.coin_returned() && c.coin_returned());
    Ok(())
}

/// A copy of the wallet carries the blocks taken for unrecorded replies, and a
/// wallet made from it does not take them again.
#[test]
fn a_transfer_carries_the_numbers_of_unrecorded_replies() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, _chain) = pair(&sa, &sb)?;
    assert!(b.transfer_snapshot(|_| None, std::iter::empty()).checked()?.automatic_blocks.is_empty());
    b.set_auto_receive(true, true).checked()?;
    let s1 = a.send_prepare(GRIN, 0).checked()?.s1;
    b.receive_stateless_with_output(&s1, 0).checked()?;
    let copy = b.transfer_snapshot(|_| None, std::iter::empty()).checked()?;
    assert_eq!(copy.automatic_blocks.len(), 1);
    let sc = Sim::new();
    let mut c = create(&sc, 2)?;
    c.transfer_restore(&copy).checked()?;
    assert_eq!(sc.file("automatic-keys"), sb.file("automatic-keys"));
    c.set_auto_receive(true, true).checked()?;
    c.receive_stateless_with_output(&s1, 0).checked()?;
    assert_eq!(c.transfer_snapshot(|_| None, std::iter::empty()).checked()?.automatic_blocks.len(), 2);
    // a disk that does not take them stops the restore
    let sd = Sim::new();
    let mut d = create(&sd, 2)?;
    sd.set_fault(Some(Fault::Fail(sd.ops())));
    assert!(d.transfer_restore(&copy).is_err());
    Ok(())
}
