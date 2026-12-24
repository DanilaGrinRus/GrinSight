//! The till: orders of a seller and the payment each of them was paid with.
//!
//! An order is paid to the wallet's address over Tor, by its exact sum. The
//! wallet takes such a payment only when its owner says so; here the owner
//! says it for one order. What is kept is the order and the number of its
//! payment. Whether the money came is always read from the wallet, never
//! from here. The file moves no money and the words do not bring it back.
use crate::module_file::ModuleFile;
use crate::profile::Secrets;
use crate::session::{HostBridge, Places};
use crate::{bad_params, fail, HostFail};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const DOMAIN: &[u8] = b"GrinSight till orders v1";
const MAX_STORE: usize = 8 * 1024 * 1024;
const MAX_ORDERS: usize = 5000;
const MAX_COMMENT: usize = 200;
/// The step that keeps the sums of two open orders apart: 0.000001 GRIN.
const STEP: u64 = 1000;
const MAX_STEPS: u64 = 999;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Order {
    id: String,
    number: u32,
    /// The exact sum to be paid, with its step.
    amount: u64,
    /// The sum the seller typed.
    asked: u64,
    comment: String,
    /// Seconds of the device's clock, for showing only.
    at: u64,
    /// The price the sum was counted from, with its rate, source and time, as it was shown.
    #[serde(default)]
    worth: String,
    #[serde(default)]
    slate_id: Option<String>,
    #[serde(default)]
    cancelled: bool,
}

impl Order {
    fn open(&self) -> bool {
        !self.cancelled && self.slate_id.is_none()
    }

    fn told(&self) -> Value {
        json!({"id": self.id, "number": self.number, "amount": self.amount.to_string(), "asked": self.asked.to_string(),
            "comment": self.comment, "at": self.at, "worth": self.worth, "slate_id": self.slate_id, "cancelled": self.cancelled})
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    #[serde(default)]
    last: u32,
    #[serde(default)]
    orders: Vec<Order>,
}

/// What the till asks of the wallet.
trait Wallet {
    /// The number and the sum of a payment that waits at the address now.
    fn waiting(&mut self, ask: u64) -> Option<(String, u64)>;
    fn accept(&mut self, ask: u64, slate_id: &str) -> Result<Value, HostFail>;
    /// Whether the wallet has a record of this incoming payment. `None`: it did not say.
    fn has(&mut self, slate_id: &str) -> Option<bool>;
    /// The sums of the open orders: payments of them have places of their own.
    /// `None`: the file cannot be read.
    fn expect(&mut self, sums: Option<BTreeSet<u64>>);
}

impl Wallet for HostBridge {
    fn waiting(&mut self, ask: u64) -> Option<(String, u64)> {
        let status = asked(self, "paycore.onion.status", json!({})).ok()?;
        let found = status.get("asks")?.as_array()?.iter().find(|a| a.get("id").and_then(Value::as_u64) == Some(ask))?;
        Some((found.get("slate_id")?.as_str()?.to_owned(), found.get("amount")?.as_str()?.parse().ok()?))
    }

    fn accept(&mut self, ask: u64, slate_id: &str) -> Result<Value, HostFail> {
        asked(self, "paycore.onion.accept", json!({"id": ask, "slate_id": slate_id}))
            .map_err(|_| fail(-32070, "till_not_accepted", ""))
    }

    fn has(&mut self, slate_id: &str) -> Option<bool> {
        match asked(self, "paycore.receive.status", json!({"slate_id": slate_id})) {
            Ok(_) => Some(true),
            Err(kind) if kind == "not_found" => Some(false),
            Err(_) => None,
        }
    }

