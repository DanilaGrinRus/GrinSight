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
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const DOMAIN: &[u8] = b"GrinSight till orders v1";
const MAX_STORE: usize = 8 * 1024 * 1024;
const MAX_ORDERS: usize = 5000;
const MAX_COMMENT: usize = 200;
/// The step that keeps the sums of two open orders apart: 0.000001 GRIN.
const STEP: u64 = 1000;
const MAX_STEPS: u64 = 999;
/// Orders told in one answer: the window drops a line over 1 MiB, and an order
/// with two long texts takes up to 2 KB.
const PAGE: usize = 400;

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
    /// Accepted by itself and not in the chain yet: opened again if it stays away.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unsure: bool,
    /// Payments this order was given up on. Each may still come. A version
    /// before 0.6.4 does not read a file that has these two fields.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    earlier: Vec<String>,
}

impl Order {
    fn open(&self) -> bool {
        !self.cancelled && self.slate_id.is_none()
    }

    /// Open again, with what it was given up on remembered.
    fn let_go(&mut self) {
        self.earlier.extend(self.slate_id.take());
        self.unsure = false;
    }

    fn told(&self) -> Value {
        json!({"id": self.id, "number": self.number, "amount": self.amount.to_string(), "asked": self.asked.to_string(),
            "comment": self.comment, "at": self.at, "worth": self.worth, "slate_id": self.slate_id, "cancelled": self.cancelled,
            "unsure": self.unsure, "earlier": self.earlier})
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

/// Blocks the wallet reads after it accepted a payment by itself before the
/// order is open again: about ten minutes.
const WAIT_BLOCKS: u64 = 10;
/// Payments one order accepts by itself; after that the seller decides.
const MAX_TRIES: usize = 5;
/// Orders that may wait for such a payment at once. The wallet keeps 16
/// unfinished payments; the other places are for the owner's own hand.
const MAX_UNSURE: usize = 8;

/// Where an accepted payment stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stand {
    InChain,
    Waiting,
    /// The wallet has read enough blocks without it.
    Away,
}

/// What the till asks of the wallet.
trait Wallet {
    /// The seller lets orders be paid with nobody at the screen, and the chain allows it now.
    fn may_accept(&self) -> bool;
    /// The payments that wait at the address: the request, the payment and its sum.
    fn all_waiting(&self) -> Vec<(u64, String, u64)>;
    fn stand(&self, slate_id: &str) -> Stand;
    /// The sum of an accepted payment.
    fn sum(&self, slate_id: &str) -> Option<u64>;
    /// Give an accepted payment up. If it is paid after all, it is still found.
    fn give_up(&mut self, slate_id: &str);
    /// The number and the sum of a payment that waits at the address now.
    fn waiting(&mut self, ask: u64) -> Option<(String, u64)>;
    fn accept(&mut self, ask: u64, slate_id: &str) -> Result<Value, HostFail>;
    /// Whether the wallet has a record of this incoming payment. `None`: it did not say.
    fn has(&mut self, slate_id: &str) -> Option<bool>;
    /// The sums of the open orders: payments of them have places of their own.
    /// `None`: the file cannot be read.
    fn expect(&mut self, sums: Option<BTreeSet<u64>>);
}

fn number(slate_id: &str) -> Option<[u8; 16]> {
    hex::decode(slate_id).ok()?.try_into().ok()
}

impl Wallet for HostBridge {
    fn may_accept(&self) -> bool {
        self.till_may_accept()
    }

    fn all_waiting(&self) -> Vec<(u64, String, u64)> {
        self.onion_waiting().map(|(ask, slate, sum)| (ask, hex::encode(slate), sum)).collect()
    }

    fn stand(&self, slate_id: &str) -> Stand {
        let Some(id) = number(slate_id) else { return Stand::Waiting };
        let core = self.core();
        if core.incoming_kernel_height(&id).is_some() || core.incoming_found_by(&id).is_some() {
            return Stand::InChain;
        }
        // While blocks are missing or old ones are searched, it may be there unseen.
        let passed = core.tip_height().zip(core.incoming_made_height(&id))
            .is_some_and(|(tip, made)| tip.saturating_sub(made) >= WAIT_BLOCKS);
        if passed && !core.old_search_running() { Stand::Away } else { Stand::Waiting }
    }

