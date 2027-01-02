//! The bridge driven the way the UI drives it: JSON in, JSON out.
#[path = "../../../test-support/checked_with_errors.rs"]
mod checked;
use checked::{Checked, CheckedError, TestFailure, TestResult};
#[path = "support/chain.rs"]
mod chain;
use chain::{kc, Chain};

use fly_paycore_bridge::ports::{Broadcaster, ChainView, Clock, JsonCodec, Ports};
use fly_paycore_bridge::{Bridge, MAX_REQUEST_LEN};
use fly_paycore_clock::FakeClock;
use fly_paycore_keys::path::KeyPath;
use fly_paycore_store::sim::{Fault, Sim, SimDir, SimGuard};
use fly_paycore_store::{Identity, RootKey};
use fly_paycore_wallet::{Advance, Broadcast, ChainState, Core, CoreError};
use grin_core::core::transaction::Transaction;
use grin_core::global::{self, ChainTypes};
use grin_core::libtx::proof::{self, ProofBuilder};
use grin_core::ser;
use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const GRIN: u64 = 1_000_000_000;
type B = Bridge<SimDir, SimGuard, ExtKeychain>;

struct Net {
    posted: Rc<RefCell<Vec<Vec<u8>>>>,
    answer: Rc<RefCell<Broadcast>>,
}
impl Broadcaster for Net {
    fn post_tx(&mut self, tx: &[u8]) -> Broadcast {
        self.posted.borrow_mut().push(tx.to_vec());
        *self.answer.borrow()
    }
}
struct Time(Option<u64>);
impl Clock for Time {
    fn confirmed_time(&self) -> Option<u64> {
        self.0
    }
}
type TipRef = Rc<RefCell<Option<(u64, [u8; 32])>>>;
/// The last field: after how many looks the chain process selects another block.
struct View(bool, TipRef, Rc<Cell<Option<u32>>>);
impl View {
    fn selected_tip(&self) -> Option<(u64, [u8; 32])> {
        if let Some(looks) = self.2.get() {
            self.2.set(looks.checked_sub(1));
            if looks == 0 {
                if let Some(tip) = self.1.borrow_mut().as_mut() { tip.1 = [0xee; 32]; }
            }
        }
        *self.1.borrow()
    }
}
impl ChainView for View {
    fn payment_basis(&self) -> fly_paycore_bridge::ports::PaymentBasis {
        fly_paycore_bridge::ports::PaymentBasis {
            state: ChainState::AtTip,
            selected: self.selected_tip(),
            confirmed_time: Some(1_000),
            k_conf: self.k_conf(),
            signing_block: None,
        }
    }
    fn k_conf(&self) -> u64 {
        3
    }
    fn rangeproofs_authenticated(&self) -> bool {
        self.0
    }
}

struct Wallet {
    b: B,
    posted: Rc<RefCell<Vec<Vec<u8>>>>,
    answer: Rc<RefCell<Broadcast>>,
    selected: TipRef,
    tip_moves: Rc<Cell<Option<u32>>>,
    hands: FakeClock,
    _sim: Sim,
}

impl Wallet {
    fn apply(&mut self, a: &Advance) -> TestResult {
        self.b.core_mut().chain_advance(a).checked()?;
        *self.selected.borrow_mut() = Some((a.height, a.hash));
        Ok(())
    }
}

fn wallet(seed: u8, rp_authenticated: bool) -> TestResult<Wallet> {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let sim = Sim::new();
    let id = Identity {
        network: 2,
        genesis: [7; 32],
        instance: [seed; 16],
    };
    let mut core = Core::create(
        sim.dir(),
        sim.guard(),
        &RootKey::new([0x42; 32]),
        id,
        kc(seed)?,
        0,
        3,
    )
    .checked()?;
    // a wallet of new words, as the host makes it: the standard keys m/0/0/n from 0
    core.standard_keys_from(0).checked()?;
    let posted = Rc::new(RefCell::new(Vec::new()));
    let answer = Rc::new(RefCell::new(Broadcast::Accepted));
    let selected = TipRef::default();
    let tip_moves = Rc::new(Cell::new(None));
    let hands = FakeClock::new();
    let ports = Ports {
        broadcaster: Box::new(Net {
            posted: posted.clone(),
            answer: answer.clone(),
        }),
        clock: Box::new(Time(Some(1_000))),
        chain: Box::new(View(rp_authenticated, selected.clone(), tip_moves.clone())),
        local: hands.clock(),
        codec: Box::new(JsonCodec),
        mailbox: None,
    };
    Ok(Wallet {
        b: Bridge::new(core, ports),
        posted,
        answer,
        selected,
        tip_moves,
        hands,
        _sim: sim,
    })
}

fn rpc(w: &mut Wallet, method: &str, params: Value) -> TestResult<Result<Value, Value>> {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let text = w.b.call(&req.to_string());
    let v: Value = serde_json::from_str(&text).checked()?;
    assert_eq!((*v.get("jsonrpc").checked()?), "2.0");
    assert_eq!((*v.get("id").checked()?), 1);
    assert!(v.get("result").is_some() != v.get("error").is_some());
    Ok(match v.get("result") {
        Some(r) => Ok(r.clone()),
        None => Err((*v.get("error").checked()?).clone()),
    })
}
#[path = "support/hex.rs"]
mod hex_fixture;
use hex_fixture::unhex;
fn kind(e: &Value) -> TestResult<&str> {
    e.pointer("/data/kind").and_then(Value::as_str).checked()
}

fn pair() -> TestResult<(Wallet, Wallet, Chain)> {
    let mut a = wallet(1, true)?;
    let mut b = wallet(2, true)?;
    let mut chain = Chain { height: 0, pos: 0 };
    chain.fund(1, &[5 * GRIN, 3 * GRIN], &mut [&mut a, &mut b])?;
    chain.empty(1, &mut [&mut a, &mut b])?;
    Ok((a, b, chain))
}

fn fee_fixture_number(value: &Value, field: &str) -> TestResult<u64> {
    value.get(field).and_then(Value::as_str).checked()?.parse().checked()
}

fn fee_fixture_input(wallet: &mut Wallet, amount: u64) -> TestResult<Value> {
    let listed = rpc(wallet, "paycore.outputs.list", json!({}))?.checked()?;
    let amount = amount.to_string();
    let output = listed.get("outputs").and_then(Value::as_array).checked()?.iter()
        .find(|row| row.get("amount").and_then(Value::as_str) == Some(amount.as_str())).checked()?;
    Ok(output.get("commit").checked()?.clone())
}

fn history_reserves(w: &mut Wallet) -> TestResult<Vec<u64>> {
    let tail = w.b.core().journal_tail();
    let history = rpc(w, "paycore.history", json!({}))?.checked()?;
    let mut reserves = history["sends"].as_array().checked()?.iter()
        .map(|row| fee_fixture_number(row, "reserved"))
        .collect::<TestResult<Vec<_>>>()?;
    assert_eq!(w.b.core().journal_tail(), tail);
    assert_eq!(reserves.iter().sum::<u64>(), w.b.core().balance().reserved);
    reserves.sort_unstable();
    Ok(reserves)
}

#[test]
fn history_reports_reserved_inputs_until_cancellation_and_omits_unknown_values() -> TestResult {
    let (mut w, _, _) = pair()?;
    let input = fee_fixture_input(&mut w, 3 * GRIN)?;
    let send = rpc(&mut w, "paycore.send.prepare", json!({"amount": GRIN, "inputs": [input]}))?.checked()?;
    assert_eq!(history_reserves(&mut w)?, [3 * GRIN]);
    rpc(&mut w, "paycore.send.cancel", json!({"op": send["op"]}))?.checked()?;
    assert_eq!(history_reserves(&mut w)?, [0]);

    let next = rpc(&mut w, "paycore.send.prepare", json!({"amount": GRIN, "inputs": [input]}))?.checked()?;
    assert_eq!(history_reserves(&mut w)?, [0, 3 * GRIN]);
    w.b.core_mut().chain_reanchor(10, [10; 32]).checked()?;
    let history = rpc(&mut w, "paycore.history", json!({}))?.checked()?;
    let rows = history["sends"].as_array().checked()?;
    let active = rows.iter().find(|r| r["op"] == next["op"]).checked()?;
    assert!(active.get("reserved").is_none(), "waiting for the archive is not a release");
    assert_eq!(rows.iter().find(|r| r["op"] == send["op"]).checked()?["reserved"], "0");
    Ok(())
}

