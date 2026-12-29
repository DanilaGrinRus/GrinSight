//! Wallet-scoped process lifetimes and RPC dispatch for optional modules.
mod history;
mod reach;

use crate::connection::local_seconds as now;
use crate::profile::Secrets;
use crate::session::{HostBridge, Places};
use crate::{answer, HostFail};
use fly_paycore_bridge::runner::ProfileServices;
use serde::Deserialize;
use serde_json::{value::RawValue, Value};

pub(super) struct Modules {
    contact_slot: crate::contact_v2::Slot,
    contacts: crate::contact_v2::Access,
    transfer: crate::transfer::Slot,
    requests: crate::chat_requests::Service,
    board: crate::board::Service,
    senders: crate::senders::Service,
    till: crate::till::Service,
    deals: crate::deals::Service,
    copies: crate::transfer::copies::Service,
    reach: reach::Reach,
    history: history::Snapshots,
    #[cfg(feature = "exchange-orkoswap")]
    exchange: crate::exchange::Service,
}

#[derive(Deserialize)]
struct Request<'a> {
    method: &'a str,
    #[serde(default)]
    id: Value,
    #[serde(default, borrow)]
    params: Option<&'a RawValue>,
}

impl Modules {
    pub(super) fn new(
        places: &Places, secrets: &Secrets, transfer: crate::transfer::Slot, witnesses: crate::module_file::RouteWitnesses,
        contact_slot: crate::contact_v2::Slot, contacts: crate::contact_v2::Access,
        copy_stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self {
            contact_slot,
            contacts,
            transfer,
            requests: crate::chat_requests::Service::new(places, secrets),
            board: crate::board::Service::with_witness(places, secrets, witnesses.board),
            senders: crate::senders::Service::new(places, secrets),
            till: crate::till::Service::new(places, secrets),
            deals: crate::deals::Service::new(places, secrets),
            copies: crate::transfer::copies::Service::new(places, secrets, copy_stopped),
            reach: reach::Reach::new(places, secrets),
            history: history::Snapshots::default(),
            #[cfg(feature = "exchange-orkoswap")]
            exchange: crate::exchange::Service::with_witness(places, secrets, witnesses.exchange),
        }
    }
}

