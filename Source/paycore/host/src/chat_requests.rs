//! A profile's pre-contact inbox. A request is never an ordinary message.
#[cfg(test)]
mod tests;
mod wire;
mod v2;
mod presentation;
mod personal;
mod welcome;

use fly_paycore_clock::LocalClock;
use crate::{
    bad_params, fail,
    module_file::ModuleFile,
    profile::{is_lower_hex, Network, Secrets},
    profile_io,
    session::{HostBridge, Places},
    HostFail,
};
use fly_paycore_mailbox::{invitation_frame, Invitation, INVITATION_PREFIX};
use fly_paycore_wallet::{npub_decode, npub_encode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use crate::contact_v2::Mark;
use personal::Personal;
use welcome::Proved;
use wire::{decode_address, encode_address, peer_key, random_id, valid_name, Packet, TTL};
type Key = [u8; 32];
// Legacy snapshots used ten requests. Separate codes default to one;
// a saved v2 card explicitly requests an unlimited code.
#[derive(Clone, Copy, Serialize, Deserialize)]
enum CardLimit {
    Count(std::num::NonZeroU32),
    Unlimited,
}

impl Default for CardLimit {
    fn default() -> Self {
        Self::Count(std::num::NonZeroU32::MIN)
    }
}

const MAX_SEPARATE: usize = 128;
// Reserve 64 of 512 slots for invited contacts.
const MAX_OPEN_ITEMS: usize = 448;
// At capacity, replace the oldest uninvited request at most once a minute.
const DISPLACE_EVERY: u64 = 60;
/// Requests of one person kept until they expire, decided ones included.
const MAX_RECORDS: usize = 8;
/// Requests kept in memory while the list is full, one of each sender.
const MAX_PUT_OFF: usize = 512;
/// Beyond that the relay keeps them. When there is room again it is asked anew,
/// at most this often.
const ASK_AGAIN_EVERY: Duration = Duration::from_secs(60);
/// How far the clocks of two devices may differ, in seconds.
const SKEW: u64 = 300;
const AFTER_FAILURE: Duration = Duration::from_secs(10);

pub(crate) fn valid_id(s: &str) -> bool {
    is_lower_hex(s, 32)
}

#[derive(Clone, Serialize, Deserialize)]
struct SeparateCard {
    handle: String,
    code: String,
    limit: CardLimit,
    used: u64,
    // Left out when empty: the witness of an earlier version covers these bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    personal: Option<Personal>,
}

enum Admission {
    Open,
    /// The code, and what the first answer to it proves.
    Separate(usize, Option<Mark>),
    /// One more person with the one-time code of another.
    Another(usize),
    /// The same, written down already.
    Told(usize),
    /// Somebody whose card had no address: the new one may name it.
    Friend,
}

impl CardLimit {
    fn read(limit: &Value) -> Result<Self, HostFail> {
        if limit.as_str() == Some("unlimited") {
            return Ok(Self::Unlimited);
        }
        limit
            .as_u64()
            .filter(|n| *n <= i32::MAX as u64)
            .and_then(|n| u32::try_from(n).ok())
            .and_then(std::num::NonZeroU32::new)
            .map(Self::Count)
            .ok_or_else(|| bad_params("limit"))
    }

    fn remaining(self, used: u64) -> Option<u64> {
        match self {
            Self::Count(n) => Some(u64::from(n.get()).saturating_sub(used)),
            Self::Unlimited => None,
        }
    }

    fn value(self) -> Value {
        match self {
            Self::Count(n) => json!(n),
            Self::Unlimited => json!("unlimited"),
        }
    }
}

fn legacy_limit() -> CardLimit {
    CardLimit::Count(std::num::NonZeroU32::new(10).unwrap_or(std::num::NonZeroU32::MIN))
}

pub(super) fn directory(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("requests-{}", hex::encode(instance)))
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Off,
    #[default]
    Card,
    Any,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Incoming,
    Approving,
    Receipt,
    Closed,
    Queued,
    Sent,
    Completing,
    Accepted,
}

#[derive(Clone, Serialize, Deserialize)]
struct Item {
    peer: Key,
    // Unique local handle. Two different senders can choose the same wire ID.
    handle: String,
    packet: Packet,
    name: String,
    address: String,
    phase: Phase,
    /// Incoming: the one-time code it answered first, and what that proves.
    /// Outgoing: the kind of the code it carried; the code is not ours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proof: Option<(String, Mark)>,
    /// From a person of the book whose address is not known yet. Taken by
    /// itself if the address is all that is new.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    friend: bool,
}

