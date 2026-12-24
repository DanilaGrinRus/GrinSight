//! Ports: what the payment core needs from the outside world. The host
//! (today the Rust service behind the Flutter app) implements them; the core
//! and the bridge never reach for the network, the clock or the screen
//! themselves.
use fly_paycore_wallet::{Broadcast, ChainState};
pub use fly_paycore_mailbox::{Envelope, Incoming, Mailbox, Published};

/// Hands a finalized transaction to the network.
pub trait Broadcaster {
    /// Post the serialized transaction. A timeout or a lost connection is
    /// `Broadcast::Unknown`, never `Rejected`.
    fn post_tx(&mut self, tx: &[u8]) -> Broadcast;
    /// The same, with the owner's agreement that this one transaction may
    /// go out from this computer's address if it cannot be sent privately
    /// (K192). Without a way to say so it is posted as always.
    fn post_tx_direct(&mut self, tx: &[u8]) -> Broadcast {
        self.post_tx(tx)
    }
}

/// Time the wallet may rely on (specification 7.2: confirmed time).
pub trait Clock {
    /// Seconds of confirmed time, or `None` while the clock is not confirmed.
    fn confirmed_time(&self) -> Option<u64>;

    /// Local monotonic time for work limits, independent of chain time.
    fn monotonic_now(&self) -> std::time::Instant {
        std::time::Instant::now()
    }
}

/// Evidence for a payment observation, taken from a single chain snapshot.
pub struct PaymentBasis {
    /// Status allowed by the chain layer, including provisional selection.
    pub state: ChainState,
    /// Height and hash selected in this snapshot.
    pub selected: Option<(u64, [u8; 32])>,
    /// Lower bound of confirmed time from the same observation as selection.
    pub confirmed_time: Option<u64>,
    /// Number of confirmations required by this snapshot.
    pub k_conf: u64,
    /// A more specific reason that the chain layer cannot authorize signing.
    pub signing_block: Option<SigningWait>,
}

/// Why a new spending signature must wait.
#[derive(Clone, Copy)]
pub enum SigningWait {
    /// There is no current answer from the chain process.
    Connection,
    /// The wallet or chain has more blocks to verify.
    CatchUp,
    /// The selected chain conflicts with the saved comparison point.
    Comparison,
    /// The chain process reports preliminary verification.
    Preliminary,
    /// The chain has not confirmed network time.
    Time,
    /// The wallet still has to find earlier outputs.
    Recovery,
}

impl SigningWait {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Connection => "connection",
            Self::CatchUp => "catch_up",
            Self::Comparison => "comparison",
            Self::Preliminary => "preliminary",
            Self::Time => "time",
            Self::Recovery => "recovery",
        }
    }
}

impl PaymentBasis {
    pub(crate) fn signing_wait(&self) -> Option<SigningWait> {
        self.signing_block.or(match self.state {
            ChainState::Unknown => Some(SigningWait::Connection),
            ChainState::Behind => Some(SigningWait::CatchUp),
            ChainState::AtTip if self.confirmed_time.is_none() => Some(SigningWait::Time),
            ChainState::AtTip if self.selected.is_none() => Some(SigningWait::CatchUp),
            ChainState::AtTip => None,
        })
    }