#[test]
fn fee_preferences_match_slate_payment_proof_and_both_histories() -> TestResult {
    let entered = 2 * GRIN;
    for amount_includes_fee in [false, true] {
        for auto_fee in [false, true] {
            let (mut sender, mut receiver, mut chain) = pair()?;
            let args = json!({
                "amount": entered.to_string(),
                "amount_includes_fee": amount_includes_fee,
                "auto_fee": auto_fee,
            });
            let funds = rpc(&mut sender, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
            let writes = sender._sim.ops();
            let quote = rpc(&mut sender, "paycore.send.quote", args.clone())?.checked()?;
            assert_eq!(rpc(&mut sender, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone(), funds);
            assert_eq!(sender._sim.ops(), writes, "a quote must never reserve or write");
            assert_eq!(fee_fixture_number(&quote, "entered")?, entered);
            let fee = fee_fixture_number(&quote, "fee")?;
            assert_eq!(fee, grin_core::libtx::tx_fee(1, 2, 1));
            let received = fee_fixture_number(&quote, "amount")?;
            let debit = fee_fixture_number(&quote, "debit")?;
            assert_eq!(received.checked_add(fee).checked()?, debit);
            if amount_includes_fee {
                assert_eq!(debit, entered);
                assert_eq!(received, entered.checked_sub(fee).checked()?);
            } else {
                assert_eq!(received, entered);
            }

            let to = rpc(&mut receiver, "paycore.address", json!({}))?.checked()?;
            let prepared = rpc(&mut sender, "paycore.send.prepare", json!({
                "amount": entered.to_string(),
                "amount_includes_fee": amount_includes_fee,
                "auto_fee": auto_fee,
                "expected_amount": received.to_string(),
                "expected_fee": fee.to_string(),
                "proof_to": to.get("address").checked()?,
            }))?.checked()?;
            let op = prepared.get("op").checked()?;
            let pending = rpc(&mut sender, "paycore.history", json!({}))?.checked()?;
            let before_signing = pending.get("sends").and_then(Value::as_array).checked()?.iter()
                .find(|row| row.get("op") == Some(op)).checked()?;
            assert_eq!(before_signing.get("kernel_excess"), Some(&Value::Null));
            let s1 = prepared.get("slate").checked()?;
            let reviewed = rpc(&mut sender, "paycore.send.review", json!({"op":op}))?.checked()?;
            assert_eq!(fee_fixture_number(&reviewed, "amount")?, received);
            assert_eq!(fee_fixture_number(&reviewed, "fee")?, fee);
            let read_s1 = rpc(&mut receiver, "paycore.slate.read", json!({"slate":s1}))?.checked()?;
            assert_eq!(fee_fixture_number(&read_s1, "amount")?, received);
            assert_eq!(fee_fixture_number(&read_s1, "fee")?, fee);
            let s2 = rpc(&mut receiver, "paycore.receive.draft", json!({"slate":s1}))?.checked()?;
            let finalized = rpc(&mut sender, "paycore.send.finalize", json!({
                "op":op, "slate":s2.get("slate").checked()?,
            }))?.checked()?;
            let proof_json = finalized.get("payment_proof").checked()?;
            assert_eq!(fee_fixture_number(proof_json, "amount")?, received);
            assert_eq!(proof_json.get("receiver_address"), to.get("address"));
            let op_id: [u8; 16] = unhex(op.as_str().checked()?)?.try_into().checked()?;
            let proof = sender.b.core().send_result(&op_id).checked()?.payment_proof.checked()?;
            assert!(proof.verify());
            assert_eq!(proof.amount, received);
            assert_eq!(fee_fixture_number(&finalized, "amount")?, received);
            assert_eq!(fee_fixture_number(&finalized, "fee")?, fee);

            let bytes = unhex(finalized.get("tx").and_then(Value::as_str).checked()?)?;
            let tx: Transaction = ser::deserialize_default(&mut bytes.as_slice()).checked()?;
            assert_eq!(tx.fee(), fee);
            chain.mine(&bytes, &mut [&mut sender, &mut receiver])?;
            chain.empty(2, &mut [&mut sender, &mut receiver])?;
            let sent = rpc(&mut sender, "paycore.history", json!({}))?.checked()?;
            let sent = sent.get("sends").and_then(Value::as_array).checked()?.iter()
                .find(|row| row.get("op") == Some(op)).checked()?;
            let got = rpc(&mut receiver, "paycore.history", json!({}))?.checked()?;
            let slate_id = read_s1.get("slate_id").checked()?;
            let got = got.get("incoming").and_then(Value::as_array).checked()?.iter()
                .find(|row| row.get("slate_id") == Some(slate_id)).checked()?;
            for row in [sent, got] {
                let excess = tx.kernels().first().checked()?.excess;
                assert_eq!(unhex(row.get("kernel_excess").and_then(Value::as_str).checked()?)?.as_slice(), excess.as_ref());
                assert_eq!(fee_fixture_number(row, "amount")?, received);
                assert_eq!(fee_fixture_number(row, "fee")?, fee);
            }
            let available = rpc(&mut sender, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
            assert_eq!(fee_fixture_number(&available, "spendable")?, (8 * GRIN).checked_sub(debit).checked()?);
            let available = rpc(&mut receiver, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
            assert_eq!(fee_fixture_number(&available, "spendable")?, received);
        }
    }
    Ok(())
}

#[test]
fn auto_fee_only_reduces_an_unaffordable_input() -> TestResult {
    for (pool, inputs) in [(8 * GRIN, 2), (3 * GRIN, 1)] {
        let (mut sender, _receiver, _chain) = pair()?;
        let chosen = if inputs == 1 { Some(fee_fixture_input(&mut sender, pool)?) } else { None };
        let before = rpc(&mut sender, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
        let writes = sender._sim.ops();
        let minimum = grin_core::libtx::tx_fee(inputs, 1, 1);
        let max_received = pool.checked_sub(minimum).checked()?;
        for amount_includes_fee in [false, true] {
            let mut args = json!({
                "amount": (9 * GRIN).to_string(), "amount_includes_fee": amount_includes_fee,
                "auto_fee": false, "expected_amount": "1", "expected_fee": "1",
            });
            if let Some(input) = &chosen {
                args.as_object_mut().checked()?.insert("inputs".into(), json!([input]));
            }
            for method in ["paycore.send.quote", "paycore.send.prepare"] {
                let refused = rpc(&mut sender, method, args.clone())?.checked_error()?;
                assert_eq!(kind(&refused)?, "fee_shortfall");
                let shortfall: u64 = refused.pointer("/data/reason").and_then(Value::as_str).checked()?.parse().checked()?;
                assert!(shortfall > 0);
            }
            assert_eq!(rpc(&mut sender, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone(), before);
            assert_eq!(sender._sim.ops(), writes);
            args.as_object_mut().checked()?.insert("auto_fee".into(), json!(true));
            let quote = rpc(&mut sender, "paycore.send.quote", args)?.checked()?;
            assert_eq!(fee_fixture_number(&quote, "entered")?, if amount_includes_fee { pool } else { max_received });
            assert_eq!(fee_fixture_number(&quote, "amount")?, max_received);
            assert_eq!(fee_fixture_number(&quote, "fee")?, minimum);
            assert_eq!(fee_fixture_number(&quote, "debit")?, pool);
        }
        let zero_received = json!({
            "amount": grin_core::libtx::tx_fee(1, 2, 1).to_string(),
            "amount_includes_fee": true, "auto_fee": true,
            "expected_amount": "1", "expected_fee": "1",
        });
        for method in ["paycore.send.quote", "paycore.send.prepare"] {
            let refused = rpc(&mut sender, method, zero_received.clone())?.checked_error()?;
            assert_eq!(kind(&refused)?, "fee_consumes_amount");
        }
        assert_eq!(rpc(&mut sender, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone(), before);
        assert_eq!(sender._sim.ops(), writes);
    }
    Ok(())
}

#[test]
fn priced_prepare_refuses_a_stale_fee_before_holding_any_more_outputs() -> TestResult {
    let mut sender = wallet(1, true)?;
    let mut chain = Chain { height: 0, pos: 0 };
    chain.fund(1, &[5 * GRIN, 2 * GRIN, 2 * GRIN], &mut [&mut sender])?;
    chain.empty(1, &mut [&mut sender])?;
    let entered = (3 * GRIN).to_string();
    let args = json!({"amount": entered, "amount_includes_fee": false, "auto_fee": false});
    let quote = rpc(&mut sender, "paycore.send.quote", args.clone())?.checked()?;
    assert_eq!(fee_fixture_number(&quote, "fee")?, grin_core::libtx::tx_fee(1, 2, 1));
    let input = fee_fixture_input(&mut sender, 5 * GRIN)?;
    rpc(&mut sender, "paycore.send.prepare", json!({"amount": GRIN.to_string(), "inputs":[input]}))?.checked()?;
    let writes = sender._sim.ops();
    let before = rpc(&mut sender, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
    let changed = rpc(&mut sender, "paycore.send.quote", args.clone())?.checked()?;
    assert_eq!(fee_fixture_number(&changed, "fee")?, grin_core::libtx::tx_fee(2, 2, 1));
    let priced = |quote: &Value| -> TestResult<Value> {
        let mut args = args.clone();
        let params = args.as_object_mut().checked()?;
        params.insert("expected_amount".into(), quote.get("amount").checked()?.clone());
        params.insert("expected_fee".into(), quote.get("fee").checked()?.clone());
        Ok(args)
    };
    let refused = rpc(&mut sender, "paycore.send.prepare", priced(&quote)?)?.checked_error()?;
    assert_eq!(kind(&refused)?, "send_quote_changed");
    assert_eq!(rpc(&mut sender, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone(), before);
    assert_eq!(sender._sim.ops(), writes);
    let prepared = rpc(&mut sender, "paycore.send.prepare", priced(&changed)?)?.checked()?;
    let reviewed = rpc(&mut sender, "paycore.send.review", json!({"op":prepared.get("op").checked()?}))?.checked()?;
    assert_eq!(reviewed.get("fee"), changed.get("fee"));
    assert_eq!(reviewed.get("amount"), changed.get("amount"));
    Ok(())
}

#[test]
fn a_signed_payment_without_change_gets_a_current_historical_confirmation() -> TestResult {
    check_archive_publication(false, None, KernelSearch::Complete)
}

#[test]
fn reanchor_waits_for_the_archive_before_publishing_or_changing_route() -> TestResult {
    check_archive_publication(true, None, KernelSearch::Complete)?;
    // the chain without the payment holds the coin where it was
    check_archive_publication(true, Some(1), KernelSearch::Complete)
}

/// The coin of a paid payment is there again, at another place: somebody made
/// it anew. Only the owner can have the payment sent, and is asked plainly.
#[test]
fn a_payment_whose_coin_came_back_is_sent_only_at_the_owners_word() -> TestResult {
    check_archive_publication(true, Some(7), KernelSearch::Complete)
}

#[test]
fn partial_kernel_history_only_confirms_a_match_and_never_permits_rebroadcast() -> TestResult {
    check_archive_publication(false, None, KernelSearch::PartialMatch)?;
    check_archive_publication(false, None, KernelSearch::PartialMiss)
}

#[derive(Clone, Copy)]
enum KernelSearch {
    Complete,
    PartialMatch,
    PartialMiss,
}

fn check_archive_publication(reanchor: bool, unspent: Option<u64>, search: KernelSearch) -> TestResult {
    use fly_paycore_bridge::chain_port::{
        kernel::{Action, Answer, Coverage, Cursor, Leaf, Query, AUTOMATIC_BYTES},
        ChainFeed, OldOutputs, Posted, Status, Step, Tip, Unknown,
    };

    struct KernelFeed {
        tip: Tip,
        search: KernelSearch,
        reanchor: bool,
        unavailable_once: bool,
        live: Vec<fly_paycore_bridge::chain_port::OutputFact>,
        excess: [u8; 33],
        queries: Rc<RefCell<Vec<Query>>>,
        pending: Option<Query>,
    }

    impl ChainFeed for KernelFeed {
        fn status(&mut self) -> Option<Status> { None }
        fn next(&mut self, at: Option<Tip>) -> Result<Step, Unknown> {
            Ok(if at == Some(self.tip) { Step::Nothing } else if self.reanchor {
                Step::Reanchor(self.tip)
            } else { Step::ReanchorExtending(self.tip) })
        }
        fn post(&mut self, _: &[u8]) -> Posted { Posted::Unknown }
        fn old_outputs(&mut self, piece: u64) -> Result<OldOutputs, Unknown> {
            if piece != 0 || std::mem::take(&mut self.unavailable_once) { return Err(Unknown) }
            Ok(OldOutputs {
                outputs: self.live.clone(), bare: false, at: self.tip, before: self.tip.height,
                next: None, pieces: 1,
            })
        }
        fn historical_kernel(&mut self, query: Query) -> Result<Answer, Unknown> {
            self.queries.borrow_mut().push(query);
            let (coverage, index, pos) = match self.search {
                KernelSearch::Complete => (Coverage::Complete, 0, 42),
                _ => (Coverage::MissingPrefix, 1, 4095),
            };
            let cursor = Cursor { archive: self.tip, index, coverage };
            let wanted = AUTOMATIC_BYTES.saturating_add(1);
            match query.action {
                Action::Read { cursor: None, allowed_bytes } if allowed_bytes < wanted => Ok(Answer::Consent(wanted)),
                Action::Read { cursor: None, .. } => Ok(Answer::Piece {
                    cursor, leaves: vec![Leaf { pos, excess: self.excess }], more: false,
                }),
                Action::Locate { cursor: want, pos: found } if want == cursor && found == pos => {
                    Ok(Answer::Located { height: 17, exact: true })
                }
                _ => Err(Unknown),
            }
        }
        fn historical_kernel_in_slice(&mut self, query: Query, _budget: std::time::Duration) -> Result<Option<Answer>, Unknown> {
            if self.queries.borrow().is_empty() && self.pending.is_none() {
                self.pending = Some(query);
                return Ok(None);
            }
            if self.pending.take().is_some_and(|pending| pending != query) {
                return Err(Unknown);
            }
            self.historical_kernel(query).map(Some)
        }
    }

    let (mut a, mut b, mut chain) = pair()?;
    let input_value = 5u64.saturating_mul(GRIN);
    let input = fee_fixture_input(&mut a, input_value)?;
    let amount = input_value.checked_sub(grin_core::libtx::tx_fee(1, 1, 1)).checked()?;
    let p = rpc(&mut a, "paycore.send.prepare", json!({"amount": amount, "inputs": [input]}))?.checked()?;
    let op_field = p.get("op").checked()?;
    let op = <[u8; 16]>::try_from(unhex(op_field.as_str().checked()?)?).checked()?;
    let s2 = rpc(&mut b, "paycore.receive.draft", json!({"slate": p.get("slate")}))?.checked()?;
    let finalized = rpc(&mut a, "paycore.send.finalize", json!({"op": op_field, "slate": s2.get("slate")}))?.checked()?;
    let tx = unhex(finalized.get("tx").and_then(Value::as_str).checked()?)?;
    if reanchor {
        chain.mine(&tx, &mut [&mut a, &mut b])?;
        assert!(a.b.core().send_kernel_height(&op).is_some());
    }
    let signed = tx.clone();
    let tx: Transaction = ser::deserialize(&mut tx.as_slice(), ser::ProtocolVersion::local(), ser::DeserializationMode::default()).checked()?;
    assert_eq!(tx.outputs().len(), 1, "the sender must have no change");

    let tip = Tip { height: 40, hash: [0x40; 32] };
    let queries = Rc::new(RefCell::new(Vec::new()));
    let mut live = Vec::new();
    if let Some(pos) = unspent {
        let k = kc(1)?;
        let key = KeyPath::Legacy { account: 0, index: 0 }.to_identifier();
        let switch = SwitchCommitmentType::Regular;
        let commit = k.commit(input_value, &key, switch).checked()?;
        let proof = proof::create(&k, &ProofBuilder::new(&k), input_value, &key, switch, commit, None).checked()?;
        live.push(fly_paycore_bridge::chain_port::OutputFact {
            commit: commit.0, proof: proof.proof.get(..proof.plen).checked()?.to_vec(), pos, coinbase: false,
        });
    }
    // the wallet's other output is still there: a new payment has what to spend
    let spare = matches!(search, KernelSearch::Complete) && unspent.is_none() && !reanchor;
    if spare {
        let k = kc(1)?;
        let key = KeyPath::Legacy { account: 0, index: 1 }.to_identifier();
        let switch = SwitchCommitmentType::Regular;
        let value = 3u64.saturating_mul(GRIN);
        let commit = k.commit(value, &key, switch).checked()?;
        let proof = proof::create(&k, &ProofBuilder::new(&k), value, &key, switch, commit, None).checked()?;
        live.push(fly_paycore_bridge::chain_port::OutputFact {
            commit: commit.0, proof: proof.proof.get(..proof.plen).checked()?.to_vec(), pos: 2, coinbase: false,
        });
    }
    let next_payment = |wallet: &mut Wallet| -> TestResult<Result<Value, Value>> {
        rpc(wallet, "paycore.send.quote", json!({"amount": GRIN}))
    };
    let excess = match search {
        KernelSearch::PartialMiss => [0; 33],
        _ => a.b.core().send_result(&op).checked()?.excess,
    };
    a.b.set_chain_feed(Box::new(KernelFeed {
        search, reanchor, unavailable_once: reanchor, live,
        tip, excess, queries: queries.clone(), pending: None,
    }));
    *a.selected.borrow_mut() = Some((tip.height, tip.hash));
    let assert_blocked = |wallet: &mut Wallet| -> TestResult {
        rpc(wallet, "paycore.send.pump", json!({}))?.checked()?;
        assert!(rpc(wallet, "paycore.send.broadcast", json!({"op": op_field}))?.is_err());
        assert!(wallet.posted.borrow().is_empty());
        Ok(())
    };
    if reanchor {
        rpc(&mut a, "paycore.chain.sync", json!({}))?.checked()?;
        assert!(a.b.core().old_search_running());
        assert_eq!(a.b.core().send_kernel_height(&op), None);
        assert_blocked(&mut a)?;
    }
    let yielded = rpc(&mut a, "paycore.chain.sync", json!({}))?.checked()?;
    assert!(!a.b.core().old_search_running());
    if unspent == Some(7) {
        let state = |wallet: &mut Wallet| -> TestResult<Value> {
            let history = rpc(wallet, "paycore.history", json!({}))?.checked()?;
            Ok(history.pointer("/sends/0/state").checked()?.clone())
        };
        assert_eq!(state(&mut a)?, "stopped");
        assert_blocked(&mut a)?;
        let sent = rpc(&mut a, "paycore.send.broadcast", json!({"op": op_field, "again": true}))?.checked()?;
        assert!(sent.get("outcome").is_some());
        assert_eq!(*a.posted.borrow(), vec![signed]);
        assert_eq!(state(&mut a)?, "finalized");
        return Ok(());
    }
    if unspent.is_some() {
        rpc(&mut a, "paycore.send.pump", json!({}))?.checked()?;
        assert_eq!(*a.posted.borrow(), vec![signed.clone()]);
        rpc(&mut a, "paycore.send.broadcast", json!({"op": op_field}))?.checked()?;
        assert_eq!(*a.posted.borrow(), vec![signed; 2]);
        return Ok(());
    }
    assert_eq!(yielded.get("more").and_then(Value::as_bool), Some(true));
    assert!(queries.borrow().is_empty());
    rpc(&mut a, "paycore.chain.sync", json!({}))?.checked()?;
    assert_eq!(queries.borrow().len(), 1);
    assert_eq!(queries.borrow().first().checked()?.made, 2);
    let history = rpc(&mut a, "paycore.history", json!({}))?.checked()?;
    let row = history.get("sends").and_then(Value::as_array).and_then(|rows| rows.first()).checked()?;
    assert_eq!(row.get("kernel_history_bytes").and_then(Value::as_u64), Some(AUTOMATIC_BYTES.saturating_add(1)));
    rpc(&mut a, "paycore.chain.sync", json!({}))?.checked()?;
    assert_eq!(queries.borrow().len(), 1, "awaits explicit consent");
    assert_blocked(&mut a)?;
    let refused = next_payment(&mut a)?.checked_error()?;
    assert!(refused.pointer("/data/reason").and_then(Value::as_str).is_some_and(|why| why.contains("contested")), "{refused}");
    rpc(&mut a, "paycore.history.download_kernel", json!({"op": op_field, "bytes": AUTOMATIC_BYTES.saturating_add(1)}))?.checked()?;
    rpc(&mut a, "paycore.chain.sync", json!({}))?.checked()?;
    rpc(&mut a, "paycore.chain.sync", json!({}))?.checked()?;
    let status = rpc(&mut a, "paycore.send.status", json!({"op": op_field}))?.checked()?;
    let history = rpc(&mut a, "paycore.history", json!({}))?.checked()?;
    let row = history.pointer("/sends/0").checked()?;
    let uncovered = matches!(search, KernelSearch::PartialMiss);
    for result in [row, &status] {
        assert_eq!(result.get("kernel_history_uncovered").and_then(Value::as_bool), Some(uncovered));
    }
    if uncovered {
        assert_eq!(queries.borrow().len(), 2, "finished scanning the available suffix");
        assert_eq!(row.get("kernel_history_reading"), Some(&json!(false)));
        assert_eq!(row.get("kernel_history_bytes"), Some(&Value::Null));
        assert_ne!(status.get("state").and_then(Value::as_str), Some("confirmed"));
        assert_eq!(status.get("kernel_height"), Some(&Value::Null));
        assert_blocked(&mut a)?;
        *a.selected.borrow_mut() = Some((tip.height, [0x41; 32]));
        let stale = rpc(&mut a, "paycore.send.status", json!({"op": op_field}))?.checked()?;
        assert_eq!(stale.get("kernel_history_uncovered"), Some(&json!(false)));
        return Ok(());
    }
    assert_eq!(queries.borrow().len(), 3);
    assert_eq!(status.get("state").and_then(Value::as_str), Some("confirmed"));
    assert_eq!(status.get("kernel_height").and_then(Value::as_u64), Some(17));
    assert_eq!(status.get("kernel_from_history").and_then(Value::as_bool), Some(true));
    assert_eq!(a.b.core().send_kernel_height(&op), None, "journal keeps its existing format");
    assert_blocked(&mut a)?;
    if spare {
        assert!(next_payment(&mut a)?.is_ok(), "the proved payment stops nothing");
        let draft = rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN}))?.checked()?;
        rpc(&mut a, "paycore.send.cancel", json!({"op": draft.get("op")}))?.checked()?;
    }

    *a.selected.borrow_mut() = Some((tip.height, [0x41; 32]));
    let status = rpc(&mut a, "paycore.send.status", json!({"op": op_field}))?.checked()?;
    assert_ne!(status.get("state").and_then(Value::as_str), Some("confirmed"));
    let shown = rpc(&mut a, "paycore.history", json!({}))?.checked()?;
    // a cancelled draft may be listed too, in the order of random ids
    let shown = shown.get("sends").and_then(Value::as_array).checked()?.iter().find(|row| row.get("op") == Some(&json!(op_field))).checked()?;
    assert_eq!((shown.get("proved_height"), shown.get("proved_bound")), (Some(&json!(17)), Some(&json!(false))),
        "what was proved is still shown");
    assert!(next_payment(&mut a)?.is_err(), "without a current history it is contested again");
    if spare {
        // COIN-3: R_UNDO blocks later the core counts it as dead. Only the
        // search of old outputs says so, and the window must not.
        for height in tip.height.saturating_add(1)..=tip.height.saturating_add(fly_paycore_wallet::R_UNDO) {
            let hash = [height.to_le_bytes().first().copied().unwrap_or_default(); 32];
            a.b.core_mut().chain_advance(&Advance { height, hash, ..Advance::default() }).checked()?;
        }
        *a.selected.borrow_mut() = a.b.core().tip();
        assert_eq!(a.b.core().send_status(&op), Some(fly_paycore_wallet::SendStatus::Dead));
        let state = |wallet: &mut Wallet| -> TestResult<Value> {
            let history = rpc(wallet, "paycore.history", json!({}))?.checked()?;
            let status = rpc(wallet, "paycore.send.status", json!({"op": op_field}))?.checked()?;
            // the cancelled draft above is listed too, in the order of random ids
            let listed = history.get("sends").and_then(Value::as_array).checked()?.iter()
                .find(|row| row.get("op") == Some(&json!(op_field)))
                .and_then(|row| row.get("state")).checked()?.clone();
            assert_eq!(status.get("state"), Some(&listed));
            Ok(listed)
        };
        assert_eq!(state(&mut a)?, "confirmed");
        assert!(next_payment(&mut a)?.is_ok());
        *a.selected.borrow_mut() = Some((tip.height, [0x41; 32]));
        assert_eq!(state(&mut a)?, "contested");
        assert!(next_payment(&mut a)?.is_ok(), "its kernel was looked for: a new block stops nothing");
        // the proof is in memory only: another chain layer, as after a restart
        a.b.set_chain_feed(Box::new(KernelFeed {
            search, reanchor: false, unavailable_once: false, live: Vec::new(),
            tip, excess, queries: queries.clone(), pending: None,
        }));
        assert_eq!(state(&mut a)?, "contested", "not said to have failed");
        assert!(next_payment(&mut a)?.is_err(), "it may have been paid");
    }
    Ok(())
}

/// A new block does not make a received payment uncertain, and nothing
/// becomes received before the block is checked.
#[test]
fn a_new_block_keeps_what_was_received_and_grants_nothing_new() -> TestResult {
    let (mut a, mut b, mut chain) = pair()?;
    let p = rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN}))?.checked()?;
    let s2 = rpc(&mut b, "paycore.receive.draft", json!({"slate": p.get("slate")}))?.checked()?;
    let fin = rpc(&mut a, "paycore.send.finalize", json!({"op": p.get("op"), "slate": s2.get("slate")}))?.checked()?;
    let tx = unhex(fin.get("tx").and_then(Value::as_str).checked()?)?;
    chain.mine(&tx, &mut [&mut a, &mut b])?;
    // the status to act on, whether it is shown as received, and the block of the payment
    let told = |w: &mut Wallet| -> TestResult<(Value, Value, Value)> {
        let history = rpc(w, "paycore.history", json!({}))?.checked()?;
        let row = history.pointer("/incoming/0").checked()?;
        Ok((row["status"].clone(), row["settled"].clone(), row["kernel_height"].clone()))
    };
    let at = json!(b.b.core().tip_height());
    chain.empty(1, &mut [&mut a, &mut b])?;
    assert_eq!(told(&mut b)?, (json!("preliminary"), json!(false), at.clone()), "two of three");
    // the third block: read, but not yet known to be the tip the network has chosen
    let (height, _) = b.b.core().tip().checked()?;
    let next = height.saturating_add(1);
    *b.selected.borrow_mut() = Some((next, [0x31; 32]));
    b.b.core_mut().chain_advance(&Advance { height: next, hash: [0x32; 32], ..Advance::default() }).checked()?;
    assert_eq!(told(&mut b)?, (json!("preliminary"), json!(false), at.clone()), "nothing is granted before the check");
    *b.selected.borrow_mut() = Some((next, [0x32; 32]));
    assert_eq!(told(&mut b)?, (json!("confirmed"), json!(true), at.clone()));
    // the fourth is on its way, and the fifth, and then the tip is not known at all
    for selected in [Some((next + 1, [0x33; 32])), Some((next + 2, [0x34; 32])), None] {
        *b.selected.borrow_mut() = selected;
        assert_eq!(told(&mut b)?, (json!("preliminary"), json!(true), at.clone()), "{selected:?}");
    }
    // another number of confirmations is judged by the same block
    rpc(&mut b, "paycore.settings.confirmations", json!({"count": 4}))?.checked()?;
    assert_eq!(told(&mut b)?.1, json!(false));
    rpc(&mut b, "paycore.settings.confirmations", json!({"count": 3}))?.checked()?;
    // the block of the payment itself is undone: that is no longer received
    b.b.core_mut().chain_rollback(at.as_u64().checked()?.saturating_sub(1)).checked()?;
    let (_, settled, kernel) = told(&mut b)?;
    assert_eq!((settled, kernel), (json!(false), Value::Null));
    Ok(())
}

/// COIN-4: the history says by which block a payment came whose own block
/// the wallet missed, and when that is deep enough.
#[test]
fn a_receipt_found_by_the_search_is_told_with_an_upper_bound() -> TestResult {
    let (mut a, mut b, _) = pair()?;
    let p = rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN}))?.checked()?;
    let s2 = rpc(&mut b, "paycore.receive.draft", json!({"slate": p.get("slate")}))?.checked()?;
    let fin = rpc(&mut a, "paycore.send.finalize", json!({"op": p.get("op"), "slate": s2.get("slate")}))?.checked()?;
    let tx = unhex(fin.get("tx").and_then(Value::as_str).checked()?)?;
    let tx: Transaction = ser::deserialize(&mut tx.as_slice(), ser::ProtocolVersion::local(), ser::DeserializationMode::default()).checked()?;
    let core = b.b.core_mut();
    core.chain_reanchor_extending(10, [10; 32]).checked()?;
    let outputs = tx.outputs().iter().zip(20u64..).map(|(o, pos)| (o.commitment(), o.proof, pos, false)).collect();
    core.old_apply(&fly_paycore_wallet::OldPiece {
        piece: 0, last: true, pieces: 1, before: 10, at: (10, [10; 32]), outputs, bare: None,
    }).checked()?;
    *b.selected.borrow_mut() = Some((10, [10; 32]));
    let told = |w: &mut Wallet| -> TestResult<(Option<u64>, Option<bool>)> {
        let history = rpc(w, "paycore.history", json!({}))?.checked()?;
        let row = history.pointer("/incoming/0").checked()?;
        assert_eq!(row.get("kernel_height"), Some(&Value::Null));
        Ok((row.get("found_by_height").and_then(Value::as_u64), row.get("found_settled").and_then(Value::as_bool)))
    };
    assert_eq!(told(&mut b)?, (Some(10), Some(false)));
    for height in [11u8, 12] {
        b.b.core_mut().chain_advance(&Advance { height: height.into(), hash: [height; 32], ..Advance::default() }).checked()?;
    }
    assert_eq!(told(&mut b)?, (Some(10), Some(false)), "not at the selected tip");
    *b.selected.borrow_mut() = Some((12, [12; 32]));
    assert_eq!(told(&mut b)?, (Some(10), Some(true)), "three confirmations at least");
    // the exchange asks for one payment, and hears the same
    let id = rpc(&mut b, "paycore.history", json!({}))?.checked()?.pointer("/incoming/0/slate_id").checked()?.clone();
    let status = rpc(&mut b, "paycore.receive.status", json!({"slate_id":id}))?.checked()?;
    assert_eq!((status.get("found_settled"), status.get("rechecking")), (Some(&json!(true)), Some(&json!(false))));
    Ok(())
}

