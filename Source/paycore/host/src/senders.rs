//! Who a payment came from: the contact whose delivery brought it.
//!
//! The wallet's own record of an incoming payment names no sender, and a
//! payment taken by unattended receive leaves no record at all. This service
//! keeps a note of its own, in a file beside the wallet: the payment and the
//! transport key of the contact that delivered it. The note is for showing
//! the payment in the conversation with that contact. It moves no money, it
//! is not part of the wallet's state, and the 24 words do not bring it back.
use crate::module_file::ModuleFile;
use crate::profile::{is_lower_hex, Secrets};
use crate::session::Places;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const DOMAIN: &[u8] = b"GrinSight payment senders v1";
const OUTPUT_DOMAIN: &[u8] = b"GrinSight automatic reply outputs v1";
const MAX_STORE: usize = 1024 * 1024;
/// The newest notes are kept; an older one leaves when the list is full.
const MAX_KEPT: usize = 4000;
/// Payments shown to the owner and not answered yet, by their message.
const MAX_WAITING: usize = 256;

/// One payment a contact delivered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Got {
    slate_id: String,
    from: String,
    amount: String,
    /// When this wallet answered it, seconds of the device's clock.
    at: u64,
    /// Answered by unattended receive: the wallet has no record of it.
    auto: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    #[serde(default)]
    got: Vec<Got>,
}

/// Local evidence for an unattended S2, including a sealed reply awaiting
/// delivery. Keep this outside Saved so older versions can read sender notes.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AutoOutput {
    id: String,
    note: Got,
    commit: String,
    pending: bool,
    /// Confirmed network time only. The device timestamp in Got is for display.
    since: Option<u64>,
}

pub(super) struct Service {
    file: Option<ModuleFile>,
    saved: Saved,
    waiting: BTreeMap<String, Got>,
    output_file: Option<ModuleFile>,
    outputs: Vec<AutoOutput>,
    /// Replies whose money had not come when the wallet last had a time it
    /// trusts, by payment, and whether they had waited too long. For showing
    /// only, and of this run.
    late: BTreeMap<String, bool>,
}

pub(super) fn directory(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("senders-{}", hex::encode(instance)))
}

fn amount(text: &str) -> bool {
    !text.is_empty() && text.len() <= 20 && text.bytes().all(|c| c.is_ascii_digit()) && text != "0"
}

/// The payment an event of the wallet's round speaks of, and its message.
fn payment(event: &Value, auto: bool, at: u64) -> Option<(String, Got)> {
    let field = |name: &str| event.get(name).and_then(Value::as_str);
    let (id, from, slate_id, sum) = (field("id")?, field("from")?, field("slate_id")?, field("amount")?);
    if !is_lower_hex(id, 64) || !is_lower_hex(from, 64) || !is_lower_hex(slate_id, 32) || !amount(sum) {
        return None;
    }
    Some((id.to_owned(), Got { slate_id: slate_id.to_owned(), from: from.to_owned(), amount: sum.to_owned(), at, auto }))
}

/// An unattended receipt has no wallet payment row. Bind its note to the
/// observed output, never to another payment of the same amount.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    slate_id: String,
    contact: String,
    at: u64,
    commit: String,
    amount: u64,
}

pub(crate) fn validate_receipts(notes: &[Receipt], wallet: &fly_paycore_wallet::transfer::WalletSnapshot) -> Result<(), String> {
    let mut found: BTreeMap<_, _> = wallet.unrecorded.iter().filter(|o| !o.coinbase && o.height > 0)
        .map(|o| (o.commit.as_str(), o.amount)).collect();
    let mut ids = std::collections::BTreeSet::new();
    if notes.len() > MAX_KEPT + MAX_WAITING || notes.iter().any(|note| {
        !is_lower_hex(&note.slate_id, 32) || !is_lower_hex(&note.contact, 64) || !ids.insert(&note.slate_id)
            || found.remove(note.commit.as_str()) != Some(note.amount)
    }) { return Err("invalid:senders".into()); }
    Ok(())
}

impl Service {
    pub(super) fn complete_transfer(&self, wallet: &mut fly_paycore_wallet::transfer::WalletSnapshot, now: Option<u64>)
        -> Result<Vec<Receipt>, String>
    {
        let invalid = "invalid:senders";
        if self.file.is_none() || self.output_file.is_none() { return Err(invalid.into()); }
        self.name_senders(wallet)?;
        self.receipts(wallet, now)
    }

