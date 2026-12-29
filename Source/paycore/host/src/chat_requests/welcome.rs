//! People the wallet takes by itself: the first to answer a one-time code, and
//! the one who answers the owner's own request. What was proved is kept here,
//! beside the codes, so that both change in one write.
use super::*;
use crate::contact_v2::{rpc::by_itself, Access, Card};
use fly_paycore_bridge::{Proof, Proofs, Proven};

const MAX_PROVED: usize = 512;
/// A person who cannot be taken now is tried again, but not every second.
const TRY_AGAIN: Duration = Duration::from_secs(30);

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Proved {
    person: Key,
    keys: [Key; 2],
    address: Option<Key>,
    mark: Mark,
    /// The handle of our code. Empty: the code was theirs.
    code: String,
    name: String,
    /// Somebody else came with the same code. Nothing is accepted by itself
    /// until the owner says who it was.
    held: bool,
    /// The owner has seen that this person was added.
    pub(super) told: bool,
}

impl Saved {
    /// Written last, after the person is in the book and among the contacts:
    /// cut off before, the wallet has a contact with no proof, never a proof
    /// with nobody behind it.
    fn prove(&mut self, card: &Card, (code, mark): (String, Mark)) {
        let c = card.channels();
        let held = self.separate.iter().filter(|s| s.handle == code)
            .any(|s| s.personal.as_ref().is_some_and(|p| p.second.is_some() && !p.settled));
        self.proved.retain(|p| p.person != card.id());
        if self.proved.len() >= MAX_PROVED {
            self.proved.remove(0);
        }
        self.proved.push(Proved {
            person: card.id(), keys: [c.nostr, c.signing], address: c.grin, mark, code,
            name: c.name.clone(), held, told: false,
        });
    }

    pub(super) fn hold(&mut self, code: &str) {
        for p in self.proved.iter_mut().filter(|p| p.code == code) {
            p.held = true;
        }
    }

    fn proofs(&self) -> Proofs {
        self.proved.iter().filter(|p| !p.held).map(|p| (p.person, Proven {
            keys: p.keys,
            address: p.address,
            proof: match p.mark { Mark::Link => Proof::Link, Mark::Meeting => Proof::Meeting },
        })).collect()
    }

    /// Those added since the owner last looked.
    pub(super) fn welcomed(&self) -> Vec<Value> {
        self.proved.iter().filter(|p| !p.told).map(|p| json!({
            "person":hex::encode(p.person), "key":hex::encode(p.keys[0]), "name":p.name,
            "how":p.mark, "invited":!p.code.is_empty()
        })).collect()
    }

    /// The codes two people came with, for the owner to say whose each was.
    pub(super) fn doubts(&self, net: Network) -> Vec<Value> {
        let named = |peer: Option<Key>| peer.and_then(|peer| {
            self.items.iter().find(|i| i.peer == peer && i.phase == Phase::Incoming)
                .map(|i| (i.handle.clone(), i.packet.intro(net, peer)
                    .map_or_else(|| i.name.clone(), |event| event.sender().channels().name.clone())))
        });
        self.separate.iter().filter_map(|c| {
            let p = c.personal.as_ref().filter(|p| p.second.is_some() && !p.settled)?;
            let first = self.proved.iter().find(|p| p.code == c.handle);
            Some(json!({
                "id":c.handle, "how":p.purpose,
                "first":{
                    "key":p.first.map(hex::encode),
                    "name":first.map(|p| p.name.clone()).or_else(|| named(p.first).map(|(_, name)| name)),
                },
                "second":{ "key":p.second.map(hex::encode), "name":named(p.second).map(|(_, name)| name) },
            }))
        }).collect()
    }