impl Item {
    fn outbound(&self) -> bool {
        matches!(
            self.phase,
            Phase::Queued | Phase::Sent | Phase::Completing | Phase::Accepted
        )
    }
    fn close(&mut self) {
        self.phase = Phase::Closed;
        self.packet = self.packet.receipt();
        self.name.clear();
        self.address.clear();
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    presentation: presentation::Binding,
    owner: Key,
    mode: Mode,
    // A generation invalidates stale issuance requests. It never admits an incoming packet.
    #[serde(default)]
    epoch: String,
    // Only read on import of the earlier encrypted format.
    #[serde(default, rename = "code", skip_serializing)]
    legacy_code: String,
    #[serde(default, rename = "card_used", skip_serializing)]
    legacy_used: u64,
    #[serde(default = "legacy_limit", rename = "card_limit", skip_serializing)]
    legacy_cap: CardLimit,
    #[serde(default)]
    separate: Vec<SeparateCard>,
    blocked: BTreeSet<Key>,
    // A previously rejected introduction must not silently suppress ordinary
    // messages after the owner later adds that person.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    blocked_chat: BTreeSet<Key>,
    items: Vec<Item>,
    /// The people proved by a one-time code. An earlier version leaves them
    /// out when it writes: they become contacts like any other.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    proved: Vec<Proved>,
    /// The persons whose six words differed, with the address they were read for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    refuted: Vec<(Key, Option<Key>)>,
    /// The owner's card was signed without the address only because the words
    /// were not written down yet: the next one has it. Not kept with the card,
    /// whose record an earlier version reads word for word.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    address_due: bool,
    /// The persons who still have the card without the address.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    address_for: Vec<Key>,
    /// The contacts whose address is not known. Read from the wallet, never written.
    #[serde(skip)]
    friends: BTreeSet<Key>,
    since: u64,
    // When a waiting request last gave its place to a new one. Never written.
    #[serde(skip)]
    displaced_at: u64,
}

fn npub(key: &Key) -> Result<String, HostFail> {
    npub_encode(key).map_err(|_| bad_params("npub"))
}

impl Saved {
    fn set_chat_block(&mut self, key: Key, peer: Option<Key>, blocked: bool) -> Result<(), HostFail> {
        let keys = std::iter::once(key).chain(peer);
        if blocked {
            let extra = keys.clone().filter(|k| !self.blocked_chat.contains(k)).count();
            if self.blocked_chat.len().saturating_add(extra) > 256 {
                return Err(bad_params("blocked"));
            }
            self.blocked_chat.extend(keys);
        } else {
            for k in keys { self.blocked_chat.remove(&k); }
        }
        Ok(())
    }

    fn upgrade_cards(&mut self) -> Result<(), HostFail> {
        if self.mode != Mode::Card || !self.epoch.is_empty() {
            return Ok(());
        }
        self.epoch = random_id()?;
        if !self.legacy_code.is_empty() {
            self.separate.push(SeparateCard {
                handle: random_id()?,
                code: std::mem::take(&mut self.legacy_code),
                limit: self.legacy_cap,
                used: self.legacy_used,
                personal: None,
            });
        }
        Ok(())
    }

    fn issue(&mut self, args: &Value) -> Result<Value, HostFail> {
        if self.mode != Mode::Card || self.epoch.is_empty() || field(args, "epoch") != self.epoch {
            return Err(bad_params("epoch"));
        }
        let card = SeparateCard {
            handle: random_id()?,
            code: random_id()?,
            limit: args
                .get("limit")
                .map(CardLimit::read)
                .transpose()?
                .unwrap_or_default(),
            used: 0,
            personal: None,
        };
        self.make_room(crate::connection::local_seconds())?;
        let issued = json!({"id":card.handle,"code":card.code});
        self.separate.push(card);
        Ok(issued)
    }

    fn set_limit(&mut self, args: &Value) -> Result<(), HostFail> {
        let code = field(args, "code");
        if self.mode != Mode::Card || code.is_empty() || args.get("scope").is_some() {
            return Err(bad_params("code"));
        }
        let card = self
            .separate
            .iter_mut()
            .find(|c| c.code == code)
            .ok_or_else(|| bad_params("code"))?;
        if self.presentation.handle == card.handle {
            return Err(bad_params("permanent personal invitation"));
        }
        if card.personal.is_some() {
            return Err(bad_params("a code for one person"));
        }
        card.limit = CardLimit::read(&args["limit"])?;
        Ok(())
    }