/// A whole payment, an invoice and a payment received without a record,
/// between two wallets, with nothing but JSON-RPC between the "UI" and the core.
#[test]
fn payments_through_json_only() -> TestResult {
    let (mut a, mut b, mut chain) = pair()?;
    assert_eq!(
        (*rpc(&mut a, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("spendable").checked()?),
        "8000000000"
    );
    let info = rpc(&mut a, "paycore.info", json!({}))?.checked()?;
    assert_eq!(
        ((*info.get("api_version").checked()?).as_u64(), (*info.get("tip_height").checked()?).as_u64()),
        (Some(1), Some(2))
    );

    // ordinary send with a payment proof; the amount as a decimal string
    let to = (*rpc(&mut b, "paycore.address", json!({}))?.checked()?.get("address").checked()?).clone();
    let p = rpc(
        &mut a,
        "paycore.send.prepare",
        json!({"amount": "2000000000", "proof_to": to}),
    )?
    .checked()?;
    // The review must be bound to the operation, even with no UI cache.
    let review = rpc(&mut a, "paycore.send.review", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!((*review.get("receiver_address").checked()?), to);
    assert_eq!((*review.get("amount").checked()?), "2000000000");
    assert!((*review.get("fee").checked()?).as_str().checked()?.parse::<u64>().checked()? > 0);
    let s2 = rpc(
        &mut b,
        "paycore.receive.draft",
        json!({"slate": (*p.get("slate").checked()?)}),
    )?
    .checked()?;
    let fin = rpc(
        &mut a,
        "paycore.send.finalize",
        json!({"op": (*p.get("op").checked()?), "slate": (*s2.get("slate").checked()?)}),
    )?
    .checked()?;
    assert_eq!((*(*fin.get("payment_proof").checked()?).get("amount").checked()?), "2000000000");
    assert_eq!((*(*fin.get("payment_proof").checked()?).get("receiver_address").checked()?), to);
    // a signed payment is not shown for signing again (K123)
    assert_eq!(
        (*(*rpc(&mut a, "paycore.send.review", json!({"op": (*p.get("op").checked()?)}))?.checked_error()?.get("data").checked()?).get("kind").checked()?),
        "refused"
    );
    // the stored result is the same and broadcasting never signs again
    assert_eq!(
        rpc(&mut a, "paycore.send.result", json!({"op": (*p.get("op").checked()?)}))?.checked()?,
        fin
    );
    *a.answer.borrow_mut() = Broadcast::Unknown;
    assert_eq!(
        (*rpc(&mut a, "paycore.send.broadcast", json!({"op": (*p.get("op").checked()?)}))?.checked()?.get("outcome").checked()?),
        "unknown"
    );
    *a.answer.borrow_mut() = Broadcast::Accepted;
    assert_eq!(
        (*rpc(&mut a, "paycore.send.broadcast", json!({"op": (*p.get("op").checked()?)}))?.checked()?.get("outcome").checked()?),
        "accepted"
    );
    let tx = unhex((*fin.get("tx").checked()?).as_str().checked()?)?;
    assert_eq!(*a.posted.borrow(), vec![tx.clone(), tx.clone()]);
    assert_eq!(a.b.core().signatures_made(), 1);
    let st = rpc(&mut a, "paycore.send.status", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!((*st.get("state").checked()?), "finalized");
    assert_eq!(
        (*st.get("broadcasts").checked()?),
        json!({"accepted": 1, "rejected": 0, "unknown": 1})
    );

    let incoming = (*(*rpc(&mut b, "paycore.history", json!({}))?.checked()?.get("incoming").checked()?).get(0).checked()?).clone();
    let sid = (*incoming.get("slate_id").checked()?).clone();
    assert_eq!((*incoming.get("status").checked()?), "not_confirmed");
    assert_eq!((*incoming.get("status_rule").checked()?), "S4");
    assert_eq!(
        (*rpc(&mut b, "paycore.receive.status", json!({"slate_id": sid}))?.checked()?.get("status_rule").checked()?),
        "S4"
    );
    chain.mine(&tx, &mut [&mut a, &mut b])?;
    chain.empty(2, &mut [&mut a, &mut b])?;
    assert_eq!(
        (*rpc(&mut a, "paycore.send.status", json!({"op": (*p.get("op").checked()?)}))?.checked()?.get("state").checked()?),
        "confirmed"
    );
    let row = rpc(&mut b, "paycore.receive.status", json!({"slate_id": sid}))?.checked()?;
    assert_eq!(
        ((*row.get("status").checked()?).as_str(), (*row.get("status_rule").checked()?).as_str()),
        (Some("confirmed"), Some("S8"))
    );
    assert_eq!(
        (*rpc(&mut b, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("spendable").checked()?),
        "2000000000"
    );

    assert_eq!((*(*(*rpc(&mut b, "paycore.history", json!({}))?.checked()?.get("incoming").checked()?).get(0).checked()?).get("status_rule").checked()?), "S8");

    // K190: the history says in which block and against which tip, and the
    // number of confirmations that makes "received" is the owner's to
    // choose - one at least. It changes the word, never the money.
    let h = rpc(&mut b, "paycore.history", json!({}))?.checked()?;
    assert_eq!(h.get("at_tip"), Some(&json!(true)));
    let (tip, kernel) = ((*h.get("tip_height").checked()?).as_u64().checked()?, (*(*(*h.get("incoming").checked()?).get(0).checked()?).get("kernel_height").checked()?).as_u64().checked()?);
    assert_eq!((tip - kernel + 1, (*h.get("k_conf").checked()?).as_u64()), (3, Some(3)));
    let sent = (*(*rpc(&mut a, "paycore.history", json!({}))?.checked()?.get("sends").checked()?).get(0).checked()?).clone();
    assert_eq!(((*sent.get("kernel_height").checked()?).as_u64(), (*sent.get("signed").checked()?).as_bool()), (Some(kernel), Some(true)));
    let balance = rpc(&mut b, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
    assert_eq!(rpc(&mut b, "paycore.settings.confirmations", json!({"count": 4}))?.checked()?, json!({"k_conf": 4}));
    let h = rpc(&mut b, "paycore.history", json!({}))?.checked()?;
    assert_eq!(((*h.get("k_conf").checked()?).as_u64(), (*(*(*h.get("incoming").checked()?).get(0).checked()?).get("status").checked()?).as_str(), (*(*(*h.get("incoming").checked()?).get(0).checked()?).get("status_rule").checked()?).as_str()), (Some(4), Some("preliminary"), Some("S6")));
    assert_eq!(rpc(&mut b, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone(), balance);
    for count in [0u64, 1001] {
        assert_eq!(kind(&rpc(&mut b, "paycore.settings.confirmations", json!({"count": count}))?.checked_error()?)?, "invalid_params", "{count}");
    }
    assert_eq!((*rpc(&mut b, "paycore.history", json!({}))?.checked()?.get("k_conf").checked()?), 4, "a refused number changed the one in force");
    rpc(&mut b, "paycore.settings.confirmations", json!({"count": 1}))?.checked()?;
    assert_eq!((*(*(*rpc(&mut b, "paycore.history", json!({}))?.checked()?.get("incoming").checked()?).get(0).checked()?).get("status").checked()?), "confirmed");
    rpc(&mut b, "paycore.settings.confirmations", json!({"count": 3}))?.checked()?;
    // K191: the reply made to an incoming payment is given again as it was
    assert_eq!((*(*(*h.get("incoming").checked()?).get(0).checked()?).get("reply_kept").checked()?), true);
    assert_eq!((*rpc(&mut b, "paycore.receive.reply", json!({"slate_id": sid}))?.checked()?.get("slate").checked()?), (*s2.get("slate").checked()?));
    assert_eq!(kind(&rpc(&mut b, "paycore.receive.reply", json!({"slate_id": "00".repeat(16)}))?.checked_error()?)?, "not_found");
    // K200: and the sender's text as it came, read only; of a payment given up it is not kept
    assert_eq!((*(*(*h.get("incoming").checked()?).get(0).checked()?).get("request_kept").checked()?), true);
    let ops = b._sim.ops();
    assert_eq!((*rpc(&mut b, "paycore.receive.request", json!({"slate_id": sid}))?.checked()?.get("slate").checked()?), (*p.get("slate").checked()?));
    assert_eq!(b._sim.ops(), ops);
    assert_eq!(kind(&rpc(&mut b, "paycore.receive.request", json!({"slate_id": "00".repeat(16)}))?.checked_error()?)?, "not_found");
    assert_eq!(rpc(&mut b, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone(), balance);

    // A change of selected branch precedes the wallet's next sync step.
    let applied = b.b.core().tip().checked()?;
    *b.selected.borrow_mut() = Some((applied.0, [0x61; 32]));
    let displayed = rpc(&mut b, "paycore.wallet.chain_status", json!({}))?.checked()?;
    assert_eq!((*displayed.get("state").checked()?), "behind");
    assert_eq!((*displayed.get("balance").checked()?), rpc(&mut b, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone());
    assert_eq!((*displayed.get("tip_height").checked()?), (*displayed.get("selected_height").checked()?));
    let changed = rpc(&mut b, "paycore.receive.status", json!({"slate_id": sid}))?.checked()?;
    assert_eq!((*changed.get("status_rule").checked()?), "S2");
    let history = rpc(&mut b, "paycore.history", json!({}))?.checked()?;
    assert_eq!(history.get("at_tip"), Some(&json!(false)));
    let row = history.pointer("/incoming/0").checked()?;
    assert_eq!(row["status_rule"], "S2");
    assert_eq!(row["status"], "preliminary");
    assert_eq!(row["settled"], true, "it was received at the last checked block, and is shown so");
    *b.selected.borrow_mut() = Some(applied);
    assert_eq!((*rpc(&mut b, "paycore.wallet.chain_status", json!({}))?.checked()?.get("state").checked()?), "at_tip");

    // invoice: B asks for 1 grin, A pays at most 1 grin
    let inv = rpc(&mut b, "paycore.invoice.issue", json!({"amount": GRIN}))?.checked()?;
    // The issued invoice is given again as it was, while it is open
    let again = rpc(&mut b, "paycore.invoice.text", json!({"slate_id": (*inv.get("slate_id").checked()?)}))?.checked()?;
    assert_eq!(again.get("slate"), inv.get("slate"));
    assert!(rpc(&mut a, "paycore.invoice.text", json!({"slate_id": (*inv.get("slate_id").checked()?)}))?.is_err(), "only the issuer has it");
    let too_much = rpc(
        &mut a,
        "paycore.invoice.pay",
        json!({"slate": (*inv.get("slate").checked()?), "max_amount": GRIN - 1, "max_fee": GRIN}),
    )?;
    assert_eq!(kind(&too_much.checked_error()?)?, "refused");
    // what paying takes, by the payer's own count; with a fee above the
    // agreed one nothing is paid
    let review = rpc(&mut a, "paycore.invoice.review", json!({"slate": (*inv.get("slate").checked()?)}))?.checked()?;
    assert_eq!((review.get("slate_id").checked()?, review.get("amount").checked()?, review.get("paid_op").checked()?), (inv.get("slate_id").checked()?, &json!(GRIN.to_string()), &Value::Null));
    let fee: u64 = (*review.get("fee").checked()?).as_str().checked()?.parse().checked()?;
    assert!(fee > 0);
    let without_fee = rpc(&mut a, "paycore.invoice.pay", json!({
        "slate": (*inv.get("slate").checked()?), "max_amount": GRIN,
    }))?;
    assert_eq!(kind(&without_fee.checked_error()?)?, "invalid_params");
    let dearer = rpc(
        &mut a,
        "paycore.invoice.pay",
        json!({"slate": (*inv.get("slate").checked()?), "max_amount": GRIN, "max_fee": (fee - 1).to_string()}),
    )?;
    assert_eq!(kind(&dearer.checked_error()?)?, "refused");
    assert_eq!((*rpc(&mut a, "paycore.invoice.review", json!({"slate": (*inv.get("slate").checked()?)}))?.checked()?.get("paid_op").checked()?), Value::Null);
    let paid = rpc(
        &mut a,
        "paycore.invoice.pay",
        json!({"slate": (*inv.get("slate").checked()?), "max_amount": GRIN, "max_fee": (*review.get("fee").checked()?)}),
    )?
    .checked()?;
    // the history tells the payment of an invoice from an ordinary one
    let sends = (*rpc(&mut a, "paycore.history", json!({}))?.checked()?.get("sends").checked()?).clone();
    let kinds = sends.as_array().checked()?.iter().map(|row| row.get("invoice").and_then(Value::as_bool).checked()).collect::<TestResult<Vec<_>>>()?;
    assert_eq!(kinds.iter().filter(|invoice| **invoice).count(), 1);
    assert!(kinds.len() > 1);
    assert!(sends.as_array().checked()?.iter().any(|s| s.get("op") == paid.get("op") && s["invoice"] == true && s["state"] == "finalized"));
    let again = rpc(&mut a, "paycore.invoice.review", json!({"slate": (*inv.get("slate").checked()?)}))?.checked()?;
    assert_eq!((again.get("paid_op").checked()?, again.get("fee").checked()?, again.get("amount").checked()?), (paid.get("op").checked()?, review.get("fee").checked()?, review.get("amount").checked()?));
    let before = a.b.core().journal_tail();
    // Reopening an I1 only needs read access to the stored I2.
    let saved = rpc(&mut a, "paycore.send.result", json!({"op": again["paid_op"]}))?.checked()?;
    assert!(saved["slate"] == paid["slate"]);
    assert_eq!(a.b.core().journal_tail(), before);
    for args in [json!({"op": paid["op"], "plan": true}), json!({"op": paid["op"], "quote": {}})] {
        let error = rpc(&mut a, "paycore.send.take_back", args)?.checked_error()?;
        assert_eq!((error["code"].as_i64(), kind(&error)?), (Some(-32601), "method_not_found"));
    }
    assert!(rpc(&mut a, "paycore.send.cancel", json!({"op": paid["op"]}))?.is_err());
    assert_eq!(a.b.core().journal_tail(), before);
    let done = rpc(
        &mut b,
        "paycore.invoice.finalize",
        json!({"slate_id": (*inv.get("slate_id").checked()?), "slate": (*paid.get("slate").checked()?)}),
    )?
    .checked()?;
    // the payer does not broadcast a paid invoice
    assert_eq!(
        kind(&rpc(&mut a, "paycore.send.broadcast", json!({"op": (*paid.get("op").checked()?)}))?.checked_error()?)?,
        "refused"
    );
    chain.mine(&unhex((*done.get("tx").checked()?).as_str().checked()?)?, &mut [&mut a, &mut b])?;
    assert_eq!(
        (*rpc(&mut a, "paycore.send.status", json!({"op": (*paid.get("op").checked()?)}))?.checked()?.get("state").checked()?),
        "confirmed"
    );

    // received without a draft (auto receive)
    assert!(rpc(&mut b, "paycore.receive.set_auto", json!({"on": true}))?.is_ok());
    let third = rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN / 2}))?.checked()?;
    let s1 = third["slate"].as_str().checked()?;
    let (s2, _) = b.b.core().receive_stateless_with_output(s1.as_bytes(), 1000).checked()?;
    let fin = rpc(
        &mut a,
        "paycore.send.finalize",
        json!({"op": third["op"], "slate": String::from_utf8(s2).checked()?}),
    )?
    .checked()?;
    chain.mine(&unhex((*fin.get("tx").checked()?).as_str().checked()?)?, &mut [&mut a, &mut b])?;
    let hist = rpc(&mut a, "paycore.history", json!({}))?.checked()?;
    assert_eq!((*hist.get("sends").checked()?).as_array().checked()?.len(), 3);
    assert!((*hist.get("sends").checked()?)
        .as_array()
        .checked()?
        .iter()
        .all(|s| s["state"] == "confirmed"));
    // K194: money that came with no record of a payment is listed too, and
    // only that. For the receiver: what unattended receive took, with its
    // block; the two payments it has a record of are not said twice.
    let got = rpc(&mut b, "paycore.history", json!({}))?.checked()?;
    let found = (*got.get("found").checked()?).as_array().checked()?;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        ((*found.get(0).checked()?).get("amount").checked()?, (*found.get(0).checked()?).get("height").checked()?, (*found.get(0).checked()?).get("by_search").checked()?, (*found.get(0).checked()?).get("coinbase").checked()?, (*found.get(0).checked()?).get("spent_height").checked()?),
        (&json!((GRIN / 2).to_string()), got.get("tip_height").checked()?, &json!(false), &json!(false), &Value::Null)
    );
    assert_eq!((*got.get("incoming").checked()?).as_array().checked()?.len(), 2);
    // every operation says where it stands in time
    let before_its_block = |row: &Value| row["made_height"].as_u64().is_some_and(|made| Some(made) < row["kernel_height"].as_u64());
    assert!((*got.get("incoming").checked()?).as_array().checked()?.iter().all(before_its_block));
    assert!((*hist.get("sends").checked()?).as_array().checked()?.iter().all(before_its_block));
    // for the sender: the coins it began with, each with the block that
    // spent it - and not the change of its own three payments
    let found = (*hist.get("found").checked()?).as_array().checked()?;
    let said = found.iter().map(|entry| -> TestResult<_> {
        Ok((entry.get("amount").and_then(Value::as_str).checked()?,
            entry.get("height").and_then(Value::as_u64).checked()?,
            entry.get("spent_height").and_then(Value::as_u64)))
    }).collect::<TestResult<Vec<_>>>()?;
    assert_eq!(said, [("5000000000", 1, Some(3)), ("3000000000", 1, Some(6))], "newest first, then by commitment");
    // the list is a reading: nothing is written
    let ops = a._sim.ops();
    rpc(&mut a, "paycore.history", json!({}))?.checked()?;
    assert_eq!(a._sim.ops(), ops);
    Ok(())
}

/// K195: the owner's outputs, the mark "not to be spent" and the choice of
/// what a payment is paid with. The wallet begins with two coins, 5 and 3.
#[test]
fn the_owner_chooses_what_is_spent() -> TestResult {
    let (mut a, mut b, mut chain) = pair()?;
    let list = |w: &mut Wallet| -> TestResult<Vec<Value>> {
        let reply = rpc(w, "paycore.outputs.list", json!({}))?.checked()?;
        Ok(reply.get("outputs").and_then(Value::as_array).checked()?.clone())
    };
    let balance = |w: &mut Wallet| -> TestResult<_> {
        let balance = rpc(w, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
        Ok((balance.get("spendable").and_then(Value::as_str).checked()?.to_owned(), balance.get("reserved").and_then(Value::as_str).checked()?.to_owned(), balance.get("kept").and_then(Value::as_str).checked()?.to_owned()))
    };
    let s = |x: &str| x.to_string();
    let outs = list(&mut a)?;
    let seen = outs.iter().map(|output| -> TestResult<_> {
        Ok((output.get("amount").and_then(Value::as_str).checked()?,
            output.get("state").and_then(Value::as_str).checked()?,
            output.get("kept").and_then(Value::as_bool).checked()?))
    }).collect::<TestResult<Vec<_>>>()?;
    assert_eq!(seen, [("5000000000", "spendable", false), ("3000000000", "spendable", false)], "the largest first");
    let (five, three) = ((*(*outs.get(0).checked()?).get("commit").checked()?).clone(), (*(*outs.get(1).checked()?).get("commit").checked()?).clone());
    let ops = a._sim.ops();
    list(&mut a)?;
    assert_eq!(a._sim.ops(), ops, "the list is a reading");

    // the mark: the output is the owner's still, and not on offer
    assert_eq!(rpc(&mut a, "paycore.outputs.keep", json!({"commit": five, "on": true}))?.checked()?, json!({"kept": true}));
    assert_eq!(balance(&mut a)?, (s("3000000000"), s("0"), s("5000000000")));
    assert_eq!((*(*list(&mut a)?.get(0).checked()?).get("kept").checked()?), true);
    let marked = a._sim.ops();
    rpc(&mut a, "paycore.outputs.keep", json!({"commit": five, "on": true}))?.checked()?;
    assert_eq!(a._sim.ops(), marked, "marked already: nothing is written");
    // the wallet's own choice passes it by: 4 cannot be paid from the 3 that are on offer
    let e = rpc(&mut a, "paycore.send.prepare", json!({"amount": 4 * GRIN}))?.checked_error()?;
    assert_eq!(kind(&e)?, "insufficient_funds");
    // an output that is not this wallet's, and what is not a mark
    let foreign = "09".to_string() + &"ab".repeat(32);
    assert_eq!(kind(&rpc(&mut a, "paycore.outputs.keep", json!({"commit": foreign, "on": true}))?.checked_error()?)?, "not_found");
    for bad in [json!({"commit": five}), json!({"commit": five, "on": "yes"}), json!({"commit": "zz", "on": true}), json!({"on": true})] {
        assert_eq!(kind(&rpc(&mut a, "paycore.outputs.keep", bad.clone())?.checked_error()?)?, "invalid_params", "{bad}");
    }

    // the choice: exactly these outputs, all of them, or nothing
    let prepare = |w: &mut Wallet, extra: Value| {
        let mut params = json!({"amount": GRIN});
        params.as_object_mut().checked()?.extend(extra.as_object().checked()?.clone());
        rpc(w, "paycore.send.prepare", params)
    };
    let refused = |w: &mut Wallet, extra: Value| -> TestResult<String> {
        let err = prepare(w, extra)?.checked_error()?;
        Ok(err.pointer("/data/reason").and_then(Value::as_str).unwrap_or_default().to_owned())
    };
    assert_eq!(refused(&mut a, json!({"inputs": [five]}))?, "a chosen output is marked not to be spent");
    assert_eq!(refused(&mut a, json!({"inputs": []}))?, "no output is chosen");
    assert_eq!(refused(&mut a, json!({"inputs": [three, three]}))?, "an output is chosen twice");
    assert_eq!(refused(&mut a, json!({"inputs": [foreign]}))?, "a chosen output is not an unspent output of this wallet");
    assert_eq!((*(*rpc(&mut a, "paycore.send.prepare", json!({"amount": 3 * GRIN, "inputs": [three]}))?.checked_error()?.get("data").checked()?).get("reason").checked()?), "the chosen outputs do not cover the amount and its fee");
    for bad in [json!({"inputs": "all"}), json!({"inputs": ["zz"]}), json!({"spend_kept": true}), json!({"inputs": [three], "spend_kept": 1})] {
        assert_eq!(kind(&prepare(&mut a, bad.clone())?.checked_error()?)?, "invalid_params", "{bad}");
    }
    assert_eq!(balance(&mut a)?, (s("3000000000"), s("0"), s("5000000000")), "nothing was reserved by a refusal");

    // paid with the chosen one, with a payment proof asked of the
    // recipient: the 3 is held, the marked 5 is not touched
    let to = (*rpc(&mut b, "paycore.address", json!({}))?.checked()?.get("address").checked()?).clone();
    let p = prepare(&mut a, json!({"inputs": [three], "proof_to": to}))?.checked()?;
    assert_eq!(history_reserves(&mut a)?, [3 * GRIN]);
    assert_eq!(balance(&mut a)?, (s("0"), s("3000000000"), s("5000000000")));
    assert_eq!(refused(&mut a, json!({"inputs": [three]}))?, "a chosen output cannot be spent now");
    assert_eq!((*(*list(&mut a)?.get(1).checked()?).get("state").checked()?), "reserved");
    let s2 = rpc(&mut b, "paycore.receive.draft", json!({"slate": (*p.get("slate").checked()?)}))?.checked()?;
    let fin = rpc(&mut a, "paycore.send.finalize", json!({"op": (*p.get("op").checked()?), "slate": (*s2.get("slate").checked()?)}))?.checked()?;
    assert_eq!((*(*fin.get("payment_proof").checked()?).get("receiver_address").checked()?), to);
    chain.mine(&unhex((*fin.get("tx").checked()?).as_str().checked()?)?, &mut [&mut a, &mut b])?;
    let after = list(&mut a)?;
    assert_eq!(history_reserves(&mut a)?, [0]);
    assert_eq!(after.len(), 2, "the marked coin and the change");
    assert_eq!(((*after.get(0).checked()?).get("commit").checked()?, (*after.get(0).checked()?).get("kept").checked()?), (&five, &json!(true)));
    let change: u64 = (*(*after.get(1).checked()?).get("amount").checked()?).as_str().checked()?.parse().checked()?;
    assert!(change < 2 * GRIN && change > 2 * GRIN - GRIN / 10, "3 less 1 less the fee: {change}");

    // the marked one is spent only on the owner's separate word, for this payment
    let p = prepare(&mut a, json!({"inputs": [five], "spend_kept": true}))?.checked()?;
    assert_eq!(balance(&mut a)?.1, "5000000000");
    rpc(&mut a, "paycore.send.cancel", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(balance(&mut a)?.2, "5000000000", "the mark stays when the payment is cancelled");
    // taken off, the coin is on offer again
    assert_eq!(rpc(&mut a, "paycore.outputs.keep", json!({"commit": five, "on": false}))?.checked()?, json!({"kept": false}));
    assert_eq!(balance(&mut a)?.2, "0");
    let ok = rpc(&mut a, "paycore.send.prepare", json!({"amount": 4 * GRIN}))?.checked()?;
    rpc(&mut a, "paycore.send.cancel", json!({"op": (*ok.get("op").checked()?)}))?.checked()?;
    Ok(())
}

/// K199: the check code of two wallets is the same six words in both when
/// each has the other's message key and address right, and other words
/// when an address was swapped on the way; the owner's mark that it was
/// compared is written with the contact and goes when the address changes.
#[test]
fn two_wallets_show_one_check_code() -> TestResult {
    let (mut a, mut b, _chain) = pair()?;
    let mut c = wallet(3, true)?;
    let reason = |e: &Value| e.pointer("/data/reason").and_then(Value::as_str).unwrap_or_default().to_string();
    let words = |w: &mut Wallet, key: &Value| -> TestResult<Vec<String>> {
        let reply = rpc(w, "paycore.contacts.code", json!({"key": key}))?.checked()?;
        reply.get("words").and_then(Value::as_array).checked()?.iter()
            .map(|word| Ok(word.as_str().checked()?.to_owned()))
            .collect()
    };
    let checked = |w: &mut Wallet, key: &Value| -> TestResult<Value> {
        let reply = rpc(w, "paycore.contacts.list", json!({}))?.checked()?;
        let contact = reply.get("contacts").and_then(Value::as_array).checked()?.iter()
            .find(|item| item.get("key") == Some(key)).checked()?;
        Ok(contact.get("checked").checked()?.clone())
    };
    let key_a = (*rpc(&mut a, "paycore.identity.create", json!({}))?.checked()?.get("public").checked()?).clone();
    let key_b = (*rpc(&mut b, "paycore.identity.create", json!({}))?.checked()?.get("public").checked()?).clone();
    let (addr_a, addr_b, addr_c) = ((*rpc(&mut a, "paycore.address", json!({}))?.checked()?.get("address").checked()?).clone(), (*rpc(&mut b, "paycore.address", json!({}))?.checked()?.get("address").checked()?).clone(), (*rpc(&mut c, "paycore.address", json!({}))?.checked()?.get("address").checked()?).clone());

    // a contact without an address has nothing to check, and a stranger is not a contact
    rpc(&mut a, "paycore.contacts.set", json!({"key": key_b, "name": "B"}))?.checked()?;
    assert_eq!(reason(&rpc(&mut a, "paycore.contacts.code", json!({"key": key_b}))?.checked_error()?), "the contact has no address to check");
    assert_eq!(reason(&rpc(&mut a, "paycore.contacts.check", json!({"key": key_b, "on": true}))?.checked_error()?), "the contact has no address to check");
    assert_eq!(kind(&rpc(&mut a, "paycore.contacts.code", json!({"key": key_a}))?.checked_error()?)?, "not_found");
    assert_eq!(kind(&rpc(&mut a, "paycore.contacts.check", json!({"key": key_a, "on": true}))?.checked_error()?)?, "not_found");
    assert_eq!(kind(&rpc(&mut a, "paycore.contacts.check", json!({"key": key_b, "on": "yes"}))?.checked_error()?)?, "invalid_params");
    // a wallet with no message key of its own has no side to the code
    rpc(&mut c, "paycore.contacts.set", json!({"key": key_b, "name": "B", "address": addr_b}))?.checked()?;
    assert_eq!(reason(&rpc(&mut c, "paycore.contacts.code", json!({"key": key_b}))?.checked_error()?), "the wallet has no transport identity");
    assert_eq!(reason(&rpc(&mut c, "paycore.contacts.check", json!({"key": key_b, "on": true}))?.checked_error()?), "the wallet has no transport identity");

    // each has the other right: the same six words, read only
    rpc(&mut a, "paycore.contacts.set", json!({"key": key_b, "name": "B", "address": addr_b}))?.checked()?;
    rpc(&mut b, "paycore.contacts.set", json!({"key": key_a, "name": "A", "address": addr_a}))?.checked()?;
    let ops = a._sim.ops();
    let (at_a, at_b) = (words(&mut a, &key_b)?, words(&mut b, &key_a)?);
    assert_eq!(a._sim.ops(), ops);
    assert_eq!(at_a, at_b);
    assert_eq!(at_a.len(), 6);
    assert!(at_a.iter().all(|w| (3..=8).contains(&w.len()) && w.chars().all(|ch| ch.is_ascii_lowercase())), "{at_a:?}");
    // an address swapped on the way: other words on the side that was fooled
    rpc(&mut a, "paycore.contacts.set", json!({"key": key_b, "name": "B", "address": addr_c}))?.checked()?;
    assert_ne!(words(&mut a, &key_b)?, at_b);
    rpc(&mut a, "paycore.contacts.set", json!({"key": key_b, "name": "B", "address": addr_b}))?.checked()?;
    // a message key swapped on the way, the address right: other words too
    let key_c = (*rpc(&mut c, "paycore.identity.create", json!({}))?.checked()?.get("public").checked()?).clone();
    rpc(&mut a, "paycore.contacts.set", json!({"key": key_c, "name": "not B", "address": addr_b}))?.checked()?;
    assert_ne!(words(&mut a, &key_c)?, at_b);

    // the mark: written once, kept through a new name, gone with a new address
    assert_eq!(checked(&mut a, &key_b)?, false);
    assert_eq!(rpc(&mut a, "paycore.contacts.check", json!({"key": key_b, "on": true}))?.checked()?, json!({"checked": true}));
    let ops = a._sim.ops();
    rpc(&mut a, "paycore.contacts.check", json!({"key": key_b, "on": true}))?.checked()?;
    assert_eq!(a._sim.ops(), ops, "marked already: nothing is written");
    rpc(&mut a, "paycore.contacts.set", json!({"key": key_b, "name": "Bee", "address": addr_b}))?.checked()?;
    assert_eq!(checked(&mut a, &key_b)?, true);
    rpc(&mut a, "paycore.contacts.set", json!({"key": key_b, "name": "Bee", "address": addr_c}))?.checked()?;
    assert_eq!(checked(&mut a, &key_b)?, false, "another address was not compared");
    rpc(&mut a, "paycore.contacts.set", json!({"key": key_b, "name": "Bee", "address": addr_b}))?.checked()?;
    assert_eq!(checked(&mut a, &key_b)?, false, "and coming back does not bring the mark back");
    rpc(&mut a, "paycore.contacts.check", json!({"key": key_b, "on": true}))?.checked()?;
    assert_eq!(rpc(&mut a, "paycore.contacts.check", json!({"key": key_b, "on": false}))?.checked()?, json!({"checked": false}));
    assert_eq!(checked(&mut a, &key_b)?, false);

    // a contact of the signed book: the comparison covers the address of the card only
    let bytes = |v: &Value| -> TestResult<[u8; 32]> { unhex(v.as_str().checked()?)?.try_into().ok().checked() };
    let person = |compared: bool, moved: bool| -> TestResult<fly_paycore_bridge::PersonRoutes> {
        let mut routes = fly_paycore_bridge::PersonRoutes::default();
        assert!(routes.bind(bytes(&key_b)?, fly_paycore_bridge::ContactChannel {
            owner: [3; 32], network: 1, encryption: [4; 32], destination: None, i2p_only: false, id: [5; 32],
            glaux: false, active: true, checked: compared, moved, address: Some(bytes(&addr_b)?),
        }));
        Ok(routes)
    };
    a.b.set_person_routes(person(true, false)?);
    assert_eq!(checked(&mut a, &key_b)?, true);
    assert_eq!(reason(&rpc(&mut a, "paycore.contacts.check", json!({"key": key_b, "on": false}))?.checked_error()?), "the mark belongs to the signed card");
    rpc(&mut a, "paycore.contacts.set", json!({"key": key_b, "name": "Bee", "address": addr_c}))?.checked()?;
    rpc(&mut a, "paycore.contacts.check", json!({"key": key_b, "on": false}))?.checked()?;
    assert_eq!(checked(&mut a, &key_b)?, false, "the address of the card is not the one that would be paid");
    // the owner's own check counts where the cards were not compared, until a move
    a.b.set_person_routes(person(false, false)?);
    rpc(&mut a, "paycore.contacts.check", json!({"key": key_b, "on": true}))?.checked()?;
    assert_eq!(checked(&mut a, &key_b)?, true);
    a.b.set_person_routes(person(false, true)?);
    assert_eq!(checked(&mut a, &key_b)?, false);
    Ok(())
}

/// K200: the sender's text of an incoming payment is kept with the
/// payment's record and given again as it came; of a payment that was
/// given up it is not kept.
#[test]
fn the_senders_text_is_kept_until_the_payment_is_given_up() -> TestResult {
    let (mut a, mut b, _chain) = pair()?;
    let p = rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN}))?.checked()?;
    rpc(&mut b, "paycore.receive.draft", json!({"slate": (*p.get("slate").checked()?)}))?.checked()?;
    let id = (*rpc(&mut b, "paycore.slate.read", json!({"slate": (*p.get("slate").checked()?)}))?.checked()?.get("slate_id").checked()?).clone();
    let kept = |w: &mut Wallet| -> TestResult<Value> {
        let history = rpc(w, "paycore.history", json!({}))?.checked()?;
        Ok(history.pointer("/incoming/0/request_kept").checked()?.clone())
    };
    assert_eq!(kept(&mut b)?, true);
    assert_eq!((*rpc(&mut b, "paycore.receive.request", json!({"slate_id": id}))?.checked()?.get("slate").checked()?), (*p.get("slate").checked()?));
    rpc(&mut b, "paycore.receive.abandon", json!({"slate_id": id}))?.checked()?;
    assert_eq!(kind(&rpc(&mut b, "paycore.receive.request", json!({"slate_id": id}))?.checked_error()?)?, "not_found");
    assert_eq!(kept(&mut b)?, false);
    // an invoice of the wallet's own has no sender and no sender's text
    let inv = rpc(&mut b, "paycore.invoice.issue", json!({"amount": GRIN}))?.checked()?;
    assert_eq!(kind(&rpc(&mut b, "paycore.receive.request", json!({"slate_id": (*inv.get("slate_id").checked()?)}))?.checked_error()?)?, "not_found");
    Ok(())
}

/// K196: the owner collects outputs into one: the wallet pays itself
/// everything they hold less the fee - one output comes back, the history
/// has the payment and its arrival under one number, and what failed on
/// the way lets go of the outputs.
#[test]
fn outputs_are_collected_into_one() -> TestResult {
    let (mut a, _b, mut chain) = pair()?;
    let list = |w: &mut Wallet| -> TestResult<Vec<Value>> {
        let reply = rpc(w, "paycore.outputs.list", json!({}))?.checked()?;
        Ok(reply.get("outputs").and_then(Value::as_array).checked()?.clone())
    };
    let balance = |w: &mut Wallet| -> TestResult<_> {
        let balance = rpc(w, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
        Ok((balance.get("spendable").and_then(Value::as_str).checked()?.to_owned(), balance.get("reserved").and_then(Value::as_str).checked()?.to_owned()))
    };
    let reason = |e: &Value| e.pointer("/data/reason").and_then(Value::as_str).unwrap_or_default().to_string();
    let outs = list(&mut a)?;
    let (five, three) = ((*(*outs.get(0).checked()?).get("commit").checked()?).clone(), (*(*outs.get(1).checked()?).get("commit").checked()?).clone());

    // what is not a request, and what there is nothing to collect from
    for bad in [json!({"spend_kept": true}), json!({"inputs": "all"}), json!({"inputs": ["zz"]})] {
        assert_eq!(kind(&rpc(&mut a, "paycore.outputs.collect", bad.clone())?.checked_error()?)?, "invalid_params", "{bad}");
    }
    // a marked output is not taken by the wallet's own choice, and a named one needs the owner's word
    rpc(&mut a, "paycore.outputs.keep", json!({"commit": five, "on": true}))?.checked()?;
    assert_eq!(reason(&rpc(&mut a, "paycore.outputs.collect", json!({}))?.checked_error()?), "there are not two outputs to collect");
    let before = a._sim.ops();
    let marked = rpc(&mut a, "paycore.outputs.collect", json!({"inputs": [five, three], "plan": true}))?.checked()?;
    assert_eq!(reason(&rpc(&mut a, "paycore.outputs.collect", json!({"inputs": [five, three], "quote": marked}))?.checked_error()?), "a chosen output is marked not to be spent");
    assert_eq!(balance(&mut a)?, ("3000000000".to_string(), "0".to_string()));
    assert_eq!(a._sim.ops(), before, "a refusal wrote nothing");
    rpc(&mut a, "paycore.outputs.keep", json!({"commit": five, "on": false}))?.checked()?;

    // the wallet's own choice: everything it could spend
    let fee = grin_core::libtx::tx_fee(2, 1, 1);
    // asked first what it would come to: an answer, and nothing else
    let before = a._sim.ops();
    let plan = rpc(&mut a, "paycore.outputs.collect", json!({"plan": true}))?.checked()?;
    assert_eq!(plan["amount"], (8 * GRIN - fee).to_string());
    assert_eq!(plan["fee"], fee.to_string());
    assert_eq!(plan["inputs"], 2);
    assert_eq!(kind(&rpc(&mut a, "paycore.outputs.collect", json!({}))?.checked_error()?)?, "invalid_params");
    let mut different = plan.clone();
    different["commitments"] = json!([five, five]);
    assert_eq!(reason(&rpc(&mut a, "paycore.outputs.collect", json!({"quote": different}))?.checked_error()?), "the payment plan has changed; review it again");
    let mut different = plan.clone();
    different["fee"] = json!((fee - 1).to_string());
    assert_eq!(reason(&rpc(&mut a, "paycore.outputs.collect", json!({"quote": different}))?.checked_error()?), "the payment plan has changed; review it again");
    assert_eq!((a._sim.ops(), balance(&mut a)?), (before, ("8000000000".to_string(), "0".to_string())));
    let done = rpc(&mut a, "paycore.outputs.collect", json!({"quote": plan}))?.checked()?;
    assert_eq!(((*done.get("amount").checked()?).as_str().checked()?, (*done.get("fee").checked()?).as_str().checked()?, (*done.get("inputs").checked()?).as_u64()), ((8 * GRIN - fee).to_string().as_str(), fee.to_string().as_str(), Some(2)));
    assert_eq!(balance(&mut a)?, ("0".to_string(), "8000000000".to_string()), "held by the payment until it is in a block");
    chain.mine(&unhex((*done.get("tx").checked()?).as_str().checked()?)?, &mut [&mut a])?;
    let outs = list(&mut a)?;
    assert_eq!(outs.len(), 1);
    assert_eq!((*(*outs.get(0).checked()?).get("amount").checked()?), (8 * GRIN - fee).to_string());
    // one number for the payment and for its arrival
    let h = rpc(&mut a, "paycore.history", json!({}))?.checked()?;
    let op = done.get("op").checked()?;
    let sent = h.get("sends").and_then(Value::as_array).checked()?.iter()
        .find(|row| row.get("op") == Some(op)).checked()?.clone();
    assert!((*sent.get("slate_id").checked()?).is_string());
    let slate_id = sent.get("slate_id").checked()?;
    let came: Vec<&Value> = h.get("incoming").and_then(Value::as_array).checked()?.iter()
        .filter(|row| row.get("slate_id") == Some(slate_id)).collect();
    assert_eq!(came.len(), 1, "{h}");
    // one output is not collected
    assert_eq!(reason(&rpc(&mut a, "paycore.outputs.collect", json!({}))?.checked_error()?), "there are not two outputs to collect");
    Ok(())
}

#[test]
fn selected_outputs_move_to_the_main_account_from_one_input() -> TestResult {
    let (mut a, _b, mut chain) = pair()?;
    global::set_local_chain_type(ChainTypes::Testnet);
    let keychain = kc(1)?;
    let off_main = KeyPath::stateless(0, 7, 8, 9).checked()?.to_identifier();
    let value = 2 * GRIN;
    let commit = keychain.commit(value, &off_main, SwitchCommitmentType::Regular).checked()?;
    let proof = proof::create(
        &keychain, &ProofBuilder::new(&keychain), value, &off_main,
        SwitchCommitmentType::Regular, commit, None,
    ).checked()?;
    chain.pos = chain.pos.checked_add(1).checked()?;
    let mut funding = Advance::default();
    funding.outputs.push((commit, proof, chain.pos, false));
    chain.push(funding, &mut [&mut a])?;

    let list = |w: &mut Wallet| -> TestResult<Vec<Value>> {
        let reply = rpc(w, "paycore.outputs.list", json!({}))?.checked()?;
        Ok(reply.get("outputs").and_then(Value::as_array).checked()?.clone())
    };
    let outputs = list(&mut a)?;
    let chosen = outputs.iter().find(|o| o.get("main_account") == Some(&json!(false)))
        .and_then(|o| o.get("commit")).checked()?;
    let untouched = outputs.first().and_then(|o| o.get("commit")).checked()?;
    let before = a._sim.ops();
    let fee = grin_core::libtx::tx_fee(1, 1, 1);
    let amount = value.checked_sub(fee).checked()?;
    let plan = rpc(&mut a, "paycore.outputs.collect", json!({"inputs": [chosen], "plan": true}))?.checked()?;
    assert_eq!((plan["amount"].clone(), plan["fee"].clone(), plan["inputs"].clone()), (json!(amount.to_string()), json!(fee.to_string()), json!(1)));
    assert_eq!(a._sim.ops(), before);

    let done = rpc(&mut a, "paycore.outputs.collect", json!({"inputs": [chosen], "quote": plan}))?.checked()?;
    let held = list(&mut a)?;
    assert!(held.iter().any(|out| out.get("commit") == Some(chosen) && out.get("state") == Some(&json!("reserved"))));
    let bytes = unhex(done.get("tx").and_then(Value::as_str).checked()?)?;
    chain.mine(&bytes, &mut [&mut a])?;
    let outputs = list(&mut a)?;
    assert_eq!(outputs.len(), 3);
    assert!(outputs.iter().all(|out| out.get("commit") != Some(chosen)));
    assert!(outputs.iter().any(|out| out.get("commit") == Some(untouched)));
    assert!(outputs.iter().any(|out| {
        out.get("amount") == Some(&json!(amount.to_string())) && out.get("main_account") == Some(&json!(true))
    }));

    let selected: Vec<&Value> = outputs.iter().take(2).filter_map(|row| row.get("commit")).collect();
    let remainder = outputs.iter().find_map(|row| row.get("commit").filter(|coin| !selected.contains(coin))).checked()?;
    let fee = grin_core::libtx::tx_fee(2, 1, 1);
    let amount = (8 * GRIN).checked_sub(fee).checked()?;
    let plan = rpc(&mut a, "paycore.outputs.collect", json!({"inputs": selected, "plan": true}))?.checked()?;
    assert_eq!((plan["amount"].clone(), plan["fee"].clone(), plan["inputs"].clone()), (json!(amount.to_string()), json!(fee.to_string()), json!(2)));
    let done = rpc(&mut a, "paycore.outputs.collect", json!({"inputs": selected, "quote": plan}))?.checked()?;
    let bytes = unhex(done.get("tx").and_then(Value::as_str).checked()?)?;
    chain.mine(&bytes, &mut [&mut a])?;
    let final_outputs = list(&mut a)?;
    assert_eq!(final_outputs.len(), 2);
    assert!(final_outputs.iter().any(|out| out.get("commit") == Some(remainder)));
    assert!(final_outputs.iter().any(|out| {
        out.get("amount") == Some(&json!(amount.to_string())) && out.get("main_account") == Some(&json!(true))
    }));
    Ok(())
}

/// K196: on the owner's standing word a payment takes the wallet's small
/// outputs along and they come back inside its change - the amount paid
/// is the same, and what is marked, what would not pay for itself and
/// what the owner chose by hand is not touched.
#[test]
fn small_outputs_travel_with_a_payment() -> TestResult {
    let fresh = || -> TestResult<_> {
        let mut a = wallet(1, true)?;
        let mut b = wallet(2, true)?;
        let mut chain = Chain { height: 0, pos: 0 };
        chain.fund(1, &[5 * GRIN, 3 * GRIN, GRIN / 5, GRIN / 10, 1000], &mut [&mut a, &mut b])?;
        chain.empty(1, &mut [&mut a, &mut b])?;
        Ok((a, b, chain))
    };
    let held = |w: &mut Wallet| -> TestResult<Vec<String>> {
        let reply = rpc(w, "paycore.outputs.list", json!({}))?.checked()?;
        reply.get("outputs").and_then(Value::as_array).checked()?.iter()
            .filter(|output| output.get("state").and_then(Value::as_str) != Some("spendable"))
            .map(|output| Ok(output.get("amount").and_then(Value::as_str).checked()?.to_owned()))
            .collect()
    };
    let s = |v: u64| v.to_string();
    let fee = |inputs: usize, outputs: usize| grin_core::libtx::tx_fee(inputs, outputs, 1);

    // not asked: the payment takes what it needs
    let (mut a, mut b, mut chain) = fresh()?;
    for bad in [json!({}), json!({"on": 1}), json!({"on": "yes"})] {
        assert_eq!(kind(&rpc(&mut a, "paycore.settings.gather", bad.clone())?.checked_error()?)?, "invalid_params", "{bad}");
    }
    let p = rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN}))?.checked()?;
    assert_eq!(held(&mut a)?, [s(5 * GRIN)]);
    rpc(&mut a, "paycore.send.cancel", json!({"op": (*p.get("op").checked()?)}))?.checked()?;

    // asked: the small ones go along, the dust and the marked one stay
    let ops = a._sim.ops();
    assert_eq!(rpc(&mut a, "paycore.settings.gather", json!({"on": true}))?.checked()?, json!({"gather": true}));
    assert_eq!(a._sim.ops(), ops, "the word is kept in memory");
    assert_eq!((*rpc(&mut a, "paycore.history", json!({}))?.checked()?.get("gather").checked()?), true);
    assert_eq!((*rpc(&mut b, "paycore.history", json!({}))?.checked()?.get("gather").checked()?), false);
    let outs = (*rpc(&mut a, "paycore.outputs.list", json!({}))?.checked()?.get("outputs").checked()?).as_array().checked()?.clone();
    let fifth = outs.iter().find(|o| o["amount"] == s(GRIN / 5)).checked()?["commit"].clone();
    rpc(&mut a, "paycore.outputs.keep", json!({"commit": fifth, "on": true}))?.checked()?;
    let p = rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN}))?.checked()?;
    assert_eq!(held(&mut a)?, [s(5 * GRIN), s(3 * GRIN), s(GRIN / 10)]);
    let s2 = rpc(&mut b, "paycore.receive.draft", json!({"slate": (*p.get("slate").checked()?)}))?.checked()?;
    let fin = rpc(&mut a, "paycore.send.finalize", json!({"op": (*p.get("op").checked()?), "slate": (*s2.get("slate").checked()?)}))?.checked()?;
    chain.mine(&unhex((*fin.get("tx").checked()?).as_str().checked()?)?, &mut [&mut a, &mut b])?;
    assert_eq!((*rpc(&mut b, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("spendable").checked()?), s(GRIN), "the amount paid is the amount asked");
    let outs = (*rpc(&mut a, "paycore.outputs.list", json!({}))?.checked()?.get("outputs").checked()?).as_array().checked()?.clone();
    let now = outs.iter().map(|output| output.get("amount").and_then(Value::as_str).checked())
        .collect::<TestResult<Vec<_>>>()?;
    let change = 5 * GRIN + 3 * GRIN + GRIN / 10 - GRIN - fee(3, 2);
    assert_eq!(now, [s(change).as_str(), s(GRIN / 5).as_str(), "1000"]);

    // the owner's own choice is the whole choice
    let (mut a, _b, _chain) = fresh()?;
    rpc(&mut a, "paycore.settings.gather", json!({"on": true}))?.checked()?;
    let outs = (*rpc(&mut a, "paycore.outputs.list", json!({}))?.checked()?.get("outputs").checked()?).as_array().checked()?.clone();
    rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN, "inputs": [(*(*outs.get(0).checked()?).get("commit").checked()?)]}))?.checked()?;
    assert_eq!(held(&mut a)?, [s(5 * GRIN)]);

    // a payment that has no change has nowhere to bring them
    let (mut a, _b, _chain) = fresh()?;
    rpc(&mut a, "paycore.settings.gather", json!({"on": true}))?.checked()?;
    rpc(&mut a, "paycore.send.prepare", json!({"amount": 5 * GRIN - fee(1, 1)}))?.checked()?;
    assert_eq!(held(&mut a)?, [s(5 * GRIN)]);

    // collecting passes the dust by as well: it would cost more than it holds
    let (mut a, _b, mut chain) = fresh()?;
    let quote = rpc(&mut a, "paycore.outputs.collect", json!({"plan": true}))?.checked()?;
    let done = rpc(&mut a, "paycore.outputs.collect", json!({"quote": quote}))?.checked()?;
    assert_eq!((*done.get("inputs").checked()?), 4);
    chain.mine(&unhex((*done.get("tx").checked()?).as_str().checked()?)?, &mut [&mut a])?;
    let outs = (*rpc(&mut a, "paycore.outputs.list", json!({}))?.checked()?.get("outputs").checked()?).as_array().checked()?.clone();
    let now = outs.iter().map(|output| output.get("amount").and_then(Value::as_str).checked())
        .collect::<TestResult<Vec<_>>>()?;
    assert_eq!(now, [s(5 * GRIN + 3 * GRIN + GRIN / 5 + GRIN / 10 - fee(4, 1)).as_str(), "1000"]);

    // no more than eight go along, the smallest ones
    let mut a = wallet(1, true)?;
    let mut chain = Chain { height: 0, pos: 0 };
    let mut values = vec![5 * GRIN];
    values.extend((1..=10u64).map(|n| GRIN / 100 * n));
    chain.fund(1, &values, &mut [&mut a])?;
    chain.empty(1, &mut [&mut a])?;
    rpc(&mut a, "paycore.settings.gather", json!({"on": true}))?.checked()?;
    rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN}))?.checked()?;
    let mut expect = vec![s(5 * GRIN)];
    expect.extend((1..=8u64).rev().map(|n| s(GRIN / 100 * n)));
    assert_eq!(held(&mut a)?, expect);

    // and the word taken back
    let (mut a, _b, _chain) = fresh()?;
    rpc(&mut a, "paycore.settings.gather", json!({"on": true}))?.checked()?;
    assert_eq!(rpc(&mut a, "paycore.settings.gather", json!({"on": false}))?.checked()?, json!({"gather": false}));
    rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN}))?.checked()?;
    assert_eq!(held(&mut a)?, [s(5 * GRIN)]);
    Ok(())
}

