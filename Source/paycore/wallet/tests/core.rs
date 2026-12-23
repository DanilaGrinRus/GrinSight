//! Stages E3-E5 and E7: send, receive with a draft, stateless receive,
//! statuses. The counterparty in the interoperability tests is the real
//! `grin_wallet_libwallet` 5.5.1 with its own LMDB backend.
#[path = "../../../test-support/checked_with_errors.rs"]
mod checked;
use checked::{Checked, CheckedError, TestFailure, TestResult};
#[path = "support/signing.rs"]
mod signing;
#[path = "support/transfer.rs"]
mod transfer;
use signing::FixtureSigning;

use fly_paycore_keys::path::{classify, KeyPath};
use fly_paycore_store::sim::{DataLoss, Fault, Reboot, Sim, SimDir, SimGuard};
use fly_paycore_store::{GuardCheck, Identity, RootKey};
use fly_paycore_wallet::{
    Advance, ChainState, Core, CoreError, DeliveryNote, DeliveryStatus, Envelope, Finalized, OpId, Row,
    SendPricing, SendStatus, SendTerms, MAX_ENVELOPE_LEN, MAX_OPEN_DRAFTS, R_UNDO,
};
use grin_core::core::transaction::{Transaction, Weighting};
use grin_core::global::{self, ChainTypes};
use grin_core::libtx::proof::{self, ProofBuilder};
use grin_core::ser;
use grin_keychain::{ExtKeychain, Identifier, Keychain, SwitchCommitmentType};
use grin_util::secp::pedersen::Commitment;
use grin_wallet_libwallet::api_impl::{foreign, owner};
use grin_wallet_libwallet::{
    Error as LwError, InitTxArgs, NodeClient, NodeVersionInfo, OutputData, OutputStatus, Slate,
    SlateVersion, SlatepackAddress, VersionedSlate, WalletBackend,
};
use std::collections::HashMap;

type C = Core<SimDir, SimGuard, ExtKeychain>;

trait FixturePayments {
    fn send_finalize_held(&mut self, op: &OpId) -> Result<Finalized, CoreError>;
    fn invoice_pay(&mut self, i1: &[u8], amount: u64) -> Result<(OpId, Vec<u8>), CoreError>;
    fn invoice_pay_agreed(&mut self, i1: &[u8], amount: u64, fee: u64) -> Result<(OpId, Vec<u8>), CoreError>;
}

impl FixturePayments for C {
    fn send_finalize_held(&mut self, op: &OpId) -> Result<Finalized, CoreError> {
        let deferred = self.send_waiting_for_chain(op);
        self.send_finalize_held_if_current(op, self.tip(), || !deferred)
    }

    fn invoice_pay(&mut self, i1: &[u8], amount: u64) -> Result<(OpId, Vec<u8>), CoreError> {
        self.invoice_pay_agreed(i1, amount, u64::MAX)
    }

    fn invoice_pay_agreed(&mut self, i1: &[u8], amount: u64, fee: u64) -> Result<(OpId, Vec<u8>), CoreError> {
        self.invoice_pay_agreed_if_current(i1, amount, fee, self.tip(), || true)
    }
}

const MATURITY: u64 = 3;
const GRIN: u64 = 1_000_000_000;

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
fn root() -> RootKey {
    RootKey::new([0x42; 32])
}
fn kc(seed: u8) -> TestResult<ExtKeychain> {
    Ok(ExtKeychain::from_seed(&[seed; 32], true).checked()?)
}
fn create(sim: &Sim, seed: u8) -> TestResult<C> {
    Ok(Core::create(sim.dir(), sim.guard(), &root(), id(), kc(seed)?, 0, MATURITY).checked()?)
}
fn open(sim: &Sim, seed: u8) -> TestResult<(C, fly_paycore_wallet::OpenReport)> {
    Ok(Core::open(sim.dir(), sim.guard(), &root(), id(), kc(seed)?, MATURITY).checked()?)
}

/// Inspect authenticated test frames only while no wallet instance is open.
fn journal_event(sim: &Sim, kind: &str) -> TestResult<Option<serde_json::Value>> {
    let opened = fly_paycore_store::Store::open(sim.dir(), sim.guard(), &root(), id()).checked()?;
    assert!(!opened.guard.recovery_required());
    for frame in &opened.frames {
        let event: serde_json::Value = serde_json::from_slice(&frame.body).checked()?;
        if let Some(value) = event.get(kind) {
            return Ok(Some(value.clone()));
        }
    }
    Ok(None)
}

/// A toy chain: only what the wallets need to be told.
fn fixture_hash(height: u64) -> [u8; 32] {
    let [low, high, ..] = height.to_le_bytes();
    let mut result = [low; 32];
    let [_, second, ..] = &mut result;
    *second = high;
    result
}

struct Chain {
    height: u64,
    pos: u64,
    legacy: u32,
}
impl Chain {
    fn new() -> Chain {
        Chain {
            height: 0,
            pos: 0,
            legacy: 0,
        }
    }
    fn block(&mut self, a: &mut Advance) -> TestResult {
        self.height = self.height.checked_add(1).checked()?;
        a.height = self.height;
        a.hash = fixture_hash(self.height);
        Ok(())
    }
    /// Give `seed` plain outputs of the given values on old-style paths.
    fn fund(&mut self, wallets: &mut [&mut C], seed: u8, values: &[u64]) -> TestResult<Vec<Commitment>> {
        let k = kc(seed)?;
        let b = ProofBuilder::new(&k);
        let mut a = Advance::default();
        let mut commits = vec![];
        for v in values {
            let key = KeyPath::Legacy {
                account: 0,
                index: self.legacy,
            }
            .to_identifier();
            self.legacy = self.legacy.checked_add(1).checked()?;
            let commit = k.commit(*v, &key, SwitchCommitmentType::Regular).checked()?;
            let rp = proof::create(
                &k,
                &b,
                *v,
                &key,
                SwitchCommitmentType::Regular,
                commit,
                None,
            )
            .checked()?;
            self.pos = self.pos.checked_add(1).checked()?;
            a.outputs.push((commit, rp, self.pos, false));
            commits.push(commit);
        }
        self.block(&mut a)?;
        for w in wallets.iter_mut() {
            w.chain_advance(&a).checked()?;
        }
        Ok(commits)
    }
    fn advance_of(&mut self, tx: &[u8]) -> TestResult<Advance> {
        let tx: Transaction = ser::deserialize(
            &mut &tx[..],
            ser::ProtocolVersion::local(),
            ser::DeserializationMode::default(),
        )
        .checked()?;
        tx.validate(Weighting::AsTransaction).checked()?;
        let mut a = Advance::default();
        for o in tx.outputs() {
            self.pos = self.pos.checked_add(1).checked()?;
            a.outputs.push((o.commitment(), o.proof, self.pos, false));
        }
        let ins: Vec<grin_core::core::transaction::CommitWrapper> = tx.inputs().into();
        a.inputs = ins.iter().map(|c| c.commitment()).collect();
        a.kernels = tx.kernels().iter().map(|k| k.excess).collect();
        self.block(&mut a)?;
        Ok(a)
    }
    fn mine(&mut self, wallets: &mut [&mut C], tx: &[u8]) -> TestResult {
        let a = self.advance_of(tx)?;
        for w in wallets.iter_mut() {
            w.chain_advance(&a).checked()?;
        }
        Ok(())
    }
    fn empty(&mut self, wallets: &mut [&mut C], n: u64) -> TestResult {
        for _ in 0..n {
            let mut a = Advance::default();
            self.block(&mut a)?;
            for w in wallets.iter_mut() {
                w.chain_advance(&a).checked()?;
            }
        }
        Ok(())
    }
}

// ----- the real grin-wallet library as counterparty -----------------------

#[derive(Clone)]
struct Node(u64);
fn na() -> LwError {
    LwError::GenericError("test node".into())
}
impl NodeClient for Node {
    fn node_url(&self) -> &str {
        ""
    }
    fn set_node_url(&mut self, _: &str) {}
    fn node_api_secret(&self) -> Option<String> {
        None
    }
    fn set_node_api_secret(&mut self, _: Option<String>) {}
    fn post_tx(&self, _: &Transaction, _: bool) -> Result<(), LwError> {
        Err(na())
    }
    fn get_version_info(&mut self) -> Option<NodeVersionInfo> {
        None
    }
    fn get_chain_tip(&self) -> Result<(u64, String), LwError> {
        Ok((self.0, String::new()))
    }
    fn get_kernel(
        &mut self,
        _: &Commitment,
        _: Option<u64>,
        _: Option<u64>,
    ) -> Result<Option<(grin_core::core::TxKernel, u64, u64)>, LwError> {
        Err(na())
    }
    fn get_outputs_from_node(
        &self,
        _: Vec<Commitment>,
    ) -> Result<HashMap<Commitment, (String, u64, u64)>, LwError> {
        Err(na())
    }
    fn get_outputs_by_pmmr_index(
        &self,
        _: u64,
        _: Option<u64>,
        _: u64,
    ) -> Result<
        (
            u64,
            u64,
            Vec<(
                Commitment,
                grin_util::secp::pedersen::RangeProof,
                bool,
                u64,
                u64,
            )>,
        ),
        LwError,
    > {
        Err(na())
    }
    fn height_range_to_pmmr_indices(&self, _: u64, _: Option<u64>) -> Result<(u64, u64), LwError> {
        Err(na())
    }
}

struct Lw {
    w: WalletBackend<Node, ExtKeychain>,
    dir: std::path::PathBuf,
}
impl Drop for Lw {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
fn lw(seed: u8, tip: u64) -> TestResult<Lw> {
    let mut r = [0u8; 8];
    getrandom(&mut r)?;
    let dir = std::env::temp_dir().join(format!("fly-paycore-lw-{}", u64::from_le_bytes(r)));
    std::fs::create_dir_all(&dir).checked()?;
    let mut w = WalletBackend::new(dir.to_str().checked()?, Node(tip)).checked()?;
    w.set_keychain(kc(seed)?, false, false).checked()?;
    Ok(Lw { w, dir })
}
fn getrandom(b: &mut [u8]) -> TestResult {
    getrandom::getrandom(b).checked()?;
    Ok(())
}
fn to_json(s: &Slate) -> TestResult<Vec<u8>> {
    Ok(serde_json::to_vec(&VersionedSlate::into_version(s.clone(), SlateVersion::V4).checked()?).checked()?)
}
fn from_json(b: &[u8]) -> TestResult<Slate> {
    Ok(Slate::deserialize_upgrade(std::str::from_utf8(b).checked()?).checked()?)
}
/// Give the library wallet a spendable output it believes is confirmed.
fn lw_fund(l: &mut Lw, value: u64, n: u32) -> TestResult<Commitment> {
    let parent = WalletBackend::<Node, ExtKeychain>::default_path();
    let key = ExtKeychain::derive_key_id(3, 0, 0, n, 0);
    let k = l.w.keychain(None).checked()?;
    let commit = k
        .commit(value, &key, SwitchCommitmentType::Regular)
        .checked()?;
    let mut batch = l.w.batch(None).checked()?;
    batch
        .save(OutputData {
            root_key_id: parent,
            key_id: key,
            n_child: n,
            commit: Some(grin_util::ToHex::to_hex(&commit.0.to_vec())),
            mmr_index: None,
            value,
            status: OutputStatus::Unspent,
            height: 1,
            lock_height: 0,
            is_coinbase: false,
            tx_log_entry: None,
        })
        .checked()?;
    batch.commit().checked()?;
    Ok(commit)
}
fn tx_bytes(s: &Slate) -> TestResult<Vec<u8>> {
    Ok(ser::ser_vec(s.tx_or_err().checked()?, ser::ProtocolVersion::local()).checked()?)
}

// ----- sending ------------------------------------------------------------

struct Setup {
    sim: Sim,
    chain: Chain,
    core: C,
}
fn funded(seed: u8, values: &[u64]) -> TestResult<Setup> {
    net();
    let sim = Sim::new();
    let mut core = create(&sim, seed)?;
    let mut chain = Chain::new();
    chain.fund(&mut [&mut core], seed, values)?;
    chain.empty(&mut [&mut core], 1)?;
    Ok(Setup { sim, chain, core })
}

#[test]
fn send_quotes_match_preparation_with_one_to_twenty_inputs() -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[GRIN; 20])?;
    global::set_local_accept_fee_base(800_000);
    let choices: Vec<[u8; 33]> = core.outputs().into_iter()
        .map(|o| o.commit.try_into().checked()).collect::<TestResult<_>>()?;
    for count in 1usize..=20 {
        let total = u64::try_from(count).checked()?.checked_mul(GRIN).checked()?;
        for change in [false, true] {
            let outputs = if change { 2 } else { 1 };
            let fee = grin_core::libtx::tx_fee(count, outputs, 1);
            let debit = if change { total.checked_sub(GRIN / 2).checked()? } else { total };
            for includes in [false, true] {
                let receive = debit.checked_sub(fee).checked()?;
                let terms = SendTerms {
                    entered: if includes { debit } else { receive },
                    pricing: SendPricing { amount_includes_fee: includes, auto_fee: false },
                    chosen: includes.then(|| (choices.iter().take(count).copied().collect(), false)),
                };
                let before = sim.ops();
                let quote = core.send_quote(&terms).checked()?;
                assert_eq!(sim.ops(), before);
                assert_eq!((quote.amount, quote.fee, quote.debit), (receive, fee, debit));
                let payment = core.send_prepare_priced(terms, (quote.amount, quote.fee), 0, None, None).checked()?;
                let s1 = fly_paycore_wallet::slate_summary(&payment.s1).checked()?;
                assert_eq!((s1.amount, s1.fee), (receive, fee));
                core.send_cancel(&payment.op).checked()?;
            }
        }
    }
    Ok(())
}

#[test]
fn send_quotes_follow_input_count_and_small_output_gathering() -> TestResult {
    let Setup { mut core, .. } = funded(1, &[5 * GRIN, 3 * GRIN, GRIN])?;
    let includes_fee = SendPricing { amount_includes_fee: true, auto_fee: true };
    let terms = |entered| SendTerms { entered, pricing: includes_fee, chosen: None };
    let count1 = core.send_quote(&terms(5 * GRIN)).checked()?;
    let count2 = core.send_quote(&terms((5 * GRIN).checked_add(1).checked()?)).checked()?;
    assert_eq!(count1.fee, grin_core::libtx::tx_fee(1, 1, 1));
    assert_eq!(count2.fee, grin_core::libtx::tx_fee(2, 2, 1));
    assert_eq!(count2.amount, count2.entered.checked_sub(count2.fee).checked()?);
    core.set_gather(1);
    let gathered = core.send_quote(&terms(2 * GRIN)).checked()?;
    assert_eq!(gathered.fee, grin_core::libtx::tx_fee(2, 2, 1));
    let prepared = core.send_prepare_priced(terms(2 * GRIN), (gathered.amount, gathered.fee), 0, None, None).checked()?;
    let s1 = fly_paycore_wallet::slate_summary(&prepared.s1).checked()?;
    assert_eq!((s1.amount, s1.fee), (gathered.amount, gathered.fee));
    Ok(())
}

/// Our send, received by grin-wallet the ordinary way and the stateless way;
/// the transaction validates, confirms, and the change is bound to its record.
#[test]
fn send_to_grin_wallet_both_receive_modes() -> TestResult {
    for stateless in [false, true] {
        let Setup {
            sim: _sim,
            mut chain,
            mut core,
        } = funded(1, &[5 * GRIN, 3 * GRIN])?;
        assert_eq!(core.balance().spendable, 8 * GRIN);
        let p = core.send_prepare(2 * GRIN, 0, None, false).checked()?;
        assert_eq!(core.send_status(&p.op), Some(SendStatus::Prepared));
        let bal = core.balance();
        assert!(bal.reserved > 0 && bal.spendable + bal.reserved == 8 * GRIN);

        let mut other = lw(2, chain.height)?;
        let s1 = from_json(&p.s1)?;
        let s2 = if stateless {
            foreign::receive_tx_stateless(&mut other.w, None, &s1, None, None, false).checked()?
        } else {
            foreign::receive_tx(&mut other.w, None, &s1, None, false).checked()?
        };
        let fin = core.send_finalize(&p.op, &to_json(&s2)?).checked()?;
        assert_eq!(core.signatures_made(), 1);
        assert_eq!(core.send_status(&p.op), Some(SendStatus::Finalized));

        chain.mine(&mut [&mut core], &fin.tx)?;
        assert_eq!(core.send_status(&p.op), Some(SendStatus::Confirmed));
        let bal = core.balance();
        assert_eq!(bal.reserved, 0);
        let fee = 8 * GRIN - 2 * GRIN - bal.spendable;
        assert!(fee > 0 && fee < GRIN / 10, "fee {fee}");
        // the change sits on a path of the instance branch
        let k = kc(1)?;
        let change = core
            .unspent()
            .into_iter()
            .find(|(_, v)| *v != 5 * GRIN && *v != 3 * GRIN)
            .checked()?;
        let branch = core.branches().current().checked()?;
        let expect = KeyPath::Branch {
            account: 0,
            branch,
            index: 0,
        };
        assert_eq!(
            k.commit(
                change.1,
                &expect.to_identifier(),
                SwitchCommitmentType::Regular
            )
            .checked()?
            .0,
            change.0
        );
        // a record bound by joint inclusion has no "unrecorded" row
        assert_eq!(
            core.unrecorded_output_row(&change.0, ChainState::AtTip),
            None
        );
    }
    Ok(())
}

/// K1: the same S2 again returns the stored result without signing; another
/// S2 is refused; cancelling after signing is refused.
#[test]
fn second_s2_is_refused_and_replay_does_not_sign() -> TestResult {
    let Setup {
        sim,
        chain,
        mut core,
    } = funded(1, &[5 * GRIN])?;
    let p = core.send_prepare(GRIN, 0, None, false).checked()?;
    let mut other = lw(2, chain.height)?;
    let s1 = from_json(&p.s1)?;
    let a = to_json(
        &foreign::receive_tx_stateless(&mut other.w, None, &s1, None, None, false).checked()?,
    )?;
    let b = to_json(
        &foreign::receive_tx_stateless(&mut other.w, None, &s1, None, None, false).checked()?,
    )?;
    assert_ne!(a, b);
    let fin = core.send_finalize(&p.op, &a).checked()?;
    assert_eq!(core.send_finalize(&p.op, &a).checked()?, fin);
    assert_eq!(
        core.send_finalize(&p.op, &b).checked_error()?,
        CoreError::Conflict
    );
    assert_eq!(core.signatures_made(), 1);
    assert!(matches!(
        core.send_cancel(&p.op),
        Err(CoreError::Refused(_))
    ));
    // and after a restart
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.send_finalize(&p.op, &a).checked()?, fin);
    assert_eq!(
        core.send_finalize(&p.op, &b).checked_error()?,
        CoreError::Conflict
    );
    assert_eq!(core.signatures_made(), 0);
    Ok(())
}

#[test]
fn concurrent_duplicate_finalizations_share_one_signer_and_one_result() -> TestResult {
    let Setup { mut core, chain, .. } = funded(1, &[5 * GRIN])?;
    let p = core.send_prepare(GRIN, 0, None, false).checked()?;
    let reply = lw_s2(&mut lw(2, chain.height)?, &p.s1)?;
    let core = std::sync::Mutex::new(core);
    let ready = std::sync::Barrier::new(2);
    let finalize = || {
        net();
        ready.wait();
        core.lock().checked()?.send_finalize(&p.op, &reply).checked()
    };
    let (first, second) = std::thread::scope(|threads| -> TestResult<_> {
        let a = threads.spawn(&finalize);
        let b = threads.spawn(&finalize);
        Ok((a.join().checked()??, b.join().checked()??))
    })?;
    assert_eq!(first, second);
    assert_eq!(core.into_inner().checked()?.signatures_made(), 1);
    Ok(())
}

#[test]
fn matching_restored_files_cannot_resume_send_or_invoice_signing() -> TestResult {
    for late in [false, true] {
        let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
        let mut other = funded(2, &[5 * GRIN])?.core;
        let payment = if late {
            core.send_prepare_late(GRIN, 0, None).checked()?
        } else {
            core.send_prepare(GRIN, 0, None, false).checked()?
        };
        let s2 = other.receive_draft(&payment.s1, None).checked()?;
        let (slate_id, i1) = core.invoice_issue(GRIN, None).checked()?;
        let (_, i2) = other.invoice_pay(&i1, GRIN).checked()?;
        core.checkpoint(None).checked()?;
        let image = sim.disk_image();
        let guard = sim.guard_value();
        let reserve = core.balance().reserved;

        // A store checkpoint in the live session does not discard either capability.
        let tx = core.send_finalize(&payment.op, &s2).checked()?;
        let invoice_tx = core.invoice_finalize(&slate_id, &i2).checked()?;
        assert_eq!(core.signatures_made(), 2);
        drop(core);
        let (mut reopened, _) = open(&sim, 1)?;
        assert_eq!(reopened.send_finalize(&payment.op, &s2).checked()?, tx);
        assert_eq!(reopened.invoice_finalize(&slate_id, &i2).checked()?, invoice_tx);
        assert_eq!(reopened.signatures_made(), 0);
        drop(reopened);

        sim.restore_disk(&image);
        sim.set_guard_value(guard);
        let (mut restored, report) = open(&sim, 1)?;
        assert_eq!(report.guard, GuardCheck::Match);
        assert!(restored.send_session_expired(&payment.op));
        assert!(restored.invoice_session_expired(&slate_id));
        let tail = restored.journal_tail();
        assert!(matches!(restored.send_finalize(&payment.op, &s2), Err(CoreError::Refused(_))));
        assert!(matches!(restored.invoice_finalize(&slate_id, &i2), Err(CoreError::Refused(_))));
        assert!(restored.send_cancel(&payment.op).is_err());
        assert_eq!(restored.signatures_made(), 0);
        assert_eq!(restored.journal_tail(), tail);
        assert_eq!(restored.balance().reserved, reserve);
    }
    Ok(())
}

#[test]
fn active_send_and_invoice_serialize_no_signer_and_legacy_context_is_ignored() -> TestResult {
    use fly_paycore_store::Store;
    let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
    let p = core.send_prepare(GRIN, 0, None, false).checked()?;
    let (slate_id, i1) = core.invoice_issue(GRIN, None).checked()?;
    let mut other = funded(2, &[5 * GRIN])?.core;
    let s2 = other.receive_draft(&p.s1, None).checked()?;
    let (_, i2) = other.invoice_pay(&i1, GRIN).checked()?;
    let events = Sim::new();
    events.restore_disk(&sim.disk_image());
    events.set_guard_value(sim.guard_value());
    core.checkpoint(None).checked()?;
    drop(core);
    for kind in ["Prepared", "Draft"] {
        let record = journal_event(&events, kind)?.checked()?;
        assert!(record.get("ctx").is_none(), "{kind} published a signing context");
    }
    let mut disk = Store::open(sim.dir(), sim.guard(), &root(), id()).checked()?;
    let mut snapshot: serde_json::Value = serde_json::from_slice(disk.snapshot.as_ref().checked()?).checked()?;
    for collection in ["sends", "drafts"] {
        let entries = (*snapshot.get_mut(collection).checked()?).as_object_mut().checked()?;
        assert_eq!(entries.len(), 1);
        let record = entries.values_mut().next().checked()?.as_object_mut().checked()?;
        assert!(!record.contains_key("ctx"), "{collection} snapshot retained signing context");
        // A sentinel in the retired field proves that legacy values are ignored.
        record.remove("session_expired");
        record.insert("ctx".into(), serde_json::json!([1, 2, 3]));
    }
    disk.store.checkpoint(&serde_json::to_vec(&snapshot).checked()?).checked()?;
    drop(disk);
    let (mut old, report) = open(&sim, 1)?;
    assert_eq!(report.guard, GuardCheck::Match);
    assert!(old.send_session_expired(&p.op));
    assert!(old.invoice_session_expired(&slate_id));
    assert!(matches!(old.send_finalize(&p.op, &s2), Err(CoreError::Refused(_))));
    assert!(matches!(old.invoice_finalize(&slate_id, &i2), Err(CoreError::Refused(_))));
    assert_eq!(old.signatures_made(), 0);
    Ok(())
}

#[test]
fn proven_unsigned_survives_explicit_release_and_checkpoint_on_both_key_paths() -> TestResult {
    for standard in [false, true] {
        let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
        if standard {
            core.standard_keys_from(100).checked()?;
        }
        let op = core.send_prepare(GRIN, 0, None, false).checked()?.op;
        assert!(!core.send_proven_unsigned(&op));
        drop(core);
        let (mut core, _) = open(&sim, 1)?;
        assert!(core.send_proven_unsigned(&op));
        assert!(core.send_cancel(&op).is_err());
        assert!(core.balance().reserved > 0);
        core.send_release_locked(&op).checked()?;
        assert_eq!(core.send_status(&op), Some(SendStatus::Released));
        assert!(core.send_proven_unsigned(&op));
        core.checkpoint(None).checked()?;
        drop(core);
        let (core, _) = open(&sim, 1)?;
        assert!(core.send_proven_unsigned(&op));
        assert_eq!(core.balance().reserved, 0);
    }
    Ok(())
}

#[test]
fn proven_unsigned_is_revoked_by_recovery_before_release() -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
    let op = core.send_prepare(GRIN, 0, None, false).checked()?.op;
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert!(core.send_proven_unsigned(&op));
    let before_release = sim.disk_image();
    core.send_release_locked(&op).checked()?;
    drop(core);
    sim.restore_disk(&before_release);
    let (mut core, report) = open(&sim, 1)?;
    assert!(report.recovered);
    assert!(!core.send_proven_unsigned(&op));
    core.send_release_locked(&op).checked()?;
    assert_eq!(core.send_status(&op), Some(SendStatus::Released));
    assert!(!core.send_proven_unsigned(&op));
    Ok(())
}

#[test]
fn proven_unsigned_cannot_be_inferred_from_a_legacy_expired_session_snapshot() -> TestResult {
    use fly_paycore_store::Store;
    let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
    let op = core.send_prepare(GRIN, 0, None, false).checked()?.op;
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    core.checkpoint(None).checked()?;
    drop(core);
    let mut disk = Store::open(sim.dir(), sim.guard(), &root(), id()).checked()?;
    let mut snapshot: serde_json::Value = serde_json::from_slice(disk.snapshot.as_ref().checked()?).checked()?;
    let sends = snapshot.get_mut("sends").checked()?.as_object_mut().checked()?;
    let record = sends.values_mut().next().checked()?.as_object_mut().checked()?;
    assert_eq!(record.remove("ended_unsigned"), Some(serde_json::Value::Bool(true)));
    disk.store.checkpoint(&serde_json::to_vec(&snapshot).checked()?).checked()?;
    drop(disk);
    let (mut core, _) = open(&sim, 1)?;
    assert!(core.send_session_expired(&op));
    assert!(!core.send_proven_unsigned(&op));
    core.send_release_locked(&op).checked()?;
    assert!(!core.send_proven_unsigned(&op));
    Ok(())
}

#[test]
fn cancel_releases_inputs_and_blocks_signing() -> TestResult {
    let Setup {
        sim: _s,
        chain,
        mut core,
    } = funded(1, &[5 * GRIN])?;
    let p = core.send_prepare(GRIN, 0, None, false).checked()?;
    assert_eq!(core.balance().spendable, 0);
    assert!(matches!(
        core.send_prepare(GRIN, 0, None, false),
        Err(CoreError::InsufficientFunds)
    ));
    core.send_cancel(&p.op).checked()?;
    assert_eq!(core.balance().spendable, 5 * GRIN);
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Cancelled));
    let mut other = lw(2, chain.height)?;
    let s2 = to_json(
        &foreign::receive_tx_stateless(&mut other.w, None, &from_json(&p.s1)?, None, None, false)
            .checked()?,
    )?;
    assert!(matches!(
        core.send_finalize(&p.op, &s2),
        Err(CoreError::Refused(_))
    ));
    assert_eq!(core.signatures_made(), 0);
    // the released input can be used again, on the next change path
    let q = core.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = to_json(
        &foreign::receive_tx_stateless(&mut other.w, None, &from_json(&q.s1)?, None, None, false)
            .checked()?,
    )?;
    core.send_finalize(&q.op, &s2).checked()?;
    Ok(())
}

