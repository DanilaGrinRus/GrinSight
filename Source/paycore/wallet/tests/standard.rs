//! Step 2 of the move to the standard keys: once the counter of `m/0/0/n` is
//! known, every new output takes the next standard path, the one grin-wallet
//! would find with the same words. Until then (journals of 0.5.2B, a restore
//! whose search is not over) outputs keep coming from the random branch.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};
#[path = "support/chain.rs"]
mod chain;
#[path = "support/signing.rs"]
mod signing;
use chain::{create, id, kc, net, open, parse, root, Chain, C, MATURITY};
use signing::FixtureSigning;

use fly_paycore_keys::ledger::{legacy_after_restore, legacy_after_search, LEGACY_RESERVED};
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

/// Without a known counter new outputs come from the random branch (as in
/// 0.5.2B); once it is known, every way of making an output takes the next
/// `m/0/0/n`: change of a send, a received payment, an issued invoice,
/// change of a paid invoice, change of a late-locked send. The counter goes
/// on after reopening and after a snapshot, and the journal replays to the
/// same state.
#[test]
fn new_outputs_take_the_standard_keys_once_the_counter_is_known() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, mut chain) = pair(&sa, &sb)?;

    // no counter: branch paths, as before
    assert_eq!(a.branches().legacy_next(), None);
    let p = a.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    assert!(matches!(paths(&fin.tx, 1)?.as_slice(), [KeyPath::Branch { .. }]));
    assert!(matches!(paths(&fin.tx, 2)?.as_slice(), [KeyPath::Branch { .. }]));
    let branch_next = a.branches().next_index();

    a.standard_keys_from(0).checked()?;
    b.standard_keys_from(0).checked()?;
    assert_eq!(a.branches().legacy_next(), Some(0));

    // an ordinary send: the change for a, the payment for b
    let p = a.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    assert_eq!(paths(&fin.tx, 1)?, [std_path(0)]);
    assert_eq!(paths(&fin.tx, 2)?, [std_path(0)]);

    // an invoice of b, paid by a
    let (sid, i1) = b.invoice_issue(GRIN / 2, None).checked()?;
    let tip = a.tip();
    let (_, i2) = a.invoice_pay_agreed_if_current(&i1, GRIN / 2, u64::MAX, tip, || true).checked()?;
    let inv = b.invoice_finalize(&sid, &i2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &inv.tx)?;
    assert_eq!(paths(&inv.tx, 1)?, [std_path(1)]);
    assert_eq!(paths(&inv.tx, 2)?, [std_path(1)]);

    // a late-locked send: its path is handed out when it is armed
    let p = a.send_prepare_late(GRIN / 4, 0, None).checked()?;
    assert_eq!(a.branches().legacy_next(), Some(2), "nothing is handed out before arming");
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    chain.empty(&mut [&mut a, &mut b], MATURITY)?;
    assert_eq!(paths(&fin.tx, 1)?, [std_path(2)]);
    assert_eq!(paths(&fin.tx, 2)?, [std_path(2)]);

    assert_eq!(a.branches().legacy_next(), Some(3));
    assert_eq!(b.branches().legacy_next(), Some(3));
    assert_eq!(a.branches().next_index(), branch_next, "the branch is no longer used");
    // the outputs on standard paths are the wallet's own, spendable
    assert_eq!(b.balance().spendable, 2 * GRIN + GRIN + GRIN + GRIN / 2 + GRIN / 4);

    // reopening, the snapshot, replay
    let before = (a.balance(), a.unspent(), a.branches().clone());
    drop(a);
    let (mut a, _) = open(&sa, 1)?;
    assert_eq!((a.balance(), a.unspent(), a.branches().clone()), before);
    a.checkpoint(None).checked()?;
    drop(a);
    let (mut a, _) = open(&sa, 1)?;
    assert_eq!((a.balance(), a.unspent(), a.branches().clone()), before);
    let replay = {
        let c = Sim::new();
        c.restore_disk(&sa.disk_image());
        c.set_guard_value(sa.guard_value());
        C::replay_state(c.dir(), c.guard(), &root(), id()).checked()?
    };
    assert!(replay == a.state_bytes().checked()?, "replay and the open wallet differ");

    // a lower value never takes the counter back
    a.standard_keys_from(1).checked()?;
    let p = a.send_prepare(GRIN / 8, 0, None, false).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    assert_eq!(paths(&fin.tx, 1)?, [std_path(3)]);
    Ok(())
}