#[test]
fn request_pay_distinguishes_explicit_payment_from_showing_an_existing_response() -> TestResult {
    let (mut payer, mut issuer, _) = pair()?;
    let address = rpc(&mut payer, "paycore.address", json!({}))?.checked()?;
    assert_eq!(address["address"].as_str().checked()?.len(), 64);
    let recipient = rpc(&mut issuer, "paycore.address", json!({}))?.checked()?;
    let request = rpc(&mut issuer, "paycore.request.issue", json!({"payer": address["slatepack"], "amount": GRIN}))?.checked()?;
    let review = rpc(&mut payer, "paycore.request.review", json!({"request": request["request"]}))?.checked()?;
    assert_eq!(review["address"], recipient["slatepack"]);
    assert_eq!(review["request_id"], request["request_id"]);
    assert!(review["paid_op"].is_null() && review["state"].is_null());
    let pay = json!({"request": request["request"], "max_amount": GRIN, "max_fee": review["fee"]});
    let mut only_existing = pay.clone();
    only_existing["existing_op"] = json!("00".repeat(16));
    let before = payer.b.core().journal_tail();
    assert!(rpc(&mut payer, "paycore.request.pay", only_existing)?.is_err());
    assert_eq!(payer.b.core().journal_tail(), before);
    let prepared = rpc(&mut payer, "paycore.request.pay", pay.clone())?.checked()?;
    let mut show = pay.clone();
    show["existing_op"] = prepared["op"].clone();
    let before = payer.b.core().journal_tail();
    assert_eq!(rpc(&mut payer, "paycore.request.pay", show.clone())?.checked()?, prepared);
    assert_eq!(payer.b.core().journal_tail(), before);
    rpc(&mut payer, "paycore.send.cancel", json!({"op": prepared["op"]}))?.checked()?;
    let after_cancel = payer.b.core().journal_tail();
    assert!(rpc(&mut payer, "paycore.request.pay", show)?.is_err());
    let replay = rpc(&mut payer, "paycore.request.pay", pay)?.checked()?;
    assert_eq!(replay, prepared);
    let review = rpc(&mut payer, "paycore.request.review", json!({"request": request["request"]}))?.checked()?;
    assert_eq!(review["state"], "cancelled");
    assert_eq!(review["paid_op"], prepared["op"]);
    assert_eq!(payer.b.core().journal_tail(), after_cancel);
    assert_eq!(payer.b.core().balance().reserved, 0);
    Ok(())
}