#[test]
fn malformed_and_mismatched_s2_are_rejected_before_arming() -> TestResult {
    let Setup {
        sim: _s,
        chain,
        mut core,
    } = funded(1, &[5 * GRIN])?;
    let p = core.send_prepare(GRIN, 0, None, false).checked()?;
    let q = {
        // a second operation to borrow a foreign S2 from
        let Setup {
            sim: _s2,
            chain: c2,
            core: mut other_core,
        } = funded(3, &[5 * GRIN])?;
        let q = other_core.send_prepare(GRIN, 0, None, false).checked()?;
        let mut other = lw(2, c2.height)?;
        to_json(
            &foreign::receive_tx_stateless(
                &mut other.w,
                None,
                &from_json(&q.s1)?,
                None,
                None,
                false,
            )
            .checked()?,
        )?
    };
    let mut other = lw(2, chain.height)?;
    let good =
        foreign::receive_tx_stateless(&mut other.w, None, &from_json(&p.s1)?, None, None, false)
            .checked()?;
    let mut tampered = good.clone();
    if good.participant_data.first().checked()?.part_sig.is_some() {
        let mut other2 = lw(4, chain.height)?;
        let another =
            foreign::receive_tx_stateless(&mut other2.w, None, &from_json(&p.s1)?, None, None, false)
                .checked()?;
        let signature = another.participant_data.first().checked()?.part_sig.checked()?;
        tampered.participant_data.first_mut().checked()?.part_sig = Some(signature);
    }
    for (name, bytes) in [
        ("garbage", b"not a slate".to_vec()),
        ("empty", vec![]),
        ("S1 instead of S2", p.s1.clone()),
        ("S2 of another deal", q),
        ("signature of another recipient", to_json(&tampered)?),
        ("oversized", vec![b' '; 70_000]),
    ] {
        assert!(
            matches!(
                core.send_finalize(&p.op, &bytes),
                Err(CoreError::BadSlate(_))
            ),
            "{name}"
        );
    }
    assert_eq!(
        core.send_status(&p.op),
        Some(SendStatus::Prepared),
        "a rejected S2 must not arm the operation"
    );
    assert_eq!(core.signatures_made(), 0);
    core.send_finalize(&p.op, &to_json(&good)?).checked()?;
    assert_eq!(
        core.send_finalize(&[0u8; 16], &to_json(&good)?).checked_error()?,
        CoreError::NotFound
    );
    Ok(())
}

/// K1, K2, K6 under crashes: die at every storage operation of the
/// finalization. Across the crash the operation is signed at most once, a
/// stored result is valid and is returned without signing, and an armed
/// operation without a result is never signed again.
#[test]
fn crash_at_every_operation_of_finalize() -> TestResult {
    net();
    let mut outcomes = std::collections::BTreeMap::new();
    for probe in 0..12u64 {
        for after in [false, true] {
            for data in [
                DataLoss::LoseAll,
                DataLoss::KeepAll,
                DataLoss::Torn(40),
                DataLoss::Garbage,
            ] {
                let Setup {
                    sim,
                    chain,
                    mut core,
                } = funded(1, &[5 * GRIN])?;
                let p = core.send_prepare(GRIN, 0, None, false).checked()?;
                let mut other = lw(2, chain.height)?;
                let s2 = to_json(
                    &foreign::receive_tx_stateless(
                        &mut other.w,
                        None,
                        &from_json(&p.s1)?,
                        None,
                        None,
                        false,
                    )
                    .checked()?,
                )?;
                let n = sim.ops() + probe;
                sim.set_fault(Some(if after {
                    Fault::CrashAfter(n)
                } else {
                    Fault::CrashBefore(n)
                }));
                let first = core.send_finalize(&p.op, &s2);
                let signs_before = core.signatures_made();
                let crashed = sim.crashed();
                drop(core);
                if !crashed {
                    assert!(first.is_ok());
                    continue;
                }
                assert!(
                    first.is_err(),
                    "a result was returned although the machine died"
                );
                sim.reboot(Reboot {
                    data,
                    keep_dir_changes: true,
                });
                let (mut core, report) = open(&sim, 1)?;
                assert!(
                    !report.recovered,
                    "probe {probe}: false alarm {:?}",
                    report.guard
                );
                let status = core.send_status(&p.op).checked()?;
                let second = core.send_finalize(&p.op, &s2);
                let total = signs_before + core.signatures_made();
                assert!(
                    total <= 1,
                    "probe {probe} after={after} {data:?}: signed {total} times"
                );
                match status {
                    SendStatus::Prepared => {
                        // No arming frame survived. Reopening has still lost this session's nonce.
                        assert_eq!(signs_before, 0);
                        assert!(core.send_session_expired(&p.op));
                        assert!(matches!(second, Err(CoreError::Refused(_))));
                        assert_eq!(core.signatures_made(), 0);
                        assert!(core.balance().reserved > 0);
                    }
                    SendStatus::Unknown => {
                        assert_eq!(second.checked_error()?, CoreError::UnknownOutcome);
                        assert_eq!(core.signatures_made(), 0);
                        assert!(core.balance().reserved > 0, "reserve must stay");
                        assert!(matches!(
                            core.send_cancel(&p.op),
                            Err(CoreError::Refused(_))
                        ));
                    }
                    SendStatus::Finalized => {
                        let fin = second.checked()?;
                        assert_eq!(core.signatures_made(), 0);
                        let tx: Transaction = ser::deserialize(
                            &mut &fin.tx[..],
                            ser::ProtocolVersion::local(),
                            ser::DeserializationMode::default(),
                        )
                        .checked()?;
                        tx.validate(Weighting::AsTransaction).checked()?;
                    }
                    other => return Err(TestFailure::new(format_args!("unexpected status {other:?}"))),
                }
                *outcomes.entry(format!("{status:?}")).or_insert(0u32) += 1;
            }
        }
    }
    println!("finalize crash matrix: {outcomes:?}");
    assert_eq!(
        outcomes.len(),
        3,
        "all three outcomes must occur: {outcomes:?}"
    );
    Ok(())
}

/// K15/K16: the journal is rolled back to a copy taken before signing. The
/// operation is locked, the next path comes from a new branch.
#[test]
fn rollback_locks_prepared_operations() -> TestResult {
    let Setup {
        sim,
        chain,
        mut core,
    } = funded(1, &[5 * GRIN, 4 * GRIN])?;
    let p = core.send_prepare(GRIN, 0, None, false).checked()?;
    // a payment cancelled before the copy was taken: cancelled it stays
    let gone = core.send_prepare(GRIN, 0, None, false).checked()?;
    core.send_cancel(&gone.op).checked()?;
    let old_branch = core.branches().current().checked()?;
    let backup = sim.disk_image();
    let mut other = lw(2, chain.height)?;
    let s1 = from_json(&p.s1)?;
    let a = to_json(
        &foreign::receive_tx_stateless(&mut other.w, None, &s1, None, None, false).checked()?,
    )?;
    let b = to_json(
        &foreign::receive_tx_stateless(&mut other.w, None, &s1, None, None, false).checked()?,
    )?;
    core.send_finalize(&p.op, &a).checked()?;
    drop(core);

    sim.restore_disk(&backup);
    let (mut core, report) = open(&sim, 1)?;
    assert_eq!(report.guard, GuardCheck::RolledBack);
    assert!(report.recovered);
    // The operation is still in the journal, but must never sign again.
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Prepared));
    assert!(!core.send_proven_unsigned(&p.op));
    for s2 in [&a, &b] {
        assert!(matches!(
            core.send_finalize(&p.op, s2),
            Err(CoreError::Refused(_))
        ));
    }
    assert_eq!(core.signatures_made(), 0);
    assert!(
        core.balance().reserved > 0,
        "the reserve of a locked operation stays"
    );
    assert_ne!(core.branches().current().checked()?, old_branch);
    // a new operation works and uses the new branch
    let q = core.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = to_json(
        &foreign::receive_tx_stateless(&mut other.w, None, &from_json(&q.s1)?, None, None, false)
            .checked()?,
    )?;
    core.send_finalize(&q.op, &s2).checked()?;

    // The locked payment was in fact signed in the part of the journal that
    // was lost. It is not "cancelled": an ordinary cancel is refused and the
    // reserve stays.
    assert!(core.send_locked(&p.op) && !core.send_locked(&q.op) && !core.send_locked(&gone.op));
    let before = (core.journal_tail(), core.balance());
    assert_eq!(
        core.send_cancel(&p.op),
        Err(CoreError::Refused("operation is locked after a detected rollback"))
    );
    assert_eq!((core.journal_tail(), core.balance()), before);
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Prepared));
    // A public chain status changes on a fork, but it cannot grant
    // authority to cancel a payment locked at profile recovery.
    let height_before_conflict = chain.height;
    let mut projected = Advance {
        inputs: core.unspent().into_iter().map(|(bytes, _)| Commitment(bytes)).collect(),
        ..Advance::default()
    };
    let mut branch = Chain::new();
    branch.height = height_before_conflict;
    branch.block(&mut projected)?;
    assert!(core.chain_advance(&projected).is_ok());
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Contested));
    let contested = core.journal_tail();
    assert!(core.send_cancel(&p.op).is_err());
    assert_eq!(core.journal_tail(), contested);
    assert!(core.chain_rollback(height_before_conflict).is_ok());
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Prepared));
    assert_eq!(core.balance(), before.1);
    // only a locked payment is given up this way
    for other_op in [&q.op, &gone.op] {
        assert_eq!(
            core.send_release_locked(other_op),
            Err(CoreError::Refused("operation is not locked"))
        );
    }
    assert_eq!(core.send_release_locked(&[9u8; 16]), Err(CoreError::NotFound));
    // The user gives it up: the reserve goes, and the payment is called
    // what it is - released, possibly signed - never cancelled.
    let reserved = core.balance().reserved;
    core.send_release_locked(&p.op).checked()?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Released));
    assert!(!core.send_proven_unsigned(&p.op));
    assert!(core.balance().reserved < reserved);
    assert!(!core.send_locked(&p.op));
    assert_eq!(core.signatures_made(), 1, "only the new payment was signed here");
    for s2 in [&a, &b] {
        assert!(matches!(core.send_finalize(&p.op, s2), Err(CoreError::Refused(_))));
    }
    assert!(matches!(core.send_release_locked(&p.op), Err(CoreError::Refused(_))));
    assert!(matches!(core.send_cancel(&p.op), Err(CoreError::Refused(_))));
    assert!(matches!(core.prepared_s1(&p.op), Err(CoreError::Refused(_))));
    // what was cancelled before the rollback is cancelled, not released
    assert_eq!(core.send_status(&gone.op), Some(SendStatus::Cancelled));
    drop(core);
    let (core, _) = open(&sim, 1)?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Released));
    assert_eq!(core.send_status(&gone.op), Some(SendStatus::Cancelled));
    Ok(())
}

/// K3, K17: another transaction spends one input of a signed payment.
/// K196: the standing word to take small outputs along is for a new,
/// ordinary payment: a payment locked late reserves nothing and its fee
/// is reckoned as before, and the replacement of a contested payment
/// spends what it has to and no more.
#[test]
fn small_outputs_go_only_with_an_ordinary_payment() -> TestResult {
    let small = |core: &C| core.outputs().into_iter().find(|o| o.value == GRIN / 10).map(|o| o.reserved);
    let fee_of = |core: &C, op: &OpId| core.sends().into_iter().find(|s| s.0 == *op).map(|s| s.3);

    let Setup { mut core, .. } = funded(1, &[5 * GRIN, GRIN / 10])?;
    let plain = core.send_prepare_late(GRIN, 0, None).checked()?;
    let plain_fee = fee_of(&core, &plain.op);
    core.send_cancel(&plain.op).checked()?;
    core.set_gather(8);
    let late = core.send_prepare_late(GRIN, 0, None).checked()?;
    assert_eq!(fee_of(&core, &late.op), plain_fee);
    assert_eq!(small(&core), Some(false));
    core.send_cancel(&late.op).checked()?;
    let ordinary = core.send_prepare(GRIN, 0, None, false).checked()?;
    assert_eq!(small(&core), Some(true), "an ordinary payment does take it");
    core.send_cancel(&ordinary.op).checked()?;

    let Setup { mut chain, mut core, .. } = funded(1, &[2 * GRIN, 2 * GRIN, 5 * GRIN, GRIN / 10])?;
    let p = core.send_prepare(6 * GRIN, 0, None, false).checked()?;
    let mut other = lw(2, chain.height)?;
    let s2 = to_json(&foreign::receive_tx_stateless(&mut other.w, None, &from_json(&p.s1)?, None, None, false).checked()?)?;
    let fin = core.send_finalize(&p.op, &s2).checked()?;
    let tx: Transaction = ser::deserialize(&mut &fin.tx[..], ser::ProtocolVersion::local(), ser::DeserializationMode::default()).checked()?;
    let ins: Vec<grin_core::core::transaction::CommitWrapper> = tx.inputs().into();
    let mut a = Advance { inputs: vec![(*ins.get(0).checked()?).commitment()], ..Advance::default() };
    chain.block(&mut a)?;
    core.chain_advance(&a).checked()?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Contested));
    assert_eq!(small(&core), Some(false));
    core.set_gather(8);
    core.send_prepare(GRIN / 2, 0, Some(p.op), false).checked()?;
    assert_eq!(small(&core), Some(false));
    Ok(())
}

#[test]
fn contested_operation_replacement_and_death() -> TestResult {
    let Setup {
        sim,
        mut chain,
        mut core,
    } = funded(1, &[2 * GRIN, 2 * GRIN, 5 * GRIN])?;
    let funds = core.unspent();
    // the two 2-grin outputs are needed together for 3 grin... the largest is
    // picked first, so drain it into a pending operation's sibling instead
    let p = core.send_prepare(6 * GRIN, 0, None, false).checked()?;
    let mut other = lw(2, chain.height)?;
    let s2 = to_json(
        &foreign::receive_tx_stateless(&mut other.w, None, &from_json(&p.s1)?, None, None, false)
            .checked()?,
    )?;
    let fin = core.send_finalize(&p.op, &s2).checked()?;
    let tx: Transaction = ser::deserialize(
        &mut &fin.tx[..],
        ser::ProtocolVersion::local(),
        ser::DeserializationMode::default(),
    )
    .checked()?;
    let ins: Vec<grin_core::core::transaction::CommitWrapper> = tx.inputs().into();
    assert!(ins.len() >= 2);
    let reserved_before = core.balance().reserved;

    // a clone of the wallet spends one of the inputs in some other transaction
    let stolen = (*ins.get(0).checked()?).commitment();
    let mut a = Advance {
        inputs: vec![stolen],
        ..Advance::default()
    };
    chain.block(&mut a)?;
    core.chain_advance(&a).checked()?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Contested));
    assert!(
        core.balance().reserved > 0 && core.balance().reserved < reserved_before,
        "the other inputs stay reserved"
    );

    // paying again is refused unless it is a replacement or explicitly not a repeat
    assert!(matches!(
        core.send_prepare(GRIN / 2, 0, None, false),
        Err(CoreError::Refused(_))
    ));
    let spare = core.balance().spendable;
    if spare > GRIN {
        let unrelated = core.send_prepare(GRIN / 2, 0, None, true).checked()?;
        core.send_cancel(&unrelated.op).checked()?;
    }
    // a replacement given up before signing makes room for another
    let given_up = core.send_prepare(GRIN / 2, 0, Some(p.op), false).checked()?;
    core.send_cancel(&given_up.op).checked()?;
    let r = core.send_prepare(GRIN / 2, 0, Some(p.op), false).checked()?;
    let s2r = to_json(
        &foreign::receive_tx_stateless(&mut other.w, None, &from_json(&r.s1)?, None, None, false)
            .checked()?,
    )?;
    let finr = core.send_finalize(&r.op, &s2r).checked()?;
    let txr: Transaction = ser::deserialize(
        &mut &finr.tx[..],
        ser::ProtocolVersion::local(),
        ser::DeserializationMode::default(),
    )
    .checked()?;
    let insr: Vec<grin_core::core::transaction::CommitWrapper> = txr.inputs().into();
    // the first replacement is signed: a second one need not share an input with it
    let tail = core.journal_tail();
    assert!(matches!(
        core.send_prepare(GRIN / 2, 0, Some(p.op), false),
        Err(CoreError::Refused("this payment is already being replaced"))
    ));
    assert_eq!(core.journal_tail(), tail, "nothing was reserved or written");
    let shared = insr
        .iter()
        .filter(|c| ins.iter().any(|d| d.commitment() == c.commitment()))
        .count();
    assert!(
        shared >= 1,
        "the replacement must spend an input of the contested payment"
    );
    assert!(
        matches!(
            core.send_prepare(GRIN / 2, 0, Some(r.op), false),
            Err(CoreError::Refused(_))
        ),
        "only a contested operation can be replaced"
    );

    // a reorg removes the foreign spend: the reserve is back in the same event
    core.chain_rollback(chain.height - 1).checked()?;
    chain.height -= 1;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Finalized));
    assert_eq!(core.unspent().len(), funds.len());
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Finalized));

    // the foreign spend comes back and gets R_UNDO deep: the payment is dead
    let mut a = Advance {
        inputs: vec![stolen],
        ..Advance::default()
    };
    chain.block(&mut a)?;
    core.chain_advance(&a).checked()?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Contested));
    chain.empty(&mut [&mut core], R_UNDO - 2)?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Contested));
    chain.empty(&mut [&mut core], 1)?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Dead));
    Ok(())
}

// ----- receiving ----------------------------------------------------------

/// grin-wallet sends to us with a payment proof (its default for Slatepack
/// addresses) and without; it verifies our signature while finalizing.
#[test]
fn receive_draft_from_grin_wallet_with_and_without_payment_proof() -> TestResult {
    for with_proof in [true, false] {
        net();
        let sim = Sim::new();
        let mut core = create(&sim, 5)?;
        let mut chain = Chain::new();
        chain.empty(&mut [&mut core], 3)?;
        let mut sender = lw(6, chain.height)?;
        lw_fund(&mut sender, 10 * GRIN, 0)?;
        let address = ed25519_public(&core.receive_address().checked()?)?;
        let args = InitTxArgs {
            amount: 3 * GRIN,
            minimum_confirmations: 1,
            max_outputs: 500,
            num_change_outputs: 1,
            selection_strategy_is_use_all: false,
            refresh_outputs_from_node: false,
            payment_proof_recipient_address: if with_proof { Some(address) } else { None },
            ..Default::default()
        };
        let s1 = owner::init_send_tx(&mut sender.w, None, args, false).checked()?;
        assert_eq!(s1.payment_proof.is_some(), with_proof);
        let s1_bytes = to_json(&s1)?;
        let tail = core.journal_tail();
        let s2 = core.receive_draft(&s1_bytes, Some(1_000)).checked()?;
        assert_eq!(
            core.journal_tail().next_seq,
            tail.next_seq + 1,
            "exactly one frame"
        );

        // K12: the same request again gives the same bytes and writes nothing
        assert_eq!(core.receive_draft(&s1_bytes, Some(2_000)).checked()?, s2);
        assert_eq!(core.journal_tail().next_seq, tail.next_seq + 1);
        let mut other_s1 = s1.clone();
        other_s1.amount += 1;
        assert_eq!(
            core.receive_draft(&to_json(&other_s1)?, None).checked_error()?,
            CoreError::Conflict
        );

        let slate_id = *s1.id.as_bytes();
        assert_eq!(
            core.incoming_row(&slate_id, ChainState::Unknown, 3),
            Some(Row::S1)
        );
        assert_eq!(
            core.incoming_row(&slate_id, ChainState::Behind, 3),
            Some(Row::S2)
        );
        assert_eq!(
            core.incoming_row(&slate_id, ChainState::AtTip, 3),
            Some(Row::S4)
        );

        // grin-wallet locks, verifies the proof and finalizes
        owner::tx_lock_outputs(&mut sender.w, None, &s1).checked()?;
        let s3 = owner::finalize_tx(&mut sender.w, None, &from_json(&s2)?).checked()?;
        let tx = tx_bytes(&s3)?;
        chain.mine(&mut [&mut core], &tx)?;
        assert_eq!(
            core.incoming_row(&slate_id, ChainState::AtTip, 3),
            Some(Row::S6)
        );
        chain.empty(&mut [&mut core], 2)?;
        assert_eq!(
            core.incoming_row(&slate_id, ChainState::AtTip, 3),
            Some(Row::S8)
        );
        assert_eq!(core.balance().spendable, 3 * GRIN);
        // a reorg takes it back to "kernel not seen" and the money away
        core.chain_rollback(chain.height - 3).checked()?;
        assert_eq!(
            core.incoming_row(&slate_id, ChainState::AtTip, 3),
            Some(Row::S4)
        );
        assert_eq!(core.balance().spendable, 0);
    }
    Ok(())
}

fn ed25519_public(bytes: &[u8; 32]) -> TestResult<SlatepackAddress> {
    let pk = ed25519_dalek_key(bytes)?;
    Ok(SlatepackAddress::new(&pk))
}

#[test]
fn receive_status_keeps_the_spend_of_the_bound_instance() -> TestResult {
    net();
    let sim = Sim::new();
    let mut core = create(&sim, 5)?;
    let mut chain = Chain::new();
    chain.empty(&mut [&mut core], 3)?;
    let mut sender = lw(6, chain.height)?;
    lw_fund(&mut sender, 10 * GRIN, 0)?;
    let s1 = s1_from_lw(&mut sender, GRIN)?;
    let slate_id = *s1.id.as_bytes();
    let s2 = core.receive_draft(&to_json(&s1)?, Some(1000)).map_err(|e| format!("{e:?}"))?;
    owner::tx_lock_outputs(&mut sender.w, None, &s1).map_err(|e| e.to_string())?;
    let s3 = owner::finalize_tx(&mut sender.w, None, &from_json(&s2)?).map_err(|e| e.to_string())?;
    let block = chain.advance_of(&tx_bytes(&s3)?)?;
    core.chain_advance(&block).map_err(|e| format!("{e:?}"))?;
    let (commit, _) = core.unspent().into_iter().next().ok_or("wallet output")?;
    let mut output = block.outputs.iter().find(|o| o.0.0 == commit).copied().ok_or("output data")?;
    let mut spend = Advance { inputs: vec![output.0], ..Default::default() };
    chain.block(&mut spend)?;
    core.chain_advance(&spend).map_err(|e| format!("{e:?}"))?;
    output.2 = chain.pos.checked_add(1).ok_or("position")?;
    let mut later = Advance { outputs: vec![output], ..Default::default() };
    chain.block(&mut later)?;
    core.chain_advance(&later).map_err(|e| format!("{e:?}"))?;
    let status = |core: &C| core.observe_incoming(&slate_id, ChainState::AtTip, 1)
        .map(|value| value.to_json()).ok_or("missing status");
    assert_eq!(status(&core)?.get("spent"), Some(&serde_json::Value::Bool(true)));
    core.chain_rollback(spend.height).map_err(|e| format!("{e:?}"))?;
    assert_eq!(status(&core)?.get("spent"), Some(&serde_json::Value::Bool(true)));
    core.chain_rollback(block.height).map_err(|e| format!("{e:?}"))?;
    assert_eq!(status(&core)?.get("spent"), Some(&serde_json::Value::Bool(false)));
    Ok(())
}
fn ed25519_dalek_key(bytes: &[u8; 32]) -> TestResult<ed25519_dalek::VerifyingKey> {
    Ok(ed25519_dalek::VerifyingKey::from_bytes(bytes).checked()?)
}

fn s1_from_lw(sender: &mut Lw, amount: u64) -> TestResult<Slate> {
    let args = InitTxArgs {
        amount,
        minimum_confirmations: 1,
        max_outputs: 500,
        num_change_outputs: 1,
        selection_strategy_is_use_all: false,
        refresh_outputs_from_node: false,
        ..Default::default()
    };
    Ok(owner::init_send_tx(&mut sender.w, None, args, false).checked()?)
}

/// A payment proof addressed to someone else is not signed.
#[test]
fn payment_proof_for_another_address_is_refused() -> TestResult {
    net();
    let sim = Sim::new();
    let mut core = create(&sim, 5)?;
    let mut chain = Chain::new();
    chain.empty(&mut [&mut core], 3)?;
    let mut sender = lw(6, chain.height)?;
    lw_fund(&mut sender, 10 * GRIN, 0)?;
    let stranger = create(&Sim::new(), 8)?.receive_address().checked()?;
    let args = InitTxArgs {
        amount: GRIN,
        minimum_confirmations: 1,
        max_outputs: 500,
        num_change_outputs: 1,
        refresh_outputs_from_node: false,
        payment_proof_recipient_address: Some(ed25519_public(&stranger)?),
        ..Default::default()
    };
    let s1 = to_json(&owner::init_send_tx(&mut sender.w, None, args, false).checked()?)?;
    assert!(matches!(
        core.receive_draft(&s1, None),
        Err(CoreError::BadSlate(_))
    ));
    core.set_auto_receive(true, true).checked()?;
    assert!(matches!(
        core.receive_stateless(&s1, 0),
        Err(CoreError::BadSlate(_))
    ));
    Ok(())
}

#[test]
fn draft_limit_expiry_and_late_arrival() -> TestResult {
    net();
    let sim = Sim::new();
    let mut core = create(&sim, 5)?;
    let mut chain = Chain::new();
    chain.empty(&mut [&mut core], 3)?;
    let mut sender = lw(6, chain.height)?;
    for n in 0..(u32::try_from(MAX_OPEN_DRAFTS).checked()? + 2) {
        lw_fund(&mut sender, 2 * GRIN, n)?;
    }
    let mut slates = vec![];
    for i in 0..MAX_OPEN_DRAFTS {
        let s1 = s1_from_lw(&mut sender, GRIN)?;
        owner::tx_lock_outputs(&mut sender.w, None, &s1).checked()?;
        // the first half has a confirmed creation time, the rest none
        let t = if i < 8 { Some(1_000) } else { None };
        let s2 = core.receive_draft(&to_json(&s1)?, t).checked()?;
        slates.push((s1, s2));
    }
    let extra = s1_from_lw(&mut sender, GRIN)?;
    assert!(matches!(
        core.receive_draft(&to_json(&extra)?, None),
        Err(CoreError::Refused(_))
    ));

    // without a confirmed clock nothing expires; one second short of 7 days neither
    assert_eq!(core.drafts_expire(None).checked()?, 0);
    assert_eq!(
        core.drafts_expire(Some(1_000 + 7 * 24 * 3600 - 1)).checked()?,
        0
    );
    assert_eq!(core.drafts_expire(Some(1_000 + 7 * 24 * 3600)).checked()?, 8);
    core.receive_draft(&to_json(&extra)?, None).checked()?;

    // a payment for an expired draft still arrives: found, but not bound
    let (s1, s2) = slates.get(0).checked()?;
    let s3 = owner::finalize_tx(&mut sender.w, None, &from_json(s2)?).checked()?;
    chain.mine(&mut [&mut core], &tx_bytes(&s3)?)?;
    chain.empty(&mut [&mut core], 5)?;
    assert_eq!(
        core.incoming_row(s1.id.as_bytes(), ChainState::AtTip, 3),
        Some(Row::S7a)
    );
    assert_eq!(core.balance().spendable, GRIN);
    // and a live draft is bound
    let (s1, s2) = slates.get(9).checked()?;
    let s3 = owner::finalize_tx(&mut sender.w, None, &from_json(s2)?).checked()?;
    chain.mine(&mut [&mut core], &tx_bytes(&s3)?)?;
    chain.empty(&mut [&mut core], 5)?;
    assert_eq!(
        core.incoming_row(s1.id.as_bytes(), ChainState::AtTip, 3),
        Some(Row::S8)
    );
    // state survives a checkpoint and a restart
    core.checkpoint(None).checked()?;
    drop(core);
    let (core, _) = open(&sim, 5)?;
    assert_eq!(
        core.incoming_row(s1.id.as_bytes(), ChainState::AtTip, 3),
        Some(Row::S8)
    );
    assert_eq!(core.balance().spendable, 2 * GRIN);
    Ok(())
}

/// A record made before a gap in the verified state is not bound
/// automatically (Level 5: continuity from R).
#[test]
fn reanchor_between_draft_and_inclusion_prevents_binding() -> TestResult {
    net();
    let sim = Sim::new();
    let mut core = create(&sim, 5)?;
    let mut chain = Chain::new();
    chain.empty(&mut [&mut core], 3)?;
    let mut sender = lw(6, chain.height)?;
    lw_fund(&mut sender, 5 * GRIN, 0)?;
    let s1 = s1_from_lw(&mut sender, GRIN)?;
    owner::tx_lock_outputs(&mut sender.w, None, &s1).checked()?;
    let s2 = core.receive_draft(&to_json(&s1)?, None).checked()?;
    chain.height += 50;
    core.chain_reanchor(chain.height, [0xAA; 32]).checked()?;
    let s3 = owner::finalize_tx(&mut sender.w, None, &from_json(&s2)?).checked()?;
    chain.mine(&mut [&mut core], &tx_bytes(&s3)?)?;
    chain.empty(&mut [&mut core], 5)?;
    assert_eq!(
        core.incoming_row(s1.id.as_bytes(), ChainState::AtTip, 3),
        Some(Row::S7a)
    );
    assert_eq!(core.balance().spendable, GRIN);
    Ok(())
}

/// K195: the owner's mark "not to be spent" is kept in the wallet's file:
/// it is there after the wallet is opened again, and the wallet's own
/// choice of inputs passes the marked output by in an ordinary payment (the
/// late lock, paying an invoice and gathering are not tried here). After a
/// gap in the blocks only this is checked: the output is gone and the mark
/// can be taken off; that the mark comes back with the output is not.
/// An output that is not there cannot be marked.
#[test]
fn the_mark_not_to_be_spent_is_durable() -> TestResult {
    let Setup { sim, chain, mut core } = funded(7, &[5 * GRIN, 3 * GRIN])?;
    let outs = core.outputs();
    assert_eq!(outs.iter().map(|o| (o.value, o.kept, o.reserved, o.immature)).collect::<Vec<_>>(), [(5 * GRIN, false, false, false), (3 * GRIN, false, false, false)]);
    let five: [u8; 33] = (*outs.get(0).checked()?).commit.clone().try_into().checked()?;
    core.output_keep(&five, true).checked()?;
    assert_eq!((core.balance().spendable, core.balance().kept), (3 * GRIN, 5 * GRIN));
    let ops = sim.ops();
    assert!(matches!(core.output_keep(&[9; 33], true), Err(CoreError::NotFound)));
    assert_eq!(sim.ops(), ops, "a refused mark writes nothing");
    assert!(core.output_keep(&[9; 33], false).is_ok(), "taking a mark off what has none is nothing");
    // the wallet's own choice, the ordinary way
    assert!(matches!(core.send_prepare(4 * GRIN, 0, None, false), Err(CoreError::InsufficientFunds)));
    drop(core);
    // opened again
    let (mut core, _) = open(&sim, 7)?;
    assert_eq!((core.balance().spendable, core.balance().kept), (3 * GRIN, 5 * GRIN));
    assert!((*core.outputs().get(0).checked()?).kept);
    // a gap: what the wallet knew of its outputs goes; taking the mark off
    // afterwards is not an error
    core.chain_reanchor(chain.height + 50, [0xAA; 32]).checked()?;
    assert_eq!((core.balance().spendable, core.balance().kept), (0, 0));
    drop(core);
    let (mut core, _) = open(&sim, 7)?;
    core.output_keep(&five, false).checked()?;
    assert_eq!(core.balance().kept, 0);
    Ok(())
}

