//! Golden journals: step 0 of the move to the standard keys `m/0/0/n`.
//!
//! `write_golden_journals` (ignored) is run once, on 0.5.2B-ref, before any
//! change to the key ledger or to the wallet state. It drives wallets through
//! the ordinary ways of paying and keeps, for each, the journal files, the tail
//! guard, the state the journal replays to and what the opened wallet shows.
//!
//! `golden_journals_open_unchanged` runs with every build after that: a
//! journal written by 0.5.2B must replay to the same state bytes, open
//! without recovery, and show the same balance, outputs and operations.
//! The only allowed addition after opening is the explicit unsigned-session
//! marker for the three known manual drafts. Replay remains byte-exact.
//! A new field of the state is therefore written only when it is not at its
//! default (`skip_serializing_if`), or an old journal would no longer match.
//!
//! The fixtures are never rewritten by the test: to make them again, delete
//! `tests/golden/` and run `write_golden_journals` on the version that is to
//! be the reference.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};
#[path = "support/signing.rs"]
mod signing;
use signing::FixtureSigning;

use fly_paycore_keys::path::KeyPath;
use fly_paycore_store::sim::Sim;
use fly_paycore_store::{GuardValue, Identity, RootKey, Store};
use fly_paycore_wallet::{Advance, Broadcast, Core, Envelope};
use grin_core::core::transaction::{Transaction, Weighting};
use grin_core::global::{self, ChainTypes};
use grin_core::libtx::proof::{self, ProofBuilder};
use grin_core::ser;
use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

type C = Core<fly_paycore_store::sim::SimDir, fly_paycore_store::sim::SimGuard, ExtKeychain>;

const MATURITY: u64 = 3;
const GRIN: u64 = 1_000_000_000;

/// Event kinds the reference journals must hold between them. A kind missing
/// here is not checked by this test; add a scenario before relying on it.
const REQUIRED_KINDS: &[&str] = &[
    "Init",
    "Recovery",
    "Prepared",
    "Draft",
    "Armed",
    "Cancelled",
    "Final",
    "Broadcast",
    "InvoicePaid",
    "InvoiceArmed",
    "InvoiceFinal",
    "ArmedLate",
    "DraftAbandon",
    "Advance",
    "Rollback",
    "Reanchor",
    "IdentitySet",
    "ContactSet",
    "ContactChecked",
    "MessageOut",
    "MessageIn",
    "Keep",
    "AutoReceive",
    "SigningSessionEnded",
];

