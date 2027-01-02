//! The key to the coins is away while the wallet stays open (ADR-098).
#[path = "../../../test-support/checked_with_errors.rs"]
mod checked;
use checked::{Checked, TestResult};
#[path = "support/chain.rs"]
mod chain;
use chain::{create, kc, net, open, Chain, C};
use fly_paycore_keys::path::KeyPath;
use fly_paycore_store::sim::Sim;
use fly_paycore_wallet::{Advance, CoreError, SendStatus, PAYMENT_UNDER_WAY};

const GRIN: u64 = 1_000_000_000;

fn wallet(values: &[u64]) -> TestResult<(Sim, Chain, C)> {
    net();
    let sim = Sim::new();
    let mut core = create(&sim, 1)?;
    let mut chain = Chain::new();
    chain.fund(&mut [&mut core], 1, values)?;
    chain.empty(&mut [&mut core], 1)?;
    Ok((sim, chain, core))
}

fn unlock(core: &mut C, seed: u8) -> TestResult<Result<(), CoreError>> {
    Ok(core.money_unlock(Box::new(kc(seed)?)))
}

/// Locked, the wallet signs nothing, writes nothing about money and still
/// knows its address, its people and its letters.
#[test]
fn locked_money_refuses_what_needs_the_key_and_nothing_else() -> TestResult {
    let (sim, _, mut core) = wallet(&[5 * GRIN])?;
    let address = core.receive_address().checked()?;
    core.identity_create(false).checked()?;
    core.money_lock().checked()?;
    assert!(core.money_locked());
    core.money_lock().checked()?;

    let (ops, signed) = (sim.ops(), core.signatures_made());
    let locked = || Err(CoreError::MoneyLocked);
    assert_eq!(core.require_money(), locked());
    assert_eq!(core.send_prepare(GRIN, 0).map(|_| ()), locked());
    assert_eq!(core.invoice_issue(GRIN, None).map(|_| ()), locked());
    assert_eq!(core.address_secret_for_onion().map(|_| ()), locked());
    assert_eq!(core.slatepack_decode("BEGINSLATEPACK. x. ENDSLATEPACK.").map(|_| ()), locked());
    assert_eq!((sim.ops(), core.signatures_made()), (ops, signed));

    assert_eq!(core.receive_address().checked()?, address);
    assert_eq!(core.balance().spendable, 5 * GRIN);
    let other = core.identity().checked()?.public;
    core.identity_create(true).checked()?;
    assert_ne!(core.identity().checked()?.public, other, "the keys of letters are not the key to the coins");
    core.contact_set([2; 32], "Bob", None).checked()?;
    assert!(core.identity_secret().is_some());

    // another wallet's key does not open it, and is not kept
    assert_eq!(unlock(&mut core, 2)?, Err(CoreError::Conflict));
    assert!(core.money_locked());
    unlock(&mut core, 1)?.checked()?;
    let payment = core.send_prepare(GRIN, 0).checked()?;
    assert_eq!(core.send_status(&payment.op), Some(SendStatus::Prepared));
    Ok(())
}

/// A payment or an invoice under way is not lost by locking: it is refused,
/// with nothing changed, until the owner gives it up.
#[test]
fn money_is_not_locked_over_a_payment_under_way() -> TestResult {
    let (sim, _, mut core) = wallet(&[5 * GRIN])?;
    let payment = core.send_prepare(GRIN, 0).checked()?;
    let (invoice, _) = core.invoice_issue(GRIN, None).checked()?;
    let refused = || Err(CoreError::Refused(PAYMENT_UNDER_WAY));
    let ops = sim.ops();
    assert_eq!(core.money_under_way(), (vec![payment.op], vec![invoice]));
    assert_eq!(core.money_lock(), refused());
    assert_eq!(sim.ops(), ops);
    assert!(!core.money_locked());

    core.send_cancel(&payment.op).checked()?;
    assert_eq!(core.money_lock(), refused());
    core.draft_abandon(&invoice).checked()?;
    core.money_lock().checked()?;
    assert_eq!(core.balance().spendable, 5 * GRIN, "the reserve came back");

    // closed in this state, it opens as any other wallet
    let state = core.state_bytes().checked()?;
    drop(core);
    let (core, report) = open(&sim, 1)?;
    assert!(!report.recovered && !core.money_locked());
    assert_eq!(core.state_bytes().checked()?, state);
    Ok(())
}