    fn status(&self, net: Network) -> Result<Value, HostFail> {
        let mut introductions = Vec::new();
        let mut incoming = Vec::new();
        let mut outgoing = Vec::new();
        for item in &self.items {
            if item.packet.v2() {
                if item.phase == Phase::Incoming {
                    if let Some(event) = item.packet.intro(net, item.peer) {
                        introductions.push(json!({"id":item.handle,"reply":event.is_reply(),"name":event.sender().channels().name}));
                    }
                }
                continue;
            }
            if item.phase == Phase::Incoming {
                incoming.push(json!({"id":item.handle,"npub":npub(&item.peer)?,"name":item.name,"address":item.address,"text":item.packet.text}));
            } else if item.outbound() {
                let state = match item.phase {
                    Phase::Queued => "queued",
                    Phase::Accepted => "accepted",
                    _ => "sent",
                };
                outgoing.push(json!({"npub":npub(&item.peer)?,"state":state}));
            }
        }
        let blocked = self
            .blocked
            .iter()
            .map(npub)
            .collect::<Result<Vec<_>, _>>()?;
        let cards: Vec<_> = self.separate.iter().map(|c| {
            let mut row = json!({
                "id":c.handle, "limit":c.limit.value(), "used":c.used, "remaining":c.limit.remaining(c.used)
            });
            if let (Some(p), Some(fields)) = (&c.personal, row.as_object_mut()) { p.describe(fields); }
            row
        }).collect();
        Ok(json!({
            "mode":self.mode, "epoch":self.epoch, "cards":cards,
            "cards_full":self.separate.len() >= MAX_SEPARATE && self.separate.iter().all(|c| c.limit.remaining(c.used) != Some(0)),
            "incoming":incoming, "outgoing":outgoing, "introductions":introductions,
            "blocked":blocked, "ready":true, "address_due":self.address_due,
            "welcomed":self.welcomed(), "doubts":self.doubts(),
            "blocked_contacts": self.blocked_chat.iter().map(|k| crate::profile::hex(k)).collect::<Vec<_>>()
        }))
    }

    /// The uninvited request that waited longest for the owner, in the order of
    /// arrival: the time inside a packet is the sender's word. Nothing the
    /// owner decided, sent or invited is ever given up.
    fn displaceable(&self, now: u64) -> Option<usize> {
        if now.abs_diff(self.displaced_at) < DISPLACE_EVERY {
            return None;
        }
        self.items
            .iter()
            .position(|i| i.phase == Phase::Incoming && i.packet.tag.is_empty())
    }

    /// Whether a packet is from before the inbox was last closed or its card
    /// renewed. `since` is this device's clock and `at` the sender's: they may
    /// differ as much as a packet from the future is let through for
    /// (`Packet::read`). One let in by its code needs no such look: codes of
    /// the earlier card are gone. A code that is gone lets nobody in.
    fn stale(&self, packet: &Packet, admission: &Admission) -> bool {
        matches!(admission, Admission::Open | Admission::Friend) && packet.at.saturating_add(SKEW) < self.since
    }

    fn crowded(&self) -> bool {
        self.items.len() >= 512 || self.items.iter().filter(|i| i.phase == Phase::Incoming).count() >= 64
    }

    /// Whether a request was refused only because the list is full. The relay
    /// does not hand it out again, so it is kept until the owner has decided
    /// on some. "From anyone" makes room by itself, unless all were invited.
    fn waits_for_room(&self, net: Network, (from, text): &Invitation, now: u64) -> bool {
        let makes_room = self.mode == Mode::Any
            && self.items.iter().any(|i| i.phase == Phase::Incoming && i.packet.tag.is_empty());
        self.crowded() && *from != self.owner && !self.blocked.contains(from)
            && Packet::read(text, net, now).is_some_and(|p| !p.accept
                && !self.items.iter().any(|i| i.peer == *from && !i.outbound() && (i.phase != Phase::Closed || i.packet.id == p.id))
                && match p.admits(self, net, *from, now) {
                    // one with a code has no other's place to take: it waits for a free one
                    Some(admission) => !self.stale(&p, &admission) && (!makes_room || !matches!(admission, Admission::Open)),
                    None => false,
                })
    }

    /// Takes the packets in their order; those there is no room for go to
    /// `put_off`. Whether anything changed.
    fn receive_all(&mut self, net: Network, packets: Vec<Invitation>, put_off: &mut Vec<Invitation>, now: u64) -> bool {
        let mut changed = false;
        for packet in packets {
            changed |= self.receive(net, packet.clone(), now).is_some();
            // Also when it was only noted that one more person came.
            if self.waits_for_room(net, &packet, now) {
                self.put_off(net, packet, put_off, now);
            }
        }
        changed
    }

    /// One place for a sender. The later request takes it, and any takes it
    /// from one that is no longer let in: the owner changed the code.
    fn put_off(&self, net: Network, packet: Invitation, list: &mut Vec<Invitation>, now: u64) {
        let written = |text: &str| Packet::read(text, net, now).map_or(0, |p| p.at);
        if let Some(earlier) = list.iter_mut().find(|(from, _)| *from == packet.0) {
            if !self.waits_for_room(net, earlier, now) || written(&packet.1) > written(&earlier.1) {
                *earlier = packet;
            }
            return;
        }
        if list.len() >= MAX_PUT_OFF { list.retain(|earlier| self.waits_for_room(net, earlier, now)); }
        if list.len() < MAX_PUT_OFF { list.push(packet); }
    }

