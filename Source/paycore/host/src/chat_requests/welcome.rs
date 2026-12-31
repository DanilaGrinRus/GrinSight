//! People the wallet takes by itself: the first to answer a one-time code, and
//! the one who answers the owner's own request. What was proved is kept here,
//! beside the codes, so that both change in one write.
use super::*;
use crate::contact_v2::{rpc::{add_the_address, by_itself, tell_the_address, NOT_ONLY_THE_ADDRESS}, Access, Card};
use fly_paycore_bridge::{Proof, Proofs, Proven};

const MAX_PROVED: usize = 512;
/// A person who cannot be taken now is tried again, but not every second.
pub(super) const TRY_AGAIN: Duration = Duration::from_secs(30);
/// After a refusal: right after a start the time may not be confirmed yet.
const TRY_SOON: Duration = Duration::from_secs(5);
/// How many are told of the address in one step.
const TELL_AT_ONCE: usize = 8;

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

impl Proved {
    pub(super) fn is(&self, person: &Key) -> bool { self.person == *person }
    pub(super) fn has(&self, key: &str) -> bool { hex::encode(self.keys[0]) == key }
}

impl Saved {
    /// Written last, after the person is in the book and among the contacts:
    /// cut off before, the wallet has a contact with no proof, never a proof
    /// with nobody behind it.
    pub(super) fn prove(&mut self, card: &Card, (code, mark): (String, Mark)) {
        let c = card.channels();
        let held = !code.is_empty() && match self.personal(&code) {
            Some(p) if p.whose == Some(c.nostr) => p.doubtful(),
            // The code was revoked while its person waited, or the owner said
            // it was another's: it proves nothing.
            _ => return,
        };
        self.proved.retain(|p| p.person != card.id());
        if self.proved.len() >= MAX_PROVED {
            self.proved.remove(0);
        }
        self.proved.push(Proved {
            person: card.id(), keys: [c.nostr, c.signing], address: c.grin, mark, code,
            name: c.name.clone(), held, told: false,
        });
    }

    fn personal(&self, code: &str) -> Option<&Personal> {
        self.separate.iter().find(|c| !code.is_empty() && c.handle == code)?.personal.as_ref()
    }

    /// The proof goes, and with it the place at the code: asking again with the
    /// same link does not bring it back.
    pub(super) fn unprove(&mut self, gone: impl Fn(&Proved) -> bool) {
        let keys: Vec<Key> = self.proved.iter().filter(|p| gone(p)).map(|p| p.keys[0]).collect();
        self.proved.retain(|p| !gone(p));
        for key in &keys { self.disown(key); }
    }

    pub(super) fn disown(&mut self, key: &Key) {
        for p in self.separate.iter_mut().filter_map(|c| c.personal.as_mut()).filter(|p| p.whose == Some(*key)) {
            p.whose = None;
        }
    }

    /// The address of a person proved before is known now, from a card with the
    /// same signature and keys: the proof is of that card.
    fn learned(&mut self, card: &Card) {
        let c = card.channels();
        for p in self.proved.iter_mut().filter(|p| p.person == card.id() && p.keys == [c.nostr, c.signing] && p.address.is_none()) {
            p.address = c.grin;
        }
    }

    /// One person may not fill the list by telling an address again and again.
    pub(super) fn may_tell(&self, from: Key) -> bool {
        self.items.iter().filter(|i| i.peer == from && !i.outbound()).count() < MAX_RECORDS
    }