    fn expect(&mut self, sums: Option<BTreeSet<u64>>) {
        self.set_onion_expected(sums);
    }
}

/// The wallet's own method; an error is told by its name.
pub(crate) fn asked(bridge: &mut HostBridge, method: &str, params: Value) -> Result<Value, String> {
    let line = json!({"jsonrpc": "2.0", "id": 0, "method": method, "params": params}).to_string();
    let mut reply: Value = serde_json::from_str(&bridge.call(&line)).map_err(|_| String::new())?;
    match reply.get_mut("result").map(Value::take) {
        Some(result) => Ok(result),
        None => Err(reply.pointer("/error/data/kind").or_else(|| reply.pointer("/error/message"))
            .and_then(Value::as_str).unwrap_or_default().to_owned()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    amount: String,
    #[serde(default)]
    comment: String,
    #[serde(default)]
    worth: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Accept {
    order: String,
    ask: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cancel {
    order: String,
}

pub(super) struct Service {
    file: Option<ModuleFile>,
    saved: Saved,
    /// Bindings left by an earlier run were compared with the wallet.
    compared: bool,
    /// The wallet was told the sums of the orders as they are now.
    told: bool,
}

pub(super) fn directory(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("till-{}", hex::encode(instance)))
}

fn no_order() -> HostFail {
    fail(-32070, "till_no_order", "")
}

impl Service {
    pub(super) fn new(places: &Places, secrets: &Secrets) -> Self {
        Self::at(directory(&places.profile, &secrets.instance), &secrets.root)
    }

    fn at(directory: PathBuf, root: &[u8; 32]) -> Self {
        // a file that cannot be read is left alone: nothing is written over it
        let file = ModuleFile::new(directory, root, DOMAIN, MAX_STORE).ok();
        match file.as_ref().map(|file| file.load::<Saved>()) {
            Some(Ok(saved)) => Self { file, saved, compared: false, told: false },
            _ => Self { file: None, saved: Saved::default(), compared: false, told: false },
        }
    }

    pub(super) fn call(&mut self, bridge: &mut HostBridge, method: &str, params: &str, now: u64) -> Result<Value, HostFail> {
        let answer = self.run(bridge, method, params, now);
        self.tell(bridge);
        answer
    }

    /// Also without a window: the orders of an earlier session wait for their
    /// payments as soon as the wallet is open.
    pub(super) fn poll(&mut self, bridge: &mut HostBridge) {
        self.step(bridge);
    }

    fn step(&mut self, wallet: &mut impl Wallet) {
        if self.file.is_some() {
            // not done yet: tried again at the next step
            let _ = self.compare(wallet);
        }
        self.tell(wallet);
    }

    fn tell(&mut self, wallet: &mut impl Wallet) {
        if !self.told {
            // An order bound before the comparison may turn out to be open.
            wallet.expect(self.file.is_some().then(|| self.saved.orders.iter()
                .filter(|o| o.open() || (!self.compared && !o.cancelled)).map(|o| o.amount).collect()));
            self.told = true;
        }
    }

    fn run(&mut self, wallet: &mut impl Wallet, method: &str, params: &str, now: u64) -> Result<Value, HostFail> {
        if self.file.is_none() {
            return Err(fail(-32070, "till_unavailable", ""));
        }
        self.compare(wallet)?;
        let bad = |_| bad_params("params");
        match method {
            "list" => Ok(json!({"orders": self.saved.orders.iter().rev().map(Order::told).collect::<Vec<_>>()})),
            "open" => self.open(serde_json::from_str(params).map_err(bad)?, now),
            "accept" => self.accept(wallet, &serde_json::from_str(params).map_err(bad)?),
            "cancel" => {
                let asked: Cancel = serde_json::from_str(params).map_err(bad)?;
                let mut next = self.saved.clone();
                let order = next.orders.iter_mut().find(|o| o.id == asked.order).ok_or_else(no_order)?;
                if order.slate_id.is_some() {
                    return Err(fail(-32070, "till_paid", ""));
                }
                order.cancelled = true;
                let told = order.told();
                self.keep(next)?;
                Ok(told)
            }
            _ => Err(fail(-32601, "method_not_found", "")),
        }
    }

    /// The memory follows the file, never the other way round.
    fn keep(&mut self, next: Saved) -> Result<(), HostFail> {
        self.file.as_ref().ok_or(()).and_then(|file| file.save(&next).map_err(|_| ()))
            .map_err(|()| fail(-32070, "till_not_saved", ""))?;
        self.saved = next;
        self.told = false;
        Ok(())
    }

    /// A run that ended between the note and the acceptance left an order
    /// bound to a payment the wallet does not have: it is open again.
    fn compare(&mut self, wallet: &mut impl Wallet) -> Result<(), HostFail> {
        if self.compared { return Ok(()); }
        let mut next = self.saved.clone();
        let mut changed = false;
        for order in &mut next.orders {
            let Some(slate_id) = &order.slate_id else { continue };
            match wallet.has(slate_id) {
                Some(true) => {}
                Some(false) => {
                    order.slate_id = None;
                    changed = true;
                }
                // the wallet did not answer: asked again the next time
                None => return Ok(()),
            }
        }
        if changed {
            // two orders may have the same sum now: the later one is moved
            let mut taken = BTreeSet::new();
            for order in next.orders.iter_mut().filter(|o| o.open()) {
                if !taken.insert(order.amount) {
                    order.amount = free_sum(order.asked, &taken).ok_or_else(|| fail(-32070, "till_same_sums", ""))?;
                    taken.insert(order.amount);
                }
            }
            self.keep(next)?;
        }
        self.compared = true;
        self.told = false;
        Ok(())
    }

    fn open(&mut self, asked: Open, now: u64) -> Result<Value, HostFail> {
        let sum = asked.amount.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(|| bad_params("amount"))?;
        let comment = asked.comment.trim();
        if comment.chars().count() > MAX_COMMENT || comment.chars().any(char::is_control) {
            return Err(bad_params("comment"));
        }
        if asked.worth.chars().count() > MAX_COMMENT || asked.worth.chars().any(char::is_control) {
            return Err(bad_params("worth"));
        }
        if self.saved.orders.len() >= MAX_ORDERS {
            return Err(fail(-32070, "till_full", ""));
        }
        let taken = self.saved.orders.iter().filter(|o| o.open()).map(|o| o.amount).collect();
        let amount = free_sum(sum, &taken).ok_or_else(|| fail(-32070, "till_same_sums", ""))?;
        let number = self.saved.last.checked_add(1).ok_or_else(|| fail(-32070, "till_full", ""))?;
        let order = Order { id: hex::encode(*crate::random::<16>()?), number, amount, asked: sum, comment: comment.to_owned(),
            at: now, worth: asked.worth, slate_id: None, cancelled: false };
        let told = order.told();
        let mut next = self.saved.clone();
        next.last = number;
        next.orders.push(order);
        self.keep(next)?;
        Ok(told)
    }

    fn accept(&mut self, wallet: &mut impl Wallet, asked: &Accept) -> Result<Value, HostFail> {
        let at = self.saved.orders.iter().position(|o| o.id == asked.order).ok_or_else(no_order)?;
        let order = self.saved.orders.get(at).ok_or_else(no_order)?;
        if !order.open() {
            return Err(fail(-32070, "till_paid", ""));
        }
        let (slate_id, amount) = wallet.waiting(asked.ask).ok_or_else(|| fail(-32070, "till_gone", ""))?;
        if amount != order.amount {
            return Err(fail(-32070, "till_other_sum", ""));
        }
        if self.saved.orders.iter().any(|o| o.slate_id.as_deref() == Some(slate_id.as_str())) {
            return Err(fail(-32070, "till_paid", ""));
        }
        // A payment the wallet already has, sent once more, is no new money:
        // its old record would make this order look paid.
        match wallet.has(&slate_id) {
            Some(false) => {}
            Some(true) => return Err(fail(-32070, "till_old_payment", "")),
            None => return Err(fail(-32070, "till_wallet_silent", "")),
        }
        let bind = |saved: &Saved, to: Option<String>| {
            let mut next = saved.clone();
            if let Some(order) = next.orders.get_mut(at) { order.slate_id = to; }
            next
        };
        self.keep(bind(&self.saved, Some(slate_id.clone())))?;
        match wallet.accept(asked.ask, &slate_id) {
            Ok(mut answer) => {
                let told = self.saved.orders.get(at).map(Order::told).unwrap_or(Value::Null);
                if let Some(fields) = answer.as_object_mut() { fields.insert("order".into(), told); }
                Ok(answer)
            }
            Err(why) => {
                // The reply may be made and only its sending failed. The
                // order is let go only when the wallet says there is none.
                if wallet.has(&slate_id) == Some(false) {
                    self.keep(bind(&self.saved, None))?;
                }
                Err(why)
            }
        }
    }
}

fn free_sum(asked: u64, taken: &BTreeSet<u64>) -> Option<u64> {
    (0..=MAX_STEPS).filter_map(|n| asked.checked_add(n.checked_mul(STEP)?)).find(|sum| !taken.contains(sum))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    const GRIN: u64 = 1_000_000_000;

    #[derive(Default)]
    struct Fake {
        waiting: Vec<(u64, String, u64)>,
        has: Vec<String>,
        /// The acceptance fails before (`Some(false)`) or after (`Some(true)`) the wallet noted it.
        fails: Option<bool>,
        silent: bool,
        expected: Option<BTreeSet<u64>>,
    }

    impl Wallet for Fake {
        fn waiting(&mut self, ask: u64) -> Option<(String, u64)> {
            self.waiting.iter().find(|w| w.0 == ask).map(|w| (w.1.clone(), w.2))
        }
        fn accept(&mut self, ask: u64, slate_id: &str) -> Result<Value, HostFail> {
            self.waiting.retain(|w| w.0 != ask);
            if self.fails != Some(false) { self.has.push(slate_id.to_owned()); }
            if self.fails.is_some() { return Err(fail(-32070, "till_not_accepted", "")); }
            Ok(json!({"slate": "reply", "slate_id": slate_id, "reply_queued": true}))
        }
        fn expect(&mut self, sums: Option<BTreeSet<u64>>) {
            self.expected = sums;
        }
        fn has(&mut self, slate_id: &str) -> Option<bool> {
            (!self.silent).then(|| self.has.iter().any(|s| s == slate_id))
        }
    }

    fn till(dir: &Path) -> Service { Service::at(dir.join("till"), &[3; 32]) }

    fn ok(service: &mut Service, wallet: &mut Fake, method: &str, params: Value) -> TestResult<Value> {
        service.run(wallet, method, &params.to_string(), 100).map_err(|f| f.kind.to_string()).checked()
    }

    fn refused(service: &mut Service, wallet: &mut Fake, method: &str, params: Value) -> Option<String> {
        service.run(wallet, method, &params.to_string(), 100).err().map(|f| f.kind.to_string())
    }

    fn order(service: &mut Service, wallet: &mut Fake, amount: u64, comment: &str) -> TestResult<(String, u64)> {
        let made = ok(service, wallet, "open", json!({"amount": amount.to_string(), "comment": comment}))?;
        Ok((made["id"].as_str().checked()?.to_owned(), made["amount"].as_str().checked()?.parse().checked()?))
    }

    fn bound(service: &mut Service, wallet: &mut Fake) -> TestResult<Vec<Option<String>>> {
        let list = ok(service, wallet, "list", json!({}))?;
        Ok(list["orders"].as_array().checked()?.iter().map(|o| o["slate_id"].as_str().map(str::to_owned)).collect())
    }

    #[test]
    fn two_orders_of_one_sum_are_paid_each_by_its_own_payment() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut till, mut wallet) = (till(dir.path()), Fake::default());
        let (a, a_sum) = order(&mut till, &mut wallet, 5 * GRIN / 2, " coffee ")?;
        let (b, b_sum) = order(&mut till, &mut wallet, 5 * GRIN / 2, "tea")?;
        assert_eq!((a_sum, b_sum), (2_500_000_000, 2_500_001_000));
        till.tell(&mut wallet);
        assert_eq!(wallet.expected, Some(BTreeSet::from([a_sum, b_sum])));
        wallet.waiting = vec![(1, "s-b".into(), b_sum), (2, "s-a".into(), a_sum), (3, "s-c".into(), GRIN)];
        assert_eq!(refused(&mut till, &mut wallet, "accept", json!({"order": a, "ask": 1})).as_deref(), Some("till_other_sum"));
        assert_eq!(refused(&mut till, &mut wallet, "accept", json!({"order": a, "ask": 3})).as_deref(), Some("till_other_sum"));
        assert_eq!(refused(&mut till, &mut wallet, "accept", json!({"order": a, "ask": 9})).as_deref(), Some("till_gone"));
        assert_eq!(refused(&mut till, &mut wallet, "accept", json!({"order": "none", "ask": 1})).as_deref(), Some("till_no_order"));
        let paid = ok(&mut till, &mut wallet, "accept", json!({"order": b, "ask": 1}))?;
        assert_eq!((paid["order"]["slate_id"].as_str(), paid["reply_queued"].as_bool()), (Some("s-b"), Some(true)));
        ok(&mut till, &mut wallet, "accept", json!({"order": a, "ask": 2}))?;
        assert_eq!(bound(&mut till, &mut wallet)?, [Some("s-b".into()), Some("s-a".into())]);
        till.tell(&mut wallet);
        assert_eq!(wallet.expected, Some(BTreeSet::new()), "a paid order waits for nothing");
        // the same code paid again is no second payment of the order
        wallet.waiting = vec![(4, "s-a2".into(), a_sum)];
        assert_eq!(refused(&mut till, &mut wallet, "accept", json!({"order": a, "ask": 4})).as_deref(), Some("till_paid"));
        assert_eq!(refused(&mut till, &mut wallet, "cancel", json!({"order": a})).as_deref(), Some("till_paid"));
        // a sum is free again when its order is no longer open
        assert_eq!(order(&mut till, &mut wallet, 5 * GRIN / 2, "")?.1, 2_500_000_000);
        Ok(())
    }

    #[test]
    fn a_payment_the_wallet_already_has_pays_no_order() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut till, mut wallet) = (till(dir.path()), Fake::default());
        let (a, sum) = order(&mut till, &mut wallet, GRIN, "coffee")?;
        // taken outside the till before, of this sum or of another one, and sent again
        wallet.has.push("old".into());
        wallet.waiting = vec![(1, "old".into(), sum)];
        assert_eq!(refused(&mut till, &mut wallet, "accept", json!({"order": a, "ask": 1})).as_deref(), Some("till_old_payment"));
        assert_eq!((bound(&mut till, &mut wallet)?, wallet.waiting.len()), (vec![None], 1), "nothing was accepted");
        wallet.waiting = vec![(2, "new".into(), sum)];
        wallet.silent = true;
        assert_eq!(refused(&mut till, &mut wallet, "accept", json!({"order": a, "ask": 2})).as_deref(), Some("till_wallet_silent"));
        wallet.silent = false;
        ok(&mut till, &mut wallet, "accept", json!({"order": a, "ask": 2}))?;
        assert_eq!(bound(&mut till, &mut wallet)?, [Some("new".into())]);
        Ok(())
    }