    fn receive(&mut self, net: Network, (from, text): Invitation, now: u64) -> Option<()> {
        if from == self.owner || self.blocked.contains(&from) {
            return None;
        }
        let mut p = Packet::read(&text, net, now)?;
        let name = if p.v2() { p.intro(net, from)?.sender().channels().name.clone() } else { p.name.clone() };
        if p.accept {
            let item = self.items.iter_mut().find(|i| {
                i.peer == from
                    && i.packet.id == p.id
                    && i.packet.v2() == p.v2()
                    // The same request may have gone twice, with one link and with
                    // another. An answer to either is an answer: the id is of the
                    // signed cards, and both are compared below.
                    && (p.v2() || i.packet.at == p.at)
                    && matches!(i.phase, Phase::Sent | Phase::Queued)
            })?;
            if p.v2() {
                let a = item.packet.intro(net,self.owner)?;
                let b = p.intro(net,from)?;
                if a.sender().id()!=b.recipient() || a.recipient()!=b.sender().id() {return None;}
                item.packet=p;
                item.phase=Phase::Incoming;
                return Some(());
            }
            item.phase = Phase::Completing;
            return Some(());
        }
        // Told before anything else: a full list must not hide that a code made
        // for one is in other hands.
        let another = match p.admits(self, net, from, now) {
            Some(Admission::Another(index)) => {
                let card = self.separate.get_mut(index)?;
                card.personal.as_mut()?.came(from, &name, now);
                let code = card.handle.clone();
                self.hold(&code);
                Some(index)
            }
            _ => None,
        };
        // A later request of one who waits takes the place of the earlier: their
        // card has changed, or they were given another link.
        let earlier = self.items.iter().position(|i| i.peer == from && i.phase == Phase::Incoming
            && i.packet.v2() && p.v2() && !i.packet.accept && p.at > i.packet.at);
        if let Some(index) = earlier {
            return self.replace(net, index, p, (from, &name), now).or(another.map(|_| ()));
        }
        // Keep tombstones until the original packet expires. Never evict an
        // unexpired decision to make room for a stranger.
        let crowded = self.crowded();
        if (crowded && self.mode != Mode::Any)
            || self.items.iter().any(|i| {
                i.peer == from && !i.outbound() && (i.phase != Phase::Closed || i.packet.id == p.id)
            })
        {
            return another.map(|_| ());
        }
        let admission = match another {
            Some(index) => Admission::Told(index),
            None => p.admits(self, net, from, now).filter(|admission| !self.stale(&p, admission))?,
        };
        let open = matches!(admission, Admission::Open);
        if crowded && !open {
            return another.map(|_| ());
        }
        let displaced = if open && (crowded || self.items.len() >= MAX_OPEN_ITEMS) {
            Some(self.displaceable(now)?)
        } else {
            None
        };
        let handle = random_id().ok()?;
        if let Some(index) = displaced {
            self.items.remove(index);
            self.displaced_at = now;
        }
        let friend = matches!(admission, Admission::Friend);
        let proof = self.admit(admission, &mut p, (from, &name), now)?;
        self.items.push(Item {
            friend,
            peer: from,
            handle,
            name: p.name.clone(),
            address: p.address.clone(),
            packet: p,
            phase: Phase::Incoming,
            proof,
        });
        Some(())
    }

    /// Uses up what lets the request in. What it proves, if anything.
    fn admit(&mut self, admission: Admission, p: &mut Packet, (from, name): (Key, &str), now: u64) -> Option<Option<(String, Mark)>> {
        Some(match admission {
            // A code that admits nobody does not mark the request as invited:
            // it gives its place to a new one like any other.
            Admission::Open => { p.tag.clear(); None }
            Admission::Friend => None,
            Admission::Told(index) | Admission::Another(index) => {
                self.separate.get_mut(index)?.personal.as_mut()?.asked(from);
                None
            }
            Admission::Separate(index, proves) => {
                let card = self.separate.get_mut(index)?;
                if let Some(personal) = card.personal.as_mut() {
                    personal.came(from, name, now);
                    personal.asked(from);
                }
                if card.handle != self.presentation.handle
                    || !matches!(card.limit, CardLimit::Unlimited)
                {
                    card.used = card.used.saturating_add(1);
                }
                proves.map(|purpose| (card.handle.clone(), purpose))
            }
        })
    }

    /// The same person asks anew while the first request waits. The handle is a
    /// new one: a decision made about the earlier does not fall on this.
    fn replace(&mut self, net: Network, index: usize, mut p: Packet, (from, name): (Key, &str), now: u64) -> Option<()> {
        let old = self.items.get(index)?;
        let same = old.packet.id == p.id;
        let admission = p.admits(self, net, from, now)?;
        // Without a new proof the same request is not worth more than before.
        if self.stale(&p, &admission) || (same && !matches!(admission, Admission::Separate(_, Some(_)))) {
            return None;
        }
        // The earlier one stays as a closed record, or the relay would bring it
        // back. One person can not fill the list with those.
        let room = if matches!(admission, Admission::Open) { MAX_OPEN_ITEMS } else { 512 };
        let records = |i: &&Item| i.peer == from && !i.outbound();
        if self.items.iter().any(|i| records(&i) && i.phase == Phase::Closed && i.packet.id == p.id)
            || (!same && (self.items.len() >= room || self.items.iter().filter(records).count() >= MAX_RECORDS))
        {
            return None;
        }
        let handle = random_id().ok()?;
        let friend = matches!(admission, Admission::Friend);
        let proof = self.admit(admission, &mut p, (from, name), now)?;
        let item = self.items.get_mut(index)?;
        let mut old = item.clone();
        *item = Item { peer: from, handle, name: p.name.clone(), address: p.address.clone(), packet: p, phase: Phase::Incoming, proof, friend };
        if !same {
            old.close();
            old.proof = None;
            self.items.push(old);
        }
        Some(())
    }

