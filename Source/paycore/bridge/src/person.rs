//! Additional restrictions from the authenticated person book. These controls
//! never add a recipient, sign, broadcast or override an existing wallet refusal.
use super::*;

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
    pub(super) fn permits(&self, key: &[u8; 32], glaux: bool) -> bool {
        self.get(key).is_none_or(|c| c.active && c.glaux == glaux)
    }
    pub(super) fn allows_automatic(&self, key: &[u8; 32]) -> bool {
        self.get(key).is_none_or(|c| c.active && c.checked)
    }
}

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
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

    /// Keep the current transport until pending deliveries are resolved.
    pub fn person_transition_ready(&self) -> bool {
        self.approvals.is_empty()
            && self.core.message_pending().is_empty()
            && self.core.delivery_contacts().is_empty()
            && self.core.held_ops().is_empty()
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
        id: [1; 32],
        active: true,
        glaux: false,
        checked: false,
        moved: false,
    };
    assert!(routes.bind(key, channel.clone()));
    assert!(!routes.allows_automatic(&key));
    assert!(routes.permits(&key, false) && !routes.permits(&key, true));
    channel.checked = true;
    channel.moved = true;
    channel.active = false;
    assert!(routes.bind(key, channel.clone()));
    assert!(!routes.permits(&key, false) && !routes.permits(&key, true));
    assert!(!routes.allows_automatic(&key));
    channel.id = [2; 32];
    assert!(!routes.bind(key, channel));
}