    fn sum(&self, slate_id: &str) -> Option<u64> {
        let id = number(slate_id)?;
        self.core().incomings().into_iter().find(|(known, ..)| *known == id).map(|(_, sum, _)| sum)
    }

    fn give_up(&mut self, slate_id: &str) {
        // Not done: the unfinished payment ends by itself in seven days.
        let _ = asked(self, "paycore.receive.abandon", json!({"slate_id": slate_id}));
    }

    fn waiting(&mut self, ask: u64) -> Option<(String, u64)> {
        let status = asked(self, "paycore.onion.status", json!({})).ok()?;
        let found = status.get("asks")?.as_array()?.iter().find(|a| a.get("id").and_then(Value::as_u64) == Some(ask))?;
        Some((found.get("slate_id")?.as_str()?.to_owned(), found.get("amount")?.as_str()?.parse().ok()?))
    }

    fn accept(&mut self, ask: u64, slate_id: &str) -> Result<Value, HostFail> {
        let full = "too many open drafts";
        let line = json!({"jsonrpc": "2.0", "id": 0, "method": "paycore.onion.accept", "params": {"id": ask, "slate_id": slate_id}}).to_string();
        let mut reply: Value = serde_json::from_str(&self.call(&line)).unwrap_or_default();
        if let Some(result) = reply.get_mut("result").map(Value::take) { return Ok(result); }
        // asking the buyer once more does not help here: the seller has to free a place
        Err(if reply.to_string().contains(full) { fail(-32000, "refused", full) } else { fail(-32070, "till_not_accepted", "") })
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    /// Only the orders made before the one with this number.
    #[serde(default)]
    before: Option<u32>,
}

pub(super) struct Service {
    file: Option<ModuleFile>,
    saved: Saved,
    /// Bindings left by an earlier run were compared with the wallet.
    compared: bool,
    /// The wallet was told the sums of the orders as they are now.
    told: bool,
    /// Bound payments that were not in the chain when it was told.
    awaited: Vec<String>,
    /// Requests tried by itself and refused by the till: not tried at every step.
    tried: BTreeSet<u64>,
    /// How many requests for an order the wallet itself refused in this
    /// session. Each costs two writes of the file, so they are limited as
    /// the payments that stay away are.
    refused: BTreeMap<String, usize>,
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
            Some(Ok(saved)) => Self { file, saved, compared: false, told: false, awaited: Vec::new(), tried: BTreeSet::new(), refused: BTreeMap::new() },
            _ => Self { file: None, saved: Saved::default(), compared: false, told: false, awaited: Vec::new(), tried: BTreeSet::new(), refused: BTreeMap::new() },
        }
    }

    pub(super) fn call(&mut self, bridge: &mut HostBridge, method: &str, params: &str, now: u64) -> Result<Value, HostFail> {
        let answer = self.run(bridge, method, params, now);
        self.tell(bridge);
        answer
    }

    /// The owner accepts a payment on the main screen. When an open order waits
    /// for exactly this sum, it is that order's payment, as in the till itself.
    /// `None`: no order asks for it, and the wallet accepts it as any other.
    pub(super) fn accept_shown(&mut self, bridge: &mut HostBridge, params: &str) -> Option<Result<Value, HostFail>> {
        let answer = self.shown(bridge, params);
        self.tell(bridge);
        answer
    }

    fn shown(&mut self, wallet: &mut impl Wallet, params: &str) -> Option<Result<Value, HostFail>> {
        #[derive(Deserialize)]
        struct Shown { id: u64, slate_id: String }
        let asked: Shown = serde_json::from_str(params).ok()?;
        self.file.as_ref()?;
        self.compare(wallet).ok()?;
        let (slate_id, sum) = wallet.waiting(asked.id)?;
        // what the owner saw, and no payment the wallet already has
        if slate_id != asked.slate_id || wallet.has(&slate_id) != Some(false) { return None; }
        let order = self.saved.orders.iter().find(|o| o.open() && o.amount == sum)?.id.clone();
        Some(self.take(wallet, &Accept { order, ask: asked.id }, false))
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
        if self.compared {
            let _ = self.follow(wallet);
            self.accept_by_itself(wallet);
        }
        self.tell(wallet);
    }

