//! Additional restrictions from the authenticated person book. These controls
//! never add a recipient, sign, broadcast or override an existing wallet refusal.
use super::*;

/// A local reference, never a wire invitation. It contains no card data
/// and is inert without the authenticated person book for this session.
pub const PERSON_I2P: &str = "gsc2:i2p";

/// What the wallet itself has proved about a person, with no word of the owner.
/// It is not the comparison of the six words and is never shown as one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proof {
    /// The first to answer a one-time personal link.
    Link,
    /// The first to answer a one-time code read off a screen.
    Meeting,
}

impl Proof {
    /// The name in the answers of the wallet.
    pub fn name(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Meeting => "meeting",
        }
    }
}

/// A proof is of exactly these keys and this address. Any other makes it void,
/// with nothing to clear: it is compared each time it is used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proven {
    /// The Nostr and GlauxMail keys of the card that was proved.
    pub keys: [[u8; 32]; 2],
    /// The Grin address of that card.
    pub address: Option<[u8; 32]>,
    /// How it was proved.
    pub proof: Proof,
}

/// The proofs in force, by the public identity of the person.
pub type Proofs = BTreeMap<[u8; 32], Proven>;

/// The persons whose six words differed, with the address of the card the words
/// were read for. Another address makes it void.
pub type Refuted = BTreeMap<[u8; 32], Option<[u8; 32]>>;

/// A local channel binding. Historical keys are retained for history only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactChannel {
    /// Wallet's public identity and protocol network (0 main, 1 test).
    pub owner: [u8; 32],
    /// Grin network tag from the authenticated contact book.
    pub network: u8,
    /// Accepted GlauxMail age key and optional I2P destination.
    pub encryption: [u8; 32],
    /// Accepted private endpoint, if present.
    pub destination: Option<[u8; 32]>,
    /// Connect only through an explicitly approved personal I2P destination.
    pub i2p_only: bool,
    /// Current person identifier.
    pub id: [u8; 32],
    /// Transport kind, independent of the key's encoding.
    pub glaux: bool,
    /// The host confirmed this channel on the current identity.
    pub active: bool,
    /// The owner compared the current identities.
    pub checked: bool,
    /// The profile has an authenticated change of identity.
    pub moved: bool,
    /// The Grin address of the accepted card, which the comparison covers.
    pub address: Option<[u8; 32]>,
}

impl ContactChannel {
    /// Whether the comparison of the cards covers paying this address.
    pub(crate) fn vouches_for(&self, address: Option<[u8; 32]>) -> bool {
        self.checked && (address.is_none() || address == self.address)
    }
}

/// Per-session view, never a source for wallet reconstruction.
#[derive(Default, Clone, PartialEq, Eq)]
pub struct PersonRoutes(BTreeMap<[u8; 32], ContactChannel>);

impl PersonRoutes {
    /// Add a single unambiguous mapping.
    pub fn bind(&mut self, key: [u8; 32], channel: ContactChannel) -> bool {
        if self.0.get(&key).is_some_and(|prior| prior.id != channel.id) {
            return false;
        }
        self.0.insert(key, channel);
        true
    }
    /// Look up public binding data for envelope authentication.
    pub fn get(&self, key: &[u8; 32]) -> Option<&ContactChannel> {
        self.0.get(key)
    }
    /// The other key of the same person, where one signed card names both
    /// and both are in force. A like name or address never makes this link.
    pub(super) fn other_way(&self, key: &[u8; 32]) -> Option<[u8; 32]> {
        let known = self.get(key).filter(|c| c.active)?;
        self.0.iter().find(|(k, c)| *k != key && c.id == known.id && c.active && c.glaux != known.glaux).map(|(k, _)| *k)
    }
    /// Forget the keys which are not contacts of the wallet any more.
    pub(super) fn keep(&mut self, contact: impl Fn(&[u8; 32]) -> bool) {
        self.0.retain(|key, _| contact(key));
    }
    pub(super) fn permits(&self, key: &[u8; 32], glaux: bool) -> bool {
        self.get(key).is_none_or(|c| c.active && c.glaux == glaux)
    }
    pub(super) fn allows_automatic(&self, key: &[u8; 32]) -> bool {
        self.get(key).is_none_or(|c| c.active && c.checked)
    }