fn net() {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
}
fn id() -> Identity {
    Identity { network: 2, genesis: [7; 32], instance: [9; 16] }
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

/// A real transport key: the x coordinate of the curve's generator.
const CONTACT: [u8; 32] = [
    0x79, 0xBE, 0x66, 0x7E, 0xF9, 0xDC, 0xBB, 0xAC, 0x55, 0xA0, 0x62, 0x95, 0xCE, 0x87, 0x0B, 0x07,
    0x02, 0x9B, 0xFC, 0xDB, 0x2D, 0xCE, 0x28, 0xD9, 0x59, 0xF2, 0x81, 0x5B, 0x16, 0xF8, 0x17, 0x98,
];

fn seal(text: &str) -> Result<Envelope, String> {
    let mut bytes = b"sealed:".to_vec();
    bytes.extend_from_slice(text.as_bytes());
    Ok(Envelope { event_id: [0x5e; 32], bytes, expires_at: 1_800_000_000 })
}

// ----- a toy chain, as in tests/core.rs ------------------------------------

fn fixture_hash(height: u64) -> [u8; 32] {
    let [low, high, ..] = height.to_le_bytes();
    let mut result = [low; 32];
    result[1] = high;
    result
}

struct Chain {
    height: u64,
    pos: u64,
    legacy: u32,
}
impl Chain {
    fn new() -> Chain {
        Chain { height: 0, pos: 0, legacy: 0 }
    }
    fn block(&mut self, a: &mut Advance) -> TestResult {
        self.height = self.height.checked_add(1).checked()?;
        a.height = self.height;
        a.hash = fixture_hash(self.height);
        Ok(())
    }
    fn fund(&mut self, wallets: &mut [&mut C], seed: u8, values: &[u64]) -> TestResult {
        let k = kc(seed)?;
        let b = ProofBuilder::new(&k);
        let mut a = Advance::default();
        for v in values {
            let key = KeyPath::Legacy { account: 0, index: self.legacy }.to_identifier();
            self.legacy = self.legacy.checked_add(1).checked()?;
            let commit = k.commit(*v, &key, SwitchCommitmentType::Regular).checked()?;
            let rp = proof::create(&k, &b, *v, &key, SwitchCommitmentType::Regular, commit, None).checked()?;
            self.pos = self.pos.checked_add(1).checked()?;
            a.outputs.push((commit, rp, self.pos, false));
        }
        self.block(&mut a)?;
        for w in wallets.iter_mut() {
            w.chain_advance(&a).checked()?;
        }
        Ok(())
    }
    fn mine(&mut self, wallets: &mut [&mut C], tx: &[u8]) -> TestResult {
        let tx: Transaction =
            ser::deserialize(&mut &tx[..], ser::ProtocolVersion::local(), ser::DeserializationMode::default())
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

/// The slate id of an S1, from its JSON.
fn slate_id(s1: &[u8]) -> TestResult<[u8; 16]> {
    let v: serde_json::Value = serde_json::from_slice(s1).checked()?;
    let text = v.get("id").and_then(|x| x.as_str()).checked()?.replace('-', "");
    let mut out = [0u8; 16];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(text.get(i * 2..i * 2 + 2).checked()?, 16).checked()?;
    }
    Ok(out)
}

// ----- fixture files -------------------------------------------------------

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("golden")
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> TestResult<Vec<u8>> {
    let s = s.trim();
    (0..s.len() / 2)
        .map(|i| Ok(u8::from_str_radix(s.get(i * 2..i * 2 + 2).checked()?, 16).checked()?))
        .collect()
}

fn guard_text(g: Option<GuardValue>) -> String {
    match g {
        Some(g) => format!("{} {}\n", g.next_seq, hex(&g.tail)),
        None => "none\n".into(),
    }
}

fn guard_parse(s: &str) -> TestResult<Option<GuardValue>> {
    let s = s.trim();
    if s == "none" {
        return Ok(None);
    }
    let (seq, tail) = s.split_once(' ').checked()?;
    Ok(Some(GuardValue { next_seq: seq.parse().checked()?, tail: unhex(tail)?.try_into().checked()? }))
}

/// A copy of the simulated disk and guard, for one look at it.
fn copy(sim: &Sim) -> Sim {
    let c = Sim::new();
    c.restore_disk(&sim.disk_image());
    c.set_guard_value(sim.guard_value());
    c
}

/// What the opened wallet shows: balance, unspent outputs, tip, operations,
/// branches. The branch line is spelt out, not `Debug`, so that a field
/// added later does not change it; the counter of standard paths is shown
/// only once it is known (an old journal never has one).
fn view(c: &C) -> String {
    let b = c.branches();
    let mut branches = format!("BranchState {{ branches: {:?}, next_index: {}", b.branches(), b.next_index());
    if let Some(n) = b.legacy_next() {
        branches.push_str(&format!(", legacy_next: {n}"));
    }
    format!(
        "balance {:?}\nunspent {:?}\ntip {:?}\nsends {:?}\nincomings {:?}\nbranches {} }}\n",
        c.balance(),
        c.unspent().iter().map(|(k, v)| (hex(k), *v)).collect::<Vec<_>>(),
        c.tip(),
        c.sends(),
        c.incomings(),
        branches,
    )
}

/// Names of the events in the journal frames after the last snapshot.
fn kinds(sim: &Sim) -> TestResult<Vec<String>> {
    let opened = Store::open(sim.dir(), sim.guard(), &root(), id()).checked()?;
    let mut out = vec![];
    for f in &opened.frames {
        let v: serde_json::Value = serde_json::from_slice(&f.body).checked()?;
        let name = match &v {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Object(m) => m.keys().next().checked()?.clone(),
            _ => return Err("frame body is not an event".into()),
        };
        out.push(name);
    }
    Ok(out)
}

/// What a wallet journal turns into when opened by this build.
struct Seen {
    replay: Vec<u8>,
    opened: Vec<u8>,
    report: String,
    view: String,
}

fn look(sim: &Sim, seed: u8) -> TestResult<Seen> {
    net();
    let c = copy(sim);
    let replay = C::replay_state(c.dir(), c.guard(), &root(), id()).checked()?;
    let c = copy(sim);
    let (core, report) = open(&c, seed)?;
    Ok(Seen {
        replay,
        opened: core.state_bytes().checked()?,
        report: format!("guard {:?} recovered {}\n", report.guard, report.recovered),
        view: view(&core),
    })
}

fn save(name: &str, sim: &Sim, seed: u8) -> TestResult {
    let dir = golden_dir().join(name);
    let disk = dir.join("disk");
    fs::create_dir_all(&disk).checked()?;
    for f in sim.file_names() {
        fs::write(disk.join(&f), sim.file(&f).checked()?).checked()?;
    }
    fs::write(dir.join("guard.txt"), guard_text(sim.guard_value())).checked()?;
    fs::write(dir.join("seed.txt"), format!("{seed}\n")).checked()?;
    fs::write(dir.join("kinds.txt"), kinds(&copy(sim))?.join("\n") + "\n").checked()?;
    let seen = look(sim, seed)?;
    // no recovery, or opening would write a random branch; a guard behind
    // the journal (plain frames after the last sealed one) is caught up
    assert!(seen.report.ends_with("recovered false\n"), "{name}: {}", seen.report);
    fs::write(dir.join("replay.json"), &seen.replay).checked()?;
    fs::write(dir.join("opened.json"), &seen.opened).checked()?;
    fs::write(dir.join("report.txt"), &seen.report).checked()?;
    fs::write(dir.join("view.txt"), &seen.view).checked()?;
    Ok(())
}

fn load(dir: &Path) -> TestResult<(Sim, u8)> {
    let sim = Sim::new();
    for e in fs::read_dir(dir.join("disk")).checked()? {
        let e = e.checked()?;
        let name = e.file_name().into_string().map_err(|_| "file name")?;
        sim.set_file(&name, &fs::read(e.path()).checked()?);
    }
    sim.set_guard_value(guard_parse(&fs::read_to_string(dir.join("guard.txt")).checked()?)?);
    let seed = fs::read_to_string(dir.join("seed.txt")).checked()?.trim().parse().checked()?;
    Ok((sim, seed))
}

// ----- scenarios -----------------------------------------------------------

/// Payer and payee: messages, contacts, marks, an ordinary send, an invoice
/// both ways of signing, a late-locked send, a cancel, an abandoned draft, a
/// rollback, and an operation left open (opening ends its session).
fn payer_and_payee() -> TestResult<(Sim, Sim)> {
    net();
    let (sa, sb) = (Sim::new(), Sim::new());
    let mut a = create(&sa, 1)?;
    let mut b = create(&sb, 2)?;
    let mut chain = Chain::new();
    chain.fund(&mut [&mut a, &mut b], 1, &[5 * GRIN, 3 * GRIN, 2 * GRIN])?;
    chain.empty(&mut [&mut a, &mut b], MATURITY)?;

    a.identity_create(false).checked()?;
    let address = ed25519_dalek::SigningKey::from_bytes(&[3; 32]).verifying_key().to_bytes();
    a.contact_set(CONTACT, "Bob", Some(address)).checked()?;
    a.contact_check(&CONTACT, true).checked()?;
    a.send_with_group_choice(CONTACT, "hello", 8, false, &mut |t| seal(t)).checked()?;
    assert!(a.message_received(CONTACT, [9; 32], "hi", 10).checked()?);
    a.set_auto_receive(true, true).checked()?;
    b.set_auto_receive(false, false).checked()?;
    let two: [u8; 33] = a.outputs().iter().find(|o| o.value == 2 * GRIN).checked()?.commit.clone().try_into().checked()?;
    a.output_keep(&two, true).checked()?;

    // an ordinary send, broadcast, mined
    let p = a.send_prepare(GRIN, 0, None, false).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    a.send_broadcast_result(&p.op, Broadcast::Unknown).checked()?;
    a.send_broadcast_result(&p.op, Broadcast::Accepted).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    chain.empty(&mut [&mut a, &mut b], MATURITY)?;

    // an invoice from the payee
    let (sid, i1) = b.invoice_issue(GRIN / 2, None).checked()?;
    let tip = a.tip();
    let (_, i2) = a.invoice_pay_agreed_if_current(&i1, GRIN / 2, u64::MAX, tip, || true).checked()?;
    let inv = b.invoice_finalize(&sid, &i2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &inv.tx)?;
    chain.empty(&mut [&mut a, &mut b], MATURITY)?;

    // a late-locked send
    let p = a.send_prepare_late(GRIN / 4, 0, None).checked()?;
    let s2 = b.receive_draft(&p.s1, None).checked()?;
    let fin = a.send_finalize(&p.op, &s2).checked()?;
    chain.mine(&mut [&mut a, &mut b], &fin.tx)?;
    chain.empty(&mut [&mut a, &mut b], 2)?;

    // a cancelled send, and a draft the payee gives up
    let p = a.send_prepare(GRIN / 8, 0, None, false).checked()?;
    a.send_cancel(&p.op).checked()?;
    let p = a.send_prepare(GRIN / 16, 0, None, false).checked()?;
    b.receive_draft(&p.s1, None).checked()?;
    b.draft_abandon(&slate_id(&p.s1)?).checked()?;
    a.send_cancel(&p.op).checked()?;

    // a block taken back and the chain going on
    let back = chain.height.checked_sub(1).checked()?;
    a.chain_rollback(back).checked()?;
    b.chain_rollback(back).checked()?;
    chain.height = back;
    chain.empty(&mut [&mut a, &mut b], 2)?;

    a.output_keep(&two, false).checked()?;
    // left open: opening the journal ends its signing session
    a.send_prepare(GRIN / 32, 0, None, false).checked()?;
    Ok((sa, sb))
}

/// A journal restored from an older copy while the guard went on: opening
/// it opens a new branch (Recovery), and a payment follows on that branch.
fn restored() -> TestResult<Sim> {
    net();
    let sim = Sim::new();
    let mut c = create(&sim, 3)?;
    let mut chain = Chain::new();
    chain.fund(&mut [&mut c], 3, &[4 * GRIN])?;
    chain.empty(&mut [&mut c], MATURITY)?;
    let image = sim.disk_image();
    let p = c.send_prepare(GRIN, 0, None, false).checked()?;
    c.send_cancel(&p.op).checked()?;
    drop(c);
    sim.restore_disk(&image);
    let (mut c, report) = open(&sim, 3)?;
    assert!(report.recovered);
    c.send_prepare(GRIN, 0, None, false).checked()?;
    drop(c);
    // opened again with that send unanswered: its signing session ends
    let (c, report) = open(&sim, 3)?;
    assert!(!report.recovered);
    drop(c);
    Ok(sim)
}

/// A gap in the blocks with a marked output. The gap itself starts the
/// search for old outputs, so the journal holds no `OldSearch` frame.
fn gap() -> TestResult<Sim> {
    net();
    let sim = Sim::new();
    let mut c = create(&sim, 4)?;
    let mut chain = Chain::new();
    chain.fund(&mut [&mut c], 4, &[5 * GRIN, 3 * GRIN])?;
    chain.empty(&mut [&mut c], MATURITY)?;
    let five: [u8; 33] = c.outputs().iter().find(|o| o.value == 5 * GRIN).checked()?.commit.clone().try_into().checked()?;
    c.output_keep(&five, true).checked()?;
    c.chain_reanchor(chain.height + 50, [0xAA; 32]).checked()?;
    if c.old_search().is_none() {
        c.old_search_start().checked()?;
    }
    Ok(sim)
}

/// The payer's journal folded into a snapshot, with frames after it.
fn snapshot_of(sim: &Sim, seed: u8) -> TestResult<Sim> {
    let s = copy(sim);
    let (mut c, _) = open(&s, seed)?;
    c.checkpoint(None).checked()?;
    c.message_received(CONTACT, [8; 32], "after the snapshot", 20).checked()?;
    Ok(s)
}

#[test]
#[ignore = "writes tests/golden; run once on the reference version"]
fn write_golden_journals() -> TestResult {
    if golden_dir().exists() {
        return Err(format!("{} exists: the reference journals are never rewritten", golden_dir().display()).into());
    }
    let (payer, payee) = payer_and_payee()?;
    save("payer", &payer, 1)?;
    save("payee", &payee, 2)?;
    save("payer-snapshot", &snapshot_of(&payer, 1)?, 1)?;
    save("restored", &restored()?, 3)?;
    save("gap", &gap()?, 4)?;
    Ok(())
}

/// A journal event ending an unsigned draft now records that fact. The
/// payer writes the event on first open, restored replays an existing
/// event, and the old snapshot must never infer a missing event.
/// Preserve the exact bytes and order of every pre-existing field, including
/// the lock. Never infer this marker from a recovery lock in product code.
fn expected_state(name: &str, opened: bool, bytes: Vec<u8>) -> TestResult<Vec<u8>> {
    if !(name == "restored" || (opened && name == "payer")) {
        return Ok(bytes);
    }
    let original = String::from_utf8(bytes).checked()?;
    let position = r#""session_expired":true,"inputs":"#;
    assert_eq!(original.matches(position).count(), 1, "{name}: changed reference draft");
    Ok(original.replacen(position, r#""session_expired":true,"ended_unsigned":true,"inputs":"#, 1).into_bytes())
}

#[test]
fn golden_journals_open_unchanged() -> TestResult {
    let root_dir = golden_dir();
    if !root_dir.exists() {
        return Err("tests/golden is missing: run write_golden_journals on 0.5.2B-ref first".into());
    }
    let mut names = vec![];
    for e in fs::read_dir(&root_dir).checked()? {
        let path = e.checked()?.path();
        if path.is_dir() {
            names.push(path);
        }
    }
    names.sort();
    assert!(!names.is_empty(), "no reference journals");
    let mut all_kinds = BTreeSet::new();
    for dir in &names {
        let name = dir.file_name().checked()?.to_string_lossy().into_owned();
        let (sim, seed) = load(dir)?;
        let seen = look(&sim, seed)?;
        let read = |f: &str| fs::read(dir.join(f));
        assert!(seen.replay == expected_state(&name, false, read("replay.json").checked()?)?, "{name}: the journal replays to another state");
        assert_eq!(seen.report, String::from_utf8(read("report.txt").checked()?).checked()?, "{name}: open report");
        assert!(seen.opened == expected_state(&name, true, read("opened.json").checked()?)?, "{name}: the opened wallet has another state");
        assert_eq!(seen.view, String::from_utf8(read("view.txt").checked()?).checked()?, "{name}: what the wallet shows");
        for k in fs::read_to_string(dir.join("kinds.txt")).checked()?.lines() {
            all_kinds.insert(k.to_owned());
        }
    }
    let missing: Vec<_> = REQUIRED_KINDS.iter().filter(|k| !all_kinds.contains(**k)).collect();
    assert!(missing.is_empty(), "event kinds without a reference journal: {missing:?}");
    Ok(())
}