    pub(crate) fn signing_tip(&self) -> Option<(u64, [u8; 32])> {
        self.signing_wait().is_none().then_some(self.selected).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::{ChainState, PaymentBasis, SigningWait};

    #[test]
    fn preliminary_state_cannot_supply_a_signing_tip() {
        let selected = Some((120, [7; 32]));
        let mut basis = PaymentBasis {
            state: ChainState::AtTip,
            selected,
            confirmed_time: Some(1_000),
            k_conf: 3,
            signing_block: Some(SigningWait::Preliminary),
        };
        assert_eq!(basis.signing_tip(), None);
        basis.signing_block = None;
        assert_eq!(basis.signing_tip(), selected);
        basis.confirmed_time = None;
        assert_eq!(basis.signing_tip(), None);
    }
}

/// What the chain layer (the Fly core) currently knows.
pub trait ChainView {
    /// Preparing a draft can reserve inputs even before a signature is requested.
    /// Chain-backed hosts must exclude provisional or unavailable history.
    fn draft_allowed(&self) -> bool {
        !matches!(self.payment_basis().signing_block,
            Some(SigningWait::Preliminary | SigningWait::Comparison))
    }
    /// Whether the current device's checkpoint policy permits a fresh automatic S2.
    fn unattended_receive_allowed(&self) -> bool { true }
    /// Whether a payment from an unknown sender may be answered with nobody
    /// at the screen (ADR-068): the route is permitted and the chain is known
    /// and not provisional. Stricter than for contacts; a provider that does
    /// not say so does not permit it.
    fn payout_receive_allowed(&self) -> bool { false }
    /// Until a provider implements a coherent snapshot it cannot confirm a receipt.
    fn payment_basis(&self) -> PaymentBasis {
        PaymentBasis { state: ChainState::Unknown, selected: None, confirmed_time: None, k_conf: self.k_conf(), signing_block: None }
    }
    /// The "state" axis of Level 5 for status rows.
    fn chain_state(&self) -> ChainState;
    /// Confirmations required for "confirmed".
    fn k_conf(&self) -> u64;
    /// True if range proofs are authenticated against the chain, which
    /// unattended receive requires.
    fn rangeproofs_authenticated(&self) -> bool;
    /// Tip (height, header hash) of the chain the chain layer has verified
    /// and selected, or `None` while it cannot vouch for one. This is a
    /// diagnostic value. Spending signatures use the coherent payment basis.
    fn selected_tip(&self) -> Option<(u64, [u8; 32])> {
        None
    }
}

/// What a transport needs from the wallet to start: who we are on the
/// transport and whom we talk to. Made by the bridge from the journal every
/// time the identity or the set of contacts changes.
pub struct TransportSpec {
    /// Secret key of the transport identity. It is not a wallet key.
    pub identity_secret: zeroize::Zeroizing<[u8; 32]>,
    /// The public key that belongs to it.
    pub identity_public: [u8; 32],
    /// Key for the transport's own files.
    pub store_key: zeroize::Zeroizing<[u8; 32]>,
    /// Transport keys of the contacts.
    pub contacts: Vec<[u8; 32]>,
}

/// Starts a transport for a [`TransportSpec`]. The host supplies the rest
/// (relay, data directory, timing) and, in the product, starts the
/// transport process with [`crate::pipe::PipeMailbox::spawn`].
pub type MailboxFactory = Box<dyn FnMut(&TransportSpec) -> Result<Box<dyn Mailbox>, String>>;

/// Endpoints covered by the signed invitation and shown before acceptance.
pub struct GlauxAddress {
    /// Primary destination confirmed by the user, either b32 or a numeric socket.
    pub endpoint: String,
    /// An optional, separately confirmed fallback on a dual-path invitation.
    pub direct: Option<std::net::SocketAddr>,
}

/// What a saved change of the network settings leaves on the route it
/// already uses. Nothing by default: every port is closed before the new
/// route is installed. The host sets a field only when nothing its helper
/// was started with has changed; in doubt it leaves the field unset, for a
/// helper that is kept goes on exactly as it was started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    /// The chain feed.
    pub chain: bool,
    /// The GlauxMail listener.
    pub glaux: bool,
    /// On entry into Tor the listener itself must confirm a separate grant.
    pub glaux_if_permitted: bool,
    /// A bridge-only change may keep a running board or exchange on direct IP.
    pub direct_modules: bool,
    /// The Nostr helper, and the GlauxMail signalling that shares its route.
    pub nostr: bool,
    /// The Tor of the wallet's address.
    pub onion: bool,
    /// The board helper of the profile services.
    pub board: bool,
    /// The exchange helper of the profile services.
    pub exchange: bool,
}

/// Local controls for the independent GlauxMail transport.
pub trait GlauxControl: Mailbox {
    /// Replace the authenticated map before accepting or sealing envelopes.
    fn set_person_routes(&mut self, _routes: &crate::PersonRoutes) {}