/// A journal restored from an older copy forgets the counter with the new
/// branch: outputs come from that branch until the counter is raised past
/// what the search found, with the margin for keys handed out before.
#[test]
fn a_restore_forgets_the_counter_until_it_is_raised_again() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, mut chain) = pair(&sa, &sb)?;
    a.standard_keys_from(0).checked()?;
    b.standard_keys_from(0).checked()?;
    let p = a.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    assert_eq!(paths(&fin.tx, 1)?, [std_path(0)]);
    let image = sa.disk_image();
    // handed out after the copy: index 1, in a payment not yet in a block
    let lost = a.send_prepare(GRIN / 2, 0, None, false).checked()?;
    assert_eq!(a.branches().legacy_next(), Some(2));
    drop(a);
    sa.restore_disk(&image);
    let (mut a, report) = open(&sa, 1)?;
    assert!(report.recovered);
    assert_eq!(a.branches().legacy_next(), None);
    chain.empty(&mut [&mut a, &mut b], 1)?;

    // the counter is unknown: a branch path, never m/0/0/1 again
    let p = a.send_prepare(GRIN / 4, 0, None, false).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    assert!(matches!(paths(&fin.tx, 1)?.as_slice(), [KeyPath::Branch { .. }]));
    let _ = lost;

    // the search found m/0/0/0 at most: on from 0 + 1 + margin
    a.standard_keys_from(legacy_after_search(Some(0))).checked()?;
    let p = a.send_prepare(GRIN / 8, 0, None, false).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    assert_eq!(paths(&fin.tx, 1)?, [std_path(legacy_after_search(Some(0)))]);
    Ok(())
}

/// COIN-1: after a recovery the counter starts past what the chain shows,
/// and a key promised from there in a payment still in no block is known only
/// to the wallet's own records. A second recovery must go past that key too.
#[test]
fn a_second_recovery_does_not_hand_out_recorded_keys_again() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, mut chain) = pair(&sa, &sb)?;
    a.standard_keys_from(0).checked()?;
    let recover = |mut a: C, image: &fly_paycore_store::sim::DiskImage| -> TestResult<C> {
        // something the copy does not know: the guard sees the rollback
        a.invoice_issue(GRIN / 16, None).checked()?;
        drop(a);
        sa.restore_disk(image);
        let (a, report) = open(&sa, 1)?;
        assert!(report.recovered);
        assert_eq!(a.branches().legacy_next(), None);
        Ok(a)
    };
    let image = sa.disk_image();
    let mut a = recover(a, &image)?;
    chain.empty(&mut [&mut a, &mut b], 1)?;
    assert!(a.standard_keys_settle().checked()?);
    let first = legacy_after_restore(None);
    assert_eq!(a.branches().legacy_next(), Some(first));

    // an invoice and the change of a payment, both in no block; both given up
    let (invoice, _) = a.invoice_issue(GRIN, None).checked()?;
    let p = a.send_prepare(GRIN, 0, None, false).checked()?;
    a.draft_abandon(&invoice).checked()?;
    a.send_cancel(&p.op).checked()?;
    assert_eq!(a.branches().legacy_next(), Some(first + 2));
    let image = sa.disk_image();
    let mut a = recover(a, &image)?;
    chain.empty(&mut [&mut a, &mut b], 1)?;
    assert!(a.standard_keys_settle().checked()?);
    assert_eq!(a.branches().legacy_next(), Some(legacy_after_search(Some(first + 1))));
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