    fn send(
        &mut self,
        net: Network,
        bridge: &HostBridge,
        args: &Value,
        now: u64,
    ) -> Result<(), HostFail> {
        let to = peer_key(field(args, "npub"))?;
        if to == self.owner
            || self.blocked.contains(&to)
            || self.items.len() >= 544
            || self.items.iter().filter(|i| i.outbound()).count() >= 32
            || self.items.iter().any(|i| i.peer == to && i.outbound())
        {
            return Err(bad_params("recipient"));
        }
        let address = field(args, "address");
        if !address.is_empty() && decode_address(net, address).is_none() {
            return Err(bad_params("address"));
        }
        let alias = field(args, "alias").trim();
        let name = if alias.is_empty() {
            npub(&to)?
        } else if valid_name(alias) {
            alias.to_owned()
        } else {
            return Err(bad_params("alias"));
        };
        let own = if args["share_address"] == true {
            encode_address(
                net,
                {
                    bridge.core().may_receive().map_err(|_| fail(-32026, "words_first", ""))?;
                    bridge.core().receive_address().map_err(|_| bad_params("address"))?
                },
            )?
        } else {
            String::new()
        };
        let mut p = Packet {
            network: net.name().into(),
            id: random_id()?,
            at: now,
            accept: false,
            name: field(args, "name").trim().into(),
            text: field(args, "text").trim().into(),
            address: own,
            tag: String::new(),
            work: 0,
        };
        if p.v2(){return Err(bad_params("reserved request"));}
        p.prepare(net, field(args, "code"), self.owner, to)?;
        self.items.push(Item {
            peer: to,
            handle: random_id()?,
            name,
            address: address.into(),
            packet: p,
            phase: Phase::Queued,
            proof: None,
            friend: false,
        });
        Ok(())
    }

    fn decide(&mut self, id: &str, action: &str) -> Result<(), HostFail> {
        let item = self
            .items
            .iter_mut()
            .find(|i| i.handle == id && i.phase == Phase::Incoming)
            .ok_or_else(|| bad_params("id"))?;
        match action {
            "accept" if item.packet.v2() => return Err(bad_params("contact approval required")),
            "accept" => item.phase = Phase::Approving,
            "block" => {
                let peer = item.peer;
                if self.blocked.len() >= 256 {
                    return Err(bad_params("blocked"));
                }
                self.blocked.insert(peer);
                for i in self.items.iter_mut().filter(|i| i.peer == peer) {
                    i.close()
                }
            }
            _ => item.close(),
        }
        Ok(())
    }

    /// A request can arrive between showing the warning and committing the change.
    /// Reject stale confirmations without consuming any pending request or code.
    fn set_mode(&mut self, mode: Mode, confirmed: &Value, now: u64) -> Result<(), HostFail> {
        if mode == self.mode {
            return Ok(());
        }
        // Signed requests have their own window and stay in it whatever the mode.
        let pending = self.items.iter().filter(|i| i.phase == Phase::Incoming && !i.packet.v2());
        let handles = confirmed.as_array().map(Vec::as_slice).unwrap_or_default();
        if !pending.map(|i| Some(i.handle.as_str())).eq(handles.iter().map(Value::as_str)) {
            return Err(bad_params("incoming_changed"));
        }
        self.change_mode(mode, now)
    }

    fn change_mode(&mut self, mode: Mode, now: u64) -> Result<(), HostFail> {
        let rotating = mode == Mode::Card && self.mode == Mode::Card;
        self.mode = mode;
        self.epoch = if mode == Mode::Card {
            random_id()?
        } else {
            String::new()
        };
        self.since = now;
        self.legacy_code.clear();
        self.separate.clear();
        self.presentation.clear();
        // Renewing access to the inbox must not discard its contents.
        if rotating {
            return Ok(());
        }
        for i in &mut self.items {
            if i.phase == Phase::Incoming && !i.packet.v2() {
                i.close()
            }
        }
        Ok(())
    }
}

fn field<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or("")
}

pub(super) struct Service {
    clock: LocalClock,
    invitation_guard: Option<ModuleFile>,
    identity:Option<Key>,
    file: Option<ModuleFile>,
    net: Network,
    saved: Option<Saved>,
    last: Option<Instant>,
    active: bool,
    cursor: usize,
    attempt: Option<(String, Instant)>,
    /// Requests that came while the list was full, in the order of arrival.
    put_off: Vec<Invitation>,
    /// The list above was full: some may be left at the relay only.
    left_at_relay: bool,
    asked_again: Option<Instant>,
    /// When a step last failed, which it does when nothing can be written.
    failed: Option<Instant>,
    /// When a person could last not be taken by itself.
    unwelcome: Option<Instant>,
    /// When the address was last given to those who have the card without it.
    address_tried: Option<(Instant, bool)>,
    /// When the wallet last refused to save one who had accepted.
    unsaved: Option<Instant>,
}