    /// When and from whom a payment taken by hand came: the wallet does not know it.
    pub(super) fn name_senders(&self, wallet: &mut fly_paycore_wallet::transfer::WalletSnapshot) -> Result<(), String> {
        let invalid = "invalid:senders";
        let manual: BTreeMap<_, _> = self.saved.got.iter().filter(|n| !n.auto)
            .map(|n| (n.slate_id.as_str(), n)).collect();
        for payment in wallet.payments.iter_mut().filter(|p| p.incoming) {
            let Some(note) = manual.get(payment.slate_id.as_str()) else { continue };
            if note.amount.parse::<u64>().ok() != Some(payment.amount)
                || payment.contact.as_ref().is_some_and(|c| c != &note.from)
            { return Err(invalid.into()); }
            payment.at.get_or_insert(note.at);
            payment.contact.get_or_insert_with(|| note.from.clone());
        }
        Ok(())
    }

    fn receipts(&self, wallet: &fly_paycore_wallet::transfer::WalletSnapshot, now: Option<u64>) -> Result<Vec<Receipt>, String> {
        let invalid = "invalid:senders";
        let observed: BTreeMap<_, _> = wallet.unrecorded.iter().filter(|o| !o.coinbase && o.height > 0)
            .map(|o| (o.commit.as_str(), o.amount)).collect();
        let mut receipts = Vec::new();
        for out in &self.outputs {
            let note = &out.note;
            let amount = note.amount.parse::<u64>().map_err(|_| invalid)?;
            let came = observed.get(out.commit.as_str()) == Some(&amount);
            // Never paid within the week a payment may take: only the name of
            // its sender stays behind. If it is paid after all, it is found.
            // A reply nobody confirmed has no start of its own: its note has.
            let since = out.since.or(out.pending.then_some(note.at));
            if !came && now.zip(since).is_some_and(|(now, since)|
                now.saturating_sub(since) >= fly_paycore_wallet::DRAFT_TTL_SECS) { continue; }
            if !came {
                return Err(format!("payment:{}", note.slate_id));
            }
            receipts.push(Receipt { slate_id: note.slate_id.clone(), contact: note.from.clone(),
                at: note.at, commit: out.commit.clone(), amount });
        }
        Ok(receipts)
    }

    pub(super) fn new(places: &Places, secrets: &Secrets) -> Self {
        Self::open(directory(&places.profile, &secrets.instance), &secrets.root)
    }

    fn open(directory: PathBuf, root: &[u8; 32]) -> Self {
        let file = ModuleFile::new(directory, root, DOMAIN, MAX_STORE).ok();
        // a file that cannot be read is left alone: nothing is written over it
        let loaded = file.as_ref().map(|file| file.load::<Saved>());
        let (file, saved) = match loaded {
            Some(Ok(saved)) => (file, saved),
            _ => (None, Saved::default()),
        };
        let output_file = file.as_ref().and_then(|file| {
            ModuleFile::new(file.directory().join("auto-outputs"), root, OUTPUT_DOMAIN, 2 * MAX_STORE).ok()
        });
        let (output_file, outputs) = match output_file.as_ref().map(|file| file.load::<Vec<AutoOutput>>()) {
            Some(Ok(outputs)) => (output_file, outputs),
            _ => (None, Vec::new()),
        };
        Self { file, saved, waiting: BTreeMap::new(), output_file, outputs, late: BTreeMap::new() }
    }

    /// A notification of the wallet's own round, before the interface sees it.
    #[cfg(test)]
    fn observe(&mut self, note: &str, now: u64) {
        let Ok(note) = serde_json::from_str::<Value>(note) else { return };
        if note.get("method").and_then(Value::as_str) != Some("paycore.event") {
            return;
        }
        let Some(params) = note.get("params") else { return };
        if params.get("source").and_then(Value::as_str) != Some("events") {
            return;
        }
        let Some(event) = params.get("event") else { return };
        self.observe_event(event, now);
    }