/// K198: the owner's agreement to the direct way for one payment is
/// written with that payment: it is there after the wallet is opened
/// again, it is for that payment alone, and only a signed payment that is
/// in no block takes it.
#[test]
fn the_agreement_to_the_direct_way_is_durable() -> TestResult {
    let Setup { sim, chain, mut core } = funded(7, &[5 * GRIN, 3 * GRIN])?;
    let mut other = lw(2, chain.height)?;
    let mut pay = |core: &mut C| -> TestResult<_> {
        let p = core.send_prepare(GRIN, 0, None, false).checked()?;
        let response =
            foreign::receive_tx_stateless(&mut other.w, None, &from_json(&p.s1)?, None, None, false)
                .checked()?;
        let s2 = to_json(&response)?;
        core.send_finalize(&p.op, &s2).checked()?;
        Ok(p.op)
    };
    let unsigned = core.send_prepare(GRIN, 0, None, false).checked()?;
    let ops = sim.ops();
    assert!(matches!(core.send_agree_direct(&unsigned.op), Err(CoreError::Refused("only a signed payment that is in no block takes the direct way"))));
    assert!(matches!(core.send_agree_direct(&[9; 16]), Err(CoreError::NotFound)));
    assert_eq!(sim.ops(), ops, "a refusal writes nothing");
    core.send_cancel(&unsigned.op).checked()?;
    let first = pay(&mut core)?;
    assert!(!core.send_direct(&first));
    core.send_agree_direct(&first).checked()?;
    let ops = sim.ops();
    core.send_agree_direct(&first).checked()?;
    assert_eq!(sim.ops(), ops, "agreed already: nothing is written");
    let second = pay(&mut core)?;
    assert_eq!((core.send_direct(&first), core.send_direct(&second), core.send_direct(&[9; 16])), (true, false, false));
    drop(core);
    let (core, _) = open(&sim, 7)?;
    assert_eq!((core.send_direct(&first), core.send_direct(&second)), (true, false));
    Ok(())
}

/// K8: stateless receive writes nothing; the output is found by the scan and
/// its payment never rises above S3.
#[test]
fn stateless_receive_writes_nothing_and_is_found_by_scan() -> TestResult {
    net();
    let sim = Sim::new();
    let mut core = create(&sim, 5)?;
    let mut chain = Chain::new();
    chain.empty(&mut [&mut core], 3)?;
    let mut sender = lw(6, chain.height)?;
    lw_fund(&mut sender, 10 * GRIN, 0)?;
    let address = ed25519_public(&core.receive_address().checked()?)?;
    let args = InitTxArgs {
        amount: 2 * GRIN,
        minimum_confirmations: 1,
        max_outputs: 500,
        num_change_outputs: 1,
        refresh_outputs_from_node: false,
        payment_proof_recipient_address: Some(address),
        ..Default::default()
    };
    let s1 = owner::init_send_tx(&mut sender.w, None, args, false).checked()?;
    let s1_bytes = to_json(&s1)?;

    assert!(
        matches!(
            core.receive_stateless(&s1_bytes, 0),
            Err(CoreError::Refused(_))
        ),
        "off by default"
    );
    assert!(
        matches!(
            core.set_auto_receive(true, false),
            Err(CoreError::Refused(_))
        ),
        "needs authenticated range proofs"
    );
    core.set_auto_receive(true, true).checked()?;
    assert_eq!(core.auto_receive_since(), Some(chain.height));

    let tail = core.journal_tail();
    let files = sim
        .file_names()
        .into_iter()
        .map(|name| -> TestResult<_> {
            let contents = sim.file(&name).checked()?;
            Ok((name, contents))
        })
        .collect::<TestResult<Vec<_>>>()?;
    assert!(matches!(
        core.receive_stateless(&s1_bytes, 2 * GRIN + 1),
        Err(CoreError::Refused(_))
    ));
    let a = core.receive_stateless(&s1_bytes, 2 * GRIN).checked()?;
    let b = core.receive_stateless(&s1_bytes, 0).checked()?;
    assert_ne!(a, b, "no replay record: every answer uses a fresh output");
    assert_eq!(core.journal_tail(), tail);
    for (n, bytes) in &files {
        assert_eq!(&sim.file(n).checked()?, bytes, "{n} changed");
    }

    owner::tx_lock_outputs(&mut sender.w, None, &s1).checked()?;
    let s3 = owner::finalize_tx(&mut sender.w, None, &from_json(&b)?).checked()?;
    chain.mine(&mut [&mut core], &tx_bytes(&s3)?)?;
    chain.empty(&mut [&mut core], 10)?;
    assert_eq!(core.balance().spendable, 2 * GRIN);
    let &(commit, _) = core.unspent().first().checked()?;
    assert_eq!(
        core.unrecorded_output_row(&commit, ChainState::AtTip),
        Some(Row::S3)
    );
    assert_eq!(
        core.unrecorded_output_row(&commit, ChainState::Behind),
        Some(Row::S2)
    );
    assert_eq!(
        core.incoming_row(s1.id.as_bytes(), ChainState::AtTip, 3),
        None,
        "no deal record exists"
    );
    // the key is in the stateless range
    let found = fly_paycore_keys::scan::rewind(
        &kc(5)?,
        Commitment(commit),
        s3.tx_or_err()
            .checked()?
            .outputs()
            .iter()
            .find(|o| o.commitment().0 == commit)
            .checked()?
            .proof,
    )
    .checked()?
    .checked()?;
    assert!(matches!(
        classify(&Identifier::from_bytes(&found.key_id.to_bytes())),
        Some(KeyPath::Stateless { account: 0, .. })
    ));
    // and can be spent
    let p = core.send_prepare(GRIN, 0, None, false).checked()?;
    let mut other = lw(2, chain.height)?;
    let s2 =
        to_json(&foreign::receive_tx(&mut other.w, None, &from_json(&p.s1)?, None, false).checked()?)?;
    let fin = core.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut core], &fin.tx)?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Confirmed));
    Ok(())
}

#[test]
fn reintroduced_stateless_output_keeps_its_reserve_at_the_new_pmmr_position_after_reopen() -> TestResult {
    net();
    let (sender_disk, receiver_disk) = (Sim::new(), Sim::new());
    let mut sender = create(&sender_disk, 6)?;
    let mut receiver = create(&receiver_disk, 5)?;
    let mut chain = Chain::new();
    chain.fund(&mut [&mut sender, &mut receiver], 6, &[6 * GRIN])?;
    let (fork_height, fork_leaves) = (chain.height, chain.pos);
    let pmmr_position = |leaf: u64| grin_core::core::pmmr::insertion_to_pmmr_index(leaf - 1) + 1;

    receiver.set_auto_receive(true, true).checked()?;
    let incoming = sender.send_prepare(2 * GRIN, 0, None, false).checked()?;
    let reply = receiver.receive_stateless(&incoming.s1, 0).checked()?;
    let incoming = sender.send_finalize(&incoming.op, &reply).checked()?;
    let mut first = chain.advance_of(&incoming.tx)?;
    for (_, _, position, _) in &mut first.outputs {
        *position = pmmr_position(*position);
    }
    receiver.chain_advance(&first).checked()?;
    let [(commit, value)] = receiver.unspent().try_into().checked()?;
    assert_eq!(value, 2 * GRIN);
    let first_position = first.outputs.iter().find(|out| out.0 == Commitment(commit)).checked()?.2;

    let spend = receiver.send_prepare(GRIN, 0, None, false).checked()?;
    let mut payee = lw(7, chain.height)?;
    let reply = lw_s2(&mut payee, &spend.s1)?;
    let signed_spend = receiver.send_finalize(&spend.op, &reply).checked()?;
    assert_eq!(receiver.balance().reserved, value);
    assert_eq!(receiver.balance().spendable, 0);

    receiver.chain_rollback(fork_height).checked()?;
    assert!(receiver.outputs().is_empty());
    assert_eq!(receiver.unrecorded_output_row(&commit, ChainState::AtTip), None);
    chain.height = fork_height;
    chain.pos = fork_leaves;
    // An unrelated output on the replacement branch shifts the position of
    // the same transaction's outputs when that transaction is included again.
    let unrelated = kc(8)?;
    let key = KeyPath::Legacy { account: 0, index: 0 }.to_identifier();
    let padding_commit = unrelated.commit(GRIN, &key, SwitchCommitmentType::Regular).checked()?;
    let padding_proof = proof::create(
        &unrelated, &ProofBuilder::new(&unrelated), GRIN, &key,
        SwitchCommitmentType::Regular, padding_commit, None,
    ).checked()?;
    chain.pos += 1;
    let mut padding = Advance {
        outputs: vec![(padding_commit, padding_proof, pmmr_position(chain.pos), false)],
        ..Advance::default()
    };
    chain.block(&mut padding)?;
    padding.hash[2] ^= 1;
    assert_ne!(padding.hash, first.hash);
    receiver.chain_advance(&padding).checked()?;
    let mut reintroduced = chain.advance_of(&incoming.tx)?;
    for (_, _, position, _) in &mut reintroduced.outputs {
        *position = pmmr_position(*position);
    }
    let new_position = reintroduced.outputs.iter().find(|out| out.0 == Commitment(commit)).checked()?.2;
    assert_ne!(new_position, first_position);
    receiver.chain_advance(&reintroduced).checked()?;
    drop(receiver);

    let (mut receiver, report) = open(&receiver_disk, 5)?;
    assert!(!report.recovered);
    assert_eq!(receiver.unspent(), vec![(commit, value)]);
    let outputs = receiver.outputs();
    assert_eq!(outputs.len(), 1);
    assert_eq!((*outputs.get(0).checked()?).height, reintroduced.height);
    assert!((*outputs.get(0).checked()?).reserved);
    assert_eq!(receiver.balance().reserved, value);
    assert_eq!(receiver.balance().spendable, 0);
    assert_eq!(receiver.send_status(&spend.op), Some(SendStatus::Finalized));
    assert_eq!(receiver.send_result(&spend.op), Some(signed_spend));
    let before = receiver.journal_tail();
    assert!(matches!(
        receiver.send_prepare(GRIN, 0, None, false),
        Err(CoreError::InsufficientFunds)
    ));
    assert!(matches!(
        receiver.send_prepare_chosen(GRIN, 0, vec![commit], false, None, None),
        Err(CoreError::Refused("a chosen output cannot be spent now"))
    ));
    assert_eq!(receiver.journal_tail(), before);

    receiver.checkpoint(None).checked()?;
    drop(receiver);
    let saved = fly_paycore_store::Store::open(receiver_disk.dir(), receiver_disk.guard(), &root(), id()).checked()?;
    let snapshot: serde_json::Value = serde_json::from_slice(&saved.snapshot.checked()?).checked()?;
    let mut outputs = (*snapshot.get("outputs").checked()?).as_object().checked()?.values();
    assert_eq!(outputs.next().checked()?["pos"].as_u64(), Some(new_position));
    assert!(outputs.next().is_none());
    Ok(())
}

#[test]
fn rollback_of_a_confirmed_stateless_spend_restores_the_reserve_and_removes_change() -> TestResult {
    net();
    let (sender_disk, receiver_disk) = (Sim::new(), Sim::new());
    let mut sender = create(&sender_disk, 6)?;
    let mut receiver = create(&receiver_disk, 5)?;
    let mut chain = Chain::new();
    chain.fund(&mut [&mut sender, &mut receiver], 6, &[6 * GRIN])?;
    receiver.set_auto_receive(true, true).checked()?;

    let incoming = sender.send_prepare(2 * GRIN, 0, None, false).checked()?;
    let reply = receiver.receive_stateless(&incoming.s1, 0).checked()?;
    let incoming = sender.send_finalize(&incoming.op, &reply).checked()?;
    chain.mine(&mut [&mut receiver], &incoming.tx)?;
    let (common_height, common_leaves) = (chain.height, chain.pos);
    let common_tip = receiver.tip().checked()?;
    let [(input, input_value)] = receiver.unspent().try_into().checked()?;
    assert_eq!(input_value, 2 * GRIN);
    let receipt = |wallet: &C| wallet.unrecorded_output_row(&input, ChainState::AtTip);
    assert_eq!(receipt(&receiver), Some(Row::S3));

    let spend = receiver.send_prepare(GRIN, 0, None, false).checked()?;
    let mut payee = lw(7, chain.height)?;
    let reply = lw_s2(&mut payee, &spend.s1)?;
    let signed = receiver.send_finalize(&spend.op, &reply).checked()?;
    let spending_block = chain.advance_of(&signed.tx)?;
    assert_eq!(spending_block.inputs, vec![Commitment(input)]);
    receiver.chain_advance(&spending_block).checked()?;
    assert_eq!(receiver.send_status(&spend.op), Some(SendStatus::Confirmed));
    assert_eq!(receiver.balance().reserved, 0);
    let [(change, change_value)] = receiver.unspent().try_into().checked()?;
    assert_ne!(change, input);
    assert!(change_value > 0);
    assert_eq!(receiver.balance().spendable, change_value);
    assert_eq!(receipt(&receiver), Some(Row::S3));

    let assert_reverted = |wallet: &C| -> TestResult {
        assert_eq!(receipt(wallet), Some(Row::S3));
        assert_eq!(wallet.send_status(&spend.op), Some(SendStatus::Finalized));
        assert_eq!(wallet.send_result(&spend.op).as_ref(), Some(&signed));
        assert_eq!(wallet.unspent(), vec![(input, input_value)]);
        assert!(wallet.outputs().first().checked()?.reserved);
        assert_eq!(wallet.balance().spendable, 0);
        assert_eq!(wallet.balance().reserved, input_value);
        Ok(())
    };
    receiver.chain_rollback(common_height).checked()?;
    assert_eq!(receiver.tip(), Some(common_tip));
    assert_reverted(&receiver)?;

    chain.height = common_height;
    chain.pos = common_leaves;
    let mut replacement = Advance::default();
    chain.block(&mut replacement)?;
    replacement.hash[2] ^= 1;
    assert_ne!(replacement.hash, spending_block.hash);
    receiver.chain_advance(&replacement).checked()?;
    drop(receiver);

    let (mut receiver, report) = open(&receiver_disk, 5)?;
    assert!(!report.recovered);
    assert_reverted(&receiver)?;
    let tail = receiver.journal_tail();
    assert!(matches!(
        receiver.send_prepare_chosen(GRIN, 0, vec![input], false, None, None),
        Err(CoreError::Refused("a chosen output cannot be spent now"))
    ));
    assert!(matches!(receiver.send_cancel(&spend.op), Err(CoreError::Refused(_))));
    assert_eq!(receiver.journal_tail(), tail);

    chain.mine(&mut [&mut receiver], &signed.tx)?;
    assert_eq!(receipt(&receiver), Some(Row::S3));
    assert_eq!(receiver.send_status(&spend.op), Some(SendStatus::Confirmed));
    assert_eq!(receiver.unspent(), vec![(change, change_value)]);
    assert_eq!(receiver.balance().spendable, change_value);
    assert_eq!(receiver.balance().reserved, 0);
    Ok(())
}

/// Two cores pay each other; state is the same after replay from the journal
/// and after a checkpoint.
#[test]
fn core_to_core_and_replay_equivalence() -> TestResult {
    net();
    let (sa, sb) = (Sim::new(), Sim::new());
    let mut a = create(&sa, 1)?;
    let mut b = create(&sb, 2)?;
    let mut chain = Chain::new();
    chain.fund(&mut [&mut a], 1, &[6 * GRIN])?;
    chain.empty(&mut [&mut a, &mut b], 0)?;
    // b has not seen the funding block; bring it level
    let mut skip = Advance::default();
    skip.height = 1;
    skip.hash = [1; 32];
    b.chain_advance(&skip).checked()?;
    chain.empty(&mut [&mut a, &mut b], 1)?;

    let p = a.send_prepare(2 * GRIN, 0, None, false).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    chain.empty(&mut [&mut a, &mut b], 4)?;
    let slate_id = *from_json(&p.s1)?.id.as_bytes();
    assert_eq!(a.send_status(&p.op), Some(SendStatus::Confirmed));
    assert_eq!(
        b.incoming_row(&slate_id, ChainState::AtTip, 3),
        Some(Row::S8)
    );
    assert_eq!(b.balance().spendable, 2 * GRIN);

    let snapshot = |c: &C, op: Option<&OpId>| {
        (
            c.balance(),
            c.unspent(),
            c.tip_height(),
            op.and_then(|o| c.send_status(o)),
            c.incoming_row(&slate_id, ChainState::AtTip, 3),
        )
    };
    let before_a = snapshot(&a, Some(&p.op));
    let before_b = snapshot(&b, None);
    drop(a);
    drop(b);
    let (mut a, _) = open(&sa, 1)?;
    let (mut b, _) = open(&sb, 2)?;
    assert_eq!(snapshot(&a, Some(&p.op)), before_a);
    assert_eq!(snapshot(&b, None), before_b);
    a.checkpoint(None).checked()?;
    b.checkpoint(None).checked()?;
    drop(a);
    drop(b);
    let (a, _) = open(&sa, 1)?;
    let (b, _) = open(&sb, 2)?;
    assert_eq!(snapshot(&a, Some(&p.op)), before_a);
    assert_eq!(snapshot(&b, None), before_b);
    Ok(())
}

#[test]
fn blocks_must_extend_the_tip_and_ttl_is_enforced() -> TestResult {
    let Setup {
        sim: _s,
        mut chain,
        mut core,
    } = funded(1, &[5 * GRIN])?;
    let mut a = Advance::default();
    a.height = chain.height + 2;
    assert!(matches!(core.chain_advance(&a), Err(CoreError::Refused(_))));
    assert!(matches!(
        core.chain_rollback(chain.height),
        Err(CoreError::Refused(_))
    ));
    assert!(
        matches!(
            core.send_prepare(GRIN, chain.height, None, false),
            Err(CoreError::Refused(_))
        ),
        "ttl already reached"
    );
    assert!(matches!(
        core.send_prepare(0, 0, None, false),
        Err(CoreError::Refused(_))
    ));
    assert!(matches!(
        core.send_prepare(50 * GRIN, 0, None, false),
        Err(CoreError::InsufficientFunds)
    ));
    let p = core
        .send_prepare(GRIN, chain.height + 2, None, false)
        .checked()?;
    let mut other = lw(2, chain.height)?;
    let s2 = to_json(
        &foreign::receive_tx_stateless(&mut other.w, None, &from_json(&p.s1)?, None, None, false)
            .checked()?,
    )?;
    chain.empty(&mut [&mut core], 2)?;
    assert!(
        matches!(core.send_finalize(&p.op, &s2), Err(CoreError::Refused(_))),
        "ttl passed before signing"
    );
    assert_eq!(core.signatures_made(), 0);
    Ok(())
}

/// The opaque state V travels in the same frames as the wallet facts: its
/// per-block changes survive a restart, are dropped by a rollback together
/// with the blocks, and are replaced by a snapshot at a checkpoint.
#[test]
fn v_changes_share_the_frames_of_the_blocks() -> TestResult {
    net();
    let sim = Sim::new();
    let mut core = create(&sim, 1)?;
    for h in 1..=5u64 {
        let a = Advance {
            height: h,
            hash: [u8::try_from(h).checked()?; 32],
            v_delta: vec![u8::try_from(h).checked()?; 3],
            ..Advance::default()
        };
        core.chain_advance(&a).checked()?;
    }
    let deltas = |c: &C| {
        c.v_state()
            .1
            .iter()
            .map(|(h, d)| (*h, d.to_vec()))
            .collect::<Vec<_>>()
    };
    assert_eq!(deltas(&core).len(), 5);
    core.chain_rollback(3).checked()?;
    assert_eq!(
        deltas(&core),
        vec![(1, vec![1; 3]), (2, vec![2; 3]), (3, vec![3; 3])]
    );
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(deltas(&core).len(), 3);
    assert!(core.v_state().0.is_none());
    core.checkpoint(Some(b"V at 3".to_vec())).checked()?;
    let a = Advance {
        height: 4,
        hash: [44; 32],
        v_delta: vec![9],
        ..Advance::default()
    };
    core.chain_advance(&a).checked()?;
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.v_state().0, Some((3, &b"V at 3"[..])));
    assert_eq!(deltas(&core), vec![(4, vec![9])]);
    // a rollback below the snapshot of V needs the previous snapshot: refused here
    assert!(matches!(core.chain_rollback(2), Err(CoreError::Refused(_))));
    core.chain_rollback(3).checked()?;
    assert!(deltas(&core).is_empty());
    Ok(())
}

// ----- payment proof on send, broadcast bookkeeping, invoices -------------

fn lw_address(seed: u8) -> TestResult<[u8; 32]> {
    let parent = WalletBackend::<Node, ExtKeychain>::default_path();
    let sec = grin_wallet_libwallet::address::address_from_derivation_path(&kc(seed)?, &parent, 0)
        .checked()?;
    Ok(ed25519_dalek::SigningKey::from_bytes(&sec.0)
        .verifying_key()
        .to_bytes())
}

/// We ask grin-wallet for a payment proof; its signature is verified before
/// we sign, stored with the result, and a missing or forged proof is refused.
#[test]
fn send_with_payment_proof_from_grin_wallet() -> TestResult {
    let Setup {
        sim,
        mut chain,
        mut core,
    } = funded(1, &[5 * GRIN])?;
    let p = core
        .send_prepare_with_proof(GRIN, 0, lw_address(2)?)
        .checked()?;
    let s1 = from_json(&p.s1)?;
    assert!(s1.payment_proof.is_some());
    let mut other = lw(2, chain.height)?;
    let good = foreign::receive_tx(&mut other.w, None, &s1, None, false).checked()?;
    assert!(good
        .payment_proof
        .as_ref()
        .checked()?
        .receiver_signature
        .is_some());

    // proof stripped, proof signed by someone else
    let mut stripped = good.clone();
    stripped.payment_proof = None;
    assert!(matches!(
        core.send_finalize(&p.op, &to_json(&stripped)?),
        Err(CoreError::BadSlate(_))
    ));
    let mut forged = good.clone();
    let mut stranger = lw(9, chain.height)?;
    let theirs =
        foreign::receive_tx_stateless(&mut stranger.w, None, &s1, None, None, false).checked()?;
    forged.payment_proof.as_mut().checked()?.receiver_signature =
        theirs.payment_proof.checked()?.receiver_signature;
    assert!(matches!(
        core.send_finalize(&p.op, &to_json(&forged)?),
        Err(CoreError::BadSlate(_))
    ));
    // addresses rewritten in the reply, signature left as it was
    let mut readdressed = good.clone();
    let pp = readdressed.payment_proof.as_mut().checked()?;
    pp.receiver_address = pp.sender_address;
    assert!(matches!(
        core.send_finalize(&p.op, &to_json(&readdressed)?),
        Err(CoreError::BadSlate(_))
    ));
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Prepared));
    assert_eq!(core.signatures_made(), 0);

    let fin = core.send_finalize(&p.op, &to_json(&good)?).checked()?;
    let proof = fin.payment_proof.clone().checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "proof")))?;
    assert!(proof.verify());
    assert_eq!(proof.amount, GRIN);
    assert_eq!(proof.excess, fin.excess.to_vec());
    assert_eq!(proof.receiver_address, lw_address(2)?.to_vec());
    assert_eq!(
        proof.sender_address,
        core.receive_address().checked()?.to_vec()
    );
    let mut wrong = proof.clone();
    wrong.amount += 1;
    assert!(!wrong.verify());
    // the proof is kept with the result
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(
        core.send_finalize(&p.op, &to_json(&good)?)
            .checked()?
            .payment_proof,
        Some(proof)
    );
    chain.mine(&mut [&mut core], &fin.tx)?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Confirmed));
    Ok(())
}

#[test]
fn broadcast_outcomes_are_recorded_and_never_resign() -> TestResult {
    use fly_paycore_wallet::Broadcast;
    let Setup {
        sim,
        chain,
        mut core,
    } = funded(1, &[5 * GRIN])?;
    let p = core.send_prepare(GRIN, 0, None, false).checked()?;
    assert!(matches!(
        core.send_broadcast_result(&p.op, Broadcast::Unknown),
        Err(CoreError::Refused(_))
    ));
    let mut other = lw(2, chain.height)?;
    let s2 = to_json(
        &foreign::receive_tx_stateless(&mut other.w, None, &from_json(&p.s1)?, None, None, false)
            .checked()?,
    )?;
    let fin = core.send_finalize(&p.op, &s2).checked()?;
    for o in [
        Broadcast::Unknown,
        Broadcast::Unknown,
        Broadcast::Rejected,
        Broadcast::Accepted,
    ] {
        core.send_broadcast_result(&p.op, o).checked()?;
        // a lost answer never frees the inputs and the bytes to resend are the same
        assert!(core.balance().reserved > 0);
        assert_eq!(core.send_finalize(&p.op, &s2).checked()?, fin);
    }
    assert_eq!(core.broadcast_attempts(&p.op), Some((1, 1, 2)));
    assert_eq!(core.signatures_made(), 1);
    drop(core);
    let (core, _) = open(&sim, 1)?;
    assert_eq!(core.broadcast_attempts(&p.op), Some((1, 1, 2)));
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Finalized));
    Ok(())
}

/// We issue an invoice, grin-wallet pays it, we complete it.
#[test]
fn invoice_issued_by_us_paid_by_grin_wallet() -> TestResult {
    net();
    let sim = Sim::new();
    let mut core = create(&sim, 5)?;
    let mut chain = Chain::new();
    chain.empty(&mut [&mut core], 3)?;
    let (slate_id, i1) = core.invoice_issue(2 * GRIN, None).checked()?;
    let mut payer = lw(6, chain.height)?;
    lw_fund(&mut payer, 10 * GRIN, 0)?;
    let args = InitTxArgs {
        amount: 2 * GRIN,
        minimum_confirmations: 1,
        max_outputs: 500,
        num_change_outputs: 1,
        selection_strategy_is_use_all: false,
        refresh_outputs_from_node: false,
        ..Default::default()
    };
    let i2 = to_json(
        &owner::process_invoice_tx(&mut payer.w, None, &from_json(&i1)?, args.clone(), false)
            .checked()?,
    )?;
    assert!(
        matches!(
            core.invoice_finalize(&slate_id, &i1),
            Err(CoreError::BadSlate(_))
        ),
        "I1 is not an I2"
    );
    let fin = core.invoice_finalize(&slate_id, &i2).checked()?;
    assert_eq!(core.signatures_made(), 1);
    assert_eq!(core.invoice_finalize(&slate_id, &i2).checked()?, fin);
    assert_eq!(core.signatures_made(), 1);
    // a second, different payment of the same invoice is refused
    let mut payer2 = lw(7, chain.height)?;
    lw_fund(&mut payer2, 10 * GRIN, 0)?;
    let other = to_json(
        &owner::process_invoice_tx(&mut payer2.w, None, &from_json(&i1)?, args, false).checked()?,
    )?;
    assert_eq!(
        core.invoice_finalize(&slate_id, &other).checked_error()?,
        CoreError::Conflict
    );
    assert!(matches!(
        core.draft_abandon(&slate_id),
        Err(CoreError::Refused(_))
    ));

    chain.mine(&mut [&mut core], &fin.tx)?;
    chain.empty(&mut [&mut core], 3)?;
    assert_eq!(
        core.incoming_row(&slate_id, ChainState::AtTip, 3),
        Some(Row::S8)
    );
    assert_eq!(core.balance().spendable, 2 * GRIN);
    drop(core);
    let (mut core, _) = open(&sim, 5)?;
    assert_eq!(core.invoice_finalize(&slate_id, &i2).checked()?, fin);
    assert_eq!(core.signatures_made(), 0);
    Ok(())
}

#[test]
fn expiration_keeps_a_signed_invoice_and_closes_the_unanswered_one() -> TestResult {
    let mut payee = funded(1, &[3 * GRIN])?.core;
    let mut payer = funded(2, &[5 * GRIN])?.core;
    let created = Some(1000);
    let cutoff = Some(605800);
    let (signed_id, i1) = payee.invoice_issue(GRIN, created).map_err(|_| "issue")?;
    let (_, i2) = payer.invoice_pay(&i1, GRIN).map_err(|_| "pay")?;
    let signed = payee.invoice_finalize(&signed_id, &i2).map_err(|_| "finalize")?;
    let (unanswered_id, _) = payee.invoice_issue(GRIN, created).map_err(|_| "second invoice")?;
    assert_eq!(payee.drafts_expire(None), Ok(0));
    assert_eq!(payee.drafts_expire(cutoff), Ok(1));
    assert_eq!(payee.drafts_expire(cutoff), Ok(0));
    assert_eq!(payee.invoice_finalize(&signed_id, &i2), Ok(signed));
    assert_eq!(payee.signatures_made(), 1);
    assert!(payee.incomings().contains(&(signed_id, GRIN, false)));
    assert!(payee.incomings().contains(&(unanswered_id, GRIN, true)));
    Ok(())
}