    /// The six words of this person differed, read for this address.
    pub(super) fn refute(&mut self, person: Key, address: Option<Key>) {
        self.refuted.retain(|(p, _)| *p != person);
        if self.refuted.len() >= MAX_PROVED { self.refuted.remove(0); }
        self.refuted.push((person, address));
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

    /// The codes several people came with, for the owner to say whose each was.
    pub(super) fn doubts(&self) -> Vec<Value> {
        self.separate.iter().filter_map(|c| {
            let p = c.personal.as_ref().filter(|p| p.doubtful())?;
            // Whose payments wait for the answer
            let held = |key: &Key| self.proved.iter().any(|p| p.held && p.code == c.handle && p.keys[0] == *key);
            let people: Vec<Value> = p.came.iter().map(|g| json!({"key":hex::encode(g.key),"name":g.name,"held":held(&g.key)})).collect();
            Some(json!({"id":c.handle, "how":p.purpose, "people":people, "many":p.came.len() >= personal::MANY}))
        }).collect()
    }

    /// The owner says who the code was made for: the key of one who came by it,
    /// or "nobody". `shown`: how many were on the screen. One who came since
    /// then has not been answered about.
    pub(super) fn whose(&mut self, id: &str, who: &str, shown: Option<u64>) -> Result<(), HostFail> {
        let card = self.separate.iter_mut().find(|c| c.handle == id).ok_or_else(|| bad_params("id"))?;
        let p = card.personal.as_mut().filter(|p| p.doubtful()).ok_or_else(|| bad_params("id"))?;
        if shown.and_then(|n| usize::try_from(n).ok()) != Some(p.came.len()) {
            return Err(bad_params("more people came"));
        }
        let chosen = match who {
            "nobody" => None,
            // A code that was published is nobody's.
            _ if p.came.len() >= personal::MANY => return Err(bad_params("who")),
            who => Some(p.came.iter().find(|g| hex::encode(g.key) == who).ok_or_else(|| bad_params("who"))?),
        };
        // One who came after the time of the code is let in by hand
        let proof = chosen.is_some_and(|g| !g.late).then(|| (id.to_owned(), p.purpose));
        let chosen = chosen.map(|g| g.key);
        let waiting = |i: &Item, peer: &Key| i.peer == *peer && i.phase == Phase::Incoming;
        if let Some(key) = &chosen {
            if self.proved.iter().any(|p| p.code == id && p.keys[0] == *key) {
                for p in self.proved.iter_mut().filter(|p| p.code == id) { p.held = false; }
            } else if let Some(item) = self.items.iter_mut().find(|i| waiting(i, key)) {
                item.proof = proof;
            }
            // Otherwise the request still waits for a place in the list, and is
            // taken when it comes: the code is theirs from now on.
        }
        // The others prove nothing. One who is a contact already stays one; where
        // the person is found, the rest are not asked about any more.
        self.proved.retain(|p| p.code != id || Some(p.keys[0]) == chosen);
        for item in self.items.iter_mut().filter(|i| p.came.iter().any(|g| waiting(i, &g.key) && Some(g.key) != chosen)) {
            item.proof = None;
            if chosen.is_some() { item.close(); }
        }
        p.settled = p.came.len();
        p.whose = chosen;
        Ok(())
    }

    /// Whom the wallet takes by itself.
    pub(super) fn expected(&self) -> Vec<Item> {
        self.items.iter()
            .filter(|i| i.phase == Phase::Incoming && i.packet.v2())
            // a request: by a code that is still ours; an answer: to the owner's own request
            .filter(|i| i.packet.accept || i.friend || i.proof.as_ref().is_some_and(|(code, _)| self.personal(code).is_some_and(|p| p.whose == Some(i.peer))))
            .cloned().collect()
    }
}

impl Service {
    /// The owner compared the words with this contact, and they differ.
    pub fn differs(&mut self, bridge: &mut HostBridge, key: &str, now: u64) -> Result<(), HostFail> {
        if !self.refresh(bridge, now)? { return Ok(()); }
        let person = hex::decode(key).ok().and_then(|key| <Key>::try_from(key).ok())
            .map(|key| (key, bridge.person_id(&key)));
        let Some((key, person)) = person else { return Ok(()) };
        let mut draft = self.state()?.clone();
        draft.unprove(|p| p.keys.contains(&key) || Some(p.person) == person);
        draft.disown(&key);
        if let Some((person, address)) = person.and_then(|id| Some((id, bridge.person_address(&id)?))) {
            draft.refute(person, address);
        }
        self.save(draft)?;
        self.apply(bridge)
    }

    /// The owner compared the words again, and they are the same.
    pub fn agrees(&mut self, bridge: &mut HostBridge, key: &str, now: u64) -> Result<(), HostFail> {
        if !self.refresh(bridge, now)? { return Ok(()); }
        let person = hex::decode(key).ok().and_then(|key| <Key>::try_from(key).ok()).and_then(|key| bridge.person_id(&key));
        if self.state()?.refuted.iter().any(|(p, _)| Some(*p) == person) {
            let mut draft = self.state()?.clone();
            draft.refuted.retain(|(p, _)| Some(*p) != person);
            self.save(draft)?;
        }
        self.apply(bridge)
    }

    /// The wallets compared the words by themselves and they differ: that is
    /// written down, or it would be forgotten with the next start.
    fn note_mismatches(&mut self, bridge: &mut HostBridge, now: u64) -> Result<(), HostFail> {
        let keys: Vec<Key> = bridge.core().contacts().iter().map(|c| c.key).filter(|key| bridge.words_differ(key)).collect();
        for key in keys {
            let Some(id) = bridge.person_id(&key) else { continue };
            let state = self.state()?;
            let known = bridge.person_address(&id).is_some_and(|address| state.refuted.contains(&(id, address)));
            if !known || state.proved.iter().any(|p| p.person == id) { self.differs(bridge, &hex::encode(key), now)?; }
        }
        Ok(())
    }

    pub(super) fn apply(&self, bridge: &mut HostBridge) -> Result<(), HostFail> {
        let state = self.state()?;
        bridge.set_blocked_chat(&state.blocked_chat);
        bridge.set_proofs(state.proofs());
        bridge.set_refuted(state.refuted.iter().copied().collect());
        Ok(())
    }