    pub(super) fn observe_event(&mut self, event: &Value, now: u64) {
        match event.get("kind").and_then(Value::as_str) {
            // shown to the owner: noted when the owner's reply has gone back
            Some("needs_approval") => {
                if let Some((id, got)) = payment(event, false, now) {
                    if !self.waiting.contains_key(&id) && self.waiting.len() >= MAX_WAITING {
                        // Room is made at the cost of whoever holds the most
                        // notes: the oldest of theirs leaves, nobody else's.
                        let mut held = BTreeMap::<&str, usize>::new();
                        for kept in self.waiting.values() {
                            let count = held.entry(kept.from.as_str()).or_default();
                            *count = count.saturating_add(1);
                        }
                        let most = held.into_iter().max_by_key(|(_, count)| *count).map(|(from, _)| from.to_owned());
                        let oldest = self.waiting.iter()
                            .filter(|(_, kept)| Some(&kept.from) == most.as_ref())
                            .min_by_key(|(_, kept)| kept.at)
                            .map(|(id, _)| id.clone());
                        if let Some(oldest) = oldest {
                            self.waiting.remove(&oldest);
                        }
                    }
                    self.waiting.insert(id, got);
                }
            }
            // A stored envelope is retried without building another output.
            // It is not shown in the conversation until a relay accepts it.
            Some("reply_pending") if event.get("stored").and_then(Value::as_bool) == Some(true) => {
                if let Some((id, got)) = payment(event, true, now) {
                    self.link_output(event, id, &got, true);
                }
            }
            // A background receipt may settle a saved manual reply, including
            // after restart. The bridge checks the durable draft for this S1.
            Some("payment_answered") => {
                if let Some((id, mut got)) = payment(event, true, now) {
                    let waiting = self.waiting.remove(&id);
                    got.auto = event.get("auto").and_then(Value::as_bool)
                        .unwrap_or_else(|| !waiting.is_some_and(|prior| prior.slate_id == got.slate_id && prior.from == got.from));
                    if got.auto {
                        self.link_output(event, id, &got, false);
                    }
                    self.keep(got);
                }
            }
            _ => {}
        }
    }

    fn link_output(&mut self, event: &Value, id: String, got: &Got, pending: bool) {
        let Some(file) = &self.output_file else { return };
        if self.saved.got.iter().any(|old| old.slate_id == got.slate_id) {
            return;
        }
        let since = event.get("reply_time").and_then(Value::as_u64).filter(|&t| t != 0);
        if let Some(saved) = self.outputs.iter_mut().find(|out| out.id == id) {
            if pending || !saved.pending || saved.note.from != got.from
                || saved.note.slate_id != got.slate_id || saved.note.amount != got.amount
                || event.get("auto_output").is_some_and(|c| c.as_str() != Some(saved.commit.as_str()))
            {
                return;
            }
            saved.pending = false;
            saved.note.at = got.at;
            saved.since = since;
        } else {
            let Some(commit) = event.get("auto_output").and_then(Value::as_str).filter(|c| is_lower_hex(c, 66))
                else { return };
            self.outputs.push(AutoOutput { id, note: got.clone(), commit: commit.to_owned(), pending, since });
            let extra = self.outputs.len().saturating_sub(MAX_KEPT + MAX_WAITING);
            self.outputs.drain(..extra);
        }
        // Losing this optional evidence must never turn an answer into a payment.
        let _ = file.save(&self.outputs);
    }

    /// The owner's reply to a delivered payment (`paycore.delivery.reply`)
    /// and what the wallet answered to the request.
    pub(super) fn replied(&mut self, params: &str, response: &str, now: u64) {
        let sent = serde_json::from_str::<Value>(response).ok()
            .and_then(|reply| reply.get("result")?.get("sent")?.as_bool()) == Some(true);
        if !sent {
            return;
        }
        let Some(id) = serde_json::from_str::<Value>(params).ok()
            .and_then(|params| params.get("id")?.as_str().map(str::to_owned)) else { return };
        if let Some(mut got) = self.waiting.remove(&id) {
            got.at = now;
            self.keep(got);
        }
    }

    fn keep(&mut self, got: Got) {
        if self.saved.got.iter().any(|kept| kept.slate_id == got.slate_id) {
            return;
        }
        let Some(file) = &self.file else { return };
        self.saved.got.push(got);
        let extra = self.saved.got.len().saturating_sub(MAX_KEPT);
        self.saved.got.drain(..extra);
        // not written: the note is lost with this run, and the wallet is as it was
        if file.save(&self.saved).is_err() {
            self.saved.got.pop();
        }
    }