impl Service {
    pub fn new(places: &Places, secrets: &Secrets) -> Self {
        let file = ModuleFile::new(
            directory(&places.profile, &secrets.instance),
            &secrets.root,
            b"GrinSight chat requests v1",
            1 << 20,
        )
        .ok();
        Self {
            clock: places.clock.clone(),
            file,
            invitation_guard: crate::session::guard_path(places, &secrets.instance).ok()
                .and_then(|dir| ModuleFile::new(dir.join("contact-invitations"), &secrets.root,
                    b"GrinSight personal invitation witness v2", 512).ok()),
            identity:crate::contact_v2::Identity::from_profile(secrets).ok().map(|id|id.id()),
            net: secrets.network,
            saved: None,
            last: None,
            active: false,
            cursor: 0,
            attempt: None,
            put_off: Vec::new(),
            left_at_relay: false,
            asked_again: None,
            failed: None,
            unwelcome: None,
            address_tried: None,
            unsaved: None,
        }
    }
    fn state(&self) -> Result<&Saved, HostFail> {
        self.saved
            .as_ref()
            .ok_or_else(|| bad_params("request store"))
    }

    fn save(&mut self, draft: Saved) -> Result<(), HostFail> {
        let file = self
            .file
            .as_ref()
            .ok_or_else(|| bad_params("request store"))?;
        if let Err(error) = self.save_guarded(file, &draft) {
            // A directory sync can fail after replacement. Reload before
            // allowing another request against a potentially stale count.
            self.saved = None;
            return Err(profile_io(error));
        }
        self.saved = Some(draft);
        Ok(())
    }

    fn refresh(&mut self, bridge: &HostBridge, now: u64) -> Result<bool, HostFail> {
        let Some(id) = bridge.core().identity() else {
            self.saved = None;
            return Ok(false);
        };
        if self.saved.is_none() {
            self.load_guarded(now)?;
        }
        let s = self.state()?;
        if s.owner != id.public {
            let mut fresh = Saved {
                owner: id.public,
                mode: s.mode,
                blocked: s.blocked.clone(),
                blocked_chat: s.blocked_chat.clone(),
                ..Saved::default()
            };
            fresh.presentation.managed = s.presentation.managed;
            fresh.change_mode(fresh.mode, if s.owner == [0; 32] { 0 } else { now })?;
            self.save(fresh)?;
        } else if s.mode == Mode::Card && s.epoch.is_empty() {
            let mut migrated = s.clone();
            migrated.upgrade_cards()?;
            self.save(migrated)?;
        }
        let s = self.state()?;
        // A clock set a week ahead by mistake must not take away what the owner
        // has not decided on, or what is not sent yet. Such an item goes by the
        // time the network agrees on; what is finished, by the clock of the device.
        let agreed = bridge.receipt_time();
        let over = |i: &Item| {
            let ends = i.packet.at.saturating_add(TTL);
            if matches!(i.phase, Phase::Closed | Phase::Accepted) { ends <= now } else { agreed.is_some_and(|time| ends <= time) }
        };
        if s.items.iter().any(over) {
            let mut draft = s.clone();
            draft.items.retain(|i| !over(i));
            self.save(draft)?;
        }
        Ok(true)
    }

    // The approval intent is durable before touching the contact journal.
    // Adding an existing key is a no-op, including after a crash between writes.
    fn finish(&mut self, bridge: &mut HostBridge, requested: Option<&str>) -> Result<Option<String>, HostFail> {
        let s = self.state()?;
        if !s
            .items
            .iter()
            .any(|i| matches!(i.phase, Phase::Approving | Phase::Completing))
        {
            return Ok(None);
        }
        // One who accepted and could not be saved, as with a full address book, is
        // tried again after a while and not at every step.
        if requested.is_none() && self.unsaved.is_some_and(|at| self.clock.since(at) < welcome::TRY_AGAIN)
            && !s.items.iter().any(|i| i.phase == Phase::Approving)
        {
            return Ok(None);
        }
        let mut unsaved = false;
        let mut added = None;
        let mut draft = s.clone();
        let mut failed = false;
        let mut changed = false;
        for i in draft
            .items
            .iter_mut()
            .filter(|i| matches!(i.phase, Phase::Approving | Phase::Completing))
        {
            let mut params = serde_json::Map::new();
            let key = hex::encode(i.peer);
            // the list is read anew for each: two approved at once can be named alike
            let name = crate::board_contact::name_to_save(
                &mut |method, params| crate::board::through_bridge(bridge, method, params), &key, &[], &i.name);
            params.insert("key".into(), key.into());
            params.insert("name".into(), name.into());
            params.insert("chat_only".into(), Value::Bool(true));
            if !i.address.is_empty() {
                let address = decode_address(self.net, &i.address).ok_or_else(|| bad_params("address"))?;
                params.insert("address".into(), hex::encode(address).into());
            }
            let req =
                json!({"jsonrpc":"2.0","method":"paycore.contacts.add","id":1,"params":params});
            let response: Value = serde_json::from_str(&bridge.call(&req.to_string()))
                .map_err(|_| bad_params("contact"))?;
            let Some(was_added) = response.pointer("/result/added").and_then(Value::as_bool) else {
                // No receipt on failure (e.g. a full address book). Let the
                // recipient retry or decline instead of losing the item.
                if i.phase == Phase::Approving {
                    i.phase = Phase::Incoming;
                    changed = true;
                    failed = true;
                } else {
                    unsaved = true;
                }
                continue;
            };
            if requested == Some(i.handle.as_str()) && was_added {
                added = Some(hex::encode(i.peer));
            }
            i.phase = if i.phase == Phase::Approving {
                Phase::Receipt
            } else {
                Phase::Accepted
            };
            i.packet = i.packet.receipt();
            changed = true;
        }
        self.unsaved = unsaved.then(|| self.clock.now());
        if changed {
            self.save(draft)?
        }
        if failed {
            return Err(bad_params("contact"));
        }
        Ok(added)
    }