    /// The owner says who the code was made for.
    pub(super) fn whose(&mut self, id: &str, who: &str) -> Result<(), HostFail> {
        let card = self.separate.iter_mut().find(|c| c.handle == id).ok_or_else(|| bad_params("id"))?;
        let p = card.personal.as_mut().filter(|p| p.second.is_some() && !p.settled).ok_or_else(|| bad_params("id"))?;
        let (first, second, mark) = (p.first, p.second, p.purpose);
        let waiting = |i: &&mut Item, peer: Option<Key>| Some(i.peer) == peer && i.phase == Phase::Incoming;
        match who {
            "first" => {
                for p in self.proved.iter_mut().filter(|p| p.code == id) { p.held = false; }
                if let Some(item) = self.items.iter_mut().find(|i| waiting(i, second)) { item.close(); }
            }
            "second" | "neither" => {
                if who == "second" {
                    let item = self.items.iter_mut().find(|i| waiting(i, second)).ok_or_else(|| bad_params("gone"))?;
                    item.proof = Some((id.to_owned(), mark));
                }
                // The first stays a contact, if already one, and proves nothing.
                self.proved.retain(|p| p.code != id);
                if let Some(item) = self.items.iter_mut().find(|i| waiting(i, first)) { item.proof = None; }
            }
            _ => return Err(bad_params("who")),
        }
        p.settled = true;
        Ok(())
    }

    /// Whom the wallet takes by itself.
    fn expected(&self) -> Vec<Item> {
        self.items.iter()
            .filter(|i| i.phase == Phase::Incoming && i.packet.v2() && (i.packet.accept || i.proof.is_some()))
            .cloned().collect()
    }
}

impl Service {
    pub(super) fn apply(&self, bridge: &mut HostBridge) -> Result<(), HostFail> {
        let state = self.state()?;
        bridge.set_blocked_chat(&state.blocked_chat);
        bridge.set_proofs(state.proofs());
        Ok(())
    }

    /// Take those who are expected. Nothing is taken while the window is
    /// locked: they wait among the requests.
    pub fn welcome(&mut self, bridge: &mut HostBridge, access: &Access, now: u64) {
        if self.unwelcome.is_some_and(|at| at.elapsed() < TRY_AGAIN) || self.failed.is_some() {
            return;
        }
        let Some(state) = &self.saved else { return };
        // A contact the owner has removed is not proved when it comes back.
        let gone = |p: &Proved| !p.keys.iter().any(|key| bridge.core().has_contact(key));
        if state.proved.iter().any(gone) {
            let mut draft = state.clone();
            draft.proved.retain(|p| !gone(p));
            if self.save(draft).is_err() { return; }
        }
        let expected = self.saved.as_ref().map(Saved::expected).unwrap_or_default();
        if expected.is_empty() || !access.open() {
            return;
        }
        for item in expected {
            // One who cannot be taken does not keep the others waiting.
            if self.take(bridge, access, item, now).is_err() {
                self.unwelcome = Some(Instant::now());
            }
        }
        let _ = self.apply(bridge);
    }

    fn take(&mut self, bridge: &mut HostBridge, access: &Access, item: Item, now: u64) -> Result<(), HostFail> {
        let event = item.packet.intro(self.net, item.peer).ok_or_else(|| bad_params("damaged introduction"))?;
        if Some(event.recipient()) != self.identity {
            return Err(bad_params("wrong recipient"));
        }
        let bytes = event.encode().map_err(bad_params)?;
        let reply = by_itself(access, bridge, &bytes, item.peer).map_err(bad_params)?;
        let mut draft = self.state()?.clone();
        match reply {
            Some(body) => draft.submit(self.net, &json!({"npub":npub(&item.peer)?,"body":body,"id":item.handle}), now)?,
            None => draft.items.iter_mut().filter(|i| i.handle == item.handle).for_each(Item::close),
        }
        if let Some(proof) = item.proof {
            draft.prove(event.sender(), proof);
        }
        self.save(draft)?;
        self.last = None;
        Ok(())
    }
}

#[cfg(test)]
#[path = "welcome_tests.rs"]
mod tests;