/// The last standard key is m/0/0/65535; after it new outputs take the
/// random branch, so the wallet can still receive, invoice and pay.
#[test]
fn used_up_standard_keys_give_way_to_the_branch() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, _chain) = pair(&sa, &sb)?;
    assert!(matches!(b.standard_keys_from(LEGACY_RESERVED + 1), Err(CoreError::Refused(_))));
    b.standard_keys_from(LEGACY_RESERVED - 1).checked()?;
    let branch_next = b.branches().next_index();
    let p = a.send_prepare(GRIN, 0, None, false).checked()?;
    b.receive_draft(&p.s1, None).checked()?;
    assert_eq!(b.branches().legacy_next(), Some(LEGACY_RESERVED));
    let p = a.send_prepare(GRIN, 0, None, false).checked()?;
    assert_eq!(b.branches().next_index(), branch_next, "the last standard key left the branch alone");
    b.receive_draft(&p.s1, None).checked()?;
    b.invoice_issue(GRIN, None).checked()?;
    assert_eq!(b.branches().next_index(), branch_next + 2, "one branch key for each output");
    assert_eq!(b.branches().legacy_next(), Some(LEGACY_RESERVED), "the counter stays at its end");
    a.standard_keys_from(LEGACY_RESERVED).checked()?;
    let own = a.branches().next_index();
    a.send_prepare(GRIN, 0, None, false).checked()?;
    assert_eq!(a.branches().next_index(), own + 1, "so does the change of a payment");
    // the journal replays the same way
    drop(b);
    let (b, _) = open(&sb, 2)?;
    assert_eq!(b.branches().next_index(), branch_next + 2);
    assert_eq!(b.branches().legacy_next(), Some(LEGACY_RESERVED));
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
    assert_eq!(b.branches().legacy_next(), Some(legacy_after_restore(None)));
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
    assert_eq!(c.branches().legacy_next(), Some(42 + fly_paycore_keys::ledger::LEGACY_UNSEEN));
    drop(c);
    let (c, _) = open(&fresh, 1)?;
    assert_eq!(c.branches().legacy_next(), Some(42 + fly_paycore_keys::ledger::LEGACY_UNSEEN));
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
    let p = a.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    assert_eq!(a.branches().legacy_next(), Some(1), "its own change moves nothing");
    // another device with the same words used m/0/0/1 and m/0/0/5
    chain.fund_on(&mut [&mut a], 1, &[GRIN, GRIN], &[std_path(1), std_path(5)])?;
    assert_eq!(a.branches().legacy_next(), Some(legacy_after_search(Some(5))));
    let p = a.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    assert_eq!(paths(&fin.tx, 1)?, [std_path(legacy_after_search(Some(5)))]);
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
    let p = a.send_prepare(6 * GRIN, 0, None, false).checked()?;
    let held: Vec<u64> = a.outputs().into_iter().filter(|o| o.reserved).map(|o| o.value).collect();
    assert_eq!(held, [5 * GRIN, 4 * GRIN]);
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    chain.empty(&mut [&mut a, &mut b], MATURITY)?;
    // the change came back on m/0/0/0; the stateless 3 goes before the standard ones
    let p = a.send_prepare(GRIN, 0, None, false).checked()?;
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
    let p = a.send_prepare(GRIN, 0, None, false).checked()?;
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
    let first = legacy_after_restore(None);
    assert_eq!(c.branches().legacy_next(), Some(first), "the counter starts below, with the margin alone");

    // collected into one: the wallet pays itself, the new output is a standard key from `first` on
    let (p, amount, fee, count) = c.collect_prepare(None, false, 100).checked()?;
    assert_eq!((count, amount + fee), (2, 15 * GRIN));
    let s2 = c.receive_draft(&p.s1, None).checked()?;
    let fin = c.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut c], &fin.tx)?;
    chain.empty(&mut [&mut c], MATURITY)?;
    let made = paths(&fin.tx, 1)?;
    assert!(matches!(made.as_slice(), [KeyPath::Legacy { account: 0, index }] if (first..LEGACY_RESERVED).contains(index)), "{made:?}");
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
    let p = c.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = c.send_finalize(&p.op, &s2).checked()?;
    assert_eq!(paths(&fin.tx, 1)?, [std_path(next.checked()?)]);

    // low and high keys together: the counter goes past the low one only
    let mixed = Sim::new();
    let mut d = create(&mixed, 1)?;
    let mut chain_d = Chain::new();
    chain_d.fund_on(&mut [&mut d], 1, &[GRIN, GRIN], &[std_path(7), std_path(27_231_054)])?;
    assert!(d.standard_keys_settle().checked()?);
    assert_eq!(d.branches().legacy_next(), Some(legacy_after_restore(Some(7))));
    Ok(())
}