/// grin-wallet issues an invoice, we pay it, grin-wallet completes it.
#[test]
fn invoice_from_grin_wallet_paid_by_us() -> TestResult {
    use grin_wallet_libwallet::IssueInvoiceTxArgs;
    let Setup {
        sim,
        mut chain,
        mut core,
    } = funded(1, &[5 * GRIN])?;
    let mut payee = lw(2, chain.height)?;
    let i1 = owner::issue_invoice_tx(
        &mut payee.w,
        None,
        IssueInvoiceTxArgs {
            amount: 2 * GRIN,
            ..Default::default()
        },
        false,
    )
    .checked()?;
    let i1_bytes = to_json(&i1)?;
    assert!(
        matches!(
            core.invoice_pay(&i1_bytes, 2 * GRIN - 1),
            Err(CoreError::Refused(_))
        ),
        "more than agreed"
    );
    assert_eq!(core.signatures_made(), 0);
    let tail = core.journal_tail();
    let (op, i2) = core.invoice_pay(&i1_bytes, 2 * GRIN).checked()?;
    assert_eq!(core.journal_tail().next_seq, tail.next_seq + 1);
    assert_eq!(core.send_status(&op), Some(SendStatus::Finalized));
    assert!(core.balance().reserved > 0);
    assert!(
        matches!(core.send_cancel(&op), Err(CoreError::Refused(_))),
        "a signed payment cannot be cancelled"
    );
    // the same invoice again: the same answer, no second payment
    assert_eq!(
        core.invoice_pay(&i1_bytes, 2 * GRIN).checked()?,
        (op, i2.clone())
    );
    assert_eq!(core.signatures_made(), 1);
    let mut changed = i1.clone();
    changed.amount -= 1;
    assert_eq!(
        core.invoice_pay(&to_json(&changed)?, 2 * GRIN).checked_error()?,
        CoreError::Conflict
    );

    let i3 = foreign::finalize_tx(&mut payee.w, None, &from_json(&i2)?, false).checked()?;
    chain.mine(&mut [&mut core], &tx_bytes(&i3)?)?;
    assert_eq!(core.send_status(&op), Some(SendStatus::Confirmed));
    let bal = core.balance();
    assert_eq!(bal.reserved, 0);
    assert!(bal.spendable < 3 * GRIN && bal.spendable > 3 * GRIN - GRIN / 10);
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.invoice_pay(&i1_bytes, 2 * GRIN).checked()?, (op, i2));
    assert_eq!(core.signatures_made(), 0);
    Ok(())
}

/// Paying an invoice signs before the record is durable; a crash must never
/// leave a signed I2 outside and no record inside, nor allow a second payment.
#[test]
fn crash_while_paying_or_completing_an_invoice() -> TestResult {
    use grin_wallet_libwallet::IssueInvoiceTxArgs;
    net();
    for probe in 0..4u64 {
        for after in [false, true] {
            for data in [DataLoss::LoseAll, DataLoss::KeepAll] {
                let Setup {
                    sim,
                    chain,
                    mut core,
                } = funded(1, &[5 * GRIN])?;
                let mut payee = lw(2, chain.height)?;
                let i1 = to_json(
                    &owner::issue_invoice_tx(
                        &mut payee.w,
                        None,
                        IssueInvoiceTxArgs {
                            amount: GRIN,
                            ..Default::default()
                        },
                        false,
                    )
                    .checked()?,
                )?;
                let n = sim.ops() + probe;
                sim.set_fault(Some(if after {
                    Fault::CrashAfter(n)
                } else {
                    Fault::CrashBefore(n)
                }));
                let first = core.invoice_pay(&i1, GRIN);
                let crashed = sim.crashed();
                drop(core);
                if !crashed {
                    assert!(first.is_ok());
                    continue;
                }
                assert!(
                    first.is_err(),
                    "I2 was handed out although the machine died"
                );
                sim.reboot(Reboot {
                    data,
                    keep_dir_changes: true,
                });
                let (mut core, report) = open(&sim, 1)?;
                assert!(!report.recovered);
                // whatever survived, paying "again" yields exactly one payment record
                let (op, i2) = core.invoice_pay(&i1, GRIN).checked()?;
                assert_eq!(core.invoice_pay(&i1, GRIN).checked()?, (op, i2));
                assert!(core.signatures_made() <= 1);
                assert_eq!(core.balance().spendable + core.balance().reserved, 5 * GRIN);
            }
        }
    }
    // an issued invoice cannot be completed after a detected rollback
    let sim = Sim::new();
    let mut core = create(&sim, 5)?;
    let mut chain = Chain::new();
    chain.empty(&mut [&mut core], 3)?;
    let backup = sim.disk_image();
    let (slate_id, i1) = core.invoice_issue(GRIN, None).checked()?;
    let after_issue = sim.disk_image();
    let mut payer = lw(6, chain.height)?;
    lw_fund(&mut payer, 10 * GRIN, 0)?;
    let args = InitTxArgs {
        amount: GRIN,
        minimum_confirmations: 1,
        max_outputs: 500,
        num_change_outputs: 1,
        selection_strategy_is_use_all: false,
        refresh_outputs_from_node: false,
        ..Default::default()
    };
    let i2 = to_json(
        &owner::process_invoice_tx(&mut payer.w, None, &from_json(&i1)?, args, false).checked()?,
    )?;
    core.invoice_finalize(&slate_id, &i2).checked()?;
    drop(core);
    let _ = backup;
    sim.restore_disk(&after_issue);
    let (mut core, report) = open(&sim, 5)?;
    assert!(report.recovered);
    assert!(matches!(
        core.invoice_finalize(&slate_id, &i2),
        Err(CoreError::Refused(_))
    ));
    assert_eq!(core.signatures_made(), 0);
    Ok(())
}

fn lw_s2(other: &mut Lw, s1: &[u8]) -> TestResult<Vec<u8>> {
    to_json(&foreign::receive_tx(&mut other.w, None, &from_json(s1)?, None, false).checked()?)
}

/// Late lock: S1 reserves nothing; inputs, change and the change path are
/// chosen at finalize and are durable before the signature.
#[test]
fn late_lock_reserves_only_when_arming() -> TestResult {
    let Setup {
        sim,
        mut chain,
        mut core,
    } = funded(1, &[5 * GRIN, 3 * GRIN])?;
    let late = core.send_prepare_late(2 * GRIN, 0, None).checked()?;
    let bal = core.balance();
    assert_eq!((bal.spendable, bal.reserved), (8 * GRIN, 0));
    assert_eq!(
        core.branches().peek().map(|p| p.1),
        Some(0),
        "no path issued yet"
    );
    let s1 = from_json(&late.s1)?;
    assert!(s1.tx.as_ref().map(|t| t.inputs().len()).unwrap_or(0) == 0);
    let mut other = lw(2, chain.height)?;
    let s2 = lw_s2(&mut other, &late.s1)?;

    // an ordinary send in between takes the larger output and path 0
    let p = core.send_prepare(GRIN, 0, None, false).checked()?;
    let mut third = lw(3, chain.height)?;
    let fin1 = core
        .send_finalize(&p.op, &lw_s2(&mut third, &p.s1)?)
        .checked()?;

    let fin2 = core.send_finalize(&late.op, &s2).checked()?;
    assert_eq!(core.signatures_made(), 2);
    assert_eq!(core.send_status(&late.op), Some(SendStatus::Finalized));
    // the same reply again: stored result, no new signature, also after reopening
    assert_eq!(core.send_finalize(&late.op, &s2).checked()?.tx, fin2.tx);
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.send_finalize(&late.op, &s2).checked()?.tx, fin2.tx);
    assert_eq!(core.signatures_made(), 0);

    chain.mine(&mut [&mut core], &fin1.tx)?;
    chain.mine(&mut [&mut core], &fin2.tx)?;
    assert_eq!(core.send_status(&late.op), Some(SendStatus::Confirmed));
    let bal = core.balance();
    assert_eq!(bal.reserved, 0);
    let fees = 8 * GRIN - 3 * GRIN - bal.spendable;
    assert!(fees > 0 && fees < GRIN / 5, "fees {fees}");
    // the late change sits on the path issued in the arming frame
    let branch = core.branches().current().checked()?;
    let id = KeyPath::Branch {
        account: 0,
        branch,
        index: 1,
    }
    .to_identifier();
    let unspent = core.unspent();
    let keychain = kc(1)?;
    let mut found_change = false;
    for (commit, value) in &unspent {
        if keychain.commit(*value, &id, SwitchCommitmentType::Regular).checked()?.0 == *commit {
            found_change = true;
            break;
        }
    }
    assert!(found_change);
    for (c, _) in &unspent {
        assert_eq!(core.unrecorded_output_row(c, ChainState::AtTip), None);
    }
    Ok(())
}

/// Late lock when the money is gone or the fee fixed in S1 no longer pays:
/// refused before anything is armed or signed, and the operation can be
/// cancelled.
#[test]
fn late_lock_refuses_without_signing() -> TestResult {
    // the funds were spent meanwhile
    let Setup {
        sim: _sim,
        chain,
        mut core,
    } = funded(1, &[5 * GRIN])?;
    let late = core.send_prepare_late(2 * GRIN, 0, None).checked()?;
    let mut other = lw(2, chain.height)?;
    let s2 = lw_s2(&mut other, &late.s1)?;
    let p = core.send_prepare(4 * GRIN, 0, None, false).checked()?;
    assert_eq!(
        core.send_finalize(&late.op, &s2).checked_error()?,
        CoreError::InsufficientFunds
    );
    assert_eq!(core.send_status(&late.op), Some(SendStatus::Prepared));
    assert_eq!(core.signatures_made(), 0);
    // a second, different reply is still acceptable later: nothing was chosen
    core.send_cancel(&p.op).checked()?;
    core.send_finalize(&late.op, &s2).checked()?;
    assert_eq!(core.signatures_made(), 1);

    // the fee was fixed for one input; later only many small outputs remain
    let Setup {
        sim: _sim2,
        mut chain,
        mut core,
    } = funded(4, &[5 * GRIN])?;
    let late = core.send_prepare_late(2 * GRIN, 0, None).checked()?;
    let mut other = lw(2, chain.height)?;
    let s2 = lw_s2(&mut other, &late.s1)?;
    chain.fund(&mut [&mut core], 4, &[GRIN, GRIN, GRIN, GRIN])?;
    let p = core.send_prepare(4 * GRIN, 0, None, false).checked()?;
    let mut third = lw(3, chain.height)?;
    core.send_finalize(&p.op, &lw_s2(&mut third, &p.s1)?)
        .checked()?;
    let signs = core.signatures_made();
    assert!(matches!(
        core.send_finalize(&late.op, &s2),
        Err(CoreError::Refused(_))
    ));
    assert_eq!(core.signatures_made(), signs);
    assert_eq!(core.send_status(&late.op), Some(SendStatus::Prepared));
    assert_eq!(core.balance().reserved, 5 * GRIN);
    core.send_cancel(&late.op).checked()?;
    assert!(matches!(
        core.send_finalize(&late.op, &s2),
        Err(CoreError::Refused(_))
    ));
    Ok(())
}

/// Late lock under power loss: either nothing was chosen (no reserve, the
/// reply can be finalized again) or the arming frame survived (reserve and
/// path are there, the outcome is unknown or stored). Never two signatures.
#[test]
fn crash_at_every_operation_of_late_finalize() -> TestResult {
    net();
    let mut outcomes = std::collections::BTreeMap::new();
    for probe in 0..12u64 {
        for after in [false, true] {
            for data in [DataLoss::LoseAll, DataLoss::KeepAll, DataLoss::Torn(40)] {
                let Setup {
                    sim,
                    chain,
                    mut core,
                } = funded(1, &[5 * GRIN])?;
                let p = core.send_prepare_late(GRIN, 0, None).checked()?;
                let mut other = lw(2, chain.height)?;
                let s2 = lw_s2(&mut other, &p.s1)?;
                let n = sim.ops() + probe;
                sim.set_fault(Some(if after {
                    Fault::CrashAfter(n)
                } else {
                    Fault::CrashBefore(n)
                }));
                let first = core.send_finalize(&p.op, &s2);
                let signs_before = core.signatures_made();
                let crashed = sim.crashed();
                drop(core);
                if !crashed {
                    assert!(first.is_ok());
                    continue;
                }
                assert!(first.is_err());
                sim.reboot(Reboot {
                    data,
                    keep_dir_changes: true,
                });
                let (mut core, report) = open(&sim, 1)?;
                assert!(!report.recovered, "probe {probe}: {:?}", report.guard);
                let status = core.send_status(&p.op).checked()?;
                let bal = core.balance();
                let second = core.send_finalize(&p.op, &s2);
                assert!(signs_before + core.signatures_made() <= 1);
                match status {
                    SendStatus::Prepared => {
                        assert_eq!(signs_before, 0);
                        assert_eq!(bal.reserved, 0, "no reserve without the arming frame");
                        assert!(core.send_session_expired(&p.op));
                        assert!(matches!(second, Err(CoreError::Refused(_))));
                        assert_eq!(core.signatures_made(), 0);
                    }
                    SendStatus::Unknown => {
                        assert_eq!(second.checked_error()?, CoreError::UnknownOutcome);
                        assert_eq!(core.signatures_made(), 0);
                        assert_eq!(bal.reserved, 5 * GRIN, "reserve must stay");
                        // the change path was issued with the arming frame
                        assert_eq!(core.branches().peek().map(|p| p.1), Some(1));
                    }
                    SendStatus::Finalized => {
                        second.checked()?;
                        assert_eq!(core.signatures_made(), 0);
                        assert_eq!(bal.reserved, 5 * GRIN);
                    }
                    other => return Err(TestFailure::new(format_args!("unexpected status {other:?}"))),
                }
                *outcomes.entry(format!("{status:?}")).or_insert(0u32) += 1;
            }
        }
    }
    println!("late finalize crash matrix: {outcomes:?}");
    assert_eq!(outcomes.len(), 3, "{outcomes:?}");
    Ok(())
}

fn save_trace(t: &fly_paycore_wallet::trace::Trace) -> TestResult<String> {
    let text = serde_json::to_string_pretty(&t.to_json()).checked()?;
    // nothing that looks like a key, commitment or slate may be in a trace
    let longest_hex = text
        .split(|c: char| !c.is_ascii_hexdigit())
        .map(|w| w.len())
        .max()
        .unwrap_or(0);
    assert!(longest_hex < 16, "a trace must not carry binary material");
    if let Ok(dir) = std::env::var("PAYCORE_TRACE_DIR") {
        let name = (*t.to_json().get("scenario").checked()?).as_str().checked()?.to_string();
        std::fs::write(format!("{dir}/{name}.json"), &text).checked()?;
    }
    Ok(text)
}

/// Э8: scenarios exported in the `grinsight.wallet.trace.v1` envelope with
/// the fields the payment core owns.
#[test]
fn traces_are_exported_for_the_wallet_model() -> TestResult {
    use fly_paycore_wallet::trace::{Trace, OWNED_FIELDS, SCHEMA};
    use serde_json::json;
    // outgoing: reorg, crash, restart (the model's scenario "a")
    let Setup {
        sim,
        mut chain,
        mut core,
    } = funded(1, &[2 * GRIN, 2 * GRIN, 5 * GRIN])?;
    let p = core.send_prepare(6 * GRIN, 0, None, false).checked()?;
    let mut t = Trace::new(
        "paycore_send_reorg_crash_restart",
        &core.observe_send(&p.op).checked()?,
    );
    let mut other = lw(2, chain.height)?;
    let fin = core
        .send_finalize(&p.op, &lw_s2(&mut other, &p.s1)?)
        .checked()?;
    t.step("finalize", json!({}), &core.observe_send(&p.op).checked()?);
    let tx: Transaction = ser::deserialize(
        &mut &fin.tx[..],
        ser::ProtocolVersion::local(),
        ser::DeserializationMode::default(),
    )
    .checked()?;
    let ins: Vec<grin_core::core::transaction::CommitWrapper> = tx.inputs().into();
    let mut a = Advance {
        inputs: vec![(*ins.get(0).checked()?).commitment()],
        ..Advance::default()
    };
    chain.block(&mut a)?;
    core.chain_advance(&a).checked()?;
    let contested = core.observe_send(&p.op).checked()?;
    assert!(contested.conflict && contested.reserve);
    t.step("block", json!({"foreign_spend_of_input": true}), &contested);
    core.chain_rollback(chain.height - 1).checked()?;
    chain.height -= 1;
    let restored = core.observe_send(&p.op).checked()?;
    assert!(!restored.conflict && restored.reserve);
    t.step("reorg", json!({"depth": 1}), &restored);
    drop(core);
    sim.reboot(Reboot {
        data: DataLoss::LoseAll,
        keep_dir_changes: true,
    });
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.observe_send(&p.op).checked()?, restored);
    t.step(
        "crash_restart",
        json!({}),
        &core.observe_send(&p.op).checked()?,
    );
    chain.mine(&mut [&mut core], &fin.tx)?;
    let done = core.observe_send(&p.op).checked()?;
    assert!(done.spent && !done.reserve && done.status == "confirmed");
    t.step("block", json!({"includes_kernel": true}), &done);
    let text = save_trace(&t)?;
    let doc: serde_json::Value = serde_json::from_str(&text).checked()?;
    assert_eq!((*doc.get("schema").checked()?), SCHEMA);
    assert_eq!((*doc.get("tick_seconds").checked()?), 15);
    assert_eq!((*doc.get("steps").checked()?).as_array().checked()?.len(), 5);
    assert_eq!((*doc.get("result").checked()?), (*(*(*doc.get("steps").checked()?).get(4).checked()?).get("expected").checked()?));

    // incoming with a draft: S4 -> S6 -> S8 -> reorg -> S4
    let sim = Sim::new();
    let mut core = create(&sim, 5)?;
    let mut chain = Chain::new();
    chain.empty(&mut [&mut core], 3)?;
    let mut sender = lw(6, chain.height)?;
    lw_fund(&mut sender, 10 * GRIN, 0)?;
    let s1 = s1_from_lw(&mut sender, 3 * GRIN)?;
    let id = *s1.id.as_bytes();
    let s2 = core.receive_draft(&to_json(&s1)?, Some(1_000)).checked()?;
    let obs = |c: &C| c.observe_incoming(&id, ChainState::AtTip, 3).checked();
    let mut t = Trace::new("paycore_incoming_confirm_reorg", &obs(&core)?);
    owner::tx_lock_outputs(&mut sender.w, None, &s1).checked()?;
    let s3 = owner::finalize_tx(&mut sender.w, None, &from_json(&s2)?).checked()?;
    chain.mine(&mut [&mut core], &tx_bytes(&s3)?)?;
    t.step("block", json!({"includes_kernel": true}), &obs(&core)?);
    chain.empty(&mut [&mut core], 2)?;
    t.step("block", json!({"count": 2}), &obs(&core)?);
    core.chain_rollback(chain.height - 3).checked()?;
    t.step("reorg", json!({"depth": 3}), &obs(&core)?);
    let text = save_trace(&t)?;
    let doc: serde_json::Value = serde_json::from_str(&text).checked()?;
    let steps = doc.get("steps").and_then(serde_json::Value::as_array).checked()?;
    let initial = doc.pointer("/initial/status_rule").and_then(serde_json::Value::as_str).checked()?;
    let mut rules = vec![initial];
    for step in steps {
        rules.push(step.pointer("/expected/status_rule").and_then(serde_json::Value::as_str).checked()?);
    }
    assert_eq!(rules, ["S4", "S6", "S8", "S4"]);

    // comparison with a model step looks only at the fields the core owns
    let ours = obs(&core)?;
    let model = json!({"status": "not_confirmed", "status_rule": "S4", "known": true,
        "spent": false, "reserve": false, "mode": "lite", "claim": "none", "snapshot": 7});
    assert!(ours.mismatches(&model).is_empty());
    let model = json!({"status": "confirmed", "status_rule": "S8", "known": true, "mode": "full"});
    assert_eq!(ours.mismatches(&model), ["status", "status_rule"]);
    assert_eq!(OWNED_FIELDS.len(), 6);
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
    fn below(&mut self, bound: usize) -> TestResult<usize> {
        let bound = u64::try_from(bound).checked()?;
        let reduced = self.next().checked_rem(bound).checked()?;
        usize::try_from(reduced).checked()
    }
    /// One random edit: flip, overwrite, delete, duplicate, truncate, or
    /// splice in JSON punctuation and digits.
    fn mutate(&mut self, src: &[u8]) -> TestResult<Vec<u8>> {
        let mut v = src.to_vec();
        for _ in 0..self.below(3)?.checked_add(1).checked()? {
            if v.is_empty() {
                break;
            }
            let i = self.below(v.len())?;
            match self.below(7)? {
            0 => *v.get_mut(i).checked()? ^= 1 << self.below(8)?,
                1 => (*v.get_mut(i).checked()?) = *b"{}[]\":,0123456789abcdef-e.\\ntu".get(self.below(30)?).checked()?,
                2 => {
                    v.remove(i);
                }
                3 => {
                    let j = i.saturating_add(1).saturating_add(self.below(40)?).min(v.len());
                    let piece = (*v.get(i..j).checked()?).to_vec();
                    v.splice(i..i, piece);
                }
                4 => v.truncate(i),
                5 => {
                    let j = i.saturating_add(1).saturating_add(self.below(40)?).min(v.len());
                    v.drain(i..j);
                }
                _ => (*v.get_mut(i).checked()?) = { let [byte, ..] = self.next().to_le_bytes(); byte },
            }
        }
        Ok(v)
    }
}

/// Section 15: hostile input. Thousands of damaged slates go through every
/// entry point that parses one. Nothing panics; whatever is refused leaves
/// no frame, no reserve and no signature behind; whatever is finalized is a
/// transaction Grin's own validation accepts (what receiving and paying
/// accept is only counted, its reply is not examined).
#[test]
fn damaged_slates_never_panic_or_leave_traces() -> TestResult {
    use grin_wallet_libwallet::IssueInvoiceTxArgs;
    let Setup {
        sim: _sim,
        chain,
        mut core,
    } = funded(1, &[5 * GRIN, 3 * GRIN])?;
    let mut rng = Xs(0x9E37_79B9_7F4A_7C15);
    let mut sender = lw(6, chain.height)?;
    lw_fund(&mut sender, 10 * GRIN, 0)?;
    let s1_in = to_json(&s1_from_lw(&mut sender, GRIN)?)?;
    let mut payee = lw(7, chain.height)?;
    let i1_in = to_json(
        &owner::issue_invoice_tx(
            &mut payee.w,
            None,
            IssueInvoiceTxArgs {
                amount: GRIN,
                ..Default::default()
            },
            false,
        )
        .checked()?,
    )?;
    core.set_auto_receive(true, true).checked()?;
    let mut refused = 0u32;
    let mut accepted = 0u32;

    // receiving and paying: every refusal must leave the journal untouched
    for round in 0..1500 {
        for (kind, src) in [(0, &s1_in), (1, &s1_in), (2, &i1_in)] {
            let bad = rng.mutate(src)?;
            let tail = core.journal_tail();
            let bal = core.balance();
            let signs = core.signatures_made();
            let r = match kind {
                0 => core.receive_stateless(&bad, 0).map(|_| ()),
                1 => core.receive_draft(&bad, Some(1_000)).map(|_| ()),
                _ => core.invoice_pay(&bad, GRIN).map(|_| ()),
            };
            match r {
                Err(_) => {
                    refused += 1;
                    assert!(
                        core.journal_tail() == tail
                            && core.balance() == bal
                            && core.signatures_made() == signs,
                        "round {round} kind {kind}: a refused slate left a trace"
                    );
                }
                Ok(()) => accepted += 1,
            }
        }
    }

    // finalizing: a damaged S2 either is refused before arming or yields a
    // valid transaction; the operation is never left half-way
    // (accepted invoices with an edited id are distinct invoices and hold a
    // reserve each, so this part runs on a wallet of its own)
    let Setup {
        sim: _sim2,
        chain,
        mut core,
    } = funded(3, &[GRIN; 90])?;
    let mut other = lw(2, chain.height)?;
    let mut stuck = 0u32;
    for round in 0..200 {
        let p = match core.send_prepare(GRIN / 100, 0, None, false) {
            Ok(p) => p,
            Err(CoreError::InsufficientFunds) if round > 50 => break,
            Err(e) => return Err(TestFailure::new(format_args!("round {round}: {e:?} {:?}", core.balance()))),
        };
        let good = lw_s2(&mut other, &p.s1)?;
        for _ in 0..6 {
            let bad = rng.mutate(&good)?;
            if bad == good {
                continue;
            }
            let signs = core.signatures_made();
            match core.send_finalize(&p.op, &bad) {
                Err(e) => {
                    refused += 1;
                    if core.signatures_made() != signs {
                        let g: serde_json::Value = serde_json::from_slice(&good).checked()?;
                        let b: serde_json::Value = serde_json::from_slice(&bad).checked()?;
                        return Err(TestFailure::new(format_args!("round {round}: {e:?}\nGOOD {g}\nBAD  {b}")));
                    }
                    assert_eq!(core.signatures_made(), signs, "round {round}");
                    assert_eq!(core.send_status(&p.op), Some(SendStatus::Prepared));
                }
                Ok(fin) => {
                    accepted += 1;
                    let tx: Transaction = ser::deserialize(
                        &mut &fin.tx[..],
                        ser::ProtocolVersion::local(),
                        ser::DeserializationMode::default(),
                    )
                    .checked()?;
                    tx.validate(Weighting::AsTransaction).checked()?;
                    break;
                }
            }
        }
        match core.send_status(&p.op) {
            Some(SendStatus::Prepared) => core.send_cancel(&p.op).checked()?,
            Some(SendStatus::Finalized) => {}
            _ => stuck += 1,
        }
    }
    assert_eq!(stuck, 0, "an operation was armed and left without a result");

    // completing an invoice: one invoice, hundreds of damaged I2; each one is
    // refused before the payee's nonce is touched or yields a valid transaction
    let sim = Sim::new();
    let mut core = create(&sim, 5)?;
    let mut chain = Chain::new();
    chain.empty(&mut [&mut core], 3)?;
    let mut payer = lw(8, chain.height)?;
    lw_fund(&mut payer, 10 * GRIN, 0)?;
    let mut done = false;
    'invoices: for _ in 0..12 {
        let (slate_id, i1) = core.invoice_issue(GRIN, None).checked()?;
        let args = InitTxArgs {
            amount: GRIN,
            minimum_confirmations: 1,
            max_outputs: 500,
            num_change_outputs: 1,
            selection_strategy_is_use_all: false,
            refresh_outputs_from_node: false,
            ..Default::default()
        };
        let good = to_json(
            &owner::process_invoice_tx(&mut payer.w, None, &from_json(&i1)?, args, false).checked()?,
        )?;
        for _ in 0..60 {
            let bad = rng.mutate(&good)?;
            if bad == good {
                continue;
            }
            let signs = core.signatures_made();
            match core.invoice_finalize(&slate_id, &bad) {
                Err(e) => {
                    refused += 1;
                    assert_ne!(e, CoreError::UnknownOutcome);
                    assert_eq!(
                        core.signatures_made(),
                        signs,
                        "payee signed for a refused I2"
                    );
                }
                Ok(fin) => {
                    accepted += 1;
                    let tx: Transaction = ser::deserialize(
                        &mut &fin.tx[..],
                        ser::ProtocolVersion::local(),
                        ser::DeserializationMode::default(),
                    )
                    .checked()?;
                    tx.validate(Weighting::AsTransaction).checked()?;
                    core.draft_abandon(&slate_id).ok();
                    continue 'invoices;
                }
            }
        }
        // after all the refusals the genuine I2 still completes the invoice
        core.invoice_finalize(&slate_id, &good).checked()?;
        done = true;
        break;
    }
    assert!(
        done,
        "no invoice survived to be completed with the genuine I2"
    );
    println!("damaged slates: {refused} refused, {accepted} accepted");
    assert!(refused > 5000, "{refused}");
    Ok(())
}

/// The same slate with a second `off` key holding text that is not hex.
fn repeat_key(good: &[u8], bad_first: bool) -> TestResult<Vec<u8>> {
    let text = std::str::from_utf8(good).checked()?;
    let out = if bad_first {
        format!("{{\"off\":\"e70-a822cc93364c\",{}", &text[1..])
    } else {
        format!("{},\"off\":\"e70-a822cc93364c\"}}", text.strip_suffix('}').checked()?)
    };
    assert!(serde_json::from_str::<serde_json::Value>(&out).is_ok());
    Ok(out.into_bytes())
}