    /// Orders whose payment came, stayed away, or came after the order was
    /// given up on.
    fn follow(&mut self, wallet: &mut impl Wallet) -> Result<(), HostFail> {
        let mut next = None;
        let mut away = Vec::new();
        for (at, order) in self.saved.orders.iter().enumerate() {
            if !order.unsure && order.earlier.is_empty() { continue; }
            let mut changed = order.clone();
            if let (true, Some(slate_id)) = (order.unsure, &order.slate_id) {
                match wallet.stand(slate_id) {
                    Stand::InChain => changed.unsure = false,
                    Stand::Waiting => {}
                    Stand::Away => {
                        away.push(slate_id.clone());
                        changed.let_go();
                    }
                }
            }
            // A late payment pays the order that no other one has paid. It was
            // accepted for the sum the order had then.
            if !changed.cancelled && changed.slate_id.as_ref().is_none_or(|id| wallet.stand(id) != Stand::InChain) {
                if let Some(late) = changed.earlier.iter()
                    .position(|id| wallet.stand(id) == Stand::InChain)
                {
                    let paid = changed.earlier.remove(late);
                    // what it stood for until now may come as well: it is not forgotten
                    changed.let_go();
                    if let Some(sum) = wallet.sum(&paid) { changed.amount = sum; }
                    changed.slate_id = Some(paid);
                }
            }
            if changed != *order {
                if let Some(place) = next.get_or_insert_with(|| self.saved.clone()).orders.get_mut(at) { *place = changed; }
            }
        }
        let Some(next) = next else { return Ok(()) };
        // The file first: an order must not stay bound to what was given up.
        self.keep(next)?;
        for slate_id in away { wallet.give_up(&slate_id); }
        Ok(())
    }

    fn accept_by_itself(&mut self, wallet: &mut impl Wallet) {
        if !wallet.may_accept() { return; }
        let waiting = wallet.all_waiting();
        self.tried.retain(|ask| waiting.iter().any(|(id, ..)| id == ask));
        for (ask, _, sum) in waiting {
            // asked each time: the window may be locked in the middle
            if !wallet.may_accept() { return; }
            if self.tried.contains(&ask) || self.saved.orders.iter().filter(|o| o.unsure).count() >= MAX_UNSURE { continue; }
            let Some(order) = self.saved.orders.iter()
                .find(|o| o.open() && o.amount == sum && o.earlier.len() < MAX_TRIES
                    && self.refused.get(&o.id).is_none_or(|n| *n < MAX_TRIES)).map(|o| o.id.clone()) else { continue };
            self.tried.insert(ask);
            let _ = self.take(wallet, &Accept { order, ask }, true);
        }
    }