    /// True for I2P-only mail or a listener explicitly allowed alongside Tor.
    fn allowed_beside_tor(&self) -> bool { false }
    /// Replace the Nostr signalling route, keeping direct GlauxMail available.
    fn replace_signal_factory(&mut self, _factory: Option<MailboxFactory>) {}
    /// Close the direct listener and active exchanges before policy changes.
    fn suspend_network(&mut self) {}
    /// Drop old signalling before changing Nostr, while retaining the listener.
    fn pause_signalling(&mut self) { self.suspend_network(); }
    /// A payment-only TCP dial: None if absent, true when ready for the wallet to recheck.
    fn payment_dial(&self, _event: &[u8;32]) -> Option<bool> { None }
    /// Release a completed dial whose wallet operation no longer authorizes transmission.
    fn discard_ready_dial(&mut self, _event: &[u8;32]) {}
    /// Poll an existing receipt worker without opening a connection or sending.
    /// None means there is no worker, Busy means it has not finished. Only an
    /// authenticated receipt for this exact envelope may return Accepted.
    fn poll_receipt(&mut self, _event: &[u8; 32]) -> Option<Published> { None }
    /// Supply the lower bound of independently confirmed time for safe retention.
    fn note_confirmed_time(&mut self, _time: u64) {}
    /// Whether the listener is currently running.
    fn active(&self) -> bool;
    /// Whether the LAN discovery worker is alive and needs incoming multicast.
    fn discovering_nearby(&self) -> bool { false }
    /// UI status and the current public invitation, even when stopped.
    fn status(&self) -> serde_json::Value;
    /// Issue a signed invitation with the chosen lifetime and record its issuance.
    fn issue_invite(&mut self, _days: u64) -> Result<serde_json::Value, String> {
        Err("GlauxMail invitation issuance is unavailable".into())
    }
    /// Issue the one-day invitation for a confirmed private board conversation.
    fn issue_board_invite(&mut self, _listing: [u8; 32]) -> Result<String, String> {
        Err("GlauxMail invitation issuance is unavailable".into())
    }
    /// Read this profile's issued invitation metadata without returning private cards.
    fn issued_invitations(&self) -> Result<serde_json::Value, String> {
        Err("GlauxMail invitations could not be read".into())
    }
    /// Preserve unreadable inbox records outside the active delivery queue.
    fn archive_damaged(&mut self) -> Result<usize, String> {
        Err("GlauxMail inbox is unavailable".into())
    }
    /// Use the owner's STUN servers ("host:port", comma-separated; empty
    /// for the public ones).
    fn set_stun(&mut self, _servers: &str) -> Result<(), String> {
        Err("GlauxMail STUN settings are unavailable".into())
    }
    /// 0.5.2: let the listener run while the wallet goes through Tor, on the
    /// owner's word that contacts may see this computer's address.
    fn configure_listener(&mut self, enabled: bool, listen: &str, advertise: &str, beside: Option<bool>) -> Result<(), String> {
        if beside == Some(true) { return Err("GlauxMail cannot run beside Tor here".into()); }
        self.configure(enabled, listen, advertise)
    }
    /// Older clients omit the route. Existing settings must survive that omission.
    fn configure_route(&mut self, enabled: bool, listen: &str, advertise: &str, beside: Option<bool>, route: Option<&str>) -> Result<(), String> {
        if route.is_some() { return Err("GlauxMail routing is unavailable".into()); }
        self.configure_listener(enabled, listen, advertise, beside)
    }
    /// Configure the listener and the address included in invitations.
    fn configure(&mut self, enabled: bool, listen: &str, advertise: &str) -> Result<(), String>;
    /// Check an invitation and obtain its contact key, optional Grin address and comparison code.
    fn inspect_invite(&self, invite: &str) -> Result<([u8; 32], Option<[u8; 32]>, String), String>;
    /// The signed destination and the address from the contact's previous invitation, if any.
    fn invite_addresses(
        &self, _invite: &str, _stored: Option<&str>, _key: &[u8; 32],
    ) -> Result<(GlauxAddress, Option<GlauxAddress>), String> {
        Err("GlauxMail invitation addresses are unavailable".into())
    }
    /// Update the transport from the wallet's authenticated contact journal.
    fn update_contacts(&mut self, invitations: &[([u8; 32], String)]);
}

/// Converts between what the user pastes or scans and slate JSON.
/// Slatepack armor, encryption and transports (Nostr, Tor) plug in here.
pub trait SlateCodec {
    /// Text from outside to slate JSON bytes. The error text is shown to the
    /// user and must not contain secrets.
    fn decode(&mut self, text: &str) -> Result<Vec<u8>, String>;
    /// Slate JSON bytes to the text handed to the counterparty.
    fn encode(&mut self, slate: &[u8]) -> Result<String, String>;
}

/// Slate JSON passed through unchanged.
#[derive(Clone, Copy, Debug, Default)]
pub struct JsonCodec;

impl SlateCodec for JsonCodec {
    fn decode(&mut self, text: &str) -> Result<Vec<u8>, String> {
        Ok(text.as_bytes().to_vec())
    }
    fn encode(&mut self, slate: &[u8]) -> Result<String, String> {
        String::from_utf8(slate.to_vec()).map_err(|_| "slate is not text".to_string())
    }
}

/// The set of ports one bridge works with.
pub struct Ports {
    /// Network broadcast.
    pub broadcaster: Box<dyn Broadcaster>,
    /// Confirmed time.
    pub clock: Box<dyn Clock>,
    /// Chain layer.
    pub chain: Box<dyn ChainView>,
    /// Slate text format.
    pub codec: Box<dyn SlateCodec>,
    /// Message transport, if the host has one. Without it every delivery
    /// method answers `no_mailbox` and slates travel by hand.
    pub mailbox: Option<Box<dyn Mailbox>>,
}