    /// `paycore.history` with the senders: `from` on the incoming payments
    /// the wallet has a record of, and the list of every noted payment.
    pub(super) fn decorate_history(&mut self, raw: &str) -> Option<String> {
        if self.saved.got.is_empty() {
            return None;
        }
        let mut data: Value = serde_json::from_str(raw).ok()?;
        let result = data.get_mut("result")?.as_object_mut()?;
        if let Some(entries) = result.get_mut("incoming").and_then(Value::as_array_mut) {
            for entry in entries {
                let from = entry.get("slate_id").and_then(Value::as_str)
                    .and_then(|id| self.saved.got.iter().find(|got| !got.auto && got.slate_id == id))
                    .map(|got| got.from.clone());
                if let (Some(from), Some(fields)) = (from, entry.as_object_mut()) {
                    fields.insert("from".into(), Value::String(from));
                }
            }
        }
        let mut notes = serde_json::to_value(&self.saved.got).ok()?;
        // The bridge supplies this clock only for current, fully searched history.
        let now = result.get("receipt_time").and_then(Value::as_u64).filter(|&t| t != 0);
        if let (Some(tip), Some(found)) = (
            result.get("tip_height").and_then(Value::as_u64),
            result.get("found").and_then(Value::as_array),
        ) {
            self.match_outputs(notes.as_array_mut()?, found, tip, now);
        }
        result.insert("received_from".into(), notes);
        // What is left as automatic came from nobody the wallet knows: a payout.
        // Notes older than the list of outputs name only a sum: each takes the
        // oldest money of that sum. This is for the list of payouts, no proof.
        let mut unlinked: Vec<&str> = self.saved.got.iter()
            .filter(|got| got.auto && !self.outputs.iter().any(|out| out.note.slate_id == got.slate_id))
            .map(|got| got.amount.as_str()).collect();
        for coin in result.get_mut("found").and_then(Value::as_array_mut).into_iter().flatten().rev() {
            if coin.get("automatic").and_then(Value::as_bool) != Some(true) { continue; }
            // the very output of a reply names its contact; a sum alone names nobody
            let from = coin.get("commit").and_then(Value::as_str)
                .and_then(|commit| self.outputs.iter().find(|out| out.commit == commit)).map(|out| out.note.from.clone());
            let noted = if from.is_some() { None } else {
                coin.get("amount").and_then(Value::as_str).and_then(|sum| unlinked.iter().position(|noted| *noted == sum))
            };
            if let Some(at) = noted { unlinked.swap_remove(at); }
            let of_contact = from.is_some() || noted.is_some();
            if let (true, Some(fields)) = (of_contact, coin.as_object_mut()) {
                fields.insert("automatic".into(), false.into());
                if let Some(from) = from { fields.insert("from".into(), from.into()); }
            }
        }
        Some(data.to_string())
    }