#[test]
fn a_signed_send_cannot_be_recalled_or_replaced_while_unconfirmed() -> TestResult {
    let (mut a, mut b, mut chain) = pair()?;
    let prepared = rpc(&mut a, "paycore.send.prepare", json!({"amount": 2 * GRIN}))?.checked()?;
    let reply = rpc(&mut b, "paycore.receive.draft", json!({"slate": prepared["slate"]}))?.checked()?;
    let op = &prepared["op"];
    let signed = rpc(&mut a, "paycore.send.finalize", json!({"op": op, "slate": reply["slate"]}))?.checked()?;
    let before = (a.b.core().journal_tail(), a.b.core().balance());
    for args in [json!({"op": op, "plan": true}), json!({"op": op, "quote": {}})] {
        let error = rpc(&mut a, "paycore.send.take_back", args)?.checked_error()?;
        assert_eq!((error["code"].as_i64(), kind(&error)?), (Some(-32601), "method_not_found"));
    }
    assert!(rpc(&mut a, "paycore.send.cancel", json!({"op": op}))?.is_err());
    let listed = rpc(&mut a, "paycore.outputs.list", json!({}))?.checked()?;
    let held = listed["outputs"].as_array().checked()?.iter().find(|o| o["state"] == "reserved").checked()?;
    let quote = rpc(&mut a, "paycore.send.quote", json!({"amount": GRIN, "inputs": [held["commit"]]}))?.checked_error()?;
    assert_eq!(quote["data"]["reason"], "a chosen output cannot be spent now");
    assert_eq!((a.b.core().journal_tail(), a.b.core().balance()), before);
    let tx = unhex(signed["tx"].as_str().checked()?)?;
    chain.mine(&tx, &mut [&mut a, &mut b])?;
    assert_eq!(a.b.core().balance().reserved, 0);
    assert_eq!(b.b.core().balance().spendable, 2 * GRIN);
    Ok(())
}