    pub fn call(
        &mut self,
        bridge: &mut HostBridge,
        args: Value,
        now: u64,
    ) -> Result<Value, HostFail> {
        let action = field(&args, "action");
        if !self.refresh(bridge, now)? {
            if action == "status" {
                return Ok(
                    json!({"mode":"off","epoch":"","cards":[],"incoming":[],"outgoing":[],"blocked":[],"ready":false}),
                );
            }
            return Err(bad_params("identity"));
        }
        self.apply(bridge)?;
        if action == "status" {
            return self.state()?.status(self.net);
        }
        let mut d = self.state()?.clone();
        let mut issued = None;
        match action {
            "send" => d.send(self.net, bridge, &args, now)?,
            "issue" => issued = Some(d.issue(&args)?),
            "share" => issued = Some(d.share(&args, now)?),
            "whose" => d.whose(field(&args, "id"), field(&args, "who"), args.get("shown").and_then(Value::as_u64))?,
            "unproved" => {
                let person: Key = hex::decode(field(&args, "person")).ok().and_then(|v| v.try_into().ok()).ok_or_else(|| bad_params("person"))?;
                d.unprove(|p| p.is(&person));
                if let Some(address) = bridge.person_address(&person) { d.refute(person, address); }
            }
            // The owner's last word about the address in the card
            "address_due" => {
                d.address_due = args.get("on") == Some(&Value::Bool(true));
                if !d.address_due { d.address_for.clear(); }
            }
            "agreed" => d.refuted.retain(|(p, _)| hex::encode(p) != field(&args, "person")),
            // The owner has seen this one, and none of the others by that
            "welcomed" => {
                let key = field(&args, "key");
                d.proved.iter_mut().filter(|p| p.has(key)).for_each(|p| p.told = true);
            }
            "limit" => d.set_limit(&args)?,
            "mode" => {
                let mode = args.get("mode").ok_or_else(|| bad_params("mode"))?;
                let mode = Mode::deserialize(mode).map_err(|_| bad_params("mode"))?;
                d.set_mode(mode, args.get("confirmed_incoming").unwrap_or(&Value::Null), now)?;
            }
            "rotate" if d.mode == Mode::Card => d.change_mode(Mode::Card, now)?,
            "revoke" if d.mode != Mode::Off => d.revoke(field(&args,"id"))?,
            "block-contact" | "unblock-contact" => {
                let key: Key = hex::decode(field(&args, "key"))
                    .ok().and_then(|v| v.try_into().ok()).ok_or_else(|| bad_params("key"))?;
                let block = action == "block-contact";
                if block && !bridge.core().contacts().iter().any(|c| c.key == key) {
                    return Err(bad_params("contact"));
                }
                // An unlinked or deleted key can still be unblocked by itself.
                let peer = bridge.core().contact_linked_key(&key);
                let expected = peer.map(|p| crate::profile::hex(&p)).unwrap_or_default();
                if field(&args, "peer") != expected { return Err(bad_params("peer")); }
                d.set_chat_block(key, peer, block)?;
            }
            "unblock" => {
                d.blocked.remove(&peer_key(field(&args, "npub"))?);
            }
            "accept" | "decline" | "block" => d.decide(field(&args, "id"), action)?,
            _ => return Err(bad_params("action")),
        }
        self.save(d)?;
        self.apply(bridge)?;
        self.last = None;
        let added = if action == "accept" {
            self.finish(bridge, Some(field(&args, "id")))?
        } else {
            None
        };
        let mut status = self.state()?.status(self.net)?;
        let fields = status.as_object_mut().ok_or_else(|| bad_params("status"))?;
        if let Some(key) = added {
            fields.insert("added_key".into(), key.into());
        }
        if let Some(card) = issued {
            fields.insert("issued".into(), card);
        }
        Ok(status)
    }