    #[test]
    fn an_order_outlives_a_restart_and_a_broken_acceptance() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let mut wallet = Fake::default();
        let mut first = till(dir.path());
        let (a, sum) = order(&mut first, &mut wallet, GRIN, "one")?;
        // refused before the wallet made a record: the order is open again
        wallet.waiting = vec![(1, "s1".into(), sum)];
        wallet.fails = Some(false);
        assert_eq!(refused(&mut first, &mut wallet, "accept", json!({"order": a, "ask": 1})).as_deref(), Some("till_not_accepted"));
        assert_eq!(bound(&mut first, &mut wallet)?, [None]);
        // the record is there and only the answer was lost: the payment stays with its order
        wallet.waiting = vec![(2, "s2".into(), sum)];
        wallet.fails = Some(true);
        assert!(refused(&mut first, &mut wallet, "accept", json!({"order": a, "ask": 2})).is_some());
        assert_eq!(bound(&mut first, &mut wallet)?, [Some("s2".into())]);
        drop(first);
        let mut again = till(dir.path());
        assert_eq!(bound(&mut again, &mut wallet)?, [Some("s2".into())]);
        // the program ended between the note and the acceptance
        let (_, other) = order(&mut again, &mut wallet, GRIN, "two")?;
        assert_eq!(other, sum);
        wallet.has.clear();
        drop(again);
        let mut later = till(dir.path());
        wallet.silent = true;
        later.step(&mut wallet);
        assert_eq!(wallet.expected, Some(BTreeSet::from([sum])), "a bound order may be open: its sum is kept for it");
        assert_eq!(bound(&mut later, &mut wallet)?, [None, Some("s2".into())], "a silent wallet lets nothing go");
        wallet.silent = false;
        assert_eq!(bound(&mut later, &mut wallet)?, [None, None]);
        later.step(&mut wallet);
        assert_eq!(wallet.expected.as_ref().map(BTreeSet::len), Some(2));
        let list = ok(&mut later, &mut wallet, "list", json!({}))?;
        assert_ne!(list["orders"][0]["amount"], list["orders"][1]["amount"], "open orders never share a sum");
        assert_eq!(list["orders"][0]["number"], json!(2));
        Ok(())
    }

    #[test]
    fn bad_orders_and_an_unreadable_file_change_nothing() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut service, mut wallet) = (till(dir.path()), Fake::default());
        for params in [json!({"amount": "0"}), json!({"amount": "-1"}), json!({"amount": "1.5"}), json!({"amount": 5}), json!({}),
            json!({"amount": "5", "worth": "a\nb"}), json!({"amount": "5", "comment": "a\nb"}), json!({"amount": "5", "comment": "я".repeat(201)}), json!({"amount": "5", "more": 1})] {
            assert!(refused(&mut service, &mut wallet, "open", params.clone()).is_some(), "{params}");
        }
        assert!(bound(&mut service, &mut wallet)?.is_empty());
        let (id, _) = order(&mut service, &mut wallet, 5, &"я".repeat(200))?;
        assert_eq!(ok(&mut service, &mut wallet, "cancel", json!({"order": id}))?["cancelled"], json!(true));
        assert_eq!(refused(&mut service, &mut wallet, "accept", json!({"order": id, "ask": 1})).as_deref(), Some("till_paid"));
        let path = dir.path().join("till").join("state.bin");
        let sealed = std::fs::read(&path).checked()?;
        assert!(!sealed.windows(4).any(|w| w == "яя".as_bytes()), "the comment is not in the open");
        std::fs::write(&path, b"damaged").checked()?;
        let mut broken = till(dir.path());
        broken.step(&mut wallet);
        assert_eq!(wallet.expected, None, "orders that cannot be read are not taken for none");
        assert_eq!(refused(&mut broken, &mut wallet, "list", json!({})).as_deref(), Some("till_unavailable"));
        assert_eq!(refused(&mut broken, &mut wallet, "open", json!({"amount": "5"})).as_deref(), Some("till_unavailable"));
        assert_eq!(std::fs::read(&path).checked()?, b"damaged");
        Ok(())
    }
}