    fn block_changes(&mut self, proposed: &Self) {
        for (key, channel) in &proposed.0 {
            if self.get(key) != Some(channel) {
                let mut disabled = channel.clone();
                disabled.active = false;
                disabled.checked = false;
                self.0.insert(*key, disabled);
            }
        }
        for (key, channel) in &mut self.0 {
            if proposed.get(key).is_none() {
                channel.active = false;
                channel.checked = false;
            }
        }
    }
}

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    /// The person of the signed book this contact belongs to.
    pub fn person_id(&self, key: &[u8; 32]) -> Option<[u8; 32]> {
        self.mailboxes.people.get(key).map(|channel| channel.id)
    }

    /// What was proved about this contact as it is saved now: the person of the
    /// signed book, a live channel, the keys and the address that were proved.
    /// The words the two wallets exchanged alone are stronger: they say that one
    /// of the two has another key or address than the other thinks.
    pub(crate) fn contact_proof(&self, contact: &fly_paycore_wallet::Contact) -> Option<Proof> {
        if self.words_differ(&contact.key) { return None; }
        let channel = self.mailboxes.people.get(&contact.key).filter(|c| c.active)?;
        if self.refuted.get(&channel.id) == Some(&channel.address) { return None; }
        let proven = self.proofs.get(&channel.id)?;
        (proven.keys.contains(&contact.key) && proven.address == channel.address && proven.address == contact.address)
            .then_some(proven.proof)
    }

    /// How far the wallet knows who this contact is, the same for every window:
    /// 4 the owner compared the words, 3 and 2 the wallet proved it by a one-time
    /// code, 1 the card names this very key and address, 0 nothing is confirmed.
    /// `checked` and `active` are those of the list.
    pub(crate) fn trust(&self, contact: &fly_paycore_wallet::Contact, checked: bool, active: bool) -> u8 {
        // what is wrong now is stronger than what was compared before
        if self.words_differ(&contact.key) || !active { return 0; }
        if checked { return 4; }
        match self.contact_proof(contact) {
            Some(Proof::Meeting) => 3,
            Some(Proof::Link) => 2,
            None => u8::from(self.mailboxes.people.get(&contact.key).is_some_and(|c| {
                c.address == contact.address && self.refuted.get(&c.id) != Some(&c.address)
            })),
        }
    }

    /// The address on the card of a person of the book.
    pub fn person_address(&self, id: &[u8; 32]) -> Option<Option<[u8; 32]>> {
        let of = |active| self.mailboxes.people.0.values().find(|c| c.id == *id && c.active == active).map(|c| c.address);
        of(true).or_else(|| of(false))
    }

    /// Whether a payment of this contact is answered without the owner.
    pub(crate) fn answers_by_itself(&self, key: &[u8; 32]) -> bool {
        self.core.contact_allows_auto_receive(key) && self.mailboxes.people.allows_automatic(key)
            || self.core.contacts().iter().any(|c| c.key == *key && self.contact_proof(c).is_some())
    }

    /// The person of these keys has just moved: the words of the address the
    /// contacts keep may be in other hands, so it is taken out of them and of
    /// the records linked with them. An address the new card names stays.
    pub fn forget_left_addresses(&mut self, before: &PersonRoutes, now: &PersonRoutes) -> bool {
        let mut done = true;
        for contact in self.left_by(before, now) {
            let taken = if contact.glaux_invite.is_some() {
                self.core.contact_edit_glaux(contact.key, &contact.name, None)
            } else {
                self.core.contact_set(contact.key, &contact.name, None)
            };
            done &= taken.is_ok();
        }
        done
    }

    /// The contacts with an address that the change from `before` to `now` leaves.
    fn left_by(&self, before: &PersonRoutes, now: &PersonRoutes) -> Vec<fly_paycore_wallet::Contact> {
        // the new address of a key whose person became another one
        let moved = |key: &[u8; 32]| {
            let (old, new) = (before.get(key)?, now.get(key)?);
            (old.id != new.id).then_some(new.address)
        };
        let mut contacts = self.core.contacts();
        contacts.retain(|contact| {
            let to = moved(&contact.key).or_else(|| self.core.contact_linked_key(&contact.key).and_then(|key| moved(&key)));
            contact.address.is_some() && to.is_some_and(|to| to != contact.address)
        });
        contacts
    }

    /// Whether the contact has another address than the card of a person who
    /// moved. A move made by an earlier version left the old one in place.
    pub(crate) fn left_address(&self, contact: &fly_paycore_wallet::Contact) -> bool {
        let people = &self.mailboxes.people;
        let left = |key: &[u8; 32]| people.get(key).is_some_and(|person| {
            person.moved && person.address.is_some() && person.address != contact.address
        });
        contact.address.is_some() && match people.get(&contact.key) {
            Some(_) => left(&contact.key),
            // a record outside the book has the address of the one it is linked with
            None => self.core.contact_linked_key(&contact.key).is_some_and(|key| left(&key)),
        }
    }

    /// Whether contacts have this address and each of them has left it.
    pub(crate) fn only_a_left_address(&self, address: &[u8; 32]) -> bool {
        let contacts = self.core.contacts();
        let mut left = contacts.iter().filter(|c| c.address.as_ref() == Some(address)).map(|c| self.left_address(c)).peekable();
        left.peek().is_some() && left.all(|left| left)
    }

    /// Materialize a newly approved route without overwriting a wallet record.
    /// The address book must already have committed its authenticated reference.
    pub fn enable_person_i2p(
        &mut self,
        key: [u8; 32],
        name: &str,
        address: Option<[u8; 32]>,
    ) -> bool {
        if !self
            .mailboxes
            .people
            .get(&key)
            .is_some_and(|c| c.glaux && c.active && c.i2p_only && c.destination.is_some())
            || self.core.has_contact(&key)
        {
            return false;
        }
        if self
            .core
            .contact_set_glaux(key, name, PERSON_I2P, address)
            .is_err()
        {
            return false;
        }
        self.update_glaux_contacts();
        true
    }

    /// Update both live contact filters without restarting the chain or
    /// initiating any message, payment, or approval.
    pub fn set_person_routes(&mut self, routes: PersonRoutes) {
        if self.mailboxes.people == routes {
            return;
        }
        let before = self.contact_keys();
        self.mailboxes.people = routes;
        self.update_glaux_contacts();
        self.update_nostr_contacts(before);
    }

    /// No pending operation may switch its recipient or transport. A change
    /// limited to revoking an identity comparison must always be possible, and
    /// so must one that only adds people: what waits for others does not
    /// concern them.
    pub fn person_transition_ready(&self, proposed: &PersonRoutes) -> bool {
        let current = &self.mailboxes.people;
        if self.only_adds(proposed) { return true; }
        let revocations_only = current.0.len() == proposed.0.len()
            && proposed.0.iter().all(|(key, next)| {
                current.get(key).is_some_and(|old| {
                    let mut expected = old.clone();
                    expected.checked &= next.checked;
                    &expected == next
                })
            });
        // Over Tor a prepared payment waits for no contact, only for the address.
        let left = self.left_by(current, proposed);
        let prepared = !left.is_empty() && self.core.sends().iter().any(|(op, ..)| {
            self.core.prepared_slate(op).is_ok_and(|slate| slate.receiver.is_some() && left.iter().any(|c| c.address == slate.receiver))
        });
        revocations_only
            || (!prepared && self.approvals.is_empty()
                && self.core.message_pending().is_empty()
                && self.core.delivery_contacts().is_empty()
                && self.core.held_ops().is_empty())
    }

    /// Every channel of now stays as it is. A new one is open, and where its key
    /// is a contact already, it goes the way it went.
    fn only_adds(&self, proposed: &PersonRoutes) -> bool {
        let current = &self.mailboxes.people;
        current.0.iter().all(|(key, old)| proposed.get(key) == Some(old))
            && proposed.0.iter().filter(|(key, _)| current.get(key).is_none()).all(|(key, new)| {
                new.active && !new.i2p_only && self.core.contacts().iter().find(|c| c.key == *key)
                    .is_none_or(|c| c.glaux_invite.is_some() == new.glaux)
            })
    }

    /// Publication can fail after the rename. Keep either possibly affected
    /// channel inactive until the authenticated book has been read again.
    pub fn suspend_person_changes(&mut self, proposed: &PersonRoutes) {
        let mut routes = self.mailboxes.people.clone();
        routes.block_changes(proposed);
        self.set_person_routes(routes);
    }
}