    fn tell(&mut self, wallet: &mut impl Wallet) {
        if self.awaited.iter().any(|id| wallet.stand(id) != Stand::Waiting) { self.told = false; }
        if !self.told {
            // An order bound before the comparison may turn out to be open. One
            // bound to a payment that is not in the chain may still be paid by
            // its buyer: that is no payout of a pool.
            self.awaited = self.saved.orders.iter().filter(|o| !o.cancelled && !o.unsure)
                .filter_map(|o| o.slate_id.clone()).filter(|id| wallet.stand(id) == Stand::Waiting).collect();
            let sums = self.saved.orders.iter()
                .filter(|o| may_be_paid(o, wallet) || (!self.compared && !o.cancelled)).map(|o| o.amount).collect();
            wallet.expect(self.file.is_some().then_some(sums));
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
            "list" => {
                let asked: List = serde_json::from_str(params).map_err(bad)?;
                let mut rest = self.saved.orders.iter().rev().filter(|o| asked.before.is_none_or(|n| o.number < n));
                let page: Vec<&Order> = rest.by_ref().take(PAGE).collect();
                let next = rest.next().and(page.last()).map(|o| o.number);
                Ok(json!({"orders": page.into_iter().map(Order::told).collect::<Vec<_>>(), "next": next}))
            }
            "open" => self.open(wallet, serde_json::from_str(params).map_err(bad)?, now),
            "accept" => self.take(wallet, &serde_json::from_str(params).map_err(bad)?, false),
            "release" => {
                let asked: Cancel = serde_json::from_str(params).map_err(bad)?;
                let mut next = self.saved.clone();
                let order = next.orders.iter_mut().find(|o| o.id == asked.order).ok_or_else(no_order)?;
                let Some(slate_id) = order.slate_id.clone().filter(|_| !order.cancelled) else { return Err(no_order()) };
                if wallet.stand(&slate_id) == Stand::InChain {
                    return Err(fail(-32070, "till_paid", ""));
                }
                order.let_go();
                let id = order.id.clone();
                // Another order may have got this sum meanwhile, and its buyer
                // may have it before the eyes: this one moves, not that one.
                let taken: BTreeSet<u64> = next.orders.iter()
                    .filter(|o| o.id != id && (o.unsure || may_be_paid(o, wallet))).map(|o| o.amount).collect();
                if let Some(order) = next.orders.iter_mut().find(|o| o.id == id && taken.contains(&o.amount)) {
                    order.amount = free_sum(order.asked, &taken).ok_or_else(|| fail(-32070, "till_same_sums", ""))?;
                }
                self.keep(next)?;
                wallet.give_up(&slate_id);
                self.saved.orders.iter().find(|o| o.id == id).map(Order::told).ok_or_else(no_order)
            }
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
                    order.unsure = false;
                    changed = true;
                }
                // the wallet did not answer: asked again the next time
                None => return Ok(()),
            }
        }
        if changed {
            keep_sums_apart(&mut next.orders, wallet)?;
            self.keep(next)?;
        }
        self.compared = true;
        self.told = false;
        Ok(())
    }

    fn open(&mut self, wallet: &impl Wallet, asked: Open, now: u64) -> Result<Value, HostFail> {
        let sum = asked.amount.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(|| bad_params("amount"))?;
        // the wallet takes nothing smaller over Tor: such an order could never be paid
        if sum < fly_paycore_bridge::ONION_MIN_AMOUNT { return Err(fail(-32070, "till_too_small", "")); }
        let comment = asked.comment.trim();
        if comment.chars().count() > MAX_COMMENT || comment.chars().any(char::is_control) {
            return Err(bad_params("comment"));
        }
        if asked.worth.chars().count() > MAX_COMMENT || asked.worth.chars().any(char::is_control) {
            return Err(bad_params("worth"));
        }
        let mut next = self.saved.clone();
        if next.orders.len() >= MAX_ORDERS {
            // the oldest one that is over makes room; one a buyer may still pay does not
            let over = next.orders.iter().position(|o| !may_be_paid(o, wallet)).ok_or_else(|| fail(-32070, "till_full", ""))?;
            next.orders.remove(over);
        }
        // The sum of a payment that may stay away is not given to another order.
        let taken = self.saved.orders.iter().filter(|o| may_be_paid(o, wallet)).map(|o| o.amount).collect();
        let amount = free_sum(sum, &taken).ok_or_else(|| fail(-32070, "till_same_sums", ""))?;
        let number = self.saved.last.checked_add(1).ok_or_else(|| fail(-32070, "till_full", ""))?;
        let order = Order { id: hex::encode(*crate::random::<16>()?), number, amount, asked: sum, comment: comment.to_owned(),
            at: now, worth: asked.worth, slate_id: None, cancelled: false, unsure: false, earlier: Vec::new() };
        let told = order.told();
        next.last = number;
        next.orders.push(order);
        self.keep(next)?;
        Ok(told)
    }

    fn take(&mut self, wallet: &mut impl Wallet, asked: &Accept, by_itself: bool) -> Result<Value, HostFail> {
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
            if let Some(order) = next.orders.get_mut(at) {
                order.unsure = by_itself && to.is_some();
                order.slate_id = to;
            }
            next
        };
        self.keep(bind(&self.saved, Some(slate_id.clone())))?;
        // The window may have been locked while the file was written.
        if by_itself && !wallet.may_accept() {
            self.unbind(bind(&self.saved, None))?;
            return Err(fail(-32070, "till_not_accepted", ""));
        }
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
                    if by_itself {
                        let n = self.refused.entry(asked.order.clone()).or_default();
                        *n = n.saturating_add(1);
                    }
                    self.unbind(bind(&self.saved, None))?;
                }
                Err(why)
            }
        }
    }

    /// Takes a binding back. If that cannot be written, the order stays bound to
    /// a payment the wallet does not have: it is compared again at the next step.
    fn unbind(&mut self, next: Saved) -> Result<(), HostFail> {
        self.keep(next).inspect_err(|_| self.compared = false)
    }
}

/// An order whose buyer may still send a payment of its sum: it is open, or
/// the payment it is bound to is not in the chain yet and may stay away.
fn may_be_paid(order: &Order, wallet: &impl Wallet) -> bool {
    !order.cancelled && (order.unsure || order.slate_id.as_ref().is_none_or(|id| wallet.stand(id) == Stand::Waiting))
}