#[test]
fn collecting_without_a_receive_slot_cancels_only_the_unsigned_self_payment() -> TestResult {
    let (mut a, _b, _chain) = pair()?;
    for _ in 0..fly_paycore_wallet::MAX_OPEN_DRAFTS {
        rpc(&mut a, "paycore.invoice.issue", json!({"amount": GRIN}))?.checked()?;
    }
    let quote = rpc(&mut a, "paycore.outputs.collect", json!({"plan": true}))?.checked()?;
    let signatures = a.b.core().signatures_made();
    let err = rpc(&mut a, "paycore.outputs.collect", json!({"quote": quote}))?.checked_error()?;
    assert_eq!(kind(&err)?, "collect_cancelled");
    assert!(err.to_string().contains("too many open drafts"), "the reason is told: {err}");
    assert_eq!(a.b.core().signatures_made(), signatures);
    assert_eq!(rpc(&mut a, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("reserved"), Some(&json!("0")));
    assert!(a.posted.borrow().is_empty());
    let again = rpc(&mut a, "paycore.outputs.collect", json!({"plan": true}))?.checked()?;
    assert_eq!(again, quote);
    Ok(())
}

/// Another block is selected at any moment of the collecting: when it is
/// cancelled, the reply the wallet made to itself is given up with it.
#[test]
fn collecting_cancelled_by_a_new_tip_leaves_no_open_receipt() -> TestResult {
    let mut cancelled = 0;
    for looks in 0..60 {
        let (mut a, _b, _chain) = pair()?;
        let quote = rpc(&mut a, "paycore.outputs.collect", json!({"plan": true}))?.checked()?;
        a.tip_moves.set(Some(looks));
        let out = rpc(&mut a, "paycore.outputs.collect", json!({"quote": quote}))?;
        if a.tip_moves.take().is_some() {
            assert!(out.is_ok() && cancelled > 0, "no change of the tip was tried");
            return Ok(());
        }
        let Err(error) = out else { continue };
        if kind(&error)? != "collect_cancelled" { continue; }
        cancelled += 1;
        assert_eq!(a.b.core().balance().reserved, 0);
        for n in 0..fly_paycore_wallet::MAX_OPEN_DRAFTS {
            assert!(rpc(&mut a, "paycore.invoice.issue", json!({"amount": GRIN}))?.is_ok(), "{looks}: place {n} is taken");
        }
    }
    panic!("the collecting never finished")
}

/// K196: whatever fails while outputs are being collected, they are not
/// left held by something the owner cannot see: either nothing holds them,
/// or the history has the payment, to be finished or cancelled like any
/// other once the wallet is opened again.
#[test]
fn a_failed_collecting_is_an_ordinary_payment() -> TestResult {
    let (mut held, mut free) = (0, 0);
    for n in 1..200u64 {
        let (mut a, _b, _chain) = pair()?;
        let quote = rpc(&mut a, "paycore.outputs.collect", json!({"plan": true}))?.checked()?;
        a._sim.set_fault(Some(Fault::Fail(a._sim.ops() + n)));
        let out = rpc(&mut a, "paycore.outputs.collect", json!({"quote": quote}))?;
        a._sim.set_fault(None);
        if out.is_ok() {
            assert!(n > 1, "no failure was tried");
            break;
        }
        assert_eq!(kind(&out.checked_error()?)?, "storage");
        let b = rpc(&mut a, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
        let h = rpc(&mut a, "paycore.history", json!({}))?.checked()?;
        let sends = (*h.get("sends").checked()?).as_array().checked()?;
        if (*b.get("reserved").checked()?) == "0" {
            assert!(sends.is_empty(), "{n}");
            free += 1;
        } else {
            assert_eq!((*b.get("reserved").checked()?), "8000000000");
            assert_eq!(sends.len(), 1, "{n}");
            assert!((*(*sends.get(0).checked()?).get("state").checked()?) != "cancelled", "{n}");
            held += 1;
        }
    }
    assert!(held > 0 && free > 0);
    Ok(())
}

/// Errors are structured and stable; refusals come from the core's rules.
/// A chain layer that has nothing new for a wallet with a position, or
/// cannot say.
struct Quiet(Rc<RefCell<bool>>);
impl fly_paycore_bridge::chain_port::ChainFeed for Quiet {
    fn status(&mut self) -> Option<fly_paycore_bridge::chain_port::Status> {
        None
    }
    fn next(&mut self, _: Option<fly_paycore_bridge::chain_port::Tip>) -> Result<fly_paycore_bridge::chain_port::Step, fly_paycore_bridge::chain_port::Unknown> {
        if *self.0.borrow() {
            Ok(fly_paycore_bridge::chain_port::Step::Nothing)
        } else {
            Err(fly_paycore_bridge::chain_port::Unknown)
        }
    }
    fn post(&mut self, _: &[u8]) -> fly_paycore_bridge::chain_port::Posted {
        fly_paycore_bridge::chain_port::Posted::Unknown
    }
}

/// `paycore.send.pump`, which the profile handler calls every round, hands
/// the finished transactions that are not in the chain to the chain layer
/// by itself: one at a time, the one handed over longest ago, each no
/// more often than the pause allows - and only while the wallet has every
/// block the chain layer has. The same bytes every time, no new signature.
/// An outcome is written to the journal, and reported, only when it is not
/// the one before.
#[test]
fn finished_transactions_are_handed_to_the_chain_layer() -> TestResult {
    let (mut a, mut b, mut chain) = pair()?;
    let pay = |a: &mut Wallet, b: &mut Wallet, amount: &str| -> TestResult<_> {
        let p = rpc(a, "paycore.send.prepare", json!({"amount": amount}))?.checked()?;
        let s2 = rpc(b, "paycore.receive.draft", json!({"slate": p.get("slate").checked()?}))?.checked()?;
        let op = p.get("op").checked()?.clone();
        let fin = rpc(a, "paycore.send.finalize", json!({"op": op, "slate": s2.get("slate").checked()?}))?.checked()?;
        let tx = unhex(fin.get("tx").and_then(Value::as_str).checked()?)?;
        Ok((op, tx))
    };
    let (op1, tx1) = pay(&mut a, &mut b, "2000000000")?;
    let pump = |w: &mut Wallet| -> TestResult<Value> {
        // rounds follow one another, never at the same moment
        w.hands.advance(std::time::Duration::from_millis(1));
        Ok(rpc(w, "paycore.send.pump", json!({}))?.checked()?.get("broadcast").checked()?.clone())
    };
    let counts = |w: &mut Wallet, op: &Value| -> TestResult<Value> {
        Ok(rpc(w, "paycore.send.status", json!({"op": op}))?.checked()?.get("broadcasts").checked()?.clone())
    };
    *a.answer.borrow_mut() = Broadcast::Unknown;

    // a wallet that does not know whether it has every block hands nothing over
    assert_eq!(pump(&mut a)?, json!([]));
    let tip = Rc::new(RefCell::new(false));
    a.b.set_chain_feed(Box::new(Quiet(tip.clone())));
    rpc(&mut a, "paycore.chain.sync", json!({}))?.checked()?;
    assert_eq!(pump(&mut a)?, json!([]));
    assert!(a.posted.borrow().is_empty());

    // A stale manual window cannot bypass the pump's catch-up gate.
    assert_eq!(kind(&rpc(&mut a, "paycore.send.broadcast", json!({"op":op1}))?.checked_error()?)?, "refused");
    assert!(a.posted.borrow().is_empty());

    // at the tip: handed over, and the outcome reported and written
    *tip.borrow_mut() = true;
    rpc(&mut a, "paycore.chain.sync", json!({}))?.checked()?;
    assert_eq!(pump(&mut a)?, json!([{"op": op1, "outcome": "unknown"}]));
    assert_eq!(*a.posted.borrow(), vec![tx1.clone()]);
    // not again before its time
    assert_eq!(pump(&mut a)?, json!([]));
    assert_eq!(a.posted.borrow().len(), 1);
    // to the second: the clock of the device, set to anything, does not count
    a.hands.set_wall(std::time::SystemTime::UNIX_EPOCH);
    a.hands.advance(std::time::Duration::from_millis(29_997));
    a.hands.set_wall(std::time::SystemTime::now() + std::time::Duration::from_secs(3600));
    assert_eq!(pump(&mut a)?, json!([]));
    assert_eq!(a.posted.borrow().len(), 1, "handed over again too early");
    assert_eq!(pump(&mut a)?, json!([]));
    assert_eq!(a.posted.borrow().len(), 2, "not handed over when its time had come");
    a.posted.borrow_mut().pop();
    // when its time has come: handed over again, and the same outcome is not written again
    a.b.set_broadcast_every(std::time::Duration::ZERO);
    for _ in 0..3 {
        assert_eq!(pump(&mut a)?, json!([]));
    }
    assert_eq!(*a.posted.borrow(), vec![tx1.clone(); 4]);
    assert_eq!(counts(&mut a, &op1)?, json!({"accepted": 0, "rejected": 0, "unknown": 1}));
    // another outcome is
    *a.answer.borrow_mut() = Broadcast::Accepted;
    assert_eq!(pump(&mut a)?, json!([{"op": op1, "outcome": "accepted"}]));
    assert_eq!(pump(&mut a)?, json!([]));
    assert_eq!(counts(&mut a, &op1)?, json!({"accepted": 1, "rejected": 0, "unknown": 1}));
    assert_eq!(a.b.core().signatures_made(), 1, "nothing is signed for this");
    // what the interface asked for by hand is not written a second time by the handler
    *a.answer.borrow_mut() = Broadcast::Rejected;
    assert_eq!((*rpc(&mut a, "paycore.send.broadcast", json!({"op": op1}))?.checked()?.get("outcome").checked()?), "rejected");
    assert_eq!(pump(&mut a)?, json!([]));
    assert_eq!(counts(&mut a, &op1)?, json!({"accepted": 1, "rejected": 1, "unknown": 1}));

    // two transactions: one at a time, in turn
    let (op2, tx2) = pay(&mut a, &mut b, "1000000000")?;
    a.posted.borrow_mut().clear();
    assert_eq!(pump(&mut a)?, json!([{"op": op2, "outcome": "rejected"}]), "the one never handed over first");
    for _ in 0..4 {
        pump(&mut a)?;
    }
    assert_eq!(*a.posted.borrow(), vec![tx2.clone(), tx1.clone(), tx2.clone(), tx1.clone(), tx2.clone()]);

    // in the chain: no more
    chain.mine(&tx1, &mut [&mut a, &mut b])?;
    a.posted.borrow_mut().clear();
    assert_eq!(kind(&rpc(&mut a, "paycore.send.broadcast", json!({"op":op1}))?.checked_error()?)?, "refused");
    assert!(a.posted.borrow().is_empty());
    for _ in 0..3 {
        pump(&mut a)?;
    }
    assert_eq!(*a.posted.borrow(), vec![tx2.clone(); 3]);
    // and nothing while the chain layer cannot say that the wallet is at the tip
    *tip.borrow_mut() = false;
    rpc(&mut a, "paycore.chain.sync", json!({}))?.checked()?;
    assert_eq!(pump(&mut a)?, json!([]));
    assert_eq!(a.posted.borrow().len(), 3);
    Ok(())
}

/// The transaction of an invoice is with the wallet that issued it: the
/// payer signs first and never has it. The issuer's handler hands it to
/// the chain layer as it does a payment of its own - at the tip, no more
/// often than the pause allows, the same bytes, until the kernel is in a
/// block - and the payer's handler has nothing to hand over. Nothing is
/// written for it: the invoice's record changes with the chain.
#[test]
fn the_transaction_of_an_invoice_is_handed_over_by_who_issued_it() -> TestResult {
    let (mut a, mut b, mut chain) = pair()?;
    // the issuer has money of its own as well, for a payment beside the invoice
    chain.fund(2, &[4 * GRIN], &mut [&mut a, &mut b])?;
    chain.empty(1, &mut [&mut a, &mut b])?;
    let issued = rpc(&mut b, "paycore.invoice.issue", json!({"amount": "2000000000"}))?.checked()?;
    let review = rpc(&mut a, "paycore.invoice.review", json!({"slate": (*issued.get("slate").checked()?)}))?.checked()?;
    let paid = rpc(&mut a, "paycore.invoice.pay", json!({"slate": (*issued.get("slate").checked()?), "max_amount": "2000000000", "max_fee": review.get("fee").checked()?}))?.checked()?;
    let fin = rpc(&mut b, "paycore.invoice.finalize", json!({"slate_id": (*issued.get("slate_id").checked()?), "slate": (*paid.get("slate").checked()?)}))?.checked()?;
    let tx = unhex((*fin.get("tx").checked()?).as_str().checked()?)?;
    let pump = |w: &mut Wallet| -> TestResult<Value> {
        // rounds follow one another, never at the same moment
        w.hands.advance(std::time::Duration::from_millis(1));
        Ok(rpc(w, "paycore.send.pump", json!({}))?.checked()?.get("broadcast").checked()?.clone())
    };
    for w in [&mut a, &mut b] {
        *w.answer.borrow_mut() = Broadcast::Unknown;
        // not before the wallet knows it has every block
        assert_eq!(pump(w)?, json!([]));
        w.b.set_chain_feed(Box::new(Quiet(Rc::new(RefCell::new(true)))));
        rpc(w, "paycore.chain.sync", json!({}))?.checked()?;
    }
    // the payer has no transaction to hand over
    assert_eq!(pump(&mut a)?, json!([]));
    assert!(a.posted.borrow().is_empty());
    // the issuer has
    let ops = b._sim.ops();
    assert_eq!(pump(&mut b)?, json!([{"invoice": (*issued.get("slate_id").checked()?), "outcome": "unknown"}]));
    assert_eq!(*b.posted.borrow(), vec![tx.clone()]);
    assert_eq!(pump(&mut b)?, json!([]), "not again before its time");
    assert_eq!(b.posted.borrow().len(), 1);
    b.b.set_broadcast_every(std::time::Duration::ZERO);
    for _ in 0..3 {
        assert_eq!(pump(&mut b)?, json!([]), "the same outcome is not reported again");
    }
    assert_eq!(*b.posted.borrow(), vec![tx.clone(); 4]);
    *b.answer.borrow_mut() = Broadcast::Accepted;
    assert_eq!(pump(&mut b)?, json!([{"invoice": (*issued.get("slate_id").checked()?), "outcome": "accepted"}]));
    assert_eq!(b._sim.ops(), ops, "nothing is written for it");
    assert_eq!(b.b.core().signatures_made(), 1, "and nothing is signed");

    // a payment of its own beside it: one transaction a call, in turn
    *a.answer.borrow_mut() = Broadcast::Unknown;
    let p = rpc(&mut b, "paycore.send.prepare", json!({"amount": "500000000"}))?.checked()?;
    let s2 = rpc(&mut a, "paycore.receive.draft", json!({"slate": (*p.get("slate").checked()?)}))?.checked()?;
    let sent = rpc(&mut b, "paycore.send.finalize", json!({"op": (*p.get("op").checked()?), "slate": (*s2.get("slate").checked()?)}))?.checked()?;
    let tx2 = unhex((*sent.get("tx").checked()?).as_str().checked()?)?;
    b.posted.borrow_mut().clear();
    for _ in 0..4 {
        pump(&mut b)?;
    }
    assert_eq!(*b.posted.borrow(), vec![tx2.clone(), tx.clone(), tx2.clone(), tx.clone()], "the one never handed over first");

    // in a block: no more
    chain.mine(&tx, &mut [&mut a, &mut b])?;
    b.posted.borrow_mut().clear();
    for _ in 0..3 {
        pump(&mut b)?;
    }
    assert!(!b.posted.borrow().contains(&tx));
    Ok(())
}

#[test]
fn errors_are_structured() -> TestResult {
    let (mut a, mut b, _chain) = pair()?;
    let e = |outcome: Result<Value, Value>| -> TestResult<(i64, String)> {
        let error = outcome.checked_error()?;
        Ok((error.get("code").and_then(Value::as_i64).checked()?, kind(&error)?.to_owned()))
    };
    assert_eq!(
        e(rpc(&mut a, "paycore.nope", json!({}))?)?,
        (-32601, "method_not_found".into())
    );
    assert_eq!(
        e(rpc(&mut a, "paycore.send.prepare", json!({}))?)?,
        (-32602, "invalid_params".into())
    );
    assert_eq!(
        e(rpc(&mut a, "paycore.send.prepare", json!({"amount": -5}))?)?.0,
        -32602
    );
    assert_eq!(
        e(rpc(&mut a, "paycore.send.prepare", json!({"amount": 1.5}))?)?.0,
        -32602
    );
    assert_eq!(
        e(rpc(
            &mut a,
            "paycore.send.prepare",
            json!({"amount": "12x"})
        )?)?
        .0,
        -32602
    );
    assert_eq!(
        e(rpc(
            &mut a,
            "paycore.send.prepare",
            json!({"amount": "99999999999999999999999"})
        )?)?
        .0,
        -32602
    );
    assert_eq!(
        e(rpc(
            &mut a,
            "paycore.send.prepare",
            json!({"amount": 1, "proof_to": "abcd"})
        )?)?
        .0,
        -32602
    );
    assert_eq!(
        e(rpc(&mut a, "paycore.send.prepare", json!({"amount": 0}))?)?.1,
        "refused"
    );
    assert_eq!(
        e(rpc(
            &mut a,
            "paycore.send.prepare",
            json!({"amount": 100 * GRIN})
        )?)?
        .1,
        "insufficient_funds"
    );
    assert_eq!(
        e(rpc(
            &mut a,
            "paycore.send.status",
            json!({"op": "00".repeat(16)})
        )?)?
        .1,
        "not_found"
    );
    assert_eq!(
        e(rpc(&mut a, "paycore.send.cancel", json!({"op": "zz"}))?)?.0,
        -32602
    );
    assert_eq!(
        e(rpc(
            &mut b,
            "paycore.receive.draft",
            json!({"slate": "{not a slate"})
        )?)?
        .1,
        "bad_slate"
    );
    assert_eq!(
        e(rpc(&mut b, "paycore.receive.draft", json!({"slate": 7}))?)?.0,
        -32602
    );
    // auto receive is refused while the chain layer cannot authenticate range proofs
    let mut c = wallet(3, false)?;
    assert_eq!(
        e(rpc(&mut c, "paycore.receive.set_auto", json!({"on": true}))?)?.1,
        "refused"
    );
    assert!(matches!(b.b.core().receive_stateless_with_output(b"{}", 0), Err(CoreError::Refused(_))));

    // a second, different reply and a cancel after signing
    let p = rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN}))?.checked()?;
    let r1 = rpc(
        &mut b,
        "paycore.receive.draft",
        json!({"slate": (*p.get("slate").checked()?)}),
    )?
    .checked()?;
    let mut c = wallet(4, true)?;
    c.b.core_mut()
        .chain_advance(&Advance {
            height: 1,
            hash: [1; 32],
            ..Advance::default()
        })
        .checked()?;
    let r2 = rpc(
        &mut c,
        "paycore.receive.draft",
        json!({"slate": (*p.get("slate").checked()?)}),
    )?
    .checked()?;
    rpc(
        &mut a,
        "paycore.send.finalize",
        json!({"op": (*p.get("op").checked()?), "slate": (*r1.get("slate").checked()?)}),
    )?
    .checked()?;
    assert_eq!(
        e(rpc(
            &mut a,
            "paycore.send.finalize",
            json!({"op": (*p.get("op").checked()?), "slate": (*r2.get("slate").checked()?)})
        )?)?
        .1,
        "conflict"
    );
    assert_eq!(
        e(rpc(&mut a, "paycore.send.cancel", json!({"op": (*p.get("op").checked()?)}))?)?.1,
        "refused"
    );
    assert_eq!(a.b.core().signatures_made(), 1);
    Ok(())
}