    /// Recompute on every snapshot, before history pagination. An output already
    /// spent still proves receipt, and a rollback removes that evidence again.
    ///
    /// Without a time to trust, which is so for a moment with every block, the
    /// state goes under another name: `auto_last`, what may still be shown.
    fn match_outputs(&mut self, notes: &mut [Value], found: &[Value], tip: u64, now: Option<u64>) {
        let name = if now.is_some() { "auto_state" } else { "auto_last" };
        let mut started = false;
        for out in &mut self.outputs {
            if let (false, None, Some(now)) = (out.pending, out.since, now) {
                // A reply without a trusted clock starts its wait conservatively.
                out.since = Some(now);
                started = true;
            }
        }
        if started {
            if let Some(file) = &self.output_file { let _ = file.save(&self.outputs); }
        }
        let sent: BTreeMap<_, _> = self.outputs.iter().filter(|out| !out.pending)
            .map(|out| (out.note.slate_id.as_str(), out)).collect();
        let mut wanted = BTreeMap::new();
        for (note, row) in self.saved.got.iter().zip(notes) {
            let Some(out) = sent.get(note.slate_id.as_str()).filter(|out| &out.note == note) else { continue };
            let late = match now {
                Some(now) => {
                    let late = out.since.is_some_and(|start| now.saturating_sub(start) >= fly_paycore_wallet::DRAFT_TTL_SECS);
                    self.late.insert(note.slate_id.clone(), late);
                    late
                }
                None => self.late.get(&note.slate_id).copied().unwrap_or_default(),
            };
            // not said to be missing while nobody has looked: only what was found is told
            let known = now.is_some() || self.late.contains_key(&note.slate_id);
            if let Some(fields) = row.as_object_mut() {
                if known { fields.insert(name.into(), if late { "expired" } else { "waiting" }.into()); }
                wanted.insert((out.commit.as_str(), note.amount.as_str()), fields);
            }
        }
        if wanted.is_empty() { return; }
        for coin in found {
            let (Some(commit), Some(amount), Some(height), Some(by_search), Some(false)) = (
                coin.get("commit").and_then(Value::as_str),
                coin.get("amount").and_then(Value::as_str),
                coin.get("height").and_then(Value::as_u64),
                coin.get("by_search").and_then(Value::as_bool),
                coin.get("coinbase").and_then(Value::as_bool),
            ) else { continue };
            if height == 0 || height > tip { continue; }
            if let Some(fields) = wanted.remove(&(commit, amount)) {
                if let Some(slate) = fields.get("slate_id").and_then(Value::as_str) { self.late.remove(slate); }
                fields.insert(name.into(), "observed".into());
                fields.insert("settled".into(), (coin.get("settled").and_then(Value::as_bool) == Some(true)).into());
                fields.insert("output_height".into(), height.into());
                fields.insert("by_search".into(), by_search.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type Checked<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn event(kind: &str, id: u8, from: u8, slate: u8, amount: &str) -> String {
        json!({"jsonrpc": "2.0", "method": "paycore.event", "params": {"source": "events", "event": {
            "kind": kind, "id": format!("{id:02x}").repeat(32), "from": format!("{from:02x}").repeat(32),
            "slate_id": format!("{slate:02x}").repeat(16), "amount": amount, "slate": "BEGINSLATEPACK."}}}).to_string()
    }

    fn reply(id: u8) -> String {
        json!({"id": format!("{id:02x}").repeat(32), "slate": "BEGINSLATEPACK."}).to_string()
    }

    fn history() -> String {
        json!({"jsonrpc": "2.0", "id": 1, "result": {"sends": [], "found": [], "incoming": [
            {"slate_id": "07".repeat(16), "amount": "1000000000"},
            {"slate_id": "09".repeat(16), "amount": "5"}]}}).to_string()
    }

    fn auto_event(pending: bool, output: Option<&str>, time: Option<u64>) -> Checked<String> {
        let kind = if pending { "reply_pending" } else { "payment_answered" };
        let mut note: Value = serde_json::from_str(&event(kind, 1, 0xaa, 7, "250"))?;
        let fields = note.pointer_mut("/params/event").and_then(Value::as_object_mut).ok_or("no event")?;
        fields.insert("stored".into(), json!(true));
        fields.insert("auto".into(), json!(true));
        fields.insert("reply_time".into(), json!(time));
        if let Some(commit) = output { fields.insert("auto_output".into(), json!(commit)); }
        Ok(note.to_string())
    }

    fn auto_row(service: &mut Service, now: Option<u64>, coins: Value) -> Checked<Value> {
        let raw = json!({"result": {"found": coins, "tip_height": 120, "receipt_time": now,
            "incoming": [{"slate_id": "07".repeat(16), "amount": "250", "kernel_height": 100}] }});
        let snapshot: Value = serde_json::from_str(&service.decorate_history(&raw.to_string()).ok_or("no history")?)?;
        assert!(snapshot.pointer("/result/incoming/0/from").is_none(), "a matching slate is not the automatic reply");
        snapshot.pointer("/result/received_from/0").cloned().ok_or_else(|| "missing sender".into())
    }

    #[test]
    fn the_automatic_payment_of_a_contact_is_no_payout() -> Checked {
        let home = tempfile::tempdir()?;
        let mut service = Service::open(home.path().join("senders"), &[5u8; 32]);
        let commit = "08".repeat(33);
        service.observe(&auto_event(false, Some(&commit), Some(80))?, 80);
        let raw = json!({"result": {"tip_height": 120, "receipt_time": 90, "incoming": [], "found": [
            {"commit": commit, "amount": "250", "height": 100, "by_search": false, "coinbase": false, "automatic": true},
            {"commit": "09".repeat(33), "amount": "51", "height": 101, "by_search": false, "coinbase": false, "automatic": true}]}});
        let told: Value = serde_json::from_str(&service.decorate_history(&raw.to_string()).ok_or("no history")?)?;
        assert_eq!(told.pointer("/result/found/0/automatic"), Some(&json!(false)));
        assert_eq!(told.pointer("/result/found/1/automatic"), Some(&json!(true)));
        assert_eq!((told.pointer("/result/found/0/from"), told.pointer("/result/found/1/from")), (Some(&json!("aa".repeat(32))), None));
        // a note made before outputs were kept: one payment of its sum, the oldest
        service.outputs.clear();
        let coin = |n: &str, height: u64| json!({"commit": n.repeat(33), "amount": "250", "height": height, "by_search": false, "coinbase": false, "automatic": true});
        let raw = json!({"result": {"tip_height": 120, "receipt_time": 90, "incoming": [], "found": [coin("0a", 110), coin("08", 100)]}});
        let told: Value = serde_json::from_str(&service.decorate_history(&raw.to_string()).ok_or("no history")?)?;
        assert_eq!(told.pointer("/result/found/0/automatic"), Some(&json!(true)));
        assert_eq!(told.pointer("/result/found/1/automatic"), Some(&json!(false)));
        assert_eq!(told.pointer("/result/found/1/from"), None, "a sum is no proof of who it came from");
        Ok(())
    }

    #[test]
    fn transfer_binds_auto_receipts_only_to_the_observed_output() -> Checked {
        use fly_paycore_wallet::transfer::{FoundOutput, WalletSnapshot};
        let home = tempfile::tempdir()?;
        let open = || Service::open(home.path().join("senders"), &[5u8; 32]);
        let commit = "08".repeat(33);
        let mut wallet = WalletSnapshot {
            address: String::new(), nostr: None, contacts: vec![], contact_links: vec![],
            messages: vec![], groups: vec![], payments: vec![], kept: vec![], auto_receive_off: false, automatic_blocks: vec![], spent_before: vec![],
            unrecorded: vec![FoundOutput {
                commit: commit.clone(), amount: 250, height: 100, by_search: false, coinbase: false, spent: None,
            }],
        };
        let mut service = open();
        service.observe(&auto_event(true, Some(&commit), Some(80))?, 80);
        // the money itself proves the reply, confirmed or not
        assert_eq!(service.complete_transfer(&mut wallet, Some(80))?.len(), 1);
        let week = fly_paycore_wallet::DRAFT_TTL_SECS;
        let coins = std::mem::take(&mut wallet.unrecorded);
        assert!(service.complete_transfer(&mut wallet, Some(80 + week - 1)).is_err());
        assert!(service.complete_transfer(&mut wallet, Some(80 + week))?.is_empty(), "a reply never confirmed holds no profile for ever");
        wallet.unrecorded = coins;
        service.observe(&auto_event(false, Some(&commit), Some(90))?, 90);
        drop(service);
        let service = open();
        let mut receipts = service.complete_transfer(&mut wallet, None)?;
        assert_eq!(receipts.len(), 1);
        validate_receipts(&receipts, &wallet)?;
        receipts.first_mut().ok_or("receipt")?.amount = 251;
        assert!(validate_receipts(&receipts, &wallet).is_err());
        wallet.unrecorded.first_mut().ok_or("output")?.commit = "09".repeat(33);
        assert!(service.complete_transfer(&mut wallet, None).is_err(), "the clock is not known");
        assert!(service.complete_transfer(&mut wallet, Some(90 + week - 1)).is_err());
        assert!(service.complete_transfer(&mut wallet, Some(90 + week))?.is_empty(), "never paid");
        Ok(())
    }

    #[test]
    fn auto_reply_matches_only_its_output_after_restart_rollback_and_late_delivery() -> Checked {
        let home = tempfile::tempdir()?;
        let open = || Service::open(home.path().join("senders"), &[5u8; 32]);
        let commit = "08".repeat(33);
        let mut service = open();
        service.observe(&auto_event(false, Some(&commit), Some(100))?, 1_800_000_000);
        assert_eq!(auto_row(&mut service, Some(101), json!([]))?.get("auto_state"), Some(&json!("waiting")));
        drop(service);
        let mut service = open();
        let wrong = json!([
            {"commit":"09".repeat(33),"amount":"250","height":90,"coinbase":false,"by_search":false},
            {"commit":commit,"amount":"251","height":90,"coinbase":false,"by_search":false},
            {"commit":commit,"amount":"250","height":90,"coinbase":true,"by_search":false},
            {"commit":commit,"amount":"250","height":121,"coinbase":false,"by_search":false}
        ]);
        assert_eq!(auto_row(&mut service, Some(102), wrong)?.get("auto_state"), Some(&json!("waiting")));
        let found = json!([{"commit":commit,"amount":"250","height":90,"coinbase":false,"by_search":true,"spent_height":114}]);
        let row = auto_row(&mut service, Some(103), found.clone())?;
        assert_eq!(row.get("auto_state"), Some(&json!("observed")));
        assert_eq!(row.get("output_height"), Some(&json!(90)));
        assert_eq!(row.get("by_search"), Some(&json!(true)));
        assert!(row.get("commit").is_none());
        // a block on its way in: nothing new is judged, what was seen stays on the screen
        let between = auto_row(&mut service, None, found.clone())?;
        assert!(between.get("auto_state").is_none());
        assert_eq!((between.get("auto_last"), between.get("output_height")), (Some(&json!("observed")), Some(&json!(90))));
        assert!(auto_row(&mut service, None, json!([]))?.get("auto_last").is_none(), "it had come: a search under way does not make it missing");
        let end = 100_u64.saturating_add(fly_paycore_wallet::DRAFT_TTL_SECS);
        assert_eq!(auto_row(&mut service, Some(end.saturating_sub(1)), json!([]))?.get("auto_state"), Some(&json!("waiting")));
        assert_eq!(auto_row(&mut service, Some(end), json!([]))?.get("auto_state"), Some(&json!("expired")));
        assert_eq!(auto_row(&mut service, None, json!([]))?.get("auto_last"), Some(&json!("expired")));
        assert_eq!(auto_row(&mut service, Some(end), found)?.get("auto_state"), Some(&json!("observed")));
        Ok(())
    }

    #[test]
    fn auto_reply_reuses_only_the_saved_envelope_and_waits_for_a_trusted_clock() -> Checked {
        let home = tempfile::tempdir()?;
        let commit = "08".repeat(33);
        for changed in [None, Some("id"), Some("slate_id"), Some("from"), Some("amount")] {
            let open = || Service::open(home.path().join(changed.unwrap_or("same")), &[6u8; 32]);
            let mut service = open();
            service.observe(&auto_event(true, Some(&commit), None)?, 1);
            assert!(service.decorate_history(&history()).is_none());
            drop(service);
            let mut service = open();
            let mut accepted: Value = serde_json::from_str(&auto_event(false, None, None)?)?;
            if let Some(key) = changed {
                let fields = accepted.pointer_mut("/params/event").and_then(Value::as_object_mut).ok_or("no event")?;
                let replacement = match key { "amount" => "251".into(), "slate_id" => "15".repeat(16), _ => "15".repeat(32) };
                fields.insert(key.into(), json!(replacement));
            }
            service.observe(&accepted.to_string(), 2);
            drop(service);
            let mut service = open();
            assert!(auto_row(&mut service, None, json!([]))?.get("auto_state").is_none());
            let row = auto_row(&mut service, Some(1_800_000_000), json!([]))?;
            if changed.is_some() {
                assert!(row.get("auto_state").is_none());
            } else {
                assert_eq!(row.get("auto_state"), Some(&json!("waiting")));
                drop(service);
                assert_eq!(auto_row(&mut open(), Some(1_801_000_000), json!([]))?.get("auto_state"), Some(&json!("expired")));
            }
        }
        Ok(())
    }

    #[test]
    fn a_delayed_manual_receipt_keeps_its_origin_across_restart() -> Checked {
        let home = tempfile::tempdir()?;
        let root = [5u8; 32];
        for restart in [false, true] {
            let path = home.path().join(format!("senders-{restart}"));
            let mut service = Service::open(path.clone(), &root);
            service.observe(&event("needs_approval", 1, 0xaa, 7, "1000000000"), 100);
            service.replied(&reply(1), &json!({"result": {"sent": false, "stored": true}}).to_string(), 150);
            assert!(service.saved.got.is_empty());
            let mut receipt: Value = serde_json::from_str(&event("payment_answered", 1, 0xaa, 7, "1000000000"))?;
            if restart {
                drop(service);
                service = Service::open(path.clone(), &root);
                receipt.pointer_mut("/params/event").and_then(Value::as_object_mut)
                    .ok_or("missing event")?.insert("auto".into(), json!(false));
            }
            service.observe(&receipt.to_string(), 180);
            drop(service);
            let service = Service::open(path, &root);
            assert_eq!(service.saved.got.len(), 1);
            assert!(!service.saved.got.first().ok_or("missing receipt")?.auto);
        }
        Ok(())
    }

    /// A payment the owner approved is noted when the reply has gone back,
    /// one taken by unattended receive when a relay took its reply. The note
    /// outlives a restart, and history names the sender.
    #[test]
    fn a_delivered_payment_keeps_its_sender() -> Checked {
        let home = tempfile::tempdir()?;
        let root = [5u8; 32];
        let mut service = Service::open(home.path().join("senders"), &root);
        assert!(service.decorate_history(&history()).is_none());
        // shown to the owner: nothing is noted until the reply has gone
        service.observe(&event("needs_approval", 1, 0xaa, 7, "1000000000"), 100);
        assert!(service.decorate_history(&history()).is_none());
        service.replied(&reply(1), &json!({"result": {"sent": false}}).to_string(), 150);
        assert!(service.decorate_history(&history()).is_none());
        // the message is shown again every round until it is answered
        service.observe(&event("needs_approval", 1, 0xaa, 7, "1000000000"), 160);
        service.replied(&reply(1), &json!({"result": {"sent": true}}).to_string(), 200);
        // unattended receive: no record in the wallet, the note stands alone
        service.observe(&event("payment_answered", 2, 0xbb, 8, "250"), 300);
        // said again by a later round: one note
        service.observe(&event("payment_answered", 2, 0xbb, 8, "250"), 400);
        let check = |service: &mut Service| -> Checked {
            let shown: Value = serde_json::from_str(&service.decorate_history(&history()).ok_or("no senders")?)?;
            let incoming = shown.pointer("/result/incoming").and_then(Value::as_array).ok_or("no incoming")?;
            assert_eq!(incoming.first().and_then(|row| row.get("from")), Some(&Value::String("aa".repeat(32))));
            assert_eq!(incoming.get(1).and_then(|row| row.get("from")), None);
            assert_eq!(shown.pointer("/result/received_from"), Some(&json!([
                {"slate_id": "07".repeat(16), "from": "aa".repeat(32), "amount": "1000000000", "at": 200, "auto": false},
                {"slate_id": "08".repeat(16), "from": "bb".repeat(32), "amount": "250", "at": 300, "auto": true}])));
            Ok(())
        };
        check(&mut service)?;
        drop(service);
        check(&mut Service::open(home.path().join("senders"), &root))?;
        // another wallet's key reads nothing and writes nothing over it
        let mut other = Service::open(home.path().join("senders"), &[6u8; 32]);
        other.observe(&event("payment_answered", 3, 0xcc, 9, "5"), 500);
        assert!(other.decorate_history(&history()).is_none());
        check(&mut Service::open(home.path().join("senders"), &root))
    }

    /// What does not look like a payment of a contact is not noted.
    #[test]
    fn only_a_whole_event_is_noted() -> Checked {
        let home = tempfile::tempdir()?;
        let mut service = Service::open(home.path().join("senders"), &[5u8; 32]);
        for note in [
            "not json".to_string(),
            event("message", 1, 0xaa, 7, "10"),
            event("payment_answered", 1, 0xaa, 7, "0"),
            event("payment_answered", 1, 0xaa, 7, "1e9"),
            event("payment_answered", 1, 0xaa, 7, "").replace(&"07".repeat(16), "zz"),
            event("payment_answered", 1, 0xaa, 7, "10").replace("\"events\"", "\"onion\""),
            event("payment_answered", 1, 0xaa, 7, "10").replace("paycore.event", "paycore.other"),
        ] {
            service.observe(&note, 1);
        }
        // a reply to a message that was never shown notes nothing
        service.replied(&reply(4), &json!({"result": {"sent": true}}).to_string(), 2);
        assert!(service.decorate_history(&history()).is_none());
        Ok(())
    }

    // A contact that floods the owner with payments to approve pushes out its own waiting
    // notes, never the note of somebody else's payment that waits for the owner too.
    #[test]
    fn a_flood_of_requests_does_not_take_the_sender_from_another_waiting_payment() -> Checked {
        let home = tempfile::tempdir()?;
        let mut service = Service::open(home.path().join("senders"), &[5u8; 32]);
        let note = |n: u32, from: u8| json!({"jsonrpc": "2.0", "method": "paycore.event", "params": {"source": "events", "event": {
            "kind": "needs_approval", "id": format!("{n:064x}"), "from": format!("{from:02x}").repeat(32),
            "slate_id": format!("{n:032x}"), "amount": "1000", "slate": "BEGINSLATEPACK."}}}).to_string();
        let honest = format!("{:064x}", 1);
        service.observe(&note(1, 0xaa), 100);
        for n in 2..=600 {
            service.observe(&note(n, 0xbb), 101);
        }
        assert!(service.waiting.len() <= MAX_WAITING);
        assert!(service.waiting.contains_key(&honest), "the flood removed another contact's waiting payment");
        // the newest of the flood are the ones kept
        assert!(service.waiting.contains_key(&format!("{:064x}", 600)) && !service.waiting.contains_key(&format!("{:064x}", 2)));
        // the owner approves the honest payment: it is shown with its sender
        service.replied(&json!({"id": honest}).to_string(), &json!({"result": {"sent": true}}).to_string(), 200);
        let raw = json!({"jsonrpc": "2.0", "id": 1, "result": {"incoming": [{"slate_id": format!("{:032x}", 1), "amount": "1000"}]}}).to_string();
        let shown: Value = serde_json::from_str(&service.decorate_history(&raw).ok_or("no senders")?)?;
        assert_eq!(shown.pointer("/result/incoming/0/from"), Some(&json!("aa".repeat(32))));
        Ok(())
    }
}