impl ProfileServices<HostBridge> for Modules {
    fn call(&mut self, bridge: &mut HostBridge, line: &str) -> Option<String> {
        let request: Request<'_> = serde_json::from_str(line).ok()?;
        let params = request.params.map_or("null", RawValue::get);
        let result: Result<Value, HostFail> =
            if request.method == "host.transfer.capture" {
                self.transfer.capture(|root, dir, without_exchange| {
                    let mut wallet = bridge.transfer_snapshot()?;
                    let automatic = self.senders.complete_transfer(&mut wallet, bridge.receipt_time())?;
                    Ok(crate::transfer::Snapshot {
                        wallet,
                        automatic,
                        board: self.board.transfer_snapshot()?,
                        #[cfg(feature = "exchange-orkoswap")]
                        exchange: self.exchange.transfer_section(without_exchange)?,
                        #[cfg(not(feature = "exchange-orkoswap"))]
                        exchange: { let _ = without_exchange; None },
                        glaux: crate::glaux::transfer_snapshot(root, dir)?,
                    })
                })
            } else if request.method == "host.transfer.changes" {
                self.transfer.compare(|copy| bridge.core().transfer_changes(copy))
            } else if request.method == "host.contact_commit" {
                self.contact_slot.run(bridge).map_err(crate::bad_params).map(|_| Value::Null)
            } else if request.method == "host.contact_legacy" {
                let records: Vec<_> = bridge.core().contacts().into_iter().map(|c|
                    serde_json::json!({"key":hex::encode(c.key),"name":c.name,"invite":c.glaux_invite,
                        "person":bridge.person_id(&c.key).map(hex::encode)})
                ).collect();
                Ok(Value::Array(records))
            } else if request.method == "host.contact_mail" {
                // Not a public host method. Only the authenticated contact
                // workflow in the outer host can submit this worker command.
                serde_json::from_str(params).map_err(|_| crate::bad_params("params"))
                    .and_then(|params| self.requests.contact_mail(bridge, params, now()))
            } else if request.method == "host.chat_requests" {
                serde_json::from_str(params)
                    .map_err(|_| crate::bad_params("params"))
                    .and_then(|params| self.requests.call(bridge, params, now()))
            } else if let Some(method) = request.method.strip_prefix("host.till.") {
                self.till.call(bridge, method, params, now())
            } else if request.method == "paycore.onion.accept" {
                self.till.accept_shown(bridge, params)?
            } else if let Some(method) = request.method.strip_prefix("host.deals.") {
                self.deals.call(bridge, method, params, now())
            } else if let Some(method) = request.method.strip_prefix("host.copies.") {
                self.copies.call(bridge, method, params)
            } else if let Some(method) = request.method.strip_prefix("host.board.") {
                serde_json::from_str(params)
                    .map_err(|_| crate::bad_params("params"))
                    .and_then(|params| self.board.call(bridge, method, params))
            } else if let Some(method) = request.method.strip_prefix("host.book.") {
                serde_json::from_str(params)
                    .map_err(|_| crate::bad_params("params"))
                    .and_then(|params: Value| crate::book::call(method, &params))
            } else if let Some(method) = request.method.strip_prefix("host.exchange.") {
                #[cfg(feature = "exchange-orkoswap")]
                {
                    self.exchange.call(bridge, method, params)
                }
                #[cfg(not(feature = "exchange-orkoswap"))]
                {
                    if method == "status" {
                        Ok(serde_json::json!({"available":false,"enabled":false,"phase":"off"}))
                    } else {
                        Err(crate::bad_params("exchange unavailable in this build"))
                    }
                }
            } else if request.method == "paycore.contacts.check" {
                // The owner read the words with this contact and they differ.
                let args: Value = serde_json::from_str(params).ok()?;
                if args.get("on").and_then(Value::as_bool) == Some(false) {
                    if let Err(error) = self.requests.differs(bridge, args.get("key").and_then(Value::as_str).unwrap_or_default(), now()) {
                        return Some(answer(&request.id, Err(error)).to_string());
                    }
                    return None;
                }
                let raw = bridge.call(line);
                if serde_json::from_str::<Value>(&raw).is_ok_and(|v| v.pointer("/result/checked") == Some(&Value::Bool(true))) {
                    // The mark stands; at worst the earlier "differ" is still shown
                    let _ = self.requests.agrees(bridge, args.get("key").and_then(Value::as_str).unwrap_or_default(), now());
                }
                return Some(raw);
            } else if request.method == "paycore.contacts.list" {
                let raw = bridge.call(line);
                return Some(self.reach.decorate(&raw, now()).unwrap_or(raw));
            } else if matches!(request.method,
                "paycore.send.prepare" | "paycore.onion.send" | "paycore.messages.send"
                | "paycore.delivery.pump" | "paycore.delivery.receive" | "paycore.onion.pump")
            {
                let raw = bridge.call(line);
                self.reach.called(bridge, request.method, params, &raw, now());
                return Some(raw);
            } else if request.method == "paycore.history" {
                let args: Value = serde_json::from_str(params).ok()?;
                if let Some(cursor) = args.get("cursor") {
                    let result = cursor.as_str().ok_or_else(|| crate::bad_params("cursor"))
                        .and_then(|cursor| self.history.page(cursor));
                    return Some(answer(&request.id, result).to_string());
                }
                let raw = bridge.call(line);
                #[cfg(feature = "exchange-orkoswap")]
                let raw = self.exchange.decorate_history(&raw).unwrap_or(raw);
                // Which contact delivered an incoming payment
                let raw = self.senders.decorate_history(&raw).unwrap_or(raw);
                if args.get("paged").and_then(Value::as_bool) != Some(true) { return Some(raw); }
                let mut response: Value = serde_json::from_str(&raw).ok()?;
                let Some(body) = response.get_mut("result") else { return Some(raw) };
                let result = self.history.open(body.take());
                return Some(answer(&request.id, result).to_string());
            } else if request.method == "paycore.delivery.reply" {
                // the wallet answers as ever; the sender of a payment whose reply has gone is noted
                let raw = bridge.call(line);
                self.senders.replied(params, &raw, now());
                return Some(raw);
            } else {
                return None;
            };
        Some(answer(&request.id, result).to_string())
    }

    fn poll(&mut self, _bridge: &mut HostBridge) -> Vec<String> {
        self.reach.poll();
        self.requests.poll(_bridge, now());
        self.requests.welcome(_bridge, &self.contacts, now());
        self.requests.give_the_address(_bridge, &self.contacts, now());
        self.till.poll(_bridge);
        self.copies.poll(_bridge, &self.senders, now());
        let events = self.board.poll();
        #[cfg(feature = "exchange-orkoswap")]
        self.exchange.poll(_bridge);
        events
    }

    fn observe(&mut self, _bridge: &mut HostBridge, note: &str) {
        let Ok(note) = serde_json::from_str::<Value>(note) else { return };
        if note.get("method").and_then(Value::as_str) != Some("paycore.event") { return; }
        let Some(source) = note.pointer("/params/source").and_then(Value::as_str) else { return };
        let Some(event) = note.pointer("/params/event") else { return };
        let at = now();
        self.reach.event(source, event, at);
        if source == "events" { self.senders.observe_event(event, at); }
    }

    fn pause_network(&mut self) {
        self.board.pause_for_network();
        #[cfg(feature = "exchange-orkoswap")]
        self.exchange.pause();
    }

    // A helper whose route the change leaves alone goes on. Each
    // still compares its own configuration at its next step.
    fn pause_network_except(&mut self, kept: &fly_paycore_bridge::ports::Kept) {
        if !(kept.board || (kept.direct_modules && self.board.running_direct())) {
            self.board.pause_for_network();
        }
        #[cfg(feature = "exchange-orkoswap")]
        if !(kept.exchange || (kept.direct_modules && self.exchange.running_direct())) {
            self.exchange.pause();
        }
    }
}
