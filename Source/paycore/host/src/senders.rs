//! Who a payment came from: the contact whose delivery brought it.
//!
//! The wallet's own record of an incoming payment names no sender, and a
//! payment taken by unattended receive leaves no record at all. This service
//! keeps a note of its own, in a file beside the wallet: the payment and the
//! transport key of the contact that delivered it. The note is for showing
//! the payment in the conversation with that contact. It moves no money, it
//! is not part of the wallet's state, and the 24 words do not bring it back.
use crate::module_file::ModuleFile;
use crate::profile::Secrets;
use crate::session::Places;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const DOMAIN: &[u8] = b"GrinSight payment senders v1";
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

pub(super) struct Service {
    file: Option<ModuleFile>,
    saved: Saved,
    waiting: BTreeMap<String, Got>,
}

pub(super) fn directory(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    let name: String = instance.iter().map(|byte| format!("{byte:02x}")).collect();
    profile.join(format!("senders-{name}"))
}

fn lower_hex(text: &str, bytes: usize) -> bool {
    text.len() == bytes.saturating_mul(2) && text.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn amount(text: &str) -> bool {
    !text.is_empty() && text.len() <= 20 && text.bytes().all(|c| c.is_ascii_digit()) && text != "0"
}

/// The payment an event of the wallet's round speaks of, and its message.
fn payment(event: &Value, auto: bool, at: u64) -> Option<(String, Got)> {
    let field = |name: &str| event.get(name).and_then(Value::as_str);
    let (id, from, slate_id, sum) = (field("id")?, field("from")?, field("slate_id")?, field("amount")?);
    if !lower_hex(id, 32) || !lower_hex(from, 32) || !lower_hex(slate_id, 16) || !amount(sum) {
        return None;
    }
    Some((id.to_owned(), Got { slate_id: slate_id.to_owned(), from: from.to_owned(), amount: sum.to_owned(), at, auto }))
}

impl Service {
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
        Self { file, saved, waiting: BTreeMap::new() }
    }

    /// A notification of the wallet's own round, before the interface sees it.
    pub(super) fn observe(&mut self, note: &str, now: u64) {
        let Ok(note) = serde_json::from_str::<Value>(note) else { return };
        if note.get("method").and_then(Value::as_str) != Some("paycore.event") {
            return;
        }
        let Some(params) = note.get("params") else { return };
        if params.get("source").and_then(Value::as_str) != Some("events") {
            return;
        }
        let Some(event) = params.get("event") else { return };
        match event.get("kind").and_then(Value::as_str) {
            // shown to the owner: noted when the owner's reply has gone back
            Some("needs_approval") => {
                if let Some((id, got)) = payment(event, false, now) {
                    if !self.waiting.contains_key(&id) && self.waiting.len() >= MAX_WAITING {
                        self.waiting.clear();
                    }
                    self.waiting.insert(id, got);
                }
            }
            // A background receipt may settle a saved manual reply, including
            // after restart. The bridge checks the durable draft for this S1.
            Some("payment_answered") => {
                if let Some((id, mut got)) = payment(event, true, now) {
                    let waiting = self.waiting.remove(&id);
                    got.auto = event.get("auto").and_then(Value::as_bool)
                        .unwrap_or_else(|| !waiting.is_some_and(|prior| prior.slate_id == got.slate_id && prior.from == got.from));
                    self.keep(got);
                }
            }
            _ => {}
        }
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
    pub(super) fn decorate_history(&self, raw: &str) -> Option<String> {
        if self.saved.got.is_empty() {
            return None;
        }
        let mut data: Value = serde_json::from_str(raw).ok()?;
        let result = data.get_mut("result")?.as_object_mut()?;
        if let Some(entries) = result.get_mut("incoming").and_then(Value::as_array_mut) {
            for entry in entries {
                let from = entry.get("slate_id").and_then(Value::as_str)
                    .and_then(|id| self.saved.got.iter().find(|got| got.slate_id == id))
                    .map(|got| got.from.clone());
                if let (Some(from), Some(fields)) = (from, entry.as_object_mut()) {
                    fields.insert("from".into(), Value::String(from));
                }
            }
        }
        result.insert("received_from".into(), serde_json::to_value(&self.saved.got).ok()?);
        Some(data.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type Checked = Result<(), Box<dyn std::error::Error>>;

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
        let check = |service: &Service| -> Checked {
            let shown: Value = serde_json::from_str(&service.decorate_history(&history()).ok_or("no senders")?)?;
            let incoming = shown.pointer("/result/incoming").and_then(Value::as_array).ok_or("no incoming")?;
            assert_eq!(incoming.first().and_then(|row| row.get("from")), Some(&Value::String("aa".repeat(32))));
            assert_eq!(incoming.get(1).and_then(|row| row.get("from")), None);
            assert_eq!(shown.pointer("/result/received_from"), Some(&json!([
                {"slate_id": "07".repeat(16), "from": "aa".repeat(32), "amount": "1000000000", "at": 200, "auto": false},
                {"slate_id": "08".repeat(16), "from": "bb".repeat(32), "amount": "250", "at": 300, "auto": true}])));
            Ok(())
        };
        check(&service)?;
        drop(service);
        check(&Service::open(home.path().join("senders"), &root))?;
        // another wallet's key reads nothing and writes nothing over it
        let mut other = Service::open(home.path().join("senders"), &[6u8; 32]);
        other.observe(&event("payment_answered", 3, 0xcc, 9, "5"), 500);
        assert!(other.decorate_history(&history()).is_none());
        check(&Service::open(home.path().join("senders"), &root))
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
}