struct Xs(u64);
impl Xs {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Protocol-level garbage: every answer is well-formed JSON-RPC, nothing
/// panics, and no request that fails changes the wallet.
#[test]
fn malformed_requests_never_panic() -> TestResult {
    let (mut a, mut b, _chain) = pair()?;
    for (req, code) in [
        ("", -32700),
        ("{", -32700),
        ("[]", -32600),
        (
            "[{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"paycore.info\"}]",
            -32600,
        ),
        (
            "{\"jsonrpc\":\"1.0\",\"id\":1,\"method\":\"paycore.info\"}",
            -32600,
        ),
        ("{\"jsonrpc\":\"2.0\",\"id\":1}", -32600),
        (
            "{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"paycore.info\"}",
            -32600,
        ),
        ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":7}", -32600),
        (
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"paycore.info\",\"params\":[1]}",
            -32602,
        ),
    ] {
        let v: Value = serde_json::from_str(&a.b.call(req)).checked()?;
        assert_eq!((*(*v.get("error").checked()?).get("code").checked()?), code, "{req}");
    }
    let big = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"paycore.info\",\"params\":{{\"x\":\"{}\"}}}}",
        "a".repeat(MAX_REQUEST_LEN)
    );
    let v: Value = serde_json::from_str(&a.b.call(&big)).checked()?;
    assert_eq!((*(*v.get("error").checked()?).get("code").checked()?), -32600);
    // a notification is executed and not answered
    assert_eq!(
        a.b.call("{\"jsonrpc\":\"2.0\",\"method\":\"paycore.info\"}"),
        ""
    );

    // damaged copies of real requests
    let p = rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN}))?.checked()?;
    let s2 = rpc(
        &mut b,
        "paycore.receive.draft",
        json!({"slate": (*p.get("slate").checked()?)}),
    )?
    .checked()?;
    let seeds = [
        json!({"jsonrpc":"2.0","id":1,"method":"paycore.send.finalize","params":{"op":(*p.get("op").checked()?),"slate":(*s2.get("slate").checked()?)}}).to_string(),
        json!({"jsonrpc":"2.0","id":1,"method":"paycore.receive.draft","params":{"slate":(*p.get("slate").checked()?)}}).to_string(),
        json!({"jsonrpc":"2.0","id":1,"method":"paycore.invoice.pay","params":{"slate":(*p.get("slate").checked()?),"max_amount":"5"}}).to_string(),
        json!({"jsonrpc":"2.0","id":1,"method":"paycore.send.prepare","params":{"amount":"0","proof_to":"00"}}).to_string(),
    ];
    let mut rng = Xs(0x2545_F491_4F6C_DD1D);
    let mut errors = 0u32;
    for round in 0..4000 {
        let mut req = (*seeds.get((rng.next() % 4) as usize).checked()?).clone().into_bytes();
        for _ in 0..1 + rng.next() % 3 {
            if req.len() < 2 {
                break;
            }
            let bound = u64::try_from(req.len()).checked()?;
            let i = usize::try_from(rng.next().checked_rem(bound).checked()?).checked()?;
            match rng.next() % 4 {
                0 => (*req.get_mut(i).checked()?) = *b"{}[]\":,0123456789abcdefnul\\ ".get(usize::try_from(rng.next() % 28).checked()?).checked()?,
                1 => {
                    req.remove(i);
                }
                2 => req.truncate(i.max(1)),
                _ => req.insert(i, u8::try_from(rng.next() % 96 + 32).checked()?),
            }
        }
        let Ok(text) = String::from_utf8(req) else {
            continue;
        };
        let tail = b.b.core().journal_tail();
        let signs = b.b.core().signatures_made();
        let answer = b.b.call(&text);
        if answer.is_empty() {
            continue;
        }
        let v: Value =
            serde_json::from_str(&answer).map_err(|error| TestFailure::new(format_args!("round {round}: {error}")))?;
        assert_eq!((*v.get("jsonrpc").checked()?), "2.0");
        if v.get("error").is_some() {
            errors += 1;
            assert!((*(*v.get("error").checked()?).get("code").checked()?).is_i64() && (*(*(*v.get("error").checked()?).get("data").checked()?).get("kind").checked()?).is_string());
            assert!(
                b.b.core().journal_tail() == tail && b.b.core().signatures_made() == signs,
                "round {round}: a failed request left a trace"
            );
        }
    }
    assert!(errors > 2000, "{errors}");
    // the untouched request still works afterwards
    rpc(
        &mut a,
        "paycore.send.finalize",
        json!({"op": (*p.get("op").checked()?), "slate": (*s2.get("slate").checked()?)}),
    )?
    .checked()?;
    Ok(())
}