    /// Take those who are expected. Nothing is taken while the window is
    /// locked: they wait among the requests.
    pub fn welcome(&mut self, bridge: &mut HostBridge, access: &Access, now: u64) {
        if self.failed.is_some() || self.saved.is_none() || self.note_mismatches(bridge, now).is_err() {
            return;
        }
        if self.unwelcome.is_some_and(|at| self.clock.since(at) < TRY_AGAIN) { return; }
        let Some(state) = &self.saved else { return };
        // A contact the owner has removed is not proved when it comes back.
        // Neither is one on hold whose code was revoked with the question about it.
        let codes: BTreeSet<&str> = state.separate.iter().map(|c| c.handle.as_str()).collect();
        let gone = |p: &Proved| !p.keys.iter().any(|key| bridge.core().has_contact(key)) || (p.held && !codes.contains(p.code.as_str()));
        if state.proved.iter().any(gone) {
            let mut draft = state.clone();
            draft.unprove(gone);
            if self.save(draft).is_err() { return; }
        }
        let mut expected = self.saved.as_ref().map(Saved::expected).unwrap_or_default();
        // Whoever the owner has added and removed since does not come back by
        // answering: the reply waits among the requests like a stranger's.
        expected.retain(|i| !i.packet.accept || bridge.core().has_contact(&i.peer));
        if expected.is_empty() || !access.open() {
            return;
        }
        for item in expected {
            let (friend, handle) = (item.friend, item.handle.clone());
            // One who cannot be taken does not keep the others waiting.
            if let Err(error) = self.take(bridge, access, item, now) {
                if friend && error.reason == NOT_ONLY_THE_ADDRESS && self.leave_to_the_owner(&handle).is_ok() { continue; }
                self.unwelcome = Some(self.clock.now());
            }
        }
        let _ = self.apply(bridge);
    }

    /// The card says something else as well: an ordinary request from here on.
    fn leave_to_the_owner(&mut self, handle: &str) -> Result<(), HostFail> {
        let mut draft = self.state()?.clone();
        draft.items.iter_mut().filter(|i| i.handle == handle).for_each(|i| i.friend = false);
        self.save(draft)
    }

    /// The words are written down since the card was shared. The card gets the
    /// address, and those who have the earlier one are told, a few at a time.
    /// Cut off anywhere, it goes on from what is written down here.
    pub fn give_the_address(&mut self, bridge: &mut HostBridge, access: &Access, now: u64) {
        let Some(state) = &self.saved else { return };
        if (!state.address_due && state.address_for.is_empty()) || self.failed.is_some()
            || bridge.core().may_receive().is_err() || !access.open()
            || self.address_tried.is_some_and(|(at, told)| self.clock.since(at) < if told { TRY_AGAIN } else { TRY_SOON })
        {
            return;
        }
        let told = self.tell(bridge, access, now).is_ok();
        self.address_tried = Some((self.clock.now(), told));
    }

    fn tell(&mut self, bridge: &mut HostBridge, access: &Access, now: u64) -> Result<(), HostFail> {
        if self.state()?.address_due {
            let people = add_the_address(access, bridge).map_err(bad_params)?;
            let mut draft = self.state()?.clone();
            draft.address_due = false;
            draft.address_for = people.into_iter().filter(|(_, nostr)| !draft.blocked.contains(nostr) && !draft.blocked_chat.contains(nostr))
                .map(|(person, _)| person).collect();
            self.save(draft)?;
        }
        let some: Vec<Key> = self.state()?.address_for.iter().take(TELL_AT_ONCE).copied().collect();
        for person in some {
            let told = tell_the_address(access, bridge, person).map_err(bad_params)?;
            let mut draft = self.state()?.clone();
            if let Some((to, body)) = told {
                // blocked since the list was made: the others are told all the same
                if !draft.blocked.contains(&to) && !draft.blocked_chat.contains(&to) {
                    draft.submit(self.net, &json!({"npub":npub(&to)?,"body":body}), now)?;
                }
            }
            draft.address_for.retain(|p| *p != person);
            self.save(draft)?;
        }
        self.last = None;
        Ok(())
    }

    fn take(&mut self, bridge: &mut HostBridge, access: &Access, item: Item, now: u64) -> Result<(), HostFail> {
        let event = item.packet.intro(self.net, item.peer).ok_or_else(|| bad_params("damaged introduction"))?;
        if Some(event.recipient()) != self.identity {
            return Err(bad_params("wrong recipient"));
        }
        let bytes = event.encode().map_err(bad_params)?;
        let reply = by_itself(access, bridge, &bytes, item.peer, item.friend).map_err(bad_params)?;
        let mut draft = self.state()?.clone();
        match reply {
            Some(body) => draft.submit(self.net, &json!({"npub":npub(&item.peer)?,"body":body,"id":item.handle}), now)?,
            None => draft.items.iter_mut().filter(|i| i.handle == item.handle).for_each(Item::close),
        }
        if let Some(proof) = item.proof {
            draft.prove(event.sender(), proof);
        } else if item.friend {
            draft.learned(event.sender());
        }
        self.save(draft)?;
        self.last = None;
        Ok(())
    }
}

#[cfg(test)]
#[path = "welcome_tests.rs"]
mod tests;