/// Found by the damaged-slate test: a reply whose signature verifies but
/// whose output proof or offset is wrong used to be armed and then failed to
/// build, leaving the operation "unknown" with its inputs held for good. Now
/// the counterparty's half is checked before arming. A kernel offset that is
/// not hex made Grin's own parser panic.
#[test]
fn counterparty_half_is_checked_before_arming() -> TestResult {
    let Setup {
        sim: _sim,
        chain,
        mut core,
    } = funded(1, &[5 * GRIN])?;
    let p = core.send_prepare(GRIN, 0, None, false).checked()?;
    let mut other = lw(2, chain.height)?;
    let good = lw_s2(&mut other, &p.s1)?;
    let edit = |f: &dyn Fn(&mut serde_json::Value) -> TestResult| -> TestResult<Vec<u8>> {
        let mut value = serde_json::from_slice(&good).checked()?;
        f(&mut value)?;
        serde_json::to_vec(&value).checked()
    };
    let flip = |field: &mut serde_json::Value, at: usize| -> TestResult {
        let mut bytes = field.as_str().checked()?.as_bytes().to_vec();
        let byte = bytes.get_mut(at).checked()?;
        *byte = if *byte == b'0' { b'1' } else { b'0' };
        *field = String::from_utf8(bytes).checked()?.into();
        Ok(())
    };
    let set_offset = |value: &mut serde_json::Value, offset: serde_json::Value| -> TestResult {
        *value.get_mut("off").checked()? = offset;
        Ok(())
    };
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("damaged range proof", edit(&|v| flip(v.pointer_mut("/coms/0/p").checked()?, 200))?),
        ("another offset", edit(&|v| flip(v.get_mut("off").checked()?, 10))?),
        ("offset is not hex", edit(&|v| set_offset(v, "zz".into()))?),
        ("offset too short", edit(&|v| set_offset(v, "00ff".into()))?),
        ("offset is a number", edit(&|v| set_offset(v, 7.into()))?),
        // found on Windows: with a repeated key Grin's parser reads the first
        // occurrence, an ordinary JSON reader the last
        ("repeated offset, bad first", repeat_key(&good, true)?),
        ("repeated offset, bad last", repeat_key(&good, false)?),
    ];
    for (what, bad) in &cases {
        assert!(
            matches!(core.send_finalize(&p.op, bad), Err(CoreError::BadSlate(_))),
            "{what}"
        );
        assert_eq!(
            core.send_status(&p.op),
            Some(SendStatus::Prepared),
            "{what}"
        );
        assert_eq!(core.signatures_made(), 0, "{what}");
        // the same damage in an incoming S1 is refused without a trace
        let tail = core.journal_tail();
        assert!(core.receive_draft(bad, None).is_err(), "{what}");
        assert!(core.journal_tail() == tail);
    }
    core.send_finalize(&p.op, &good).checked()?;
    Ok(())
}

// ----- automatic delivery -------------------------------------------------

/// A real transport key: the x coordinate of the curve's generator.
const CONTACT: [u8; 32] = [
    0x79, 0xBE, 0x66, 0x7E, 0xF9, 0xDC, 0xBB, 0xAC, 0x55, 0xA0, 0x62, 0x95, 0xCE, 0x87, 0x0B, 0x07,
    0x02, 0x9B, 0xFC, 0xDB, 0x2D, 0xCE, 0x28, 0xD9, 0x59, 0xF2, 0x81, 0x5B, 0x16, 0xF8, 0x17, 0x98,
];
/// Give the wallet a transport identity and the contact, once.
fn ready(core: &mut C) -> TestResult {
    if core.identity().is_none() {
        core.identity_create(false).checked()?;
    }
    if core.contacts().is_empty() {
        core.contact_set(CONTACT, "Bob", None).checked()?;
    }
    Ok(())
}
/// The transport key that belongs to a small secret number.
fn xonly(n: u32) -> TestResult<[u8; 32]> {
    use grin_util::secp::key::{PublicKey, SecretKey};
    let secp = grin_util::static_secp_instance();
    let secp = secp.lock();
    let mut sk = [0u8; 32];
    sk[28..].copy_from_slice(&n.to_be_bytes());
    let pk = PublicKey::from_secret_key(&secp, &SecretKey::from_slice(&secp, &sk).checked()?).checked()?;
    Ok((*pk.serialize_vec(&secp, true).get(1..33).checked()?).try_into().checked()?)
}

/// A stand-in for the transport: "seals" S1 and counts how often it was asked.
struct Sealing {
    calls: u32,
    id: u8,
}
impl Sealing {
    fn new(id: u8) -> Sealing {
        Sealing { calls: 0, id }
    }
    fn seal(&mut self, s1: &[u8]) -> Result<Envelope, String> {
        self.calls = self.calls.checked_add(1).checked()?;
        let mut bytes = b"sealed:".to_vec();
        bytes.extend_from_slice(s1);
        Ok(Envelope {
            event_id: [self.id; 32],
            bytes,
            expires_at: 1_800_000_000,
        })
    }
}
fn prepare_delivery(
    core: &mut C,
    seal: &mut Sealing,
    amount: u64,
    late: bool,
) -> TestResult<Result<fly_paycore_wallet::Prepared, CoreError>> {
    ready(core)?;
    Ok(core.send_prepare_delivery(amount, 0, None, late, CONTACT, &mut |s1| seal.seal(s1)))
}

/// The envelope becomes durable in the same frame as the operation and its
/// reserve: after a crash at any point there is either all of it or none, and
/// an envelope the transport could have read survives losing unsynced data.
#[test]
fn envelope_operation_and_reserve_share_one_frame() -> TestResult {
    net();
    let mut seen = std::collections::BTreeMap::new();
    for probe in 0..10u64 {
        for after in [false, true] {
            for data in [
                DataLoss::LoseAll,
                DataLoss::KeepAll,
                DataLoss::Torn(40),
                DataLoss::Garbage,
            ] {
                let Setup {
                    sim,
                    chain: _chain,
                    mut core,
                } = funded(1, &[5 * GRIN])?;
                ready(&mut core)?;
                let mut seal = Sealing::new(1);
                let n = sim.ops() + probe;
                sim.set_fault(Some(if after {
                    Fault::CrashAfter(n)
                } else {
                    Fault::CrashBefore(n)
                }));
                let first = prepare_delivery(&mut core, &mut seal, GRIN, false)?;
                // what the transport could have read before the machine died
                let published = first
                    .as_ref()
                    .ok()
                    .and_then(|p| core.delivery_envelope(&p.op).map(|e| (p.op, e)));
                let crashed = sim.crashed();
                drop(core);
                if crashed {
                    assert!(first.is_err(), "a result was returned by a dead machine");
                    assert!(published.is_none());
                }
                sim.reboot(Reboot {
                    data,
                    keep_dir_changes: true,
                });
                let prepared = journal_event(&sim, "Prepared")?;
                let (core, report) = open(&sim, 1)?;
                assert!(!report.recovered, "probe {probe}: {:?}", report.guard);
                let sends = core.sends();
                let reserved = core.balance().reserved;
                match sends.as_slice() {
                    [] => {
                        assert_eq!(reserved, 0, "a reserve without an operation");
                        assert!(prepared.is_none());
                        assert!(published.is_none(), "a published envelope was lost");
                        assert!(core.delivery_pending().is_empty());
                        *seen.entry("nothing").or_insert(0u32) += 1;
                    }
                    [(op, status, _, _)] => {
                        assert_eq!(*status, SendStatus::Prepared);
                        assert!(reserved > 0, "an operation without its reserve");
                        let rec = prepared.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "missing prepared frame")))?;
                        let env = rec.get("delivery").checked()?;
                        let event_id: [u8; 32] = serde_json::from_value(env["event_id"].clone()).checked()?;
                        let bytes: Vec<u8> = serde_json::from_value(env["envelope"].clone()).checked()?;
                        assert_eq!(event_id, [1; 32]);
                        assert!(bytes.starts_with(b"sealed:"));
                        if let Some((pop, penv)) = &published {
                            assert_eq!(pop, op);
                            assert_eq!((penv.event_id, &penv.bytes), (event_id, &bytes));
                        }
                        assert!(core.send_session_expired(op));
                        assert!(core.delivery_envelope(op).is_none());
                        assert!(core.delivery_pending().is_empty());
                        *seen.entry("all").or_insert(0u32) += 1;
                    }
                    more => return Err(TestFailure::new(format_args!("unexpected operations {more:?}"))),
                }
                assert!(seal.calls <= 1);
            }
        }
    }
    println!("delivery prepare crash matrix: {seen:?}");
    assert_eq!(seen.len(), 2, "both outcomes must occur: {seen:?}");
    Ok(())
}

/// A sealer that fails, or returns an unusable envelope, leaves no trace; two
/// operations may not share an envelope identifier.
#[test]
fn unusable_envelopes_leave_no_trace() -> TestResult {
    let Setup {
        sim,
        chain: _chain,
        mut core,
    } = funded(1, &[5 * GRIN, 3 * GRIN])?;
    ready(&mut core)?;
    let ops = sim.ops();
    let bad: Vec<Box<dyn FnMut(&[u8]) -> Result<Envelope, String>>> = vec![
        Box::new(|_| Err("no key for the contact".into())),
        Box::new(|_| {
            Ok(Envelope {
                event_id: [1; 32],
                bytes: vec![],
                expires_at: 0,
            })
        }),
        Box::new(|_| {
            Ok(Envelope {
                event_id: [1; 32],
                bytes: vec![0; MAX_ENVELOPE_LEN + 1],
                expires_at: 0,
            })
        }),
    ];
    for mut f in bad {
        let r = core.send_prepare_delivery(GRIN, 0, None, false, CONTACT, &mut *f);
        assert!(matches!(r, Err(CoreError::Refused(_))), "{r:?}");
        assert_eq!(sim.ops(), ops, "a refused prepare wrote something");
        assert_eq!(core.balance().reserved, 0);
        assert!(core.sends().is_empty());
    }
    let mut seal = Sealing::new(1);
    let first = prepare_delivery(&mut core, &mut seal, GRIN, false)?.checked()?;
    let reserved = core.balance().reserved;
    let ops = sim.ops();
    let again = prepare_delivery(&mut core, &mut seal, GRIN, false)?;
    assert_eq!(again.checked_error()?, CoreError::Conflict);
    assert_eq!(sim.ops(), ops);
    assert_eq!(core.balance().reserved, reserved);
    assert_eq!(core.sends().len(), 1);
    assert!(core.delivery_envelope(&first.op).is_some());
    Ok(())
}

/// What a relay says changes neither money nor the right to sign; an envelope
/// is handed out only while its operation can still be answered.
#[test]
fn delivery_notes_touch_neither_money_nor_signing() -> TestResult {
    let Setup {
        sim,
        mut chain,
        mut core,
    } = funded(1, &[5 * GRIN, 3 * GRIN, 2 * GRIN])?;
    let mut seal = Sealing::new(1);
    let p = prepare_delivery(&mut core, &mut seal, GRIN, false)?.checked()?;
    let before = core.balance();
    let env = core.delivery_envelope(&p.op).checked()?;

    core.delivery_note(&p.op, DeliveryNote::QueueBusy).checked()?;
    assert_eq!(core.delivery_status(&p.op), Some(DeliveryStatus::QueueBusy));
    let ops = sim.ops();
    core.delivery_note(&p.op, DeliveryNote::QueueBusy).checked()?;
    assert_eq!(sim.ops(), ops, "a note that changes nothing was written");
    core.delivery_note(&p.op, DeliveryNote::QueueFull).checked()?;
    assert_eq!(core.delivery_status(&p.op), Some(DeliveryStatus::QueueFull));
    core.delivery_note(&p.op, DeliveryNote::RelayUnknown).checked()?;
    let ops = sim.ops();
    core.delivery_note(&p.op, DeliveryNote::RelayUnknown).checked()?;
    assert_eq!(sim.ops(), ops, "a silent relay must not grow the journal");
    assert_eq!(
        core.delivery_status(&p.op),
        Some(DeliveryStatus::WaitingRelay)
    );
    // every retry is the same message
    assert_eq!(core.delivery_envelope(&p.op).checked()?, env);
    assert_eq!(core.delivery_pending(), vec![p.op]);
    core.delivery_note(&p.op, DeliveryNote::RelayAccepted).checked()?;
    assert_eq!(
        core.delivery_status(&p.op),
        Some(DeliveryStatus::RelayAccepted)
    );
    assert!(core.delivery_pending().is_empty(), "accepted: nothing to retry");
    // an acknowledgement is not a payment
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Prepared));
    assert_eq!(core.balance(), before);
    assert_eq!(core.signatures_made(), 0);

    // A live signing session can still finish after the delivery window closes.
    assert_eq!(core.delivery_envelope(&p.op).checked()?, env);

    // a closed delivery window stops publishing, not the operation
    core.delivery_note(&p.op, DeliveryNote::Expired).checked()?;
    assert_eq!(core.delivery_status(&p.op), Some(DeliveryStatus::Expired));
    assert!(core.delivery_envelope(&p.op).is_none());
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Prepared));
    assert_eq!(core.balance(), before);
    let mut other = lw(2, chain.height)?;
    let fin = core.send_finalize(&p.op, &lw_s2(&mut other, &p.s1)?).checked()?;
    chain.mine(&mut [&mut core], &fin.tx)?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Confirmed));

    // cancelled: nothing more is published
    let mut seal2 = Sealing::new(2);
    let c = prepare_delivery(&mut core, &mut seal2, GRIN, false)?.checked()?;
    assert!(core.delivery_envelope(&c.op).is_some());
    core.send_cancel(&c.op).checked()?;
    assert!(core.delivery_envelope(&c.op).is_none());
    assert!(core.delivery_pending().is_empty());

    // answered: nothing more is published
    let mut seal3 = Sealing::new(3);
    let a = prepare_delivery(&mut core, &mut seal3, GRIN, false)?.checked()?;
    let mut other = lw(3, chain.height)?;
    core.send_finalize(&a.op, &lw_s2(&mut other, &a.s1)?).checked()?;
    assert!(core.delivery_envelope(&a.op).is_none());
    assert!(core.delivery_pending().is_empty());

    // from the cut-off height on, nothing more is published
    let mut seal4 = Sealing::new(4);
    let ttl = chain.height + 2;
    let t = core
        .send_prepare_delivery(GRIN / 2, ttl, None, false, CONTACT, &mut |s| seal4.seal(s))
        .checked()?;
    chain.empty(&mut [&mut core], 1)?;
    assert!(core.delivery_envelope(&t.op).is_some());
    chain.empty(&mut [&mut core], 1)?;
    assert!(core.delivery_envelope(&t.op).is_none());

    // an operation prepared by hand has no delivery to note
    core.send_cancel(&t.op).checked()?;
    let m = core.send_prepare(GRIN / 2, 0, None, false).checked()?;
    assert_eq!(core.delivery_status(&m.op), None);
    assert!(matches!(
        core.delivery_note(&m.op, DeliveryNote::RelayAccepted),
        Err(CoreError::Refused(_))
    ));
    assert_eq!(
        core.delivery_note(&[0xEE; 16], DeliveryNote::RelayAccepted),
        Err(CoreError::NotFound)
    );
    Ok(())
}

/// An incoming S2 is matched to its operation by slate id and by the contact
/// the S1 was sent to, without writing anything.
#[test]
fn reply_is_matched_by_slate_and_contact() -> TestResult {
    let Setup {
        sim,
        chain,
        mut core,
    } = funded(1, &[5 * GRIN, 3 * GRIN, 2 * GRIN])?;
    let mut seal = Sealing::new(1);
    let p = prepare_delivery(&mut core, &mut seal, GRIN, false)?.checked()?;
    let mut other = lw(2, chain.height)?;
    let s2 = lw_s2(&mut other, &p.s1)?;
    let ops = sim.ops();

    assert_eq!(core.send_find_for_reply(&s2, &CONTACT), Ok(p.op));
    // someone else answers with a valid reply to a slate they got hold of
    assert!(matches!(
        core.send_find_for_reply(&s2, &[0x11; 32]),
        Err(CoreError::Refused(_))
    ));
    // a reply to something we never sent
    let mut stranger = lw(4, chain.height)?;
    let mut other_sender = lw(5, chain.height)?;
    lw_fund(&mut other_sender, 4 * GRIN, 0)?;
    let foreign_s1 = to_json(&s1_from_lw(&mut other_sender, GRIN)?)?;
    let foreign_s2 = lw_s2(&mut stranger, &foreign_s1)?;
    assert_eq!(
        core.send_find_for_reply(&foreign_s2, &CONTACT),
        Err(CoreError::NotFound)
    );
    assert!(matches!(
        core.send_find_for_reply(b"{\"not\":\"a slate\"}", &CONTACT),
        Err(CoreError::BadSlate(_))
    ));
    assert_eq!(sim.ops(), ops, "looking up a reply wrote something");
    assert_eq!(core.signatures_made(), 0);

    // after signing: the same reply finds the operation, another one conflicts
    let mut second = lw(3, chain.height)?;
    let s2b = lw_s2(&mut second, &p.s1)?;
    core.send_finalize(&p.op, &s2).checked()?;
    assert_eq!(core.send_find_for_reply(&s2, &CONTACT), Ok(p.op));
    assert_eq!(
        core.send_find_for_reply(&s2b, &CONTACT),
        Err(CoreError::Conflict)
    );

    // a cancelled operation accepts no reply
    let mut seal2 = Sealing::new(2);
    let c = prepare_delivery(&mut core, &mut seal2, GRIN, false)?.checked()?;
    let mut third = lw(6, chain.height)?;
    let s2c = lw_s2(&mut third, &c.s1)?;
    core.send_cancel(&c.op).checked()?;
    assert!(matches!(
        core.send_find_for_reply(&s2c, &CONTACT),
        Err(CoreError::Refused(_))
    ));

    // A mailbox cannot claim a manual S1. Explicit review/import still works.
    let m = core.send_prepare(GRIN / 2, 0, None, false).checked()?;
    let mut fourth = lw(7, chain.height)?;
    let s2m = lw_s2(&mut fourth, &m.s1)?;
    assert!(matches!(core.send_find_for_reply(&s2m, &[0x55; 32]), Err(CoreError::Refused(_))));
    assert!(core.send_held(&m.op).is_none());
    core.send_hold_reply(&m.op, &s2m).checked()?;
    assert_eq!(core.send_held(&m.op), Some(s2m));
    Ok(())
}

/// Unattended signing is bound to the selected chain: the reply is chosen
/// only while the wallet stands on exactly the tip the chain layer verified,
/// and that tip is written into the arming frame.
#[test]
fn signing_is_bound_to_the_selected_tip() -> TestResult {
    for late in [false, true] {
        let Setup {
            sim,
            mut chain,
            mut core,
        } = funded(1, &[5 * GRIN, 3 * GRIN])?;
        let mut seal = Sealing::new(1);
        let p = prepare_delivery(&mut core, &mut seal, GRIN, late)?.checked()?;
        let mut other = lw(2, chain.height)?;
        let s2 = lw_s2(&mut other, &p.s1)?;
        let tip = |c: &Chain| {
            let h = fixture_hash(c.height);
            (c.height, h)
        };
        let good = tip(&chain);
        let ops = sim.ops();
        let reserved = core.balance().reserved;
        // a tip the wallet has not reached, one it has left, and a fork at its height
        let mut fork = good;
        fork.1[7] ^= 1;
        for sel in [(good.0 + 1, good.1), (good.0 - 1, good.1), fork] {
            assert!(matches!(
                core.send_finalize_if_current(&p.op, &s2, Some(sel), || true),
                Err(CoreError::Refused(_))
            ));
        }
        assert_eq!(sim.ops(), ops, "a refused signing wrote something");
        assert_eq!(core.signatures_made(), 0);
        assert_eq!(core.send_status(&p.op), Some(SendStatus::Prepared));
        assert_eq!(core.balance().reserved, reserved);
        assert_eq!(core.armed_at(&p.op), None);

        let fin = core.send_finalize_if_current(&p.op, &s2, Some(good), || true).checked()?;
        assert_eq!(core.signatures_made(), 1);
        assert_eq!(core.armed_at(&p.op), Some((good.0, good.1.to_vec())));

        // the record survives a restart; a repeat returns the stored result
        // without signing even though the chain has moved on
        chain.empty(&mut [&mut core], 2)?;
        drop(core);
        let (mut core, _) = open(&sim, 1)?;
        assert_eq!(core.armed_at(&p.op), Some((good.0, good.1.to_vec())));
        let again = core.send_finalize_if_current(&p.op, &s2, Some(good), || true).checked()?;
        assert_eq!(again.tx, fin.tx);
        assert_eq!(core.signatures_made(), 0);
        chain.mine(&mut [&mut core], &fin.tx)?;
        assert_eq!(core.send_status(&p.op), Some(SendStatus::Confirmed));
    }
    Ok(())
}

/// A reply is not chosen for signing once one of the inputs has been spent
/// by another transaction.
#[test]
fn spent_input_blocks_arming() -> TestResult {
    let Setup {
        sim,
        mut chain,
        mut core,
    } = funded(1, &[5 * GRIN])?;
    let funds = core.unspent();
    let mut seal = Sealing::new(1);
    let p = prepare_delivery(&mut core, &mut seal, GRIN, false)?.checked()?;
    let mut other = lw(2, chain.height)?;
    let s2 = lw_s2(&mut other, &p.s1)?;
    let mut a = Advance {
        inputs: vec![Commitment((*funds.get(0).checked()?).0)],
        ..Advance::default()
    };
    chain.block(&mut a)?;
    core.chain_advance(&a).checked()?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Contested));
    assert!(core.delivery_envelope(&p.op).is_none());
    let ops = sim.ops();
    let h = fixture_hash(chain.height);
    for r in [
        core.send_finalize(&p.op, &s2),
        core.send_finalize_if_current(&p.op, &s2, Some((chain.height, h)), || true),
    ] {
        assert!(matches!(r, Err(CoreError::Refused(_))), "{r:?}");
    }
    assert_eq!(sim.ops(), ops);
    assert_eq!(core.signatures_made(), 0);
    assert_eq!(core.armed_at(&p.op), None);
    Ok(())
}

/// A reply that arrived by itself is verified and kept; keeping it signs
/// nothing, reserves nothing and can still be cancelled while the session is open.
#[test]
fn held_reply_waits_for_the_decision() -> TestResult {
    let Setup {
        sim,
        mut chain,
        mut core,
    } = funded(1, &[5 * GRIN, 3 * GRIN, 2 * GRIN, 2 * GRIN])?;
    let tip = |c: &Chain| {
        let h = fixture_hash(c.height);
        (c.height, h)
    };
    let mut seal = Sealing::new(1);
    let a = prepare_delivery(&mut core, &mut seal, GRIN, false)?.checked()?;
    let mut seal = Sealing::new(2);
    let b = prepare_delivery(&mut core, &mut seal, GRIN, false)?.checked()?;
    assert_eq!(core.delivery_contacts(), vec![CONTACT]);
    let mut other = lw(2, chain.height)?;
    let s2a = lw_s2(&mut other, &a.s1)?;
    let s2a_other = lw_s2(&mut lw(3, chain.height)?, &a.s1)?;
    let s2b = lw_s2(&mut other, &b.s1)?;
    let before = core.balance();

    // a reply to another operation, and a damaged one, are not kept
    let ops = sim.ops();
    assert!(core.send_hold_reply(&a.op, &s2b).is_err());
    let mut damaged = s2a.clone();
    let at = damaged.len() / 2;
    *damaged.get_mut(at).checked()? ^= 1;
    assert!(core.send_hold_reply(&a.op, &damaged).is_err());
    assert_eq!(core.send_finalize_held(&a.op), Err(CoreError::Refused("no reply is held for this operation")));
    assert_eq!(sim.ops(), ops, "a refused reply wrote something");
    assert_eq!(core.send_held(&a.op), None);

    core.send_hold_reply(&a.op, &s2a).checked()?;
    assert_eq!(core.send_held(&a.op), Some(s2a.clone()));
    assert_eq!(core.send_status(&a.op), Some(SendStatus::Prepared));
    assert_eq!(core.balance(), before);
    assert_eq!(core.signatures_made(), 0);
    assert_eq!(core.armed_at(&a.op), None);
    // answered: nothing more to publish for it, the other one still waits
    assert!(core.delivery_envelope(&a.op).is_none());
    assert_eq!(core.delivery_pending(), vec![b.op]);
    // the same reply again changes nothing; a different one is refused
    let ops = sim.ops();
    core.send_hold_reply(&a.op, &s2a).checked()?;
    assert_eq!(core.send_hold_reply(&a.op, &s2a_other), Err(CoreError::Conflict));
    assert_eq!(sim.ops(), ops);

    // unattended signing needs the selected tip
    let good = tip(&chain);
    assert!(matches!(
        core.send_finalize_held_if_current(&a.op, Some((good.0 + 1, good.1)), || true),
        Err(CoreError::Refused(_))
    ));
    assert_eq!(core.signatures_made(), 0);
    assert_eq!(
        core.send_finalize_held_if_current(&a.op, Some(good), || false),
        Err(CoreError::Refused("the selected chain changed"))
    );
    assert_eq!(core.armed_at(&a.op), None);
    assert_eq!(core.balance(), before);
    assert_eq!(core.send_held(&a.op), Some(s2a.clone()));
    assert_eq!(core.signatures_made(), 0);
    let fin = core.send_finalize_held_if_current(&a.op, Some(good), || true).checked()?;
    assert_eq!(core.signatures_made(), 1);
    assert_eq!(core.send_held(&a.op), None, "nothing is held once signed");
    assert_eq!(core.send_finalize_held(&a.op).checked()?.tx, fin.tx);
    assert_eq!(core.signatures_made(), 1, "a repeat signed again");
    core.send_hold_reply(&a.op, &s2a).checked()?;
    assert_eq!(core.send_hold_reply(&a.op, &s2a_other), Err(CoreError::Conflict));
    chain.mine(&mut [&mut core], &fin.tx)?;
    assert_eq!(core.send_status(&a.op), Some(SendStatus::Confirmed));

    // a held reply does not stop a cancel, and a cancelled operation signs nothing
    core.send_hold_reply(&b.op, &s2b).checked()?;
    assert!(core.delivery_contacts().is_empty());
    let reserved = core.balance().reserved;
    core.send_cancel(&b.op).checked()?;
    assert!(core.balance().reserved < reserved);
    assert_eq!(core.send_held(&b.op), None);
    assert!(matches!(
        core.send_finalize_held(&b.op),
        Err(CoreError::Refused(_))
    ));
    assert_eq!(core.signatures_made(), 1);

    // no reply is kept from the cut-off height on, or once an input is gone
    let mut seal = Sealing::new(3);
    let ttl = chain.height + 1;
    let t = core
        .send_prepare_delivery(GRIN / 2, ttl, None, false, CONTACT, &mut |s| seal.seal(s))
        .checked()?;
    let s2t = lw_s2(&mut lw(4, chain.height)?, &t.s1)?;
    chain.empty(&mut [&mut core], 1)?;
    assert!(matches!(
        core.send_hold_reply(&t.op, &s2t),
        Err(CoreError::Refused(_))
    ));
    core.send_cancel(&t.op).checked()?;
    let funds = core.unspent();
    let mut seal = Sealing::new(4);
    let half = core.balance().spendable / 2;
    let c = prepare_delivery(&mut core, &mut seal, half, false)?.checked()?;
    let s2c = lw_s2(&mut lw(5, chain.height)?, &c.s1)?;
    let mut adv = Advance {
        inputs: funds.iter().map(|f| Commitment(f.0)).collect(),
        ..Advance::default()
    };
    chain.block(&mut adv)?;
    core.chain_advance(&adv).checked()?;
    assert_eq!(core.send_status(&c.op), Some(SendStatus::Contested));
    assert!(matches!(
        core.send_hold_reply(&c.op, &s2c),
        Err(CoreError::Refused(_))
    ));
    Ok(())
}

fn assert_fresh_exchange(first: &[u8], second: &[u8]) -> TestResult {
    let first = from_json(first)?;
    let second = from_json(second)?;
    assert_ne!(first.id, second.id);
    assert_ne!(
        first.participant_data.first().checked()?.public_nonce,
        second.participant_data.first().checked()?.public_nonce,
    );
    Ok(())
}

fn wait_before_signing(core: &mut C, op: &OpId, s2: &[u8]) -> TestResult {
    core.send_hold_reply(op, s2).checked()?;
    let mut checks = [true, false].into_iter();
    assert_eq!(
        core.send_finalize_held_if_current(op, core.tip(), || checks.next() == Some(true)),
        Err(CoreError::Refused("the selected chain changed")),
    );
    assert!(core.send_waiting_for_chain(op));
    assert_eq!(core.signatures_made(), 0);
    assert!(!core.send_can_close_interrupted(op));
    assert!(!core.send_can_return_interrupted(op));
    assert!(core.send_close_interrupted(op).is_err());
    Ok(())
}