/// K119: a slate is read for showing without touching the wallet; what the
/// window shows is what the slate says, and garbage is refused, not guessed.
#[test]
fn a_slate_is_read_before_deciding_without_changing_anything() -> TestResult {
    let (mut a, mut b, _chain) = pair()?;
    let to = (*rpc(&mut b, "paycore.address", json!({}))?.checked()?.get("address").checked()?).clone();
    let from = (*rpc(&mut a, "paycore.address", json!({}))?.checked()?.get("address").checked()?).clone();
    let p = rpc(
        &mut a,
        "paycore.send.prepare",
        json!({"amount": "2000000000", "proof_to": to}),
    )?
    .checked()?;
    let fee = (*(*(*rpc(&mut a, "paycore.history", json!({}))?.checked()?.get("sends").checked()?).get(0).checked()?).get("fee").checked()?).clone();
    let frames = b.b.core_mut().journal_frames();
    let read = rpc(&mut b, "paycore.slate.read", json!({"slate": (*p.get("slate").checked()?)}))?.checked()?;
    assert_eq!((*read.get("stage").checked()?), "S1");
    assert_eq!((*read.get("amount").checked()?), "2000000000");
    assert_eq!((*read.get("fee").checked()?), fee);
    assert_ne!((*read.get("fee").checked()?), "0");
    assert_eq!((*read.get("receiver_address").checked()?), to);
    assert_eq!((*read.get("sender_address").checked()?), from);
    assert_eq!((*read.get("slate_id").checked()?).as_str().map(str::len), Some(32));
    // reading wrote nothing and left the receiver's money where it was
    assert_eq!(b.b.core_mut().journal_frames(), frames);
    assert_eq!((*rpc(&mut b, "paycore.history", json!({}))?.checked()?.get("incoming").checked()?), json!([]));

    // the reply reads as the reply; it does not repeat the amount, and the
    // answer says so instead of showing a zero
    let s2 = rpc(&mut b, "paycore.receive.draft", json!({"slate": (*p.get("slate").checked()?)}))?.checked()?;
    let back = rpc(&mut a, "paycore.slate.read", json!({"slate": (*s2.get("slate").checked()?)}))?.checked()?;
    assert_eq!((*back.get("stage").checked()?), "S2");
    assert!((*back.get("amount").checked()?).is_null() || (*back.get("amount").checked()?) == "2000000000");
    assert_ne!((*back.get("amount").checked()?), "0");
    assert_eq!((*back.get("slate_id").checked()?), (*read.get("slate_id").checked()?));

    // without a proof there are no addresses
    let plain = rpc(&mut a, "paycore.send.prepare", json!({"amount": "1000000000"}))?.checked()?;
    let r = rpc(&mut b, "paycore.slate.read", json!({"slate": (*plain.get("slate").checked()?)}))?.checked()?;
    assert_eq!(((*r.get("sender_address").checked()?).clone(), (*r.get("receiver_address").checked()?).clone()), (Value::Null, Value::Null));

    let bad = rpc(&mut b, "paycore.slate.read", json!({"slate": "{\"not\": \"a slate\"}"}))?.checked_error()?;
    assert!((*bad.get("code").checked()?).as_i64().is_some());
    assert!(rpc(&mut b, "paycore.slate.read", json!({}))?.is_err());
    Ok(())
}

#[test]
fn paid_invoice_return_keeps_the_reserve_until_one_kernel_wins() -> TestResult {
    for invoice_wins in [false, true] {
        let (mut payer, mut issuer, mut chain) = pair()?;
        let issued = rpc(&mut issuer, "paycore.invoice.issue", json!({"amount": 6 * GRIN}))?.checked()?;
        let review = rpc(&mut payer, "paycore.invoice.review", json!({"slate": issued["slate"]}))?.checked()?;
        let paid = rpc(&mut payer, "paycore.invoice.pay", json!({
            "slate": issued["slate"], "max_amount": 6 * GRIN, "max_fee": review["fee"]
        }))?.checked()?;
        let original = json!({"op": paid["op"]});
        let status = |wallet: &mut Wallet, params: &Value| -> TestResult<Value> {
            rpc(wallet, "paycore.send.status", params.clone())?.checked()
        };
        assert!(rpc(&mut payer, "paycore.send.cancel", original.clone())?.is_err());
        let before = payer.b.core().journal_tail();
        assert_eq!(status(&mut payer, &original)?["reserve"], true);
        let request = json!({"op": paid["op"], "plan": true});
        let quote = rpc(&mut payer, "paycore.invoice.return", request.clone())?;
        assert!(quote.is_ok(), "signed invoice remains reserved with no self-payment available: {quote:?}");
        let quote = quote.checked()?;
        assert_eq!(quote["replaces"], paid["op"]);
        assert_eq!(quote["inputs"], 2);
        let mut stale = quote.clone();
        stale["fee"] = json!("0");
        assert!(rpc(&mut payer, "paycore.invoice.return", json!({"op": paid["op"], "quote": stale}))?.is_err());
        assert_eq!(payer.b.core().journal_tail(), before);
        let returned = rpc(&mut payer, "paycore.invoice.return", json!({"op": paid["op"], "quote": quote}))?.checked()?;
        let replacement = json!({"op": returned["op"]});
        assert_eq!(history_reserves(&mut payer)?, [0, 8 * GRIN]);
        let history = rpc(&mut payer, "paycore.history", json!({}))?.checked()?;
        let rows = history["sends"].as_array().checked()?;
        assert_eq!(rows.iter().find(|s| s["op"] == paid["op"]).checked()?["replaced_by"], returned["op"]);
        assert_eq!(rows.iter().find(|s| s["op"] == returned["op"]).checked()?["replaces"], paid["op"]);
        assert!(rpc(&mut payer, "paycore.invoice.return", request.clone())?.is_err());
        assert_eq!(status(&mut payer, &original)?["reserve"], true);
        let tx = if invoice_wins {
            let done = rpc(&mut issuer, "paycore.invoice.finalize", json!({
                "slate_id": issued["slate_id"], "slate": paid["slate"]
            }))?.checked()?;
            unhex(done["tx"].as_str().checked()?)?
        } else {
            unhex(returned["tx"].as_str().checked()?)?
        };
        chain.mine(&tx, &mut [&mut payer, &mut issuer])?;
        let (winner, loser) = if invoice_wins { (&original, &replacement) } else { (&replacement, &original) };
        assert_eq!(status(&mut payer, winner)?["state"], "confirmed");
        let lost = status(&mut payer, loser)?;
        assert_eq!(lost["state"], "dead");
        assert_eq!(lost["reserve"], false);
        assert_eq!(history_reserves(&mut payer)?, [0, 0]);
        assert!(payer.b.core().pending_transactions().is_empty());
        assert!(rpc(&mut payer, "paycore.invoice.return", request)?.is_err());
    }
    Ok(())
}

/// A payment that is signed already goes out while the money is locked (ADR-098).
/// A refusal heard then may mean that it is in a block the wallet has not read:
/// nothing is written of it, and the payment is not offered again until unlocked.
#[test]
fn a_signed_payment_goes_out_while_the_money_is_locked() -> TestResult {
    let (mut a, mut b, _chain) = pair()?;
    let p = rpc(&mut a, "paycore.send.prepare", json!({"amount": GRIN}))?.checked()?;
    let s2 = rpc(&mut b, "paycore.receive.draft", json!({"slate": p["slate"]}))?.checked()?;
    let op = p["op"].clone();
    rpc(&mut a, "paycore.send.finalize", json!({"op": op, "slate": s2["slate"]}))?.checked()?;
    let keys = std::sync::Arc::new(std::sync::Mutex::new(None));
    a.b.set_money_keys(keys.clone());
    a.b.set_broadcast_every(std::time::Duration::ZERO);
    rpc(&mut a, "paycore.money.lock", json!({}))?.checked()?;
    let pump = |w: &mut Wallet| -> TestResult<Value> {
        w.hands.advance(std::time::Duration::from_millis(1));
        Ok(rpc(w, "paycore.send.pump", json!({}))?.checked()?["broadcast"].clone())
    };
    // the chain layer has gone on to a block the wallet does not read
    *a.selected.borrow_mut() = Some((99, [9; 32]));
    assert_eq!(pump(&mut a)?, json!([{"op": op, "outcome": "accepted"}]));
    assert_eq!(pump(&mut a)?, json!([]));
    assert_eq!(a.posted.borrow().len(), 2, "and again, in case the nodes forget it");
    *a.answer.borrow_mut() = Broadcast::Rejected;
    for _ in 0..3 { assert_eq!(pump(&mut a)?, json!([])); }
    assert_eq!(a.posted.borrow().len(), 3, "a refusal ends it for now");
    let by_hand = rpc(&mut a, "paycore.send.broadcast", json!({"op": op}))?.checked()?;
    assert_eq!(by_hand["outcome"], "unknown");
    let told = rpc(&mut a, "paycore.send.status", json!({"op": op}))?.checked()?;
    assert_eq!(told["broadcasts"], json!({"accepted": 1, "rejected": 0, "unknown": 0}));
    // without a verified chain nothing is handed over
    *a.selected.borrow_mut() = None;
    assert!(rpc(&mut a, "paycore.send.broadcast", json!({"op": op}))?.is_err());
    *keys.lock().ok().checked()? = Some(Box::new(kc(1)?));
    rpc(&mut a, "paycore.money.unlock", json!({}))?.checked()?;
    // an ordinary wallet again: behind the chain it waits
    *a.selected.borrow_mut() = Some((99, [9; 32]));
    let posted = a.posted.borrow().len();
    assert_eq!(pump(&mut a)?, json!([]));
    assert_eq!(a.posted.borrow().len(), posted);
    Ok(())
}