#[test]
fn contact_v2_filters_allow_only_the_reviewed_transport_and_never_restore_retired_channels() {
    let mut routes = PersonRoutes::default();
    let key = [7; 32];
    assert!(routes.permits(&key, false) && routes.permits(&key, true));
    let mut channel = ContactChannel {
        owner: [3; 32],
        network: 1,
        encryption: [4; 32],
        destination: None,
        i2p_only: false,
        id: [1; 32],
        active: true,
        glaux: false,
        checked: false,
        moved: false,
        address: None,
    };
    assert!(routes.bind(key, channel.clone()));
    assert!(!routes.allows_automatic(&key));
    assert!(routes.permits(&key, false) && !routes.permits(&key, true));
    channel.checked = true;
    let mut next = routes.clone();
    assert!(next.bind(key, channel.clone()));
    let mut uncertain = routes.clone();
    uncertain.block_changes(&next);
    assert!(!uncertain.permits(&key, false));
    assert!(!uncertain.allows_automatic(&key));
    let mut fresh = PersonRoutes::default();
    fresh.block_changes(&next);
    assert!(!fresh.permits(&key, false));
    let mut disappeared = next.clone();
    disappeared.block_changes(&PersonRoutes::default());
    assert!(!disappeared.permits(&key, false));
    next.block_changes(&next.clone());
    assert!(next.permits(&key, false));
    channel.moved = true;
    channel.active = false;
    assert!(routes.bind(key, channel.clone()));
    assert!(!routes.permits(&key, false) && !routes.permits(&key, true));
    assert!(!routes.allows_automatic(&key));
    channel.id = [2; 32];
    assert!(!routes.bind(key, channel));
}