/// Two wallets of the same words stand at the same number and give it out at
/// the same time. The output of the other one is below this wallet's counter,
/// which has moved already: both would go on in step. The first such output
/// moves this wallet to its own random branch, for good.
#[test]
fn two_wallets_in_step_part_at_the_first_shared_key() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, mut chain) = pair(&sa, &sb)?;
    a.standard_keys_from(0).checked()?;
    b.standard_keys_from(0).checked()?;
    // this wallet promises m/0/0/0 to an incoming payment that is in no block yet
    let p = b.send_prepare(GRIN / 2, 0, None, false).checked()?;
    a.receive_draft(&p.s1, None).checked()?;
    assert_eq!(a.branches().legacy_next(), Some(1));
    // the other one had m/0/0/0 mined with another amount
    chain.fund_on(&mut [&mut a], 1, &[2 * GRIN], &[std_path(0)])?;
    assert_eq!(a.branches().legacy_next(), Some(LEGACY_RESERVED));
    assert!(a.standard_keys_used_elsewhere());
    assert!(a.standard_keys_ended() && !a.standard_keys_ready());
    let own = a.branches().next_index();
    a.invoice_issue(GRIN, None).checked()?;
    assert_eq!(a.branches().next_index(), own + 1, "the next key comes from the random branch");
    let tail = a.journal_tail();
    chain.empty(&mut [&mut a], 1)?;
    assert_eq!(a.branches().legacy_next(), Some(LEGACY_RESERVED));
    assert_ne!(a.journal_tail(), tail);
    drop(a);
    let (a, _) = open(&sa, 1)?;
    assert_eq!(a.branches().legacy_next(), Some(LEGACY_RESERVED), "after a restart as well");
    Ok(())
}

/// The owner closed the other wallet of the same words and says so: standard
/// keys are given out again, far past the shared one, and the old repeat does
/// not end them a second time. A new repeat does.
#[test]
fn the_owner_returns_to_the_standard_keys() -> TestResult {
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b, mut chain) = pair(&sa, &sb)?;
    a.standard_keys_from(0).checked()?;
    b.standard_keys_from(0).checked()?;
    assert!(a.standard_keys_return().is_err(), "nothing to return from");
    let p = b.send_prepare(GRIN / 2, 0, None, false).checked()?;
    a.receive_draft(&p.s1, None).checked()?;
    chain.fund_on(&mut [&mut a], 1, &[2 * GRIN], &[std_path(0)])?;
    assert!(a.standard_keys_ended() && a.standard_keys_can_return());

    // a payment under way would be closed by the return: it is refused
    let (invoice, _) = a.invoice_issue(GRIN, None).checked()?;
    let tail = a.journal_tail();
    assert_eq!(a.standard_keys_return(), Err(CoreError::Refused("payments are still under way")));
    assert_eq!(a.journal_tail(), tail);
    a.draft_abandon(&invoice).checked()?;

    a.standard_keys_return().checked()?;
    let first = legacy_after_restore(Some(0));
    assert_eq!(a.branches().legacy_next(), Some(first));
    assert!(a.standard_keys_ready() && !a.standard_keys_used_elsewhere());
    chain.empty(&mut [&mut a], 2)?;
    assert!(a.standard_keys_ready(), "the old repeat is answered");
    drop(a);
    let (mut a, report) = open(&sa, 1)?;
    assert!(!report.recovered);
    assert_eq!(a.branches().legacy_next(), Some(first), "after a restart too");

    // the other wallet is in use after all
    a.invoice_issue(GRIN, None).checked()?;
    chain.fund_on(&mut [&mut a], 1, &[3 * GRIN], &[std_path(first)])?;
    assert!(a.standard_keys_ended());
    Ok(())
}

/// The machine stops at any write of the return: the wallet either gives out
/// standard keys from the new place or keeps to the random ones.
#[test]
fn a_stop_during_the_return_never_brings_back_the_old_numbers() -> TestResult {
    let first = legacy_after_restore(Some(0));
    let (mut before, mut after) = (0, 0);
    for write in 0..60 {
        let (sa, sb) = (Sim::new(), Sim::new());
        let (mut a, mut b, mut chain) = pair(&sa, &sb)?;
        a.standard_keys_from(0).checked()?;
        b.standard_keys_from(0).checked()?;
        let p = b.send_prepare(GRIN / 2, 0, None, false).checked()?;
        a.receive_draft(&p.s1, None).checked()?;
        chain.fund_on(&mut [&mut a], 1, &[2 * GRIN], &[std_path(0)])?;
        sa.set_fault(Some(Fault::CrashBefore(sa.ops() + write)));
        let done = a.standard_keys_return();
        drop(a);
        if !sa.crashed() {
            assert!(done.is_ok() && before > 0 && after > 0, "{before} {after}");
            return Ok(());
        }
        sa.reboot(Reboot { data: DataLoss::LoseAll, keep_dir_changes: true });
        let (mut a, _) = open(&sa, 1)?;
        a.standard_keys_settle().checked()?;
        match a.branches().legacy_next() {
            Some(LEGACY_RESERVED) => before += 1,
            Some(next) if next == first => after += 1,
            other => panic!("write {write}: {other:?}"),
        }
    }
    panic!("the return was never whole")
}