fn interrupted_send_case(late: bool, resume: bool) -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
    let mut receiver = funded(2, &[GRIN])?.core;
    let send = if late {
        core.send_prepare_late(GRIN, 0, None)
    } else {
        core.send_prepare(GRIN, 0, None, false)
    }.checked()?;
    let s2 = receiver.receive_draft(&send.s1, None).checked()?;
    if resume {
        wait_before_signing(&mut core, &send.op, &s2)?;
    }
    // Sim counts append, sync and guard for each sealed frame. Lose Final
    // after signing, with Armed/ArmedLate already durable on every path.
    sim.set_fault(Some(Fault::CrashBefore(sim.ops() + if resume { 0 } else { 3 })));
    let first = if resume {
        core.send_finalize_held_if_current(&send.op, core.tip(), || true)
    } else {
        core.send_finalize(&send.op, &s2)
    };
    assert!(sim.crashed() && first.is_err());
    assert_eq!(core.signatures_made(), 1);
    assert!(core.send_result(&send.op).is_none());
    assert!(core.pending_transactions().is_empty());
    drop(core);
    sim.reboot(Reboot { data: DataLoss::LoseAll, keep_dir_changes: true });
    let (mut core, report) = open(&sim, 1)?;
    assert_eq!(report.guard, GuardCheck::Match);
    assert_eq!(core.send_status(&send.op), Some(SendStatus::Unknown));
    assert_eq!(core.send_finalize(&send.op, &s2), Err(CoreError::UnknownOutcome));
    assert!(core.balance().reserved > 0);
    assert!(core.pending_transactions().is_empty());
    assert!(core.send_can_close_interrupted(&send.op));
    assert!(!core.send_can_return_interrupted(&send.op));
    assert!(core.send_cancel(&send.op).is_err());
    assert!(core.invoice_return_plan(&send.op).is_err());
    core.send_close_interrupted(&send.op).checked()?;
    assert_eq!(core.balance().reserved, 0);
    assert_eq!(core.signatures_made(), 0);
    drop(core);

    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.send_status(&send.op), Some(SendStatus::Cancelled));
    assert!(core.send_close_interrupted(&send.op).is_err());
    assert!(core.send_finalize(&send.op, &s2).is_err());
    assert_eq!(core.signatures_made(), 0);
    let next = core.send_prepare(GRIN, 0, None, false).checked()?;
    assert_ne!(send.op, next.op);
    assert_fresh_exchange(&send.s1, &next.s1)?;
    let reply = receiver.receive_draft(&next.s1, None).checked()?;
    core.send_finalize(&next.op, &reply).checked()?;
    assert_eq!(core.signatures_made(), 1);
    assert_eq!(core.pending_transactions().len(), 1);
    Ok(())
}

#[test]
fn interrupted_signing_normal_send() -> TestResult {
    interrupted_send_case(false, false)
}

#[test]
fn interrupted_signing_late_lock() -> TestResult {
    interrupted_send_case(true, false)
}

#[test]
fn interrupted_signing_resumed_after_chain_change() -> TestResult {
    interrupted_send_case(true, true)
}

#[test]
fn interrupted_signing_invoice_issuer_can_close_and_issue_again() -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[GRIN])?;
    let mut payer = funded(2, &[5 * GRIN, 5 * GRIN])?.core;
    let (id, i1) = core.invoice_issue(GRIN, None).checked()?;
    let (_, i2) = payer.invoice_pay(&i1, GRIN).checked()?;
    sim.set_fault(Some(Fault::CrashBefore(sim.ops() + 3)));
    assert!(core.invoice_finalize(&id, &i2).is_err());
    assert!(sim.crashed());
    assert_eq!(core.signatures_made(), 1);
    assert!(core.pending_invoice_transactions().is_empty());
    drop(core);
    sim.reboot(Reboot { data: DataLoss::LoseAll, keep_dir_changes: true });
    let (mut core, report) = open(&sim, 1)?;
    assert_eq!(report.guard, GuardCheck::Match);
    assert!(core.invoice_signature_unknown(&id));
    assert_eq!(core.invoice_finalize(&id, &i2), Err(CoreError::UnknownOutcome));
    assert!(core.pending_invoice_transactions().is_empty());
    assert!(core.invoice_can_close_interrupted(&id));
    assert!(core.draft_abandon(&id).is_err());
    core.checkpoint(None).checked()?;
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert!(core.invoice_can_close_interrupted(&id));
    core.invoice_close_interrupted(&id).checked()?;
    assert_eq!(core.signatures_made(), 0);
    drop(core);

    let (mut core, _) = open(&sim, 1)?;
    assert!(core.incomings().contains(&(id, GRIN, true)));
    assert!(!core.invoice_signature_unknown(&id));
    assert!(core.invoice_close_interrupted(&id).is_err());
    assert!(core.invoice_finalize(&id, &i2).is_err());
    assert_eq!(core.signatures_made(), 0);
    let (next, next_i1) = core.invoice_issue(GRIN, None).checked()?;
    assert_fresh_exchange(&i1, &next_i1)?;
    let (_, next_i2) = payer.invoice_pay(&next_i1, GRIN).checked()?;
    core.invoice_finalize(&next, &next_i2).checked()?;
    assert_eq!(core.signatures_made(), 1);
    assert_eq!(core.pending_invoice_transactions().len(), 1);
    Ok(())
}

#[test]
fn interrupted_signing_failed_guard_after_final_recovers_the_result() -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
    let mut other = funded(2, &[5 * GRIN])?.core;
    let send = core.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = other.receive_draft(&send.s1, None).checked()?;
    sim.set_fault(Some(Fault::Fail(sim.ops() + 5)));
    assert!(core.send_finalize(&send.op, &s2).is_err());
    assert!(core.send_result(&send.op).is_none());
    assert!(core.send_close_interrupted(&send.op).is_err());
    drop(core);
    let (mut core, report) = open(&sim, 1)?;
    assert_eq!(report.guard, GuardCheck::CaughtUp);
    let fin = core.send_finalize(&send.op, &s2).checked()?;
    assert_eq!(core.signatures_made(), 0);
    assert_eq!(core.pending_transactions().get(&send.op), Some(&fin.tx.as_slice()));
    assert!(core.send_close_interrupted(&send.op).is_err());
    assert!(core.balance().reserved > 0);

    let (id, i1) = core.invoice_issue(GRIN, None).checked()?;
    let (_, i2) = other.invoice_pay(&i1, GRIN).checked()?;
    sim.set_fault(Some(Fault::Fail(sim.ops() + 5)));
    assert!(core.invoice_finalize(&id, &i2).is_err());
    assert!(core.pending_invoice_transactions().is_empty());
    assert!(core.invoice_close_interrupted(&id).is_err());
    drop(core);
    let (mut core, report) = open(&sim, 1)?;
    assert_eq!(report.guard, GuardCheck::CaughtUp);
    let fin = core.invoice_finalize(&id, &i2).checked()?;
    assert_eq!(core.signatures_made(), 0);
    assert_eq!(core.pending_invoice_transactions().get(&id), Some(&fin.tx.as_slice()));
    assert!(core.invoice_close_interrupted(&id).is_err());
    Ok(())
}

#[test]
fn interrupted_signing_rollback_of_an_arm_is_not_a_crash() -> TestResult {
    let Setup { sim, mut core, mut chain } = funded(1, &[5 * GRIN])?;
    let send = core.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = funded(2, &[GRIN])?.core.receive_draft(&send.s1, None).checked()?;
    wait_before_signing(&mut core, &send.op, &s2)?;
    let image = sim.disk_image();
    let guard = sim.guard_value();
    let original = core.send_finalize_held_if_current(&send.op, core.tip(), || true).checked()?;
    drop(core);

    sim.restore_disk(&image);
    let (mut core, report) = open(&sim, 1)?;
    assert_eq!(report.guard, GuardCheck::RolledBack);
    assert!(core.send_close_interrupted(&send.op).is_err());
    assert!(core.send_can_return_interrupted(&send.op));
    core.checkpoint(None).checked()?;
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert!(core.send_close_interrupted(&send.op).is_err());
    assert!(core.send_can_return_interrupted(&send.op));
    assert!(core.send_release_locked(&send.op).is_err());
    assert!(core.send_prepare(GRIN, 0, Some(send.op), false).is_err());
    let (inputs, amount, fee) = core.invoice_return_plan(&send.op).checked()?;
    assert_eq!(inputs.len(), 1);
    assert_eq!(amount + fee, 5 * GRIN);
    let (child, tx) = core.invoice_return_if_current(&send.op, (amount, fee), core.tip(), || true).checked()?;
    assert!(!core.send_can_return_interrupted(&send.op));
    assert!(core.invoice_return_plan(&send.op).is_err());
    assert_eq!(core.balance().reserved, 5 * GRIN);
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.pending_transactions().get(&child), Some(&tx.tx.as_slice()));
    let (height, pos) = (chain.height, chain.pos);
    chain.mine(&mut [&mut core], &tx.tx)?;
    assert_eq!(core.send_status(&send.op), Some(SendStatus::Dead));
    assert_eq!(core.send_status(&child), Some(SendStatus::Confirmed));
    assert_eq!(core.balance().reserved, 0);
    assert_eq!(core.balance().spendable, amount);
    core.chain_rollback(height).checked()?;
    chain.height = height;
    chain.pos = pos;
    assert_eq!(core.balance().reserved, 5 * GRIN);
    // The lost Final cannot serve as positive evidence of the other
    // kernel. A spend of these inputs still stops all attempts to retry.
    chain.mine(&mut [&mut core], &original.tx)?;
    assert_eq!(core.send_status(&send.op), Some(SendStatus::Contested));
    assert_eq!(core.send_status(&child), Some(SendStatus::Contested));
    assert!(core.pending_transactions().is_empty());
    assert!(!core.send_can_close_interrupted(&send.op));
    assert!(!core.send_can_return_interrupted(&send.op));
    drop(core);

    // A matching rollback of BOTH files is outside the file guard's model.
    // It looks like a clean interruption even though a result was returned.
    sim.restore_disk(&image);
    sim.set_guard_value(guard);
    let (mut core, report) = open(&sim, 1)?;
    assert_eq!(report.guard, GuardCheck::Match);
    assert_eq!(core.send_status(&send.op), Some(SendStatus::Unknown));
    assert_eq!(core.send_finalize(&send.op, &s2), Err(CoreError::UnknownOutcome));
    assert_eq!(core.signatures_made(), 0);
    Ok(())
}

#[test]
fn interrupted_signing_failed_close_keeps_reserve_and_cannot_sign_again() -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
    let send = core.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = funded(2, &[GRIN])?.core.receive_draft(&send.s1, None).checked()?;
    wait_before_signing(&mut core, &send.op, &s2)?;
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert!(core.send_can_close_interrupted(&send.op));
    let tail = core.journal_tail();
    sim.set_fault(Some(Fault::Fail(sim.ops())));
    assert!(core.send_close_interrupted(&send.op).is_err());
    assert_eq!(core.journal_tail(), tail);
    assert_eq!(core.balance().reserved, 5 * GRIN);
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert!(core.send_finalize(&send.op, &s2).is_err());
    core.send_close_interrupted(&send.op).checked()?;
    assert_eq!(core.balance().reserved, 0);
    assert_eq!(core.signatures_made(), 0);
    Ok(())
}

#[test]
fn interrupted_signing_local_return_only_resumes_its_own_reply() -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
    let mut other = funded(2, &[GRIN])?.core;
    let (_, i1) = other.invoice_issue(GRIN, None).checked()?;
    let (parent, _) = core.invoice_pay(&i1, GRIN).checked()?;
    let (_, amount, fee) = core.invoice_return_plan(&parent).checked()?;
    let tip = core.tip();
    let mut checks = [true, false].into_iter();
    assert!(core.invoice_return_if_current(&parent, (amount, fee), tip, || checks.next() == Some(true)).is_err());
    assert!(core.incomings().iter().all(|(_, _, abandoned)| *abandoned));
    assert!(core.send_replaced_by(&parent).is_none());
    let mut checks = [true, true, false].into_iter();
    assert!(core.invoice_return_if_current(&parent, (amount, fee), tip, || checks.next() == Some(true)).is_err());
    let child = core.send_replaced_by(&parent).checked()?;
    let id = core.send_slate_id(&child).checked()?;
    assert!(core.send_waiting_for_chain(&child));
    assert!(core.prepared_s1(&child).is_err());
    assert!(core.prepared_slate(&child).is_err());
    assert!(core.incoming_request(&id).is_none());
    assert!(core.incoming_reply(&id).is_none());
    assert!(core.send_hold_reply(&child, &i1).is_err());
    assert!(core.send_finalize_if_current(&child, &i1, tip, || true).is_err());
    assert!(!core.send_can_close_interrupted(&child));
    assert!(!core.send_can_return_interrupted(&child));
    core.send_finalize_held_if_current(&child, tip, || true).checked()?;
    drop(core);
    let (core, _) = open(&sim, 1)?;
    assert_eq!(core.send_status(&child), Some(SendStatus::Finalized));
    assert!(core.incoming_request(&id).is_none());
    assert!(core.incoming_reply(&id).is_none());
    assert_eq!(core.pending_transactions().len(), 1);
    Ok(())
}

#[test]
fn interrupted_signing_missing_guard_does_not_clear_an_armed_invoice() -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[GRIN])?;
    let (id, i1) = core.invoice_issue(GRIN, None).checked()?;
    let (_, i2) = funded(2, &[5 * GRIN])?.core.invoice_pay(&i1, GRIN).checked()?;
    sim.set_fault(Some(Fault::CrashBefore(sim.ops() + 3)));
    assert!(core.invoice_finalize(&id, &i2).is_err());
    drop(core);
    sim.reboot(Reboot { data: DataLoss::LoseAll, keep_dir_changes: true });
    sim.set_guard_value(None);
    let (mut core, report) = open(&sim, 1)?;
    assert_eq!(report.guard, GuardCheck::Missing);
    assert!(core.invoice_signature_unknown(&id));
    assert!(core.invoice_close_interrupted(&id).is_err());
    core.checkpoint(None).checked()?;
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert!(core.invoice_close_interrupted(&id).is_err());
    assert!(core.incomings().contains(&(id, GRIN, false)));
    assert!(core.invoice_finalize(&id, &i2).is_err());
    assert_eq!(core.signatures_made(), 0);
    Ok(())
}

#[test]
fn interrupted_signing_old_invoice_snapshot_has_no_proof_of_a_complete_history() -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[GRIN])?;
    let (slate, i1) = core.invoice_issue(GRIN, None).checked()?;
    let (_, i2) = funded(2, &[5 * GRIN])?.core.invoice_pay(&i1, GRIN).checked()?;
    sim.set_fault(Some(Fault::CrashBefore(sim.ops() + 3)));
    assert!(core.invoice_finalize(&slate, &i2).is_err());
    drop(core);
    sim.reboot(Reboot { data: DataLoss::LoseAll, keep_dir_changes: true });
    let (core, _) = open(&sim, 1)?;
    assert!(core.invoice_can_close_interrupted(&slate));
    // The old format serialized only the replayed state, without the
    // distinction between an arm before and one after the last Recovery.
    let legacy = core.state_bytes().checked()?;
    drop(core);
    let mut opened = fly_paycore_store::Store::open(sim.dir(), sim.guard(), &root(), id()).checked()?;
    opened.store.checkpoint(&legacy).checked()?;
    drop(opened);
    let (mut core, report) = open(&sim, 1)?;
    assert_eq!(report.guard, GuardCheck::Match);
    assert_eq!(core.state_bytes().checked()?, legacy);
    assert!(core.invoice_signature_unknown(&slate));
    assert!(!core.invoice_can_close_interrupted(&slate));
    assert!(core.invoice_close_interrupted(&slate).is_err());
    assert_eq!(core.invoice_finalize(&slate, &i2), Err(CoreError::UnknownOutcome));
    assert_eq!(core.signatures_made(), 0);
    Ok(())
}

#[test]
fn interrupted_signing_final_invoice_keeps_its_result_without_using_a_draft_slot() -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[GRIN])?;
    let mut payer = funded(2, &[5 * GRIN])?.core;
    let (id, i1) = core.invoice_issue(GRIN, None).checked()?;
    let (_, i2) = payer.invoice_pay(&i1, GRIN).checked()?;
    let signed = core.invoice_finalize(&id, &i2).checked()?;
    for _ in 0..MAX_OPEN_DRAFTS {
        core.invoice_issue(GRIN, None).checked()?;
    }
    assert_eq!(core.invoice_issue(GRIN, None), Err(CoreError::Refused("too many open drafts")));
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.pending_invoice_transactions().get(&id), Some(&signed.tx.as_slice()));
    assert_eq!(core.invoice_finalize(&id, &i2), Ok(signed));
    assert_eq!(core.signatures_made(), 0);
    Ok(())
}

#[test]
fn a_chain_change_after_arming_can_resume_only_the_original_reply_in_the_live_session() -> TestResult {
    for (late, reopen) in [(false, false), (true, false), (true, true)] {
        let Setup { sim, mut chain, mut core } = funded(1, &[5 * GRIN, 3 * GRIN])?;
        let mut seal = Sealing::new(1);
        let send = prepare_delivery(&mut core, &mut seal, GRIN, late)?.checked()?;
        let selected = core.tip().checked()?;
        let s2 = lw_s2(&mut lw(2, selected.0)?, &send.s1)?;
        core.send_hold_reply(&send.op, &s2).checked()?;
        let mut checks = [true, false].into_iter();
        let mut unexpected_check = false;
        let outcome = core.send_finalize_held_if_current(&send.op, Some(selected), || {
            match checks.next() {
                Some(current) => current,
                None => {
                    unexpected_check = true;
                    false
                }
            }
        });
        assert!(!unexpected_check);
        assert_eq!(outcome, Err(CoreError::Refused("the selected chain changed")));
        let reserved = core.balance().reserved;
        assert!(reserved > 0);
        assert_eq!(core.signatures_made(), 0);
        assert!(core.armed_at(&send.op).is_some());
        assert!(core.send_waiting_for_chain(&send.op));
        assert!(core.held_ops().contains(&send.op));
        assert!(core.send_cancel(&send.op).is_err());
        let other = lw_s2(&mut lw(3, selected.0)?, &send.s1)?;
        assert_eq!(core.send_finalize(&send.op, &other), Err(CoreError::Conflict));
        assert!(matches!(core.send_finalize_held(&send.op), Err(CoreError::Refused(_))));
        assert_eq!(core.balance().reserved, reserved);

        chain.empty(&mut [&mut core], 1)?;
        assert!(matches!(
            core.send_finalize_held_if_current(&send.op, Some(selected), || true),
            Err(CoreError::Refused(_)),
        ));
        let latest = core.tip().checked()?;
        let armed = core.armed_at(&send.op);
        let tail = core.journal_tail();
        let mut rechecks = 0_u8;
        assert_eq!(
            core.send_finalize_held_if_current(&send.op, Some(latest), || {
                rechecks = rechecks.saturating_add(1);
                false
            }),
            Err(CoreError::Refused("the selected chain changed")),
        );
        assert_eq!(rechecks, 1);
        assert_eq!(core.journal_tail(), tail);
        assert_eq!(core.armed_at(&send.op), armed);
        assert!(core.send_waiting_for_chain(&send.op));
        assert_eq!(core.signatures_made(), 0);
        if reopen {
            drop(core);
            let (mut reopened, _) = open(&sim, 1)?;
            assert!(!reopened.send_waiting_for_chain(&send.op));
            assert_eq!(
                reopened.send_finalize_held_if_current(&send.op, Some(latest), || true),
                Err(CoreError::UnknownOutcome),
            );
            assert_eq!(reopened.balance().reserved, reserved);
            assert_eq!(reopened.signatures_made(), 0);
        } else {
            let fin = core.send_finalize_held_if_current(&send.op, Some(latest), || true).checked()?;
            assert_eq!(core.send_finalize(&send.op, &s2), Ok(fin));
            assert_eq!(core.signatures_made(), 1);
            assert!(!core.send_waiting_for_chain(&send.op));
            assert_eq!(core.balance().reserved, reserved);
        }
    }
    Ok(())
}

/// Keeping a reply is one frame: after a crash it is either kept or not, and
/// nothing was signed either way.
#[test]
fn crash_while_holding_a_reply() -> TestResult {
    net();
    let mut seen = std::collections::BTreeMap::new();
    for probe in 0..8u64 {
        for after in [false, true] {
            for data in [DataLoss::LoseAll, DataLoss::KeepAll, DataLoss::Torn(40)] {
                let Setup {
                    sim,
                    chain,
                    mut core,
                } = funded(1, &[5 * GRIN])?;
                let mut seal = Sealing::new(1);
                let p = prepare_delivery(&mut core, &mut seal, GRIN, false)?.checked()?;
                let s2 = lw_s2(&mut lw(2, chain.height)?, &p.s1)?;
                let n = sim.ops() + probe;
                sim.set_fault(Some(if after {
                    Fault::CrashAfter(n)
                } else {
                    Fault::CrashBefore(n)
                }));
                let first = core.send_hold_reply(&p.op, &s2);
                assert_eq!(core.signatures_made(), 0);
                let crashed = sim.crashed();
                drop(core);
                if crashed {
                    assert!(first.is_err());
                }
                sim.reboot(Reboot {
                    data,
                    keep_dir_changes: true,
                });
                // The reply's frame may have survived. A fresh process must not
                // retry delivery or use a retained reply for signing.
                let kept = journal_event(&sim, "ReplyHeld")?
                    .map(|reply| -> TestResult<_> {
                        let bytes = reply.get("s2").checked()?.clone();
                        serde_json::from_value::<Vec<u8>>(bytes).checked()
                    })
                    .transpose()?;
                let (mut core, report) = open(&sim, 1)?;
                assert!(!report.recovered, "probe {probe}: {:?}", report.guard);
                assert_eq!(core.send_status(&p.op), Some(SendStatus::Prepared));
                assert!(core.balance().reserved > 0);
                assert!(core.send_session_expired(&p.op));
                assert!(core.send_held(&p.op).is_none());
                assert!(core.delivery_envelope(&p.op).is_none());
                match kept {
                    None => {
                        assert!(first.is_err(), "a kept reply was lost");
                        *seen.entry("not kept").or_insert(0u32) += 1;
                    }
                    Some(kept) => {
                        assert_eq!(kept, s2);
                        *seen.entry("kept").or_insert(0u32) += 1;
                    }
                }
                assert!(core.send_finalize_held(&p.op).is_err());
                assert!(core.send_finalize(&p.op, &s2).is_err());
                assert_eq!(core.signatures_made(), 0);
            }
        }
    }
    println!("hold crash matrix: {seen:?}");
    assert_eq!(seen.len(), 2, "both outcomes must occur: {seen:?}");
    Ok(())
}

// ----- Slatepack text -------------------------------------------------------

#[test]
fn slatepack_recipient_count_respects_the_wire_limit() {
    use grin_wallet_libwallet::{slatepack::Slatepack, Error};

    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let address = SlatepackAddress::random();
    let mut pack = Slatepack::default();
    for _ in 0..u16::MAX {
        pack.add_recipient(address.clone());
    }
    assert!(pack.clone().try_encrypt_payload(vec![address.clone()]).is_ok());
    pack.add_recipient(address.clone());
    assert!(matches!(
        pack.try_encrypt_payload(vec![address]),
        Err(Error::SlatepackSer)
    ));
}

/// Slatepack text made by Grin's own packer for the holder of `secret`.
fn grin_pack(slate_json: &[u8], encrypt_to: Option<[u8; 32]>) -> TestResult<String> {
    use grin_wallet_libwallet::{SlatepackAddress, Slatepacker, SlatepackerArgs};
    let slate = from_json(slate_json)?;
    let recipients = match encrypt_to {
        Some(key) => vec![SlatepackAddress::new(
            &ed25519_dalek::VerifyingKey::from_bytes(&key).checked()?,
        )],
        None => Vec::new(),
    };
    let packer = Slatepacker::new(SlatepackerArgs {
        sender: None,
        recipients,
        dec_key: None,
    });
    Ok(packer
        .armor_slatepack(&packer.create_slatepack(&slate).checked()?)
        .checked()?)
}
/// Open Slatepack text with Grin's own packer and the given address secret.
fn grin_unpack(text: &str, secret: Option<&[u8; 32]>) -> TestResult<Option<Vec<u8>>> {
    use grin_wallet_libwallet::{Slatepacker, SlatepackerArgs};
    let key = secret.map(ed25519_dalek::SigningKey::from_bytes);
    let packer = Slatepacker::new(SlatepackerArgs {
        sender: None,
        recipients: vec![],
        dec_key: key.as_ref(),
    });
    let Ok(pack) = packer.deser_slatepack(text.as_bytes(), true) else {
        return Ok(None);
    };
    packer.get_slate(&pack).ok().map(|slate| to_json(&slate)).transpose()
}

/// A whole payment carried as Slatepack text in both directions, plain and
/// encrypted, against Grin's own packer.
#[test]
fn slatepack_text_carries_a_payment_both_ways() -> TestResult {
    let Setup {
        sim,
        mut chain,
        mut core,
    } = funded(1, &[5 * GRIN, 3 * GRIN])?;
    let ours = core.receive_address().checked()?;
    let their_secret = [0x33u8; 32];
    let theirs = ed25519_dalek::SigningKey::from_bytes(&their_secret)
        .verifying_key()
        .to_bytes();
    let ops = sim.ops();

    // plain: our S1 out, read by Grin; Grin's S2 back, read by us
    let p = core.send_prepare(GRIN, 0, None, false).checked()?;
    let text = fly_paycore_wallet::slatepack_encode(&p.s1).checked()?;
    assert!(text.starts_with("BEGINSLATEPACK.") && text.trim_end().ends_with("ENDSLATEPACK."));
    assert!(text.len() < 4096, "an S1 of {} characters", text.len());
    let s1_at_grin = grin_unpack(&text, None)?.checked()?;
    let mut other = lw(2, chain.height)?;
    let s2 = lw_s2(&mut other, &s1_at_grin)?;
    let back = core.slatepack_decode(&grin_pack(&s2, None)?).checked()?;
    assert_eq!(
        fly_paycore_wallet::slate_stage(&back),
        Ok(fly_paycore_wallet::SlateStage::S2)
    );
    let fin = core.send_finalize(&p.op, &back).checked()?;
    chain.mine(&mut [&mut core], &fin.tx)?;
    assert_eq!(core.send_status(&p.op), Some(SendStatus::Confirmed));

    // encrypted for us: opened; encrypted for someone else: refused
    let q = core.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = lw_s2(&mut lw(3, chain.height)?, &q.s1)?;
    let for_us = grin_pack(&s2, Some(ours))?;
    assert!(grin_unpack(&for_us, None)?.is_none(), "the pack is not encrypted");
    assert!(grin_unpack(&for_us, Some(&their_secret))?.is_none());
    let opened = core.slatepack_decode(&for_us).checked()?;
    assert_eq!(from_json(&opened)?.id, from_json(&s2)?.id);
    let for_them = grin_pack(&s2, Some(theirs))?;
    assert!(matches!(
        core.slatepack_decode(&for_them),
        Err(CoreError::BadSlate(_))
    ));
    core.send_finalize(&q.op, &opened).checked()?;

    // encrypted by us for them: only they can read it, and it names no one else
    let r = core.send_prepare(GRIN / 2, 0, None, false).checked()?;
    let sealed = core.slatepack_encode_for(&r.s1, theirs).checked()?;
    assert!(grin_unpack(&sealed, None)?.is_none());
    assert!(matches!(
        core.slatepack_decode(&sealed),
        Err(CoreError::BadSlate(_))
    ));
    let at_them = grin_unpack(&sealed, Some(&their_secret))?.checked()?;
    assert_eq!(from_json(&at_them)?.id, from_json(&r.s1)?.id);

    // decoding and encoding write nothing
    let ops_after = sim.ops();
    for _ in 0..3 {
        core.slatepack_decode(&for_us).checked()?;
        fly_paycore_wallet::slatepack_encode(&r.s1).checked()?;
    }
    assert_eq!(sim.ops(), ops_after);
    assert!(ops_after > ops);

    // what is not Slatepack text
    let json = String::from_utf8(r.s1.clone()).checked()?;
    let huge = format!("BEGINSLATEPACK. {} ENDSLATEPACK.", "a".repeat(200 * 1024));
    for bad in [
        "",
        "BEGINSLATEPACK.",
        "BEGINSLATEPACK. ENDSLATEPACK.",
        "BEGINSLATEPACK. !!!! ENDSLATEPACK.",
        "BEGINSLATEPACK. дважды ENDSLATEPACK.",
        json.as_str(),
        huge.as_str(),
    ] {
        assert!(
            matches!(core.slatepack_decode(bad), Err(CoreError::BadSlate(_))),
            "accepted: {}",
            &bad[..bad.len().min(40)]
        );
    }
    assert!(fly_paycore_wallet::slatepack_encode(b"{}").is_err());
    Ok(())
}

/// Damaged Slatepack text never panics and never yields a slate the core
/// would not have taken as JSON.
#[test]
fn damaged_slatepack_text_never_panics() -> TestResult {
    let Setup {
        sim,
        chain,
        mut core,
    } = funded(1, &[5 * GRIN])?;
    let ours = core.receive_address().checked()?;
    let p = core.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = lw_s2(&mut lw(2, chain.height)?, &p.s1)?;
    let plain = grin_pack(&s2, None)?;
    let sealed = grin_pack(&s2, Some(ours))?;
    let ops = sim.ops();
    let alphabet: Vec<char> = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
        .chars()
        .collect();
    let mut rng = Xs(0x51A7E9AC);
    let (mut read, mut refused) = (0u32, 0u32);
    for base in [&plain, &sealed] {
        let chars: Vec<char> = base.chars().collect();
        for round in 0..1500u32 {
            let mut c = chars.clone();
            match round % 5 {
                0 => {
                    let at = rng.below(c.len().max(1))?;
                    *c.get_mut(at).checked()? = *alphabet.get(rng.below(alphabet.len())?).checked()?;
                }
                1 => c.truncate(rng.below(c.len().max(1))?),
                2 => {
                    let at = rng.below(c.len().max(1))?;
                    c.remove(at);
                }
                3 => {
                    let at = rng.below(c.len().max(1))?;
                    let n = rng.below(40)?.checked_add(1).checked()?;
                    for _ in 0..n {
                        c.insert(at, *alphabet.get(rng.below(alphabet.len())?).checked()?);
                    }
                }
                _ => {
                    for _ in 0..rng.below(6)?.checked_add(1).checked()? {
                        let at = rng.below(c.len().max(1))?;
                        *c.get_mut(at).checked()? = *alphabet.get(rng.below(alphabet.len())?).checked()?;
                    }
                }
            }
            let text: String = c.into_iter().collect();
            match core.slatepack_decode(&text) {
                Ok(json) => {
                    // whatever came out is a slate the core parses, and it
                    // is still subject to every check before signing
                    fly_paycore_wallet::slate_stage(&json).checked()?;
                    read += 1;
                }
                Err(CoreError::BadSlate(_)) => refused += 1,
                Err(e) => return Err(TestFailure::new(format_args!("unexpected error {e:?}"))),
            }
        }
    }
    println!("slatepack fuzz: {read} read, {refused} refused");
    assert!(refused > 2000, "almost nothing was refused: {refused}");
    assert_eq!(sim.ops(), ops, "decoding wrote something");
    assert_eq!(core.signatures_made(), 0);
    // and the untouched text still works
    let good = core.slatepack_decode(&sealed).checked()?;
    core.send_finalize(&p.op, &good).checked()?;
    Ok(())
}