    fn outgoing(&self) -> Option<(usize, Invitation)> {
        let s = self.saved.as_ref()?;
        let mut pending = s
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| matches!(i.phase, Phase::Queued | Phase::Receipt));
        let (idx, i) = pending
            .clone()
            .find(|(n, _)| *n >= self.cursor)
            .or_else(|| pending.next())?;
        Some((idx, (i.peer, i.packet.encode().ok()?)))
    }

    fn step(&mut self, bridge: &mut HostBridge, now: u64) -> Result<(), HostFail> {
        if !self.refresh(bridge, now)? {
            return Ok(());
        }
        self.apply(bridge)?;
        let _ = self.finish(bridge, None);
        let s = self.state()?;
        let listen = s.mode != Mode::Off
            || s.items
                .iter()
                .any(|i| matches!(i.phase, Phase::Queued | Phase::Sent));
        let pending = self.outgoing();
        let index = pending.as_ref().map(|(idx, _)| *idx);
        if let Some(i) = index.and_then(|n| s.items.get(n)) {
            if !self.attempt.as_ref().is_some_and(|(id, _)| id == &i.handle) {
                self.attempt = Some((i.handle.clone(), self.clock.now()));
            }
        } else {
            self.attempt = None
        }
        if !listen && index.is_none() && !self.active {
            return Ok(());
        }
        // The relay hands its stored requests to a new listener only. While
        // something is being published the listener cannot be closed: next time.
        if self.asks_again() && bridge.invitation_step(false, None).is_ok() {
            self.left_at_relay = false;
            self.asked_again = Some(self.clock.now());
        }
        let Ok((accepted, incoming)) = bridge.invitation_step(listen, pending.map(|(_, p)| p))
        else {
            return Ok(());
        };
        self.active = listen || index.is_some();
        // Keep the packet stable while a worker waits for its relay receipt.
        if accepted
            || self
                .attempt
                .as_ref()
                .is_some_and(|(_, t)| self.clock.since(*t) >= Duration::from_secs(90))
        {
            if let Some(n) = index {
                self.cursor = n.saturating_add(1)
            }
            self.attempt = None;
        }
        let again = !self.put_off.is_empty() && !self.state()?.crowded();
        if !accepted && incoming.is_empty() && !again {
            return Ok(());
        }
        let mut d = self.state()?.clone();
        d.friends = bridge.core().contacts().iter()
            .filter(|c| c.address.is_none() && c.glaux_invite.is_none() && bridge.person_id(&c.key).is_some()).map(|c| c.key).collect();
        let mut changed = false;
        if let Some(i) = index.filter(|_| accepted).and_then(|n| d.items.get_mut(n)) {
            if i.phase == Phase::Receipt {
                i.close()
            } else {
                i.phase = Phase::Sent
            }
            changed = true;
        }
        let kept = self.put_off.clone();
        let mut packets = if again { std::mem::take(&mut self.put_off) } else { Vec::new() };
        let arrived: Vec<Invitation> = incoming.into_iter().filter(|packet| self.valid_recipient(packet, now)).collect();
        packets.retain(|packet| self.valid_recipient(packet, now));
        packets.extend(arrived.iter().cloned());
        changed |= d.receive_all(self.net, packets, &mut self.put_off, now);
        self.left_at_relay |= self.put_off.len() >= MAX_PUT_OFF;
        if changed {
            if let Err(error) = self.save(d) {
                // What was not written down is tried again: also what came
                // just now, for the relay does not hand it out twice.
                self.put_off = kept;
                for packet in arrived {
                    if self.put_off.len() < MAX_PUT_OFF && !self.put_off.contains(&packet) { self.put_off.push(packet); }
                }
                return Err(error);
            }
            self.finish(bridge, None)?;
        }
        Ok(())
    }

    /// Whether the stored requests are asked for once more: some were left at
    /// the relay, and there is room again.
    fn asks_again(&self) -> bool {
        self.left_at_relay && self.put_off.len() < MAX_PUT_OFF
            && self.asked_again.is_none_or(|at| self.clock.since(at) >= ASK_AGAIN_EVERY)
    }

    /// Once a second, and only after a while where the last step failed.
    fn rests(&mut self) -> bool {
        if self.last.is_some_and(|at| self.clock.since(at) < Duration::from_secs(1)) { return true; }
        self.last = Some(self.clock.now());
        if self.failed.is_some_and(|at| self.clock.since(at) < AFTER_FAILURE) { return true; }
        self.failed = None;
        false
    }

    pub fn poll(&mut self, bridge: &mut HostBridge, now: u64) {
        if self.rests() { return; }
        if self.step(bridge, now).is_err() {
            // a full disk does not make the wallet connect every second
            self.failed = Some(self.clock.now());
            if self.active {
                let _ = bridge.invitation_step(false, None);
                self.active = false;
            }
        }
    }
}