/// The input of a prepared payment was spent by another copy of the wallet.
/// The payment is no reason to keep the key; but after a change of branch it
/// would look ready again, with the numbers for its signature wiped. It must
/// say that its session is over, and never be armed.
#[test]
fn a_payment_that_comes_back_after_locking_is_not_signed() -> TestResult {
    let (sim, mut chain, mut core) = wallet(&[5 * GRIN])?;
    let payment = core.send_prepare(GRIN, 0).checked()?;
    let before = chain.height;
    let mut spent = Advance { inputs: core.outputs().iter()
        .map(|o| Ok(grin_util::secp::pedersen::Commitment(o.commit.as_slice().try_into().checked()?)))
        .collect::<TestResult<_>>()?, ..Advance::default() };
    chain.block(&mut spent)?;
    core.chain_advance(&spent).checked()?;
    assert_ne!(core.send_status(&payment.op), Some(SendStatus::Prepared));
    assert!(core.money_under_way().0.is_empty());
    core.money_lock().checked()?;
    unlock(&mut core, 1)?.checked()?;
    core.chain_rollback(before).checked()?;
    assert!(core.send_session_expired(&payment.op));
    let signed = core.signatures_made();
    let tip = core.tip();
    assert!(core.send_finalize_held_if_current(&payment.op, tip, || true).is_err());
    assert_eq!(core.signatures_made(), signed);
    assert!(core.armed_at(&payment.op).is_none());
    drop(core);
    let (core, _) = open(&sim, 1)?;
    assert!(core.send_session_expired(&payment.op));
    Ok(())
}

/// A block that has outputs is not taken while the key is away: taken without
/// looking, it would hide the wallet's own coins for good.
#[test]
fn blocks_wait_for_the_key_and_lose_no_coin() -> TestResult {
    let (sim, mut chain, mut core) = wallet(&[5 * GRIN])?;
    core.money_lock().checked()?;
    let at = core.tip();
    let ops = sim.ops();
    // the block as another device of the same words sees it
    let other = Sim::new();
    let mut witness = create(&other, 1)?;
    let mut catch_up = Advance::default();
    let (key, value) = (KeyPath::Legacy { account: 0, index: 40 }, 2 * GRIN);
    let commits = chain.fund_on(&mut [], 1, &[value], std::slice::from_ref(&key))?;
    {
        use grin_core::libtx::proof::{self, ProofBuilder};
        use grin_keychain::SwitchCommitmentType;
        let k = kc(1)?;
        let commit = *commits.first().checked()?;
        let proof = proof::create(&k, &ProofBuilder::new(&k), value, &key.to_identifier(), SwitchCommitmentType::Regular, commit, None).checked()?;
        catch_up.outputs.push((commit, proof, chain.pos, false));
        catch_up.height = chain.height;
        catch_up.hash = chain::fixture_hash(chain.height);
    }
    assert_eq!(core.chain_advance(&catch_up), Err(CoreError::MoneyLocked));
    assert_eq!((core.tip(), sim.ops()), (at, ops));
    unlock(&mut core, 1)?.checked()?;
    core.chain_advance(&catch_up).checked()?;
    assert_eq!(core.balance().spendable, 7 * GRIN);
    witness.chain_advance(&catch_up).checked()?;
    assert_eq!(witness.balance().spendable, 2 * GRIN);
    Ok(())
}