/// Two open orders may have one sum after one of them was opened again: the
/// later one is moved. A sum that another order may still be paid is not taken.
fn keep_sums_apart(orders: &mut [Order], wallet: &impl Wallet) -> Result<(), HostFail> {
    let mut taken: BTreeSet<u64> = orders.iter()
        .filter(|o| o.unsure || !o.open() && may_be_paid(o, wallet)).map(|o| o.amount).collect();
    for order in orders.iter_mut().filter(|o| o.open()) {
        if !taken.insert(order.amount) {
            order.amount = free_sum(order.asked, &taken).ok_or_else(|| fail(-32070, "till_same_sums", ""))?;
            taken.insert(order.amount);
        }
    }
    Ok(())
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
        may: bool,
        in_chain: Vec<String>,
        away: Vec<String>,
        given_up: Vec<String>,
        sums: std::collections::BTreeMap<String, u64>,
        expected: Option<BTreeSet<u64>>,
    }

    impl Wallet for Fake {
        fn waiting(&mut self, ask: u64) -> Option<(String, u64)> {
            self.waiting.iter().find(|w| w.0 == ask).map(|w| (w.1.clone(), w.2))
        }
        fn may_accept(&self) -> bool { self.may }
        fn all_waiting(&self) -> Vec<(u64, String, u64)> { self.waiting.clone() }
        fn stand(&self, slate_id: &str) -> Stand {
            let among = |list: &[String]| list.iter().any(|s| s == slate_id);
            if among(&self.in_chain) { Stand::InChain } else if among(&self.away) { Stand::Away } else { Stand::Waiting }
        }
        fn sum(&self, slate_id: &str) -> Option<u64> { self.sums.get(slate_id).copied() }
        fn give_up(&mut self, slate_id: &str) { self.given_up.push(slate_id.to_owned()); }
        fn accept(&mut self, ask: u64, slate_id: &str) -> Result<Value, HostFail> {
            if let Some(paid) = self.waiting.iter().find(|w| w.0 == ask) { self.sums.insert(slate_id.to_owned(), paid.2); }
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

    /// Accepted on the main screen, a payment of an open order is that order's.
    #[test]
    fn a_payment_accepted_on_the_main_screen_pays_its_order() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut service, mut wallet) = (till(dir.path()), Fake::default());
        assert!(service.open(&wallet, Open { amount: "500000".into(), comment: String::new(), worth: String::new() }, 100).is_err(), "too small for the wallet");
        let order = ok(&mut service, &mut wallet, "open", json!({"amount": GRIN.to_string()}))?;
        wallet.waiting = vec![(1, "aa".into(), GRIN), (2, "bb".into(), 2 * GRIN)];
        let shown = |id: u64, slate: &str| json!({"id": id, "slate_id": slate}).to_string();
        // another sum, another payment than the one shown, one that is gone: none of the till's business
        for (id, slate) in [(2, "bb"), (1, "bb"), (9, "aa")] {
            assert!(service.shown(&mut wallet, &shown(id, slate)).is_none(), "{id} {slate}");
        }
        let answer = service.shown(&mut wallet, &shown(1, "aa")).checked()?.map_err(|f| f.kind.to_string()).checked()?;
        assert_eq!(answer.get("slate"), Some(&json!("reply")));
        assert_eq!(answer.pointer("/order/id"), order.get("id"));
        assert_eq!(answer.pointer("/order/slate_id"), Some(&json!("aa")));
        // sent once more, the wallet repeats its reply and no order is touched
        wallet.waiting.push((3, "aa".into(), GRIN));
        ok(&mut service, &mut wallet, "open", json!({"amount": GRIN.to_string()}))?;
        assert!(service.shown(&mut wallet, &shown(3, "aa")).is_none());
        Ok(())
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
        assert_eq!(wallet.expected, Some(BTreeSet::from([a_sum, b_sum])), "a payment that is not in the chain may be sent anew");
        assert_eq!(order(&mut till, &mut wallet, 5 * GRIN / 2, "")?.1, 2_500_002_000, "and is no payment of another order");
        wallet.in_chain.extend(["s-a".into(), "s-b".into()]);
        till.tell(&mut wallet);
        assert_eq!(wallet.expected, Some(BTreeSet::from([2_500_002_000])), "a paid order waits for nothing");
        // the same code paid again is no second payment of the order
        wallet.waiting = vec![(4, "s-a2".into(), a_sum)];
        assert_eq!(refused(&mut till, &mut wallet, "accept", json!({"order": a, "ask": 4})).as_deref(), Some("till_paid"));
        assert_eq!(refused(&mut till, &mut wallet, "cancel", json!({"order": a})).as_deref(), Some("till_paid"));
        // a sum is free again when its order is no longer open
        assert_eq!(order(&mut till, &mut wallet, 5 * GRIN / 2, "")?.1, 2_500_000_000);
        Ok(())
    }

    fn listed(service: &mut Service, wallet: &mut Fake, id: &str) -> TestResult<Value> {
        Ok(ok(service, wallet, "list", json!({}))?["orders"].as_array().checked()?.iter().find(|o| o["id"] == id).checked()?.clone())
    }

    #[test]
    fn only_the_exact_sum_of_an_open_order_is_accepted_by_itself() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut till, mut wallet) = (till(dir.path()), Fake::default());
        let (a, sum) = order(&mut till, &mut wallet, GRIN, "coffee")?;
        wallet.waiting = vec![(1, "near".into(), sum + 1), (2, "exact".into(), sum), (3, "again".into(), sum)];
        till.step(&mut wallet);
        assert_eq!(bound(&mut till, &mut wallet)?, [None], "the seller did not allow it");
        wallet.may = true;
        till.step(&mut wallet);
        till.step(&mut wallet);
        assert_eq!(bound(&mut till, &mut wallet)?, [Some("exact".into())]);
        assert_eq!(wallet.waiting.iter().map(|w| w.0).collect::<Vec<_>>(), [1, 3], "one payment for one order");
        assert_eq!(listed(&mut till, &mut wallet, &a)?["unsure"], json!(true));
        // its sum is not given away while the payment may stay away
        assert_ne!(order(&mut till, &mut wallet, GRIN, "")?.1, sum);
        wallet.in_chain.push("exact".into());
        till.step(&mut wallet);
        assert_eq!(listed(&mut till, &mut wallet, &a)?["unsure"], json!(false));
        // paid: the file is again one that an earlier version reads
        let plain = serde_json::to_value(&till.saved).checked()?;
        assert!(plain["orders"].as_array().checked()?.iter().all(|o| o.get("unsure").is_none() && o.get("earlier").is_none()));
        wallet.in_chain.clear();
        wallet.away.push("exact".into());
        till.step(&mut wallet);
        assert_eq!(bound(&mut till, &mut wallet)?.last(), Some(&Some("exact".into())), "a payment that was in the chain is not given up");
        Ok(())
    }

    #[test]
    fn an_empty_request_does_not_close_an_order_and_a_late_payment_is_not_lost() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut till, mut wallet) = (till(dir.path()), Fake { may: true, ..Fake::default() });
        let (a, sum) = order(&mut till, &mut wallet, GRIN, "coffee")?;
        wallet.waiting = vec![(1, "empty".into(), sum)];
        till.step(&mut wallet);
        wallet.away.push("empty".into());
        till.step(&mut wallet);
        assert_eq!((bound(&mut till, &mut wallet)?, wallet.given_up.clone()), (vec![None], vec!["empty".to_owned()]));
        assert_eq!(wallet.expected, Some(BTreeSet::from([sum])), "the buyer has a place again");
        wallet.waiting = vec![(2, "buyer".into(), sum)];
        till.step(&mut wallet);
        assert_eq!(bound(&mut till, &mut wallet)?, [Some("buyer".into())]);
        // the first one was real after all and came first; then the second one too
        wallet.in_chain.push("empty".into());
        till.step(&mut wallet);
        let now = listed(&mut till, &mut wallet, &a)?;
        assert_eq!((now["slate_id"].as_str(), &now["earlier"]), (Some("empty"), &json!(["buyer"])));
        wallet.in_chain.push("buyer".into());
        till.step(&mut wallet);
        assert_eq!(listed(&mut till, &mut wallet, &a)?, now, "both are told to the seller");
        // what was remembered outlives a restart
        drop(till);
        let mut again = super::tests::till(dir.path());
        assert_eq!(listed(&mut again, &mut wallet, &a)?["earlier"], json!(["buyer"]));
        Ok(())
    }

    #[test]
    fn a_stubborn_stranger_takes_only_so_many_places() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut till, mut wallet) = (till(dir.path()), Fake { may: true, ..Fake::default() });
        let (_, sum) = order(&mut till, &mut wallet, GRIN, "coffee")?;
        for n in 0..10u64 {
            wallet.waiting = vec![(n, format!("e{n}"), sum)];
            till.step(&mut wallet);
            wallet.away.push(format!("e{n}"));
            till.step(&mut wallet);
        }
        assert_eq!(wallet.given_up.len(), MAX_TRIES);
        assert_eq!(wallet.waiting.len(), 1, "the next one waits for the seller");
        let dir = tempfile::tempdir().checked()?;
        let (mut till, mut wallet) = (super::tests::till(dir.path()), Fake { may: true, ..Fake::default() });
        for n in 0..12u64 {
            let (_, sum) = order(&mut till, &mut wallet, GRIN, "")?;
            wallet.waiting.push((n, format!("e{n}"), sum));
        }
        till.step(&mut wallet);
        assert_eq!(wallet.waiting.len(), 12 - MAX_UNSURE, "places are left for the owner's hand");
        Ok(())
    }

    #[test]
    fn requests_the_wallet_refuses_are_tried_only_so_many_times() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut till, mut wallet) = (till(dir.path()), Fake { may: true, fails: Some(false), ..Fake::default() });
        let (a, sum) = order(&mut till, &mut wallet, GRIN, "coffee")?;
        let mut left = 0;
        for n in 0..10u64 {
            wallet.waiting = vec![(n, format!("bad{n}"), sum)];
            till.step(&mut wallet);
            left += wallet.waiting.len();
        }
        assert_eq!(left, 10 - MAX_TRIES, "the others wait for the seller");
        assert_eq!(bound(&mut till, &mut wallet)?, [None]);
        // the seller still accepts by hand, and another order is not touched
        wallet.fails = None;
        let (_, other) = order(&mut till, &mut wallet, GRIN, "tea")?;
        wallet.waiting = vec![(20, "buyer".into(), sum), (21, "guest".into(), other)];
        till.step(&mut wallet);
        assert_eq!(bound(&mut till, &mut wallet)?.iter().flatten().collect::<Vec<_>>(), ["guest"]);
        ok(&mut till, &mut wallet, "accept", json!({"order": a, "ask": 20}))?;
        assert_eq!(listed(&mut till, &mut wallet, &a)?["slate_id"], json!("buyer"));
        Ok(())
    }

    /// An empty request holds the order; its buyer's payment is no payout.
    #[test]
    fn the_sum_of_an_order_stays_expected_until_its_payment_is_in_the_chain() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut till, mut wallet) = (till(dir.path()), Fake { may: true, ..Fake::default() });
        let (_, sum) = order(&mut till, &mut wallet, GRIN, "coffee")?;
        wallet.waiting = vec![(1, "empty".into(), sum)];
        till.step(&mut wallet);
        assert_eq!(bound(&mut till, &mut wallet)?, [Some("empty".into())]);
        assert_eq!(wallet.expected, Some(BTreeSet::from([sum])));
        wallet.in_chain.push("empty".into());
        till.step(&mut wallet);
        assert_eq!(wallet.expected, Some(BTreeSet::new()));
        Ok(())
    }

    #[test]
    fn the_seller_opens_an_order_again_unless_it_is_paid() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut till, mut wallet) = (till(dir.path()), Fake::default());
        let (a, sum) = order(&mut till, &mut wallet, GRIN, "coffee")?;
        assert_eq!(refused(&mut till, &mut wallet, "release", json!({"order": a})).as_deref(), Some("till_no_order"));
        wallet.waiting = vec![(1, "s1".into(), sum)];
        ok(&mut till, &mut wallet, "accept", json!({"order": a, "ask": 1}))?;
        assert_eq!(listed(&mut till, &mut wallet, &a)?["unsure"], json!(false), "taken by hand");
        // taken by hand, its payment stayed away, and its sum went to another order
        wallet.away.push("s1".into());
        let (b, other) = order(&mut till, &mut wallet, GRIN, "tea")?;
        assert_eq!(other, sum);
        ok(&mut till, &mut wallet, "release", json!({"order": a}))?;
        assert_eq!(listed(&mut till, &mut wallet, &b)?["amount"], json!(sum.to_string()), "the buyer of the other order has its sum before the eyes");
        assert_ne!(listed(&mut till, &mut wallet, &a)?["amount"], json!(sum.to_string()));
        wallet.in_chain.push("s1".into());
        till.step(&mut wallet);
        assert_eq!(listed(&mut till, &mut wallet, &a)?["slate_id"], json!("s1"), "its late payment is not lost");
        assert_eq!(listed(&mut till, &mut wallet, &a)?["amount"], json!(sum.to_string()), "and pays the sum it was accepted for");
        assert_eq!(refused(&mut till, &mut wallet, "release", json!({"order": a})).as_deref(), Some("till_paid"));
        Ok(())
    }

    /// The payment of the other order is not in the chain yet and its buyer may
    /// send again: the order opened again does not get his sum.
    #[test]
    fn an_order_opened_again_takes_no_sum_that_is_still_awaited() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut till, mut wallet) = (till(dir.path()), Fake::default());
        let (a, sum) = order(&mut till, &mut wallet, GRIN, "coffee")?;
        wallet.waiting = vec![(1, "s1".into(), sum)];
        ok(&mut till, &mut wallet, "accept", json!({"order": a, "ask": 1}))?;
        wallet.away.push("s1".into());
        let (b, same) = order(&mut till, &mut wallet, GRIN, "tea")?;
        assert_eq!(same, sum);
        wallet.waiting = vec![(2, "s2".into(), sum)];
        ok(&mut till, &mut wallet, "accept", json!({"order": b, "ask": 2}))?;
        ok(&mut till, &mut wallet, "release", json!({"order": a}))?;
        assert_ne!(listed(&mut till, &mut wallet, &a)?["amount"], json!(sum.to_string()));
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
        wallet.away.push("s2".into());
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
    fn a_full_till_is_told_in_lines_the_window_reads() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut till, mut wallet) = (till(dir.path()), Fake::default());
        till.saved.orders = (1..=5000).map(|number| Order { id: format!("{number:032}"), number, amount: GRIN, asked: GRIN,
            comment: "🙂".repeat(MAX_COMMENT), at: 1, worth: "🙂".repeat(MAX_COMMENT), slate_id: Some(format!("{number:032}")),
            cancelled: false, unsure: false, earlier: vec!["0".repeat(32); MAX_TRIES] }).collect();
        till.compared = true;
        let (mut seen, mut before) = (Vec::new(), Value::Null);
        loop {
            let page = ok(&mut till, &mut wallet, "list", json!({"before": before}))?;
            assert!(page.to_string().len() < 1 << 20);
            seen.extend(page["orders"].as_array().checked()?.iter().filter_map(|o| o["number"].as_u64()));
            before = page["next"].clone();
            if before.is_null() { break; }
        }
        assert_eq!(seen, (1..=5000).rev().collect::<Vec<_>>());
        // any of them may still be paid: none makes room for one more
        till.saved.last = 5000;
        for order in &mut till.saved.orders { order.comment.clear(); order.worth.clear(); }
        let more = || Open { amount: (2 * GRIN).to_string(), comment: String::new(), worth: String::new() };
        assert_eq!(till.open(&wallet, more(), 2).err().map(|e| e.kind), Some("till_full"));
        // two are over: the older one goes, and nothing else
        wallet.in_chain = vec![format!("{:032}", 9), format!("{:032}", 7)];
        assert!(till.open(&wallet, more(), 3).is_ok());
        assert_eq!((till.saved.orders.len(), till.saved.last), (5000, 5001));
        let kept = |number| till.saved.orders.iter().any(|o| o.number == number);
        assert!(!kept(7) && kept(9) && kept(1) && kept(5001));
        Ok(())
    }

    #[test]
    fn bad_orders_and_an_unreadable_file_change_nothing() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (mut service, mut wallet) = (till(dir.path()), Fake::default());
        for params in [json!({"amount": "0"}), json!({"amount": "-1"}), json!({"amount": "1.5"}), json!({"amount": 5}), json!({}),
            json!({"amount": "5000000000", "worth": "a\nb"}), json!({"amount": "5000000000", "comment": "a\nb"}), json!({"amount": "5000000000", "comment": "я".repeat(201)}), json!({"amount": "5000000000", "more": 1})] {
            assert!(refused(&mut service, &mut wallet, "open", params.clone()).is_some(), "{params}");
        }
        assert!(bound(&mut service, &mut wallet)?.is_empty());
        let (id, _) = order(&mut service, &mut wallet, 5 * GRIN, &"я".repeat(200))?;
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