// ----- transport identity and contacts ---------------------------------------

#[test]
fn chat_introduction_needs_a_separate_check_for_auto_receive() -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
    core.identity_create(false).checked()?;
    let key = xonly(9)?;
    let addr = core.receive_address().checked()?;
    core.contact_add_from_request(key, "Bob", Some(addr)).checked()?;
    assert!(!core.contact_allows_auto_receive(&key));
    assert!(core.contact_add_from_request(key, "Overwrite", None).is_err());
    core.contact_set(key, "Bob 2", Some(addr)).checked()?;
    core.checkpoint(None).checked()?;
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert!(!core.contact_allows_auto_receive(&key));
    core.contact_check(&key, true).checked()?;
    assert!(core.contact_allows_auto_receive(&key));
    core.contact_set(key, "Bob 2", None).checked()?;
    assert!(!core.contact_allows_auto_receive(&key));
    Ok(())
}

#[test]
fn glaux_contacts_persist_and_cannot_be_retyped() -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
    // Pick bytes usable by both key formats so the rejection tests the contact type.
    let mut candidate = None;
    for number in 1..100 {
        let key = xonly(number)?;
        if ed25519_dalek::VerifyingKey::from_bytes(&key).is_ok_and(|k| !k.is_weak()) {
            candidate = Some(key);
            break;
        }
    }
    let key = candidate.checked()?;
    let addr = core.receive_address().checked()?;
    core.contact_set(key, "Nostr", None).checked()?;
    let tail = core.journal_tail();
    assert!(core.contact_set_glaux(key, "Glaux", "invite", Some(addr)).is_err());
    assert!(core.contact_edit_glaux(key, "Glaux", Some(addr)).is_err());
    assert_eq!(core.journal_tail(), tail);
    assert_eq!((*core.contacts().get(0).checked()?).glaux_invite, None);
    core.contact_remove(&key).checked()?;

    let invalid_ed = (0..255).map(|n| [n;32]).find(|k| ed25519_dalek::VerifyingKey::from_bytes(k).is_err()).checked()?;
    for bad_key in [invalid_ed, [0; 32]] {
        assert!(core.contact_set_glaux(bad_key, "Glaux", "invite", None).is_err());
    }
    for bad_invite in ["", " invite", "invite\ntext", &"a".repeat(fly_paycore_wallet::MAX_GLAUX_INVITE_LEN + 1)] {
        assert!(core.contact_set_glaux(key, "Glaux", bad_invite, None).is_err());
    }
    assert!(core.contact_set_glaux(key, "Glaux", "invite", Some(invalid_ed)).is_err());
    assert!(core.contacts().is_empty());

    core.contact_set_glaux(key, "First", "first invite", Some(addr)).checked()?;
    let tail = core.journal_tail();
    assert!(core.contact_set(key, "Nostr", None).is_err());
    assert!(core.contact_check(&key, true).is_err());
    assert_eq!(core.journal_tail(), tail);
    core.contact_set_glaux(key, "Refreshed", "refreshed invite", None).checked()?;
    assert_eq!((*core.contacts().get(0).checked()?).address, Some(addr));
    core.contact_edit_glaux(key, "Edited", None).checked()?;
    let contacts = core.contacts();
    assert_eq!((*contacts.get(0).checked()?).glaux_invite.as_deref(), Some("refreshed invite"));
    assert_eq!((*contacts.get(0).checked()?).address, None);
    assert_eq!((*contacts.get(0).checked()?).name, "Edited");
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.contacts(), contacts);
    core.checkpoint(None).checked()?;
    drop(core);
    assert_eq!(open(&sim, 1)?.0.contacts(), contacts);
    Ok(())
}

#[test]
fn contact_link_keeps_both_transports_history_and_trust_across_restart() -> TestResult {
    net();
    let sim = Sim::new();
    let mut core = create(&sim, 1)?;
    core.identity_create(false).checked()?;
    let nostr = xonly(9)?;
    let glaux = ed25519_dalek::SigningKey::from_bytes(&[7; 32]).verifying_key().to_bytes();
    let address = Some(core.receive_address().checked()?);
    core.contact_add_from_request(nostr, "Bob", address).checked()?;
    core.contact_set_glaux(glaux, "Bob", "signed invite", None).checked()?;
    assert_eq!(core.contact_linked_key(&nostr), None);
    assert!(core.message_received(nostr, [1; 32], "Nostr", 42).checked()?);
    assert!(core.message_received(glaux, [2; 32], "Glaux", 43).checked()?);
    core.contact_link(nostr, glaux, address, None, true).checked()?;
    assert!(!core.contact_allows_auto_receive(&nostr));
    assert!(core.contact_allows_auto_receive(&glaux));
    core.contact_check(&nostr, true).checked()?;
    core.contact_set(nostr, "Robert", address).checked()?;
    core.contact_set_glaux(glaux, "Other name", "new invite", None).checked()?;
    let contacts = core.contacts();
    assert!(contacts.iter().any(|c| c.key == nostr && c.checked && c.address == address));
    assert!(contacts.iter().any(|c| c.key == glaux && !c.checked && c.address.is_none()));
    let check = |core: &C| -> TestResult {
        assert_eq!(core.contact_linked_key(&nostr), Some(glaux));
        assert_eq!(core.contact_linked_key(&glaux), Some(nostr));
        assert_eq!(core.contacts(), contacts);
        assert_eq!(core.messages(&nostr).first().checked()?.text, "Nostr");
        assert_eq!(core.messages(&glaux).first().checked()?.text, "Glaux");
        Ok(())
    };
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    check(&core)?;
    core.checkpoint(None).checked()?;
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    check(&core)?;
    core.contact_link(nostr, glaux, address, None, false).checked()?;
    drop(core);
    let (core, _) = open(&sim, 1)?;
    assert_eq!(core.contact_linked_key(&nostr), None);
    assert_eq!(core.contact_linked_key(&glaux), None);
    assert_eq!(core.contacts(), contacts);
    assert_eq!(core.conversations().len(), 2);
    Ok(())
}

#[test]
fn contact_link_rejects_conflicts_and_ends_on_address_change_or_removal() -> TestResult {
    net();
    let sim = Sim::new();
    let mut core = create(&sim, 1)?;
    let (n, n2) = (xonly(7)?, xonly(8)?);
    let ed = |b| ed25519_dalek::SigningKey::from_bytes(&[b; 32]).verifying_key().to_bytes();
    let (g, g2) = (ed(9), ed(10));
    let (address, other) = (Some(ed(11)), Some(ed(12)));
    core.contact_set(n, "One", address).checked()?;
    core.contact_set(n2, "Two", address).checked()?;
    core.contact_set_glaux(g, "One", "first invite", other).checked()?;
    core.contact_set_glaux(g2, "Two", "second invite", address).checked()?;
    let tail = core.journal_tail();
    assert!(core.contact_link(n, g, address, other, true).is_err());
    assert!(core.contact_link(n, g, address, address, true).is_err());
    assert!(core.contact_link(n, n2, address, address, true).is_err());
    assert!(core.contact_link(g2, n, address, address, true).is_err());
    assert!(core.contact_link(n, n, address, address, true).is_err());
    assert!(core.contact_link(n, g2, address, address, false).is_err());
    assert_eq!(core.journal_tail(), tail);
    core.contact_edit_glaux(g, "One", address).checked()?;
    core.contact_link(n, g, address, address, true).checked()?;
    let tail = core.journal_tail();
    core.contact_link(n, g, address, address, true).checked()?;
    assert!(core.contact_link(n, g2, address, address, true).is_err());
    assert!(core.contact_link(n2, g, address, address, true).is_err());
    assert!(core.contact_link(n2, g, address, address, false).is_err());
    assert!(core.contact_link(n, g, None, address, false).is_err());
    assert_eq!(core.journal_tail(), tail);
    assert_eq!(core.contact_linked_key(&n), Some(g));
    core.contact_set(n, "One", None).checked()?;
    assert_eq!(core.contact_linked_key(&g), None);
    core.contact_link(n, g, None, address, true).checked()?;
    core.contact_edit_glaux(g, "One", None).checked()?;
    assert_eq!(core.contact_linked_key(&n), None);
    core.contact_link(n, g, None, None, true).checked()?;
    core.contact_link(n2, g2, address, address, true).checked()?;
    core.contact_remove(&g).checked()?;
    core.contact_set_glaux(g, "New", "new invite", None).checked()?;
    assert_eq!(core.contact_linked_key(&n), None);
    assert_eq!(core.contact_linked_key(&n2), Some(g2));
    core.contact_remove(&n2).checked()?;
    drop(core);
    let (core, _) = open(&sim, 1)?;
    assert_eq!(core.contact_linked_key(&g2), None);
    assert_eq!(core.contact_linked_key(&g), None);
    Ok(())
}

#[test]
fn glaux_messages_and_delivery_do_not_require_a_nostr_identity() -> TestResult {
    let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
    let secp = grin_util::static_secp_instance();
    let key = (1..100).map(|n| ed25519_dalek::SigningKey::from_bytes(&[n;32]).verifying_key().to_bytes())
        .find(|k| {
            let mut compressed = [2u8;33];
            compressed[1..].copy_from_slice(k);
            grin_util::secp::key::PublicKey::from_slice(&secp.lock(), &compressed).is_err()
        }).checked()?;
    core.contact_set_glaux(key, "Bob", "authenticated invite", None).checked()?;
    assert!(core.identity().is_none());
    let mut chat = Sealing::new(7);
    let id = core.message_send(key, "hello", 8, &mut |text| chat.seal(text.as_bytes())).checked()?;
    assert!(core.message_received(key, [9;32], "hi", 10).checked()?);
    let mut delivery = Sealing::new(11);
    let p = core.send_prepare_delivery(GRIN, 0, None, false, key, &mut |s| delivery.seal(s)).checked()?;
    assert_eq!(core.delivery_envelope(&p.op).checked()?.event_id, [11;32]);
    drop(core);
    let (core, _) = open(&sim, 1)?;
    assert_eq!(core.message_pending(), vec![id]);
    assert_eq!((*core.conversations().get(0).checked()?).1, 2);
    // An unfinished signing session ends on restart for either transport.
    assert!(core.send_status(&p.op).is_some());
    assert!(core.delivery_envelope(&p.op).is_none());
    assert!(core.identity().is_none());
    Ok(())
}

#[test]
fn group_choice_survives_clear_trim_restart_and_identity_change() -> TestResult {
    net();
    let sim = Sim::new();
    let mut wallet = create(&sim, 1)?;
    let local = [7u8; 32];
    let a = wallet.identity_import(&local, false).checked()?;
    let b = create(&Sim::new(), 2)?.identity_create(false).checked()?;
    let c = create(&Sim::new(), 3)?.identity_create(false).checked()?;
    wallet.contact_set(b, "B", None).checked()?;
    wallet.contact_set(c, "C", None).checked()?;
    let hex = |key: &[u8; 32]| key.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let group = "ab".repeat(16);
    let wire = |id: &str, kind: &str, keys: &[[u8; 32]]| format!("grinsight-group 1 {}", serde_json::json!({
        "g":group, "i":id.repeat(16), "n":"Friends", "m":keys.iter().map(hex).collect::<Vec<_>>(), "k":kind, "t":"Hi"
    }));
    let first = wire("01", "", &[a, b, c]);
    let changed = wire("02", "changed", &[a, b]);
    for (peer, id, text) in [(b, 201, &first), (c, 202, &first), (b, 203, &changed)] {
        let event = wallet.send_with_group_choice(peer, text, 1, true, &mut |s| Sealing::new(id).seal(s.as_bytes())).checked()?;
        let rev = wallet.conversation_revision(&peer);
        wallet.message_note(&event, true).checked()?;
        assert_ne!(wallet.conversation_revision(&peer), rev);
    }
    assert!(wallet.message_received(b, [204; 32], &first, 2).checked()?);
    assert!(wallet.group_arrival(&b, &[204; 32]));
    assert_eq!(wallet.received_in_session(&b), 0);
    for id in 0..100u8 {
        wallet.message_received(b, [id; 32], "private", 3).checked()?;
    }
    assert_eq!(wallet.received_in_session(&b), 100);
    assert!(wallet.messages(&b).iter().all(|m| m.text == "private"));
    let saved = wallet.group_choices();
    assert_eq!(saved[&group]["members"].as_array().checked()?.len(), 2);
    wallet.conversation_clear(b).checked()?;
    drop(wallet);
    let (mut wallet, _) = open(&sim, 1)?;
    assert_eq!(wallet.group_choices(), saved);
    wallet.checkpoint(None).checked()?;
    drop(wallet);
    let (mut wallet, _) = open(&sim, 1)?;
    assert_eq!(wallet.group_choices(), saved);
    let mut seal = Sealing::new(205);
    assert!(wallet.message_send(c, &first, 4, &mut |s| seal.seal(s.as_bytes())).is_err());
    assert_eq!(seal.calls, 0);
    wallet.identity_create(true).checked()?;
    assert_eq!(wallet.group_choices(), serde_json::json!({}));
    wallet.identity_import(&local, true).checked()?;
    assert_eq!(wallet.group_choices(), saved);
    let left = wire("03", "left", &[a, b]);
    wallet.send_with_group_choice(b, &left, 5, true, &mut |s| seal.seal(s.as_bytes())).checked()?;
    wallet.conversation_clear(b).checked()?;
    drop(wallet);
    let (wallet, _) = open(&sim, 1)?;
    assert_eq!(wallet.group_choices()[&group]["left"], true);
    assert_eq!(wallet.group_choices()[&group]["told"], serde_json::json!([hex(&b)]));
    Ok(())
}

#[test]
fn incoming_badge_count_survives_history_trimming() -> TestResult {
    const MAX: usize = fly_paycore_wallet::MAX_MESSAGES_PER_CONTACT;
    net();
    let sim = Sim::new();
    let mut wallet = create(&sim, 1)?;
    let mut peer = create(&Sim::new(), 2)?;
    wallet.identity_create(false).checked()?;
    let key = peer.identity_create(false).checked()?;
    wallet.contact_set(key, "Peer", None).checked()?;
    for index in 0..=MAX {
        let id = [u8::try_from(index).checked()?; 32];
        assert!(wallet.message_received(key, id, "Hello", u64::try_from(index).checked()?).checked()?);
    }
    let received = u64::try_from(MAX).checked()?.saturating_add(1);
    assert_eq!(wallet.messages(&key).len(), MAX);
    assert_eq!(wallet.received_in_session(&key), received);
    let duplicated = [u8::try_from(MAX).checked()?; 32];
    assert!(!wallet.message_received(key, duplicated, "Hello", received).checked()?);
    assert_eq!(wallet.received_in_session(&key), received);
    Ok(())
}

#[test]
fn contact_phrase_binding_is_symmetric_and_exact_without_marking_trust() -> TestResult {
    net();
    let (sim_alice, sim_bob) = (Sim::new(), Sim::new());
    let (mut alice, mut bob) = (create(&sim_alice, 1)?, create(&sim_bob, 2)?);
    let alice_key = alice.identity_create(false).checked()?;
    let bob_key = bob.identity_create(false).checked()?;
    let alice_address = alice.receive_address().checked()?;
    let bob_address = bob.receive_address().checked()?;

    alice.contact_set(bob_key, "Bob", None).checked()?;
    assert_eq!(
        alice.contact_phrase_binding(&bob_key),
        Err(CoreError::Refused("the contact has no address to check")),
    );
    alice.contact_set(bob_key, "Bob", Some(bob_address)).checked()?;
    bob.contact_set(alice_key, "Alice", Some(alice_address)).checked()?;
    let (alice_tail, bob_tail) = (alice.journal_tail(), bob.journal_tail());
    let alice_binding = alice.contact_phrase_binding(&bob_key).checked()?;
    assert_eq!(bob.contact_phrase_binding(&alice_key).checked()?, alice_binding);
    assert_eq!(alice.contact_code(&bob_key).checked()?, bob.contact_code(&alice_key).checked()?);
    assert!(!alice.contacts().first().checked()?.checked);
    assert!(!bob.contacts().first().checked()?.checked);
    assert_eq!((alice.journal_tail(), bob.journal_tail()), (alice_tail, bob_tail));

    alice.contact_set(bob_key, "Robert", Some(bob_address)).checked()?;
    assert_eq!(alice.contact_phrase_binding(&bob_key).checked()?, alice_binding);
    alice.contact_set(bob_key, "Robert", Some(alice_address)).checked()?;
    assert_ne!(alice.contact_phrase_binding(&bob_key).checked()?, alice_binding);
    Ok(())
}

/// The transport identity is a key of its own, kept in the journal; contacts
/// decide whom a payment can be delivered to.
#[test]
fn transport_identity_and_contacts() -> TestResult {
    use fly_paycore_wallet::{npub_decode, npub_encode, nsec_decode, nsec_encode, MAX_CONTACTS};
    let Setup {
        sim,
        chain: _chain,
        mut core,
    } = funded(1, &[5 * GRIN, 3 * GRIN])?;
    // nothing travels by itself before there is an identity and a contact
    let mut seal = Sealing::new(1);
    let ops = sim.ops();
    let r = core.send_prepare_delivery(GRIN, 0, None, false, CONTACT, &mut |s| seal.seal(s));
    assert_eq!(r.checked_error()?, CoreError::Refused("the wallet has no transport identity"));
    assert_eq!((core.identity(), core.identity_secret().is_some()), (None, false));
    assert_eq!(core.transport_store_key().map(|k| *k), None);

    let first = core.identity_create(false).checked()?;
    let id = core.identity().checked()?;
    assert_eq!((id.public, id.imported, id.previous.len()), (first, false, 0));
    let secret = core.identity_secret().checked()?;
    assert_ne!(*secret, [0u8; 32]);
    let store_key = core.transport_store_key().checked()?;
    assert!(*store_key != *secret && *store_key != first);
    let r = core.send_prepare_delivery(GRIN, 0, None, false, CONTACT, &mut |s| seal.seal(s));
    assert_eq!(r.checked_error()?, CoreError::Refused("the recipient is not a contact"));
    assert_eq!(core.balance().reserved, 0);
    assert_eq!(seal.calls, 0, "the transport was asked to seal for a stranger");
    assert!(sim.ops() > ops);

    // a second identity only on request; the old public key is remembered
    assert!(matches!(core.identity_create(false), Err(CoreError::Refused(_))));
    let second = core.identity_create(true).checked()?;
    assert_ne!(second, first);
    assert_eq!(core.identity().checked()?.previous, vec![first]);
    assert_ne!(*core.transport_store_key().checked()?, *store_key);
    // an imported key: secret 1 is the generator, whose x is CONTACT
    let mut one = [0u8; 32];
    one[31] = 1;
    assert_eq!(core.identity_import(&one, true).checked()?, CONTACT);
    assert_eq!(*core.identity_secret().checked()?, one);
    let id = core.identity().checked()?;
    assert_eq!((id.imported, id.previous), (true, vec![first, second]));
    assert_eq!(core.identity_import(&one, true), Err(CoreError::Conflict));
    assert!(matches!(core.identity_import(&[0u8; 32], true), Err(CoreError::BadSlate(_))));
    assert!(matches!(core.identity_import(&[0xFF; 32], true), Err(CoreError::BadSlate(_))));

    // the forms users pass around, against the examples of NIP-19
    let pk: [u8; 32] = hex_to("3bf0c63fcb93463407af97a5e5ee64fa883d107ef9e558472c4eb9aaaefa459d")?;
    let sk: [u8; 32] = hex_to("67dea2ed018072d675f5415ecfaed7d2597555e202d85b3d65ea4e58d2d92ffa")?;
    let npub = "npub180cvv07tjdrrgpa0j7j7tmnyl2yr6yr7l8j4s3evf6u64th6gkwsyjh6w6";
    let nsec = "nsec1vl029mgpspedva04g90vltkh6fvh240zqtv9k0t9af8935ke9laqsnlfe5";
    assert_eq!(npub_encode(&pk).checked()?, npub);
    assert_eq!(nsec_encode(&sk).checked()?.as_str(), nsec);
    assert_eq!(npub_decode(npub).checked()?, pk);
    assert_eq!(*nsec_decode(&format!("  {nsec}\n")).checked()?, sk);
    for bad in ["", "npub1", nsec, "npub180cvv07tjdrrgpa0j7j7tmnyl2yr6yr7l8j4s3evf6u64th6gkwsyjh6w7", "not a key"] {
        assert!(npub_decode(bad).is_err(), "{bad}");
    }
    assert!(nsec_decode(npub).is_err(), "a public key was taken as a secret");

    // contacts
    let bob = xonly(2)?;
    for (key, name) in [
        ([0xFF; 32], "Bob"),          // not a point on the curve
        (bob, ""),
        (bob, " Bob"),
        (bob, "Bob\nMallory"),
        (bob, "x".repeat(65).as_str()),
        (CONTACT, "Me"),              // the wallet's own key
    ] {
        assert!(matches!(core.contact_set(key, name, None), Err(CoreError::Refused(_))), "{name:?}");
    }
    assert!(core.contacts().is_empty());
    let address = core.receive_address().checked()?;
    core.contact_set(bob, "Боб", Some(address)).checked()?;
    core.contact_set(xonly(3)?, "Alice", None).checked()?;
    let list = core.contacts();
    assert_eq!(list.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Alice", "Боб"]);
    assert_eq!(((*list.get(1).checked()?).key, (*list.get(1).checked()?).address), (bob, Some(address)));
    core.contact_set(bob, "Bob", None).checked()?;
    assert_eq!(core.contacts().len(), 2);
    assert_eq!((*core.contacts().get(1).checked()?).name, "Bob");
    // the wallet cannot take a contact's key as its own
    let mut two = [0u8; 32];
    two[31] = 2;
    assert!(matches!(core.identity_import(&two, true), Err(CoreError::Refused(_))));

    // everything survives a restart
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.identity().checked()?.public, CONTACT);
    assert_eq!(*core.identity_secret().checked()?, one);
    assert_eq!(core.contacts().len(), 2);

    // 0.5.0: a check mark holds over a restart, and not over another key of one's own
    core.contact_set(bob, "Bob", Some(address)).checked()?;
    core.contact_check(&bob, true).checked()?;
    assert!(core.contacts().iter().any(|c| c.key == bob && c.checked));
    core.identity_create(true).checked()?;
    assert!(core.contacts().iter().all(|c| !c.checked));
    core.contact_check(&bob, true).checked()?;
    core.identity_import(&one, true).checked()?;
    assert!(core.contacts().iter().all(|c| !c.checked));
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert!(core.contacts().iter().all(|c| !c.checked));
    assert_eq!(*core.identity_secret().checked()?, one);

    // a delivered payment pins its contact and the identity until it is closed
    let p = core
        .send_prepare_delivery(GRIN, 0, None, false, bob, &mut |s| seal.seal(s))
        .checked()?;
    assert_eq!(seal.calls, 1);
    assert!(matches!(core.contact_remove(&bob), Err(CoreError::Refused(_))));
    assert!(matches!(core.identity_create(true), Err(CoreError::Refused(_))));
    core.contact_remove(&xonly(3)?).checked()?;
    assert_eq!(core.contact_remove(&xonly(3)?), Err(CoreError::NotFound));
    core.send_cancel(&p.op).checked()?;
    core.contact_remove(&bob).checked()?;
    let mut seal2 = Sealing::new(2);
    let r = core.send_prepare_delivery(GRIN, 0, None, false, bob, &mut |s| seal2.seal(s));
    assert_eq!(r.checked_error()?, CoreError::Refused("the recipient is not a contact"));
    core.identity_create(true).checked()?;

    // the book is bounded; changing an entry still works when it is full
    for n in 0..u32::try_from(MAX_CONTACTS).checked()? {
        core.contact_set(xonly(100 + n)?, &format!("contact {n}"), None).checked()?;
    }
    assert!(matches!(core.contact_set(xonly(999)?, "one more", None), Err(CoreError::Refused(_))));
    core.contact_set(xonly(100)?, "renamed", None).checked()?;
    assert_eq!(core.contacts().len(), MAX_CONTACTS);
    Ok(())
}

fn hex_to<const N: usize>(s: &str) -> TestResult<[u8; N]> {
    let bytes = s.as_bytes().chunks_exact(2)
        .map(|pair| -> TestResult<u8> {
            let digits = std::str::from_utf8(pair).checked()?;
            u8::from_str_radix(digits, 16).checked()
        })
        .collect::<TestResult<Vec<_>>>()?;
    bytes.try_into().checked()
}

#[test]
fn old_interrupted_invoice_returns_end_on_open_and_keep_the_signed_invoice_reserved() -> TestResult {
    use fly_paycore_store::Store;
    use fly_paycore_wallet::KIND_EVENT;
    use serde_json::json;

    let Setup { sim, mut core, .. } = funded(1, &[5 * GRIN])?;
    let mut issuer = funded(2, &[GRIN])?.core;
    let (_, i1) = issuer.invoice_issue(GRIN, None).checked()?;
    let (parent, i2) = core.invoice_pay(&i1, GRIN).checked()?;
    let (branch, index) = core.branches().peek().checked()?;
    drop(core);

    // Build an ordinary payment and its receive draft in a separate fixture.
    // Old versions recorded that same pair of frames with an invoice parent.
    let Setup { sim: template, mut core, .. } = funded(1, &[5 * GRIN])?;
    let fee = grin_core::libtx::tx_fee(1, 1, 1);
    let payment = core.send_prepare(5 * GRIN - fee, 0, None, false).checked()?;
    let reply = core.receive_draft(&payment.s1, None).checked()?;
    drop(core);
    let mut prepared = journal_event(&template, "Prepared")?.checked()?;
    prepared["branch"] = json!(branch);
    prepared["index"] = json!(index);
    prepared["invoice_return"] = json!(true);
    prepared["replaces"] = json!(parent);
    let mut draft = journal_event(&template, "Draft")?.checked()?;
    draft["branch"] = json!(branch);
    draft["index"] = json!(index + 1);

    for armed in [false, true] {
        let old = Sim::new();
        old.restore_disk(&sim.disk_image());
        old.set_guard_value(sim.guard_value());
        let mut disk = Store::open(old.dir(), old.guard(), &root(), id()).checked()?;
        let mut events = vec![json!({"Prepared": prepared}), json!({"Draft": draft})];
        if armed {
            events.push(json!({"Armed": {"op": payment.op, "s2": reply}}));
        }
        for event in events {
            disk.store.commit_sealed(KIND_EVENT, &serde_json::to_vec(&event).checked()?).checked()?;
        }
        drop(disk);
        let (mut core, report) = open(&old, 1)?;
        assert!(!report.recovered);
        assert_eq!(core.send_status(&payment.op), Some(if armed { SendStatus::Released } else { SendStatus::Cancelled }));
        assert!(core.incomings().iter().all(|(_, _, abandoned)| *abandoned));
        assert!(core.send_finalize(&payment.op, &reply).is_err());
        assert_eq!(core.invoice_pay(&i1, GRIN).checked()?, (parent, i2.clone()));
        assert_eq!(core.send_replaced_by(&parent), None);
        assert_eq!(core.send_status(&parent), Some(SendStatus::Finalized));
        assert_eq!(core.balance().reserved, 5 * GRIN);
        assert_eq!(core.signatures_made(), 0);
    }
    Ok(())
}

#[test]
fn an_authenticated_request_answer_still_has_to_pay_the_right_amount_and_addresses() -> TestResult {
    use ed25519_dalek::{Signer, SigningKey};
    use fly_paycore_wallet::request::ANSWER_PREFIX;
    use sha2::{Digest, Sha256};

    let mut payer = funded(1, &[8 * GRIN])?.core;
    let mut issuer = funded(2, &[GRIN])?.core;
    let mut third = funded(3, &[8 * GRIN])?.core;
    let (payer_key, payer_address) = payer.receive_addresses().checked()?;
    let issuer_key = issuer.receive_address().checked()?;
    let (text, id) = issuer.request_issue(2 * GRIN, &payer_address).checked()?;
    assert!(issuer.request_issue(0, &payer_address).is_err());
    assert!(issuer.request_issue(GRIN, &issuer.receive_addresses().checked()?.1).is_err());
    assert!(third.request_review(&text).is_err());
    let other_network = Sim::new();
    let other = Core::create(other_network.dir(), other_network.guard(), &root(),
        Identity { genesis: [99; 32], ..self::id() }, kc(1)?, 0, MATURITY).checked()?;
    assert!(other.request_review(&text).is_err());

    let signer = SigningKey::from_bytes(&*payer.address_secret_for_onion().checked()?);
    assert_eq!(signer.verifying_key().to_bytes(), payer_key);
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    // Each wrapper genuinely comes from the intended payer. Its contents
    // must independently satisfy the request and the standard payment proof.
    let wrap = |s1: &[u8]| {
        let digest = Sha256::new().chain_update(ANSWER_PREFIX.as_bytes()).chain_update(id).chain_update(s1).finalize();
        format!("{ANSWER_PREFIX}{text}:{}:{}", hex(&signer.sign(&digest).to_bytes()), hex(s1))
    };
    let original = issuer.journal_tail();
    let no_proof = payer.send_prepare(2 * GRIN, 0, None, false).checked()?;
    assert!(issuer.request_receive(&wrap(&no_proof.s1), None).is_err());
    payer.send_cancel(&no_proof.op).checked()?;
    let wrong_amount = payer.send_prepare_with_proof(GRIN, 0, issuer_key).checked()?;
    assert!(issuer.request_receive(&wrap(&wrong_amount.s1), None).is_err());
    payer.send_cancel(&wrong_amount.op).checked()?;
    let wrong_payee = payer.send_prepare_with_proof(2 * GRIN, 0, third.receive_address().checked()?).checked()?;
    assert!(issuer.request_receive(&wrap(&wrong_payee.s1), None).is_err());
    let wrong_payer = third.send_prepare_with_proof(2 * GRIN, 0, issuer_key).checked()?;
    assert!(issuer.request_receive(&wrap(&wrong_payer.s1), None).is_err());
    assert_eq!(issuer.journal_tail(), original);
    assert!(issuer.incomings().is_empty());
    Ok(())
}

#[test]
fn signed_requests_pin_the_payer_and_the_first_slate_across_restart() -> TestResult {
    use bech32::ToBase32;
    let Setup { sim: payer_disk, mut core, mut chain } = funded(1, &[8 * GRIN])?;
    let Setup { sim: issuer_disk, core: mut issuer, .. } = funded(2, &[GRIN])?;
    let payer_address = bech32::encode("tgrin", core.receive_address().checked()?.to_base32()).checked()?;
    let (text, id) = issuer.request_issue(2 * GRIN, &payer_address).checked()?;
    let review = core.request_review(&text).checked()?;
    assert_eq!((review.id, review.amount, review.paid_op), (id, 2 * GRIN, None));
    assert!(issuer.request_review(&text).is_err());
    let mut altered = text.clone();
    let last = altered.pop().checked()?;
    altered.push(if last == '0' { '1' } else { '0' });
    assert!(core.request_review(&altered).is_err());
    let initial = core.journal_tail();
    assert!(core.request_pay(&text, GRIN, review.fee, core.tip(), || true).is_err());
    assert!(core.request_pay(&text, 2 * GRIN, 0, core.tip(), || true).is_err());
    assert!(core.request_pay(&text, 2 * GRIN, review.fee, None, || true).is_err());
    assert!(core.request_pay(&text, 2 * GRIN, review.fee, core.tip(), || false).is_err());
    assert_eq!(core.journal_tail(), initial);

    // Two restored copies of the same payer can prepare different valid S1s.
    let backup = Sim::new();
    backup.restore_disk(&payer_disk.disk_image());
    backup.set_guard_value(payer_disk.guard_value());
    let (mut other_copy, _) = open(&backup, 1)?;
    let (op, answer, got) = core.request_pay(&text, 2 * GRIN, review.fee, core.tip(), || true).checked()?;
    assert_eq!(got, id);
    let (_, other_answer, _) = other_copy.request_pay(&text, 2 * GRIN, review.fee, other_copy.tip(), || true).checked()?;
    assert_ne!(answer, other_answer);
    let (body, encoded_slate) = answer.rsplit_once(':').checked()?;
    let (prefix, sig) = body.rsplit_once(':').checked()?;
    let bad_answer = format!("{prefix}:{}:{encoded_slate}", "00".repeat(sig.len() / 2));
    let before_receive = issuer.journal_tail();
    assert!(issuer.request_receive(&bad_answer, None).is_err());
    assert!(core.request_receive(&answer, None).is_err());
    assert_eq!(issuer.journal_tail(), before_receive);
    drop(issuer);
    let (mut issuer, _) = open(&issuer_disk, 2)?;
    let (s2, got) = issuer.request_receive(&answer, None).checked()?;
    assert_eq!(got, id);
    drop(issuer);
    let (mut issuer, _) = open(&issuer_disk, 2)?;
    let already = issuer.journal_tail();
    let incoming = issuer.incomings();
    assert_eq!(incoming.len(), 1);
    assert_eq!(issuer.request_receive(&answer, None).checked()?, (s2.clone(), id));
    assert_eq!(issuer.request_receive(&other_answer, None).checked_error()?, CoreError::Conflict);
    assert_eq!(issuer.journal_tail(), already);
    assert_eq!(issuer.incomings(), incoming);
    let fin = core.send_finalize(&op, &s2).checked()?;
    assert!(fin.payment_proof.is_some());
    chain.mine(&mut [&mut core, &mut issuer], &fin.tx)?;
    assert_eq!(core.send_status(&op), Some(SendStatus::Confirmed));
    assert_eq!(issuer.balance().spendable, 3 * GRIN);
    drop(core);
    let stored = journal_event(&payer_disk, "Prepared")?.checked()?;
    assert_eq!(stored["request"]["text"], text);
    assert_eq!(stored["request"]["signature"], answer.rsplit(':').nth(1).checked()?);
    let (mut core, _) = open(&payer_disk, 1)?;
    let already = core.journal_tail();
    assert_eq!(core.request_pay(&text, 2 * GRIN, review.fee, None, || false).checked()?, (op, answer, id));
    assert_eq!(core.request_review(&text).checked()?.paid_op, Some(op));
    assert_eq!(core.journal_tail(), already);
    Ok(())
}

#[test]
fn invoice_payment_waits_for_wallet_search() -> TestResult {
    let mut payer = funded(1, &[9 * GRIN])?.core;
    let mut issuer = funded(2, &[GRIN])?.core;
    let (_, i1) = issuer.invoice_issue(GRIN, None).checked()?;
    payer.old_search_start().checked()?;
    let before = (payer.journal_tail(), payer.balance(), payer.signatures_made());
    assert!(matches!(payer.invoice_pay(&i1, GRIN), Err(CoreError::Refused(_))));
    assert_eq!((payer.journal_tail(), payer.balance(), payer.signatures_made()), before);
    Ok(())
}

#[test]
fn a_new_sender_signature_waits_for_wallet_search() -> TestResult {
    for late in [false, true] {
        let mut payer = funded(1, &[9 * GRIN])?.core;
        let mut payee = funded(2, &[GRIN])?.core;
        let payment = if late {
            payer.send_prepare_late(GRIN, 0, None)
        } else {
            payer.send_prepare(GRIN, 0, None, false)
        }.checked()?;
        let s2 = payee.receive_draft(&payment.s1, None).checked()?;
        payer.old_search_start().checked()?;
        let before = (payer.journal_tail(), payer.balance(), payer.signatures_made());
        assert!(matches!(payer.send_finalize(&payment.op, &s2), Err(CoreError::Refused(_))));
        assert_eq!((payer.journal_tail(), payer.balance(), payer.signatures_made()), before);
    }
    Ok(())
}

/// Before an invoice is paid the wallet says what paying it takes: the
/// amount asked and the fee of the inputs it would spend. Saying so reads
/// only. Paying takes both numbers as limits: with a fee above the one
/// agreed nothing is signed. After the payment the same invoice is
/// answered with what was paid and the operation; an invoice changed under
/// the same number is a conflict, one past its cutoff is refused.
#[test]
fn an_invoice_is_reviewed_before_it_is_paid() -> TestResult {
    let Setup { mut core, .. } = funded(1, &[9 * GRIN])?;
    let mut issuer = funded(2, &[GRIN])?.core;
    let tip = core.tip_height().ok_or("payer height")?;
    let (_, bytes) = issuer.invoice_issue(2 * GRIN, None).map_err(|_| "issue")?;
    let before = (core.journal_tail(), core.balance(), core.signatures_made());

    let review = core.invoice_review(&bytes).map_err(|_| "review")?;
    assert_eq!((review.amount, review.paid), (2 * GRIN, None));
    assert!(review.fee > 0 && review.fee < GRIN / 10);
    assert_eq!((core.journal_tail(), core.balance(), core.signatures_made()), before, "a review reads only");

    // more than the wallet has, a cutoff reached: said at the review
    let mut invoice = from_json(&bytes)?;
    invoice.amount = 10 * GRIN;
    assert!(core.invoice_review(&to_json(&invoice)?).is_err());
    let mut invoice = from_json(&bytes)?;
    invoice.ttl_cutoff_height = tip;
    assert!(matches!(core.invoice_review(&to_json(&invoice)?), Err(CoreError::BadSlate(_))));
    assert_eq!((core.journal_tail(), core.balance(), core.signatures_made()), before);

    // a fee above the agreed one: nothing is signed
    let low = review.fee.checked_sub(1).ok_or("fee")?;
    assert_eq!(
        core.invoice_pay_agreed(&bytes, review.amount, low).map_err(|e| matches!(e, CoreError::Refused("the fee is higher than agreed"))),
        Err(true)
    );
    assert_eq!((core.journal_tail(), core.balance(), core.signatures_made()), before);

    // exactly what was shown
    let (op, _) = core.invoice_pay_agreed(&bytes, review.amount, review.fee).map_err(|_| "pay")?;
    assert_eq!(core.signatures_made(), 1);
    let after = (core.journal_tail(), core.balance(), core.signatures_made());
    let paid = core.invoice_review(&bytes).map_err(|_| "review of a paid one")?;
    assert_eq!((paid.amount, paid.fee, paid.paid), (review.amount, review.fee, Some(op)));
    let mut changed = from_json(&bytes)?;
    changed.amount -= 1;
    assert_eq!(core.invoice_review(&to_json(&changed)?), Err(CoreError::Conflict));
    assert_eq!((core.journal_tail(), core.balance(), core.signatures_made()), after);
    Ok(())
}

#[test]
fn invoice_cutoff_guards_new_signatures_and_preserves_signed_replies() -> TestResult {
    let Setup { mut core, mut chain, .. } = funded(1, &[9 * GRIN])?;
    let mut issuer = funded(2, &[GRIN])?.core;
    let tip = core.tip_height().ok_or("payer height")?;
    assert_eq!(issuer.tip_height(), Some(tip));
    let (id, bytes) = issuer.invoice_issue(GRIN, None).map_err(|_| "issue")?;
    let mut invoice = from_json(&bytes)?;
    let before = (core.journal_tail(), core.balance(), core.signatures_made());
    for height in [tip, tip.saturating_sub(1)] {
        invoice.ttl_cutoff_height = height;
        assert!(core.invoice_pay(&to_json(&invoice)?, GRIN).is_err());
        assert_eq!((core.journal_tail(), core.balance(), core.signatures_made()), before);
    }

    let cutoff = tip.checked_add(1).ok_or("height")?;
    invoice.ttl_cutoff_height = cutoff;
    let i1 = to_json(&invoice)?;
    let (op, i2) = core.invoice_pay(&i1, GRIN).map_err(|_| "pay before cutoff")?;
    let mut reply = from_json(&i2)?;
    assert_eq!(reply.ttl_cutoff_height, cutoff);
    reply.ttl_cutoff_height = tip;
    let before = (issuer.journal_tail(), issuer.signatures_made());
    assert!(issuer.invoice_finalize(&id, &to_json(&reply)?).is_err());
    assert_eq!((issuer.journal_tail(), issuer.signatures_made()), before);
    let fin = issuer.invoice_finalize(&id, &i2).map_err(|_| "finish before cutoff")?;

    chain.empty(&mut [&mut core, &mut issuer], 1)?;
    let before = (core.journal_tail(), issuer.journal_tail(), core.signatures_made(), issuer.signatures_made());
    assert_eq!(core.invoice_pay(&i1, GRIN).map_err(|_| "repeat I1")?, (op, i2.clone()));
    assert_eq!(issuer.invoice_finalize(&id, &i2).map_err(|_| "repeat I2")?, fin);
    assert_eq!((core.journal_tail(), issuer.journal_tail(), core.signatures_made(), issuer.signatures_made()), before);
    Ok(())
}


/// Give `seed` one output of `value` on `path`, in a new block.
fn mint_at(chain: &mut Chain, wallets: &mut [&mut C], seed: u8, path: KeyPath, value: u64) -> TestResult<Commitment> {
    let k = kc(seed)?;
    let b = ProofBuilder::new(&k);
    let key = path.to_identifier();
    let commit = k.commit(value, &key, SwitchCommitmentType::Regular).checked()?;
    let rp = proof::create(&k, &b, value, &key, SwitchCommitmentType::Regular, commit, None).checked()?;
    let mut a = Advance::default();
    chain.pos = chain.pos.checked_add(1).checked()?;
    a.outputs.push((commit, rp, chain.pos, false));
    chain.block(&mut a)?;
    for w in wallets.iter_mut() {
        w.chain_advance(&a).checked()?;
    }
    Ok(commit)
}

/// Audit item 3: two devices on one seed, or a restore from the words on a
/// clean device. Each copy opens its own random branch. Outputs another copy
/// made on its own branch do not disturb this one, and an output at an index
/// this journal already handed out does not move it either.
#[test]
fn two_devices_on_one_seed_get_different_branches() -> TestResult {
    net();
    let first = Sim::new();
    let mut a = create(&first, 1)?;
    let second = Sim::new();
    let mut b = create(&second, 1)?;
    let mut chain = Chain::new();
    chain.empty(&mut [&mut a, &mut b], 1)?;
    let a_branch = a.branches().current().checked()?;
    let b_branch = b.branches().current().checked()?;
    assert_ne!(a_branch, b_branch);
    // device A hands out index 0 of its branch; that output reaches the chain
    a.invoice_issue(GRIN, None).checked()?;
    assert_eq!(a.branches().peek(), Some((a_branch, 1)));
    mint_at(&mut chain, &mut [&mut a, &mut b], 1, KeyPath::Branch { account: 0, branch: a_branch, index: 0 }, GRIN)?;
    // both stay where they are, and B's next path is not one on the chain
    assert_eq!(a.branches().current(), Some(a_branch));
    assert_eq!(b.branches().current(), Some(b_branch));
    assert_ne!(b.branches().peek().map(|(branch, _)| branch), Some(a_branch));
    Ok(())
}

/// Audit item 3, planted collision: an output at an index of the current
/// branch that this journal has not handed out appears on the chain, as if a
/// restored copy had drawn the same branch. The wallet moves to a new branch
/// that avoids every branch on the chain, the move survives reopening, and
/// the next path is new.
#[test]
fn a_planted_output_on_the_current_branch_moves_the_wallet() -> TestResult {
    net();
    let sim = Sim::new();
    let mut b = create(&sim, 1)?;
    let mut chain = Chain::new();
    let (branch, next) = b.branches().peek().checked()?;
    let planted = KeyPath::Branch { account: 0, branch, index: next.checked_add(3).checked()? };
    mint_at(&mut chain, &mut [&mut b], 1, planted, GRIN)?;
    let moved = b.branches().current().checked()?;
    assert_ne!(moved, branch, "the branch used elsewhere is left");
    assert_eq!(b.branches().branches(), &[branch, moved]);
    assert_eq!(b.branches().peek(), Some((moved, 0)));
    // the next invoice takes its key from the new branch
    b.invoice_issue(GRIN, None).checked()?;
    assert_eq!(b.branches().peek(), Some((moved, 1)));
    drop(b);
    assert!(journal_event(&sim, "BranchMove")?.is_some());
    let (b, report) = open(&sim, 1)?;
    assert!(!report.recovered);
    assert_eq!(b.branches().current(), Some(moved), "the move is in the journal");
    Ok(())
}

/// Recheck after a restore: an open invoice whose key an output on the
/// chain already uses with another commitment is cancelled and marked, and
/// stays so after reopening. An output with exactly the invoice's
/// commitment is the payment itself and cancels nothing.
#[test]
fn an_invoice_whose_key_appears_on_chain_is_cancelled() -> TestResult {
    net();
    let sim = Sim::new();
    let mut core = create(&sim, 1)?;
    let mut chain = Chain::new();
    chain.empty(&mut [&mut core], 1)?;
    let (branch, first) = core.branches().peek().checked()?;
    let (reused, _) = core.invoice_issue(GRIN, None).checked()?;
    let (paid, _) = core.invoice_issue(GRIN, None).checked()?;
    // another copy of the seed used the first key for another amount
    mint_at(&mut chain, &mut [&mut core], 1, KeyPath::Branch { account: 0, branch, index: first }, 3 * GRIN)?;
    // the second invoice's own output: the payment, not a reuse
    let second = first.checked_add(1).checked()?;
    mint_at(&mut chain, &mut [&mut core], 1, KeyPath::Branch { account: 0, branch, index: second }, GRIN)?;
    assert!(core.incoming_key_reused(&reused));
    assert!(!core.incoming_key_reused(&paid));
    let state = |c: &C, id| c.incomings().into_iter().find(|(s, _, _)| *s == id).map(|(_, _, abandoned)| abandoned);
    assert_eq!(state(&core, reused), Some(true), "the reused invoice is cancelled");
    assert_eq!(state(&core, paid), Some(false));
    drop(core);
    let (core, _) = open(&sim, 1)?;
    assert!(core.incoming_key_reused(&reused) && !core.incoming_key_reused(&paid));
    Ok(())
}

#[test]
fn group_retry_keeps_only_missing_copies_after_restart() -> TestResult {
    net();
    let sim = Sim::new();
    let mut wallet = create(&sim, 1)?;
    let local = [7u8; 32];
    let a = wallet.identity_import(&local, false).checked()?;
    let b = create(&Sim::new(), 2)?.identity_create(false).checked()?;
    let c = create(&Sim::new(), 3)?.identity_create(false).checked()?;
    wallet.contact_set(b, "B", None).checked()?;
    wallet.contact_set(c, "C", None).checked()?;
    let hex = |key: &[u8; 32]| key.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let group = "ab".repeat(16);
    let wire = |id: &str, kind: &str, keys: &[[u8; 32]]| format!("grinsight-group 1 {}", serde_json::json!({
        "g":group, "i":id.repeat(16), "n":"Friends", "m":keys.iter().map(hex).collect::<Vec<_>>(), "k":kind, "t":"Hi"
    }));
    let first = wire("01", "", &[a, b, c]);
    let targets = vec![hex(&b), hex(&c)];
    let sent = wallet.send_group_copy(b, &first, 1, true, targets.clone(), &mut |s| Sealing::new(201).seal(s.as_bytes())).checked()?;
    drop(wallet);
    let (mut wallet, _) = open(&sim, 1)?;
    assert_eq!(wallet.group_choices()[&group]["pending"]["remaining"], serde_json::json!([hex(&c)]));
    assert_eq!(wallet.send_group_copy(b, &first, 2, false, targets, &mut |_| Err("must not seal twice".into())).checked()?, sent);
    wallet.send_group_copy(c, &first, 3, false, vec![hex(&c)], &mut |s| Sealing::new(202).seal(s.as_bytes())).checked()?;
    assert!(wallet.group_choices()[&group]["pending"].is_null());
    assert_eq!(wallet.messages(&b).len(), 1);
    assert_eq!(wallet.messages(&c).len(), 1);
    Ok(())
}

#[test]
fn paid_invoice_return_survives_reopen_and_switches_winner_on_undo() -> TestResult {
    let Setup { sim, mut core, mut chain } = funded(1, &[5 * GRIN])?;
    let mut issuer = funded(2, &[GRIN])?.core;
    let (id, i1) = issuer.invoice_issue(GRIN, None).checked()?;
    let (parent, i2) = core.invoice_pay(&i1, GRIN).checked()?;
    assert!(core.send_prepare(GRIN, 0, Some(parent), false).is_err());
    let (inputs, amount, fee) = core.invoice_return_plan(&parent).checked()?;
    assert_eq!(inputs.len(), 1);
    assert_eq!(amount + fee, 5 * GRIN);
    let tip = core.tip();
    assert!(core.invoice_return_if_current(&parent, (amount, fee), tip, || false).is_err());
    assert_eq!(core.balance().reserved, 5 * GRIN);
    let (child, returned) = core.invoice_return_if_current(&parent, (amount, fee), tip, || true).checked()?;
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.balance().reserved, 5 * GRIN);
    assert_eq!(core.pending_transactions().get(&child), Some(&returned.tx.as_slice()));
    assert!(core.invoice_return_plan(&parent).is_err());
    let original = issuer.invoice_finalize(&id, &i2).checked()?;
    let (height, pos) = (chain.height, chain.pos);
    chain.mine(&mut [&mut core], &returned.tx)?;
    assert_eq!(core.send_status(&parent), Some(SendStatus::Dead));
    assert_eq!(core.send_status(&child), Some(SendStatus::Confirmed));
    assert_eq!(core.balance().spendable, amount);
    assert_eq!(core.balance().reserved, 0);
    core.chain_rollback(height).checked()?;
    chain.height = height;
    chain.pos = pos;
    drop(core);
    let (mut core, _) = open(&sim, 1)?;
    assert_eq!(core.balance().reserved, 5 * GRIN);
    assert_eq!(core.balance().spendable, 0);
    assert_eq!(core.pending_transactions().get(&child), Some(&returned.tx.as_slice()));
    chain.mine(&mut [&mut core], &original.tx)?;
    drop(core);
    let (core, _) = open(&sim, 1)?;
    assert_eq!(core.send_status(&parent), Some(SendStatus::Confirmed));
    assert_eq!(core.send_status(&child), Some(SendStatus::Dead));
    assert_eq!(core.balance().reserved, 0);
    assert_eq!(core.balance().spendable, 4 * GRIN - core.sends().into_iter().find(|s| s.0 == parent).checked()?.3);
    assert!(core.pending_transactions().is_empty());
    Ok(())
}

/// An output that a cancelled or a contested payment of this wallet named
/// as its input, and that a transaction of another copy of the words then
/// spent, is money spent elsewhere like any other.
#[test]
fn money_spent_elsewhere_includes_inputs_of_payments_that_never_reached_a_block() -> TestResult {
    let Setup { mut core, mut chain, .. } = funded(1, &[3 * GRIN, 4 * GRIN])?;
    let mut other = funded(2, &[GRIN])?.core;
    let foreign_spend = |chain: &mut Chain, core: &mut C, commits: &[[u8; 33]]| -> TestResult<u64> {
        let mut spend = Advance::default();
        spend.inputs = commits.iter().map(|c| Commitment::from_vec(c.to_vec())).collect();
        chain.block(&mut spend)?;
        core.chain_advance(&spend).checked()?;
        Ok(chain.height)
    };
    let commit_of = |core: &C, value: u64| -> TestResult<[u8; 33]> {
        Ok(core.unspent().into_iter().find(|(_, v)| *v == value).checked()?.0)
    };
    let (three, four) = (commit_of(&core, 3 * GRIN)?, commit_of(&core, 4 * GRIN)?);

    // prepared with the 3 GRIN output, then cancelled
    let cancelled = core.send_prepare_chosen(GRIN, 0, vec![three], false, None, None).checked()?;
    core.send_cancel(&cancelled.op).checked()?;
    // signed with the 4 GRIN output, never in a block
    let signed = core.send_prepare_chosen(GRIN, 0, vec![four], false, None, None).checked()?;
    let s2 = other.receive_draft(&signed.s1, None).checked()?;
    core.send_finalize(&signed.op, &s2).checked()?;
    assert!(core.spent_elsewhere().is_empty());

    let first = foreign_spend(&mut chain, &mut core, &[three])?;
    assert_eq!(core.spent_elsewhere(), [(first, 3 * GRIN, 1)]);
    let second = foreign_spend(&mut chain, &mut core, &[four])?;
    assert_eq!(core.send_status(&signed.op), Some(SendStatus::Contested));
    assert_eq!(core.spent_elsewhere(), [(second, 4 * GRIN, 1), (first, 3 * GRIN, 1)]);
    Ok(())
}

/// Task A1.3, measurement only: how the saved state and the journal grow
/// with every completed payment, to place the ceiling the 512 MiB limit of
/// a snapshot file sets. Nothing is asserted about the sizes.
/// `cargo test --test core state_size_per_payment -- --ignored --nocapture`
#[test]
#[ignore = "measurement, prints sizes"]
fn state_size_per_payment() -> TestResult {
    const LIMIT: usize = 512 * 1024 * 1024;
    net();
    let journal = |sim: &Sim| -> usize {
        sim.file_names().iter().filter(|n| n.starts_with("journal-")).filter_map(|n| sim.file(n)).map(|b| b.len()).sum()
    };
    let top_fields = |state: &[u8]| -> TestResult<String> {
        let value: serde_json::Value = serde_json::from_slice(state).checked()?;
        let mut sizes: Vec<(usize, String)> = value.as_object().checked()?.iter()
            .map(|(k, v)| (v.to_string().len(), k.clone())).collect();
        sizes.sort();
        sizes.reverse();
        Ok(sizes.iter().take(4).map(|(n, k)| format!("{k}={n}")).collect::<Vec<_>>().join(" "))
    };
    // envelope: None - the slate is carried by hand; Some(0) - an envelope
    // the size of the slate; Some(n) - an envelope of n bytes
    for (label, envelope, payments) in [
        ("by hand", None, 60u32),
        ("to a contact, envelope as large as the slate", Some(0usize), 60),
        ("to a contact, envelope at its limit", Some(MAX_ENVELOPE_LEN), 12),
    ] {
        let (sa, sb) = (Sim::new(), Sim::new());
        let mut a = create(&sa, 1)?;
        let mut b = create(&sb, 2)?;
        let mut chain = Chain::new();
        chain.fund(&mut [&mut a], 1, &[1000 * GRIN])?;
        let mut skip = Advance::default();
        skip.height = 1;
        skip.hash = fixture_hash(1);
        b.chain_advance(&skip).checked()?;
        chain.empty(&mut [&mut a, &mut b], 1)?;
        if envelope.is_some() {
            ready(&mut a)?;
        }
        let start = (a.state_bytes().checked()?.len(), b.state_bytes().checked()?.len(), journal(&sa), journal(&sb), a.journal_frames());
        let mut half = start;
        let mut slate = 0;
        for n in 1..=payments {
            let p = match envelope {
                None => a.send_prepare(GRIN, 0, None, false).checked()?,
                Some(size) => a.send_prepare_delivery(GRIN, 0, None, false, CONTACT, &mut |s1| {
                    let mut event_id = [0u8; 32];
                    let (head, _) = event_id.split_at_mut(4);
                    head.copy_from_slice(&n.to_le_bytes());
                    Ok(Envelope { event_id, bytes: vec![0x55; if size == 0 { s1.len() } else { size }], expires_at: 1_800_000_000 })
                }).checked()?,
            };
            slate = p.s1.len();
            let s2 = b.receive_draft(&p.s1, None).checked()?;
            let fin = a.send_finalize(&p.op, &s2).checked()?;
            chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
            assert_eq!(a.send_status(&p.op), Some(SendStatus::Confirmed));
            if n == payments / 2 {
                half = (a.state_bytes().checked()?.len(), b.state_bytes().checked()?.len(), journal(&sa), journal(&sb), a.journal_frames());
            }
        }
        let (state_a, state_b) = (a.state_bytes().checked()?, b.state_bytes().checked()?);
        let end = (state_a.len(), state_b.len(), journal(&sa), journal(&sb), a.journal_frames());
        let later = usize::try_from(payments - payments / 2).checked()?;
        let per = |from: usize, to: usize| (to - from) / later;
        let (pay, get) = (per(half.0, end.0), per(half.1, end.1));
        println!("MEASURE {label}: {payments} payments, S1 {slate} bytes");
        println!("MEASURE   payer state: {} -> {} bytes, {pay} per payment (second half); ceiling {} payments", start.0, end.0, LIMIT / pay);
        println!("MEASURE   payee state: {} -> {} bytes, {get} per payment (second half); ceiling {} payments", start.1, end.1, LIMIT / get);
        println!("MEASURE   payer journal: {} bytes and {} frames per payment; payee journal: {} bytes per payment",
            per(half.2, end.2), (end.4 - half.4) / u64::try_from(later).checked()?, per(half.3, end.3));
        println!("MEASURE   payer state, largest fields: {}", top_fields(&state_a)?);
        println!("MEASURE   payee state, largest fields: {}", top_fields(&state_b)?);
        // what one record of a payment takes in the saved state
        let value: serde_json::Value = serde_json::from_slice(&state_a).checked()?;
        if let Some((_, rec)) = value.get("sends").and_then(|s| s.as_object()).and_then(|s| s.iter().next_back()) {
            let mut fields: Vec<(usize, &String)> = rec.as_object().checked()?.iter().map(|(k, v)| (v.to_string().len(), k)).collect();
            fields.sort();
            fields.reverse();
            println!("MEASURE   one payer record: {}", fields.iter().take(6).map(|(n, k)| format!("{k}={n}")).collect::<Vec<_>>().join(" "));
        }
    }
    Ok(())
}
