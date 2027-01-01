//! GlauxMail contact invitations and the explicitly enabled local listener.
mod invitations;
pub(crate) mod reach;
pub(crate) mod signal;
mod transfer;
pub(crate) use transfer::{transfer_snapshot, GlauxSnapshot};
#[cfg(test)]
use crate::checked::{Checked, TestResult};

use crate::glaux_transport::{usable_signal, validate_peer, GlauxIdentity, GlauxMailbox, GlauxPeer, MAX_ALSO, NEARBY_GROUP_PORT};
use crate::profile::hex;
use fly_paycore_clock::LocalClock;
use fly_paycore_bridge::ports::{Envelope, GlauxAddress, GlauxControl, Incoming, Mailbox, MailboxFactory, Published};
use invitations::Issued;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const PREFIX: &str = "glaux3:";
/// An invitation with more than one address; issued only when there are more.
const PREFIX_V4: &str = "glaux4:";
const PREFIX_V5: &str = "glaux5:";
const INVITE_DOMAIN_V5: &[u8] = b"GrinSight GlauxMail signed invitation v5\0";
const NO_EXPIRY_PREFIX: &str = "glaux2:";
const LEGACY_PREFIX: &str = "glaux1:";
const INVITE_DOMAIN_V2: &[u8] = b"GrinSight GlauxMail signed invitation v2\0";
const INVITE_DOMAIN_V3: &[u8] = b"GrinSight GlauxMail signed invitation v3\0";
const INVITE_DOMAIN_V4: &[u8] = b"GrinSight GlauxMail signed invitation v4\0";
const EXPIRED: &str = "The GlauxMail invitation has expired; ask for a new one";
const DAY: u64 = 86_400;
const MAX_INVITE: usize = 1024;
const CONFIG: &str = "listener.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Route {
    #[default]
    Direct,
    Auto,
    I2p,
}

impl Route {
    fn direct(&self) -> bool {
        *self == Self::Direct
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default, skip_serializing_if = "Route::direct")]
    route: Route,
    enabled: bool,
    listen: Option<SocketAddr>,
    advertise: Option<SocketAddr>,
    /// The invitation address is found by the wallet itself; `listen` then
    /// holds only the port. Left out of the file when false, so a manual
    /// setting still reads in earlier versions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    auto: bool,
    /// The owner's own STUN servers; none means the public ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stun: Option<Vec<String>>,
    /// The owner agreed that the listener runs while the wallet goes
    /// through Tor: contacts with an invitation see this computer's address;
    /// the chain, the relays and payments to a grin1 address keep to Tor.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    beside_tor: bool,
}

impl Settings {
    fn allowed_beside_tor(&self) -> bool {
        self.beside_tor || self.route == Route::I2p
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Invite {
    network: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    endpoint: Option<SocketAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    i2p: Option<String>,
    key: String,
    recipient: String,
    grin: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SignedInvite<T> {
    invite: T,
    signature: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TimedInvite {
    contact: Invite,
    expires: u64,
    id: [u8; 16],
}

/// Version 4: the same card with more addresses, tried after the first.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TimedInviteV4 {
    contact: Invite,
    also: Vec<SocketAddr>,
    /// The signal key for punched paths, in hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signal: Option<String>,
    expires: u64,
    id: [u8; 16],
}

fn signing_bytes<T: Serialize>(domain: &[u8], invite: &T) -> serde_json::Result<Vec<u8>> {
    let mut bytes = domain.to_vec();
    serde_json::to_writer(&mut bytes, invite)?;
    Ok(bytes)
}

fn invitation_time() -> Result<u64, String> {
    crate::connection::timestamp().ok_or_else(|| "GlauxMail invitation time is unavailable".into())
}

fn decode_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N.checked_mul(2)? || !text.is_ascii() {
        return None;
    }
    let mut key = [0u8; N];
    for (i, byte) in key.iter_mut().enumerate() {
        let start = i.checked_mul(2)?;
        *byte = u8::from_str_radix(text.get(start..start.checked_add(2)?)?, 16).ok()?;
    }
    Some(key)
}

fn address(text: &str) -> Result<Option<SocketAddr>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<SocketAddr>()
        .ok()
        .filter(|a| a.port() != 0 && !a.ip().is_multicast())
        .map(Some)
        .ok_or_else(|| "Use a numeric IP address and port".to_string())
}

fn load(dir: &Path) -> Result<Settings, String> {
    let file = match fs::File::open(dir.join(CONFIG)) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings { route: Route::Auto, ..Settings::default() }),
        Err(_) => return Err("Could not open GlauxMail settings".into()),
    };
    let mut data = Vec::new();
    file.take(2049)
        .read_to_end(&mut data)
        .map_err(|_| "Could not read GlauxMail settings")?;
    let result: Settings =
        serde_json::from_slice(&data).map_err(|_| "Invalid GlauxMail settings")?;
    if data.len() > 2048
        || result.route == Route::I2p && (result.listen.is_some() || result.advertise.is_some() || result.auto || result.beside_tor)
        || result.enabled && result.route != Route::I2p && (result.listen.is_none() || (result.advertise.is_none() && !result.auto))
    {
        return Err("Invalid GlauxMail settings".into());
    }
    Ok(result)
}

pub(crate) struct Glaux {
    identity: GlauxIdentity,
    address: Option<[u8; 32]>,
    network: u8,
    dir: PathBuf,
    sam_port: u16,
    settings: Settings,
    issued: Issued,
    contacts: Vec<GlauxPeer>,
    mailbox: Option<GlauxMailbox>,
    offline_inbox: (bool, Option<&'static str>),
    /// Two contacts name one encryption key; only one of them is reached.
    shared_key: bool,
    problem: Option<String>,
    connection: Option<crate::chain::TorSwitch>,
    reach: Option<reach::Reach>,
    signal_keys: Option<signal::Keys>,
    signal_factory: Option<MailboxFactory>,
    signal: Option<signal::Channel>,
    retry_punch_at: Option<Instant>,
    clock: LocalClock,
}

impl GlauxPeer {
    fn public_address(&self) -> Option<GlauxAddress> {
        Some(match &self.i2p {
            Some(b32) => GlauxAddress { endpoint: b32.clone(), direct: self.endpoint },
            None => GlauxAddress { endpoint: self.endpoint?.to_string(), direct: None },
        })
    }
}

impl Glaux {
    #[cfg(test)]
    pub(crate) fn new(
        root: &[u8; 32],
        network: u8,
        address: Option<[u8; 32]>,
        dir: PathBuf,
    ) -> std::io::Result<Self> {
        Self::new_with_routes(root, network, address, dir, &Default::default())
    }

    pub(crate) fn new_with_routes(
        root: &[u8; 32],
        network: u8,
        address: Option<[u8; 32]>,
        dir: PathBuf,
        routes: &fly_paycore_bridge::PersonRoutes,
    ) -> std::io::Result<Self> {
        let mut this = Self {
            identity: GlauxIdentity::from_profile_root(root)?,
            address,
            network,
            issued: Issued::new(&dir, root)?,
            dir,
            sam_port: 0, // private embedded router; only tests can override the port
            settings: Settings::default(),
            contacts: Vec::new(),
            mailbox: None,
            shared_key: false,
            offline_inbox: (false, None),
            problem: None,
            connection: None,
            reach: None,
            signal_keys: signal::keys(root),
            signal_factory: None,
            signal: None,
            retry_punch_at: None,
            clock: LocalClock::system(),
        };
        match load(&this.dir) {
            Ok(settings) => this.settings = settings,
            Err(e) => this.problem = Some(e),
        }
        this.identity.set_person_routes(routes);
        this.refresh_offline_inbox();
        Ok(this)
    }

    pub(crate) fn with_connection(mut self, connection: crate::chain::TorSwitch, clock: LocalClock) -> Self {
        self.clock = clock;
        self.connection = Some(connection);
        self
    }

    #[cfg(feature = "test-chain")]
    pub(crate) fn with_test_sam(mut self, automated: bool) -> Self {
        if automated {
            if let Some(port) = std::env::var("GRINSIGHT_TEST_SAM_PORT").ok()
                .and_then(|value| value.parse::<u16>().ok()).filter(|port| *port != 0)
            {
                self.sam_port = port;
            }
        }
        self
    }

    fn ensure_punch(&mut self) {
        if self.mailbox.as_ref().is_none_or(|mailbox| mailbox.punch().is_some())
            || !self.settings.auto || self.signal_factory.is_none() || !self.may_connect()
        {
            return;
        }
        let now = self.clock.now();
        if self.retry_punch_at.is_some_and(|retry| now < retry) {
            return;
        }
        let servers = self.stun_servers();
        if let (Some(mailbox), Some(listen)) = (self.mailbox.as_mut(), self.settings.listen) {
            // An outgoing worker may still own the old, closed UDP socket.
            self.retry_punch_at = mailbox.start_punch(listen.port(), servers).err()
                .and_then(|_| now.checked_add(Duration::from_secs(5)));
        }
    }

    /// The signal key put into invitations, when punched paths are possible.
    fn signal_public(&self) -> Option<String> {
        (self.settings.auto && self.signal_factory.is_some())
            .then(|| self.signal_keys.as_ref().map(|keys| hex(&keys.public)))
            .flatten()
    }

    fn stun_servers(&self) -> Vec<String> {
        match &self.settings.stun {
            Some(own) if !own.is_empty() => own.clone(),
            _ => crate::glaux_transport::DEFAULT_STUN.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    /// Carry punch signals between the listener and the signal channel.
    fn pump_signals(&mut self) {
        self.ensure_punch();
        let Some(punch) = self.mailbox.as_ref().and_then(GlauxMailbox::punch) else {
            self.signal = None;
            return;
        };
        let routes: Vec<([u8; 32], [u8; 32])> =
            self.contacts.iter().filter_map(|peer| peer.signal.map(|signal| (peer.key, signal))).collect();
        let mut keys: Vec<[u8; 32]> = routes.iter().map(|(_, signal)| *signal).collect();
        keys.sort_unstable();
        keys.dedup();
        if keys.is_empty() {
            self.signal = None;
        } else if let Some(channel) = self.signal.as_mut() {
            channel.set_contacts(keys);
        } else if let (Some(factory), Some(identity)) = (self.signal_factory.as_mut(), self.signal_keys.as_ref()) {
            self.signal = signal::Channel::start(factory, identity, keys);
        }
        let Some(channel) = self.signal.as_mut() else {
            punch.set_ready(false);
            return;
        };
        punch.set_ready(channel.ready());
        for outgoing in punch.take_signals() {
            let (crate::glaux_transport::Signal::Offer { to, .. } | crate::glaux_transport::Signal::Answer { to, .. }) = &outgoing;
            if let Some((_, key)) = routes.iter().find(|(glaux, _)| glaux == to) {
                channel.send(key, &outgoing, self.clock.now(), self.identity.time());
            }
        }
        channel.flush(self.clock.now());
        let now = self.identity.time();
        for (from, text) in channel.received() {
            // A contact can name the signal key of another one in its invitation.
            let senders: Vec<[u8; 32]> = routes.iter().filter(|(_, key)| *key == from).map(|(contact, _)| *contact).collect();
            let Some((offer, session, outside)) = signal::decode(&text, now) else { continue };
            if offer {
                if let Some(mailbox) = self.mailbox.as_mut() {
                    mailbox.accept_punch(&senders, session, outside);
                }
            } else {
                // Only the contact this session was offered to counts.
                for contact in senders {
                    punch.answered(contact, session, outside);
                }
            }
        }
    }

    fn may_connect(&self) -> bool {
        self.allowed_with(&self.settings)
    }

    fn allowed_with(&self, settings: &Settings) -> bool {
        self.connection.as_ref().and_then(|connection| connection.route()).is_none_or(|route| {
            !route.glaux_paused() && (route.way == crate::connection::Way::Direct
                || (route.way.uses_tor() && settings.allowed_beside_tor()))
        })
    }

    fn refresh_offline_inbox(&mut self) {
        self.offline_inbox = GlauxMailbox::offline_inbox(&self.dir, &self.identity, false)
            .map_or((false, Some("inbox_read_retry")), |(_, status)| status);
    }

    /// `invitations` holds every GlauxMail contact of the wallet except those
    /// whose channel is switched off. A sender in neither group was removed.
    /// The mail of a switched off contact, or of one whose invitation cannot
    /// be read, stays. After an error the next update or start tries again.
    fn retire_removed(&mut self, invitations: &[([u8; 32], String)]) {
        let known: BTreeSet<[u8; 32]> = invitations.iter().map(|(key, _)| *key).collect();
        let identity = &self.identity;
        let removed = |from: &[u8; 32]| !known.contains(from) && identity.channel_open(from);
        if let Some(mailbox) = &self.mailbox {
            let _ = mailbox.retire(removed);
        } else if let Ok(Some(status)) = GlauxMailbox::retire_offline(&self.dir, identity, removed) {
            self.offline_inbox = status;
        }
    }

    fn invitation_contact(&self, endpoint: SocketAddr) -> Invite {
        Invite {
            network: self.network,
            endpoint: Some(endpoint),
            i2p: None,
            key: self.identity.public(),
            recipient: self.identity.recipient(),
            grin: self.address.map(|address| hex(&address)),
        }
    }

    /// The address written into a new invitation.
    fn advertised(&self) -> Option<SocketAddr> {
        if self.settings.route == Route::I2p { return None; }
        if self.settings.auto {
            self.reach.as_ref().and_then(|reach| reach.found().endpoint).map(|(endpoint, _)| endpoint)
        } else {
            self.settings.advertise
        }
    }

    /// More addresses for a new invitation, besides the first.
    fn advertised_also(&self) -> Vec<SocketAddr> {
        if !self.settings.auto {
            return Vec::new();
        }
        let first = self.advertised();
        let mut also: Vec<SocketAddr> = self.reach.as_ref().map(|reach| reach.found().also).unwrap_or_default();
        also.retain(|a| Some(*a) != first);
        also.truncate(MAX_ALSO);
        also
    }

    fn issue_at(&mut self, days: u64, listing: Option<[u8; 32]>, now: u64) -> Result<(String, u64), String> {
        let i2p = self.i2p_address();
        let endpoint = self.advertised().filter(|endpoint| {
            endpoint.port() != 0 && !endpoint.ip().is_unspecified() && !endpoint.ip().is_multicast()
        });
        if endpoint.is_none() && i2p.is_none() {
            return Err(if self.settings.route == Route::I2p {
                "The built-in GlauxMail router is not ready yet. Wait for I2P to connect."
            } else if self.settings.auto {
                "GlauxMail is still looking for an address your contact can reach"
            } else {
                "Set a reachable GlauxMail invitation address"
            }.into());
        }
        let expires = days.checked_mul(DAY).and_then(|lifetime| now.checked_add(lifetime))
            .ok_or("GlauxMail invitation time is unavailable")?;
        let mut id = [0u8; 16];
        getrandom::getrandom(&mut id).map_err(|_| "GlauxMail invitation randomness is unavailable")?;
        let encode_error = |_| "GlauxMail invitation could not be encoded";
        let also = self.advertised_also();
        let signal = self.signal_public();
        // One address and no signal key keep the card readable by earlier versions.
        let wire = if let Some(address) = &i2p {
            self.i2p_card(address, endpoint, expires, id)?
        } else {
            let endpoint = endpoint.ok_or("Set a reachable GlauxMail invitation address")?;
            if also.is_empty() && signal.is_none() {
                let invite = TimedInvite { contact: self.invitation_contact(endpoint), expires, id };
                let signature = hex(&self.identity.sign_invite(&signing_bytes(INVITE_DOMAIN_V3, &invite).map_err(encode_error)?));
                let body = serde_json::to_string(&SignedInvite { invite, signature }).map_err(encode_error)?;
                format!("{PREFIX}{body}")
            } else {
                let invite = TimedInviteV4 { contact: self.invitation_contact(endpoint), also, signal, expires, id };
                let signature = hex(&self.identity.sign_invite(&signing_bytes(INVITE_DOMAIN_V4, &invite).map_err(encode_error)?));
                let body = serde_json::to_string(&SignedInvite { invite, signature }).map_err(encode_error)?;
                format!("{PREFIX_V4}{body}")
            }
        };
        if wire.len() > MAX_INVITE { return Err("GlauxMail invitation is too long".into()); }
        self.issued.add(&self.dir, &wire, (endpoint, i2p), now, expires, listing)?;
        Ok((wire, expires))
    }

    fn i2p_address(&self) -> Option<String> {
        let (state, address) = self.mailbox.as_ref()?.i2p_status();
        (state == "ready").then_some(address)
    }

    fn i2p_card(&self, address: &str, endpoint: Option<SocketAddr>, expires: u64, id: [u8; 16]) -> Result<String, String> {
        let contact = Invite {
            network: self.network,
            endpoint,
            i2p: Some(address.to_owned()),
            key: self.identity.public(),
            recipient: self.identity.recipient(),
            grin: self.address.map(|address| hex(&address)),
        };
        let invite = TimedInvite { contact, expires, id };
        let failed = |_| "GlauxMail invitation could not be encoded";
        let bytes = signing_bytes(INVITE_DOMAIN_V5, &invite).map_err(failed)?;
        let signature = hex(&self.identity.sign_invite(&bytes));
        let body = serde_json::to_string(&SignedInvite { invite, signature }).map_err(failed)?;
        Ok(format!("{PREFIX_V5}{body}"))
    }

    fn parse_invite(&self, wire: &str, now: Option<u64>) -> Result<(Invite, GlauxPeer), String> {
        Self::parse_for(&self.identity, self.network, wire, now)
    }

    pub(crate) fn historical_channel(identity: &GlauxIdentity, network: u8, wire: &str) -> Result<GlauxPeer, String> {
        // Validate a previously accepted reference. No new network contact or
        // address is authorised from this historical (possibly expired) invite.
        Self::parse_for(identity, network, wire, None).map(|(_, peer)| peer)
    }

    fn parse_for(identity: &GlauxIdentity, network: u8, wire: &str, now: Option<u64>) -> Result<(Invite, GlauxPeer), String> {
        let invalid = || "Invalid GlauxMail invitation".to_string();
        if wire.len() > MAX_INVITE {
            return Err(invalid());
        }
        if wire.starts_with(LEGACY_PREFIX) {
            return Err("Ask the contact for a new signed GlauxMail invitation".into());
        }
        let (invite, also, signal, expires, bytes, signature) = if let Some(body) = wire.strip_prefix(PREFIX_V4) {
            let SignedInvite { invite, signature }: SignedInvite<TimedInviteV4> =
                serde_json::from_str(body).map_err(|_| invalid())?;
            let bytes = signing_bytes(INVITE_DOMAIN_V4, &invite).map_err(|_| invalid())?;
            let signal = match &invite.signal {
                Some(text) => Some(decode_hex::<32>(text).filter(|key| hex(key) == *text).ok_or_else(invalid)?),
                None => None,
            };
            // Up to 0.6.6 a card was saved without a check of this key. Such a
            // contact keeps its other ways; a card read for the first time is refused.
            let signal = signal.filter(|key| now.is_some() || usable_signal(identity, key));
            (invite.contact, invite.also, signal, Some(invite.expires), bytes, signature)
        } else if let Some(body) = wire.strip_prefix(PREFIX).or_else(|| wire.strip_prefix(PREFIX_V5)) {
            let SignedInvite { invite, signature }: SignedInvite<TimedInvite> =
                serde_json::from_str(body).map_err(|_| invalid())?;
            let domain = if wire.starts_with(PREFIX_V5) { INVITE_DOMAIN_V5 } else { INVITE_DOMAIN_V3 };
            let bytes = signing_bytes(domain, &invite).map_err(|_| invalid())?;
            (invite.contact, Vec::new(), None, Some(invite.expires), bytes, signature)
        } else {
            let SignedInvite { invite, signature }: SignedInvite<Invite> =
                serde_json::from_str(wire.strip_prefix(NO_EXPIRY_PREFIX).ok_or_else(invalid)?)
                    .map_err(|_| invalid())?;
            let bytes = signing_bytes(INVITE_DOMAIN_V2, &invite).map_err(|_| invalid())?;
            (invite, Vec::new(), None, None, bytes, signature)
        };
        if wire.starts_with(PREFIX_V5) != invite.i2p.is_some() { return Err(invalid()); }
        if invite.network != network {
            return Err("The GlauxMail contact uses another Grin network".into());
        }
        let who = decode_hex::<32>(&invite.key)
            .filter(|k| hex(k) == invite.key)
            .ok_or_else(invalid)?;
        if invite.key == identity.public() {
            return Err("This is your own GlauxMail invitation".into());
        }
        if invite.grin.as_ref().is_some_and(|a| {
            decode_hex::<32>(a).is_none_or(|key| hex(&key) != *a
                || !ed25519_dalek::VerifyingKey::from_bytes(&key).is_ok_and(|k| !k.is_weak()))
        }) {
            return Err(invalid());
        }
        let peer = GlauxPeer {
            key: who,
            recipient: invite.recipient.clone(),
            endpoint: invite.endpoint,
            i2p: invite.i2p.clone(),
            also,
            signal,
        };
        validate_peer(identity, &peer)?;
        let verify = ed25519_dalek::VerifyingKey::from_bytes(&who).map_err(|_| invalid())?;
        let signature = ed25519_dalek::Signature::from_bytes(
            &decode_hex::<64>(&signature).ok_or_else(invalid)?,
        );
        verify.verify_strict(&bytes, &signature).map_err(|_| invalid())?;
        if expires.zip(now).is_some_and(|(expires, now)| expires <= now) {
            return Err(EXPIRED.into());
        }
        Ok((invite, peer))
    }

    fn previous_endpoint(&self, stored: &str, key: &[u8; 32]) -> Option<GlauxAddress> {
        if let Some(legacy) = stored.strip_prefix(LEGACY_PREFIX) {
            let invite: Invite = serde_json::from_str(legacy).ok()?;
            return (invite.network == self.network && decode_hex::<32>(&invite.key).as_ref() == Some(key))
                .then_some(GlauxAddress { endpoint: invite.endpoint?.to_string(), direct: None });
        }
        let (_, peer) = self.parse_invite(stored, None).ok()?;
        (peer.key == *key).then_some(peer.public_address()?)
    }

    fn compare(&self, invite: &Invite) -> Result<String, String> {
        let mut contacts = [
            (
                self.identity.public(),
                self.identity.recipient(),
                self.address.map(|a| hex(&a)),
            ),
            (
                invite.key.clone(),
                invite.recipient.clone(),
                invite.grin.clone(),
            ),
        ];
        contacts.sort();
        let mut digest = Sha256::new();
        digest.update(b"GrinSight GlauxMail contact verification 1");
        digest.update([self.network]);
        for (signing, encryption, address) in contacts {
            for value in [signing, encryption, address.unwrap_or_default()] {
                digest.update([u8::try_from(value.len()).map_err(|_| "Invalid GlauxMail invitation")?]);
                digest.update(value.as_bytes());
            }
        }
        let digest = digest.finalize();
        // Six groups, 96 bits. With three groups (48 bits, before 0.5.2B-ref) someone
        // replacing both invitations could find keys giving both sides one code in
        // about 2^24 tries. Both wallets must run this version for the codes to match.
        let (pairs, _) = digest.as_chunks::<2>();
        Ok(pairs.iter().take(6).map(|pair| hex(pair)).collect::<Vec<_>>().join("-"))
    }

    fn start(&self, settings: &Settings) -> Result<GlauxMailbox, String> {
        if !self.allowed_with(settings) {
            return Err("GlauxMail needs permission to use a direct connection".into());
        }
        if settings.route == Route::I2p {
            return GlauxMailbox::start_routed(
                self.identity.clone(), &[], self.contacts.clone(), &self.dir, None, None, Some(self.sam_port),
            );
        }
        let listen = settings.listen.ok_or("Set a listener address")?;
        let auto = settings.auto;
        // Found by itself: every address of this computer, IPv6 and IPv4,
        // and contacts in the same local network are looked for.
        // Tests never call out into the network of the computer they run on.
        let nearby = auto.then_some((listen.port(), NEARBY_GROUP_PORT)).filter(|_| !cfg!(test));
        // STUN is asked only when contacts can be signalled at all.
        let stun = (auto && self.signal_factory.is_some()).then(|| self.stun_servers());
        let addresses = if auto {
            vec![
                SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, listen.port())),
                SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, listen.port())),
            ]
        } else {
            vec![listen]
        };
        GlauxMailbox::start_routed(
            self.identity.clone(),
            &addresses,
            self.contacts.clone(),
            &self.dir,
            nearby,
            stun,
            (settings.route == Route::Auto).then_some(self.sam_port),
        )
    }

    fn punch_state(&self) -> &'static str {
        let Some(punch) = self.mailbox.as_ref().and_then(GlauxMailbox::punch) else {
            return if self.settings.auto && self.mailbox.is_some() && self.signal_factory.is_none() { "unavailable" } else { "off" };
        };
        if punch.outside().is_none() {
            "no_stun"
        } else if !self.contacts.iter().any(|peer| peer.signal.is_some()) {
            "no_contacts"
        } else if punch.ready() {
            "ready"
        } else {
            "no_signal"
        }
    }

    /// Write the settings file whole, or leave the old one.
    fn save(&self, next: &Settings) -> Result<(), String> {
        let failed = |_| "Could not save GlauxMail settings".to_string();
        #[cfg(windows)]
        let directory = self.dir.canonicalize().map_err(failed)?;
        #[cfg(not(windows))]
        let directory = self.dir.clone();
        let mut tmp = tempfile::NamedTempFile::new_in(&directory).map_err(failed)?;
        serde_json::to_writer(&mut tmp, next).map_err(|_| "Could not save GlauxMail settings")?;
        tmp.flush().and_then(|_| tmp.as_file().sync_all()).map_err(failed)?;
        tmp.persist(directory.join(CONFIG)).map_err(|_| "Could not save GlauxMail settings")?;
        Ok(())
    }

    fn reopen_old_listener(&mut self) {
        match self.start(&self.settings) {
            Ok(mailbox) => self.mailbox = Some(mailbox),
            Err(error) => self.problem = Some(error),
        }
        self.sync_reach();
    }

    /// The router port stays open exactly while the listener runs.
    fn sync_reach(&mut self) {
        if self.mailbox.is_none() || !self.settings.auto {
            self.reach = None;
            self.signal = None;
        } else if self.reach.is_none() {
            if let Some(listen) = self.settings.listen {
                self.reach = Some(reach::Reach::start(listen.port()));
            }
        }
    }

    fn auto_port(&self) -> Result<SocketAddr, String> {
        let port = match self.settings.listen {
            Some(listen) if self.settings.auto && listen.port() != 0 => listen.port(),
            _ => reach::random_port().ok_or("GlauxMail randomness is unavailable")?,
        };
        Ok(SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, port)))
    }
}

impl GlauxControl for Glaux {
    fn set_person_routes(&mut self, routes: &fly_paycore_bridge::PersonRoutes) {
        self.identity.set_person_routes(routes);
    }
    fn allowed_beside_tor(&self) -> bool {
        self.settings.allowed_beside_tor()
    }
    fn replace_signal_factory(&mut self, factory: Option<MailboxFactory>) {
        self.signal = None;
        if let Some(mailbox) = self.mailbox.as_mut() {
            mailbox.stop_punch();
        }
        self.signal_factory = factory;
        self.retry_punch_at = None;
        self.ensure_punch();
    }
    fn pause_signalling(&mut self) {
        self.signal = None;
        if let Some(m) = self.mailbox.as_mut() { m.stop_punch(); }
        self.retry_punch_at = None;
    }
    fn suspend_network(&mut self) {
        self.mailbox = None;
        self.sync_reach();
    }
    fn poll_receipt(&mut self, event: &[u8; 32]) -> Option<Published> {
        self.mailbox.as_mut()?.poll_receipt(event)
    }
    fn payment_dial(&self, event: &[u8;32]) -> Option<bool> {
        self.mailbox.as_ref()?.payment_dial(event)
    }
    fn discard_ready_dial(&mut self, event: &[u8;32]) {
        if let Some(m) = self.mailbox.as_mut() { m.discard_ready_dial(event); }
    }
    fn note_confirmed_time(&mut self, time: u64) {
        self.identity.note_time(time);
        if let Some(channel) = self.signal.as_mut() { channel.note_time(time); }
        if let Some(m) = &self.mailbox { m.confirmed_time(time); }
    }
    fn active(&self) -> bool {
        self.mailbox.is_some()
    }
    fn discovering_nearby(&self) -> bool {
        self.mailbox.as_ref().is_some_and(GlauxMailbox::discovering_nearby)
    }

    fn status(&self) -> Value {
        let (damaged, issue) = self.mailbox.as_ref().map_or(self.offline_inbox, GlauxMailbox::inbox_status);
        let found = self.reach.as_ref().map(reach::Reach::found);
        let reach = match &found {
            _ if !self.settings.auto => "",
            None => "off",
            Some(found) if found.searching => "searching",
            Some(found) => found.endpoint.map_or("none", |(_, way)| way.name()),
        };
        let advertised = self.advertised();
        let (i2p_state, i2p) = self.mailbox.as_ref().map_or(("off", String::new()), GlauxMailbox::i2p_status);
        json!({
            "route": self.settings.route,
            "i2p_state": i2p_state,
            "i2p": i2p,
            "enabled": self.mailbox.is_some(),
            "configured_enabled": self.settings.enabled,
            // False: nobody has switched it on or off yet. A file that cannot be read is a
            // choice too, and so is "everything over Tor": I2P would show the address.
            "chosen": self.settings.enabled || self.connection.as_ref().and_then(|c| c.route()).is_some_and(|route| route.all_over_tor())
                || fs::symlink_metadata(self.dir.join(CONFIG)).map_or_else(|e| e.kind() != std::io::ErrorKind::NotFound, |_| true),
            "auto": self.settings.auto,
            "reach": reach,
            "carrier_nat": found.is_some_and(|found| found.carrier_nat),
            "listen": self.settings.listen.map(|a| a.to_string()).unwrap_or_default(),
            "advertise": advertised.map(|a| a.to_string()).unwrap_or_default(),
            "also": self.advertised_also().iter().map(ToString::to_string).collect::<Vec<_>>(),
            "invite": if self.active() && self.may_connect() {
                invitation_time().ok().map_or("", |now| self.issued.latest_manual(advertised, (!i2p.is_empty()).then_some(i2p.as_str()), now))
            } else { "" },
            "damaged_inbox": damaged,
            "inbox_issue": issue,
            "problem": self.problem.as_deref().or_else(|| self.mailbox.as_ref().and_then(GlauxMailbox::current_problem)),
            // not a trouble of the channel: everybody else is reached
            "shared_key": self.shared_key,
            "punch": self.punch_state(),
            "outside_udp": self.mailbox.as_ref().and_then(GlauxMailbox::punch).and_then(|p| p.outside()).map(|a| a.to_string()).unwrap_or_default(),
            "stun": self.settings.stun.as_ref().map(|own| own.join(", ")).unwrap_or_default(),
            "beside_tor": self.settings.beside_tor,
            "tor_route": self.connection.as_ref().and_then(|connection| connection.way())
                .is_some_and(|way| way != crate::connection::Way::Direct),
        })
    }
    fn set_stun(&mut self, servers: &str) -> Result<(), String> {
        let own: Vec<String> = servers.split([',', ' ', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
        let valid = |server: &String| {
            server.len() <= 100
                && server.is_ascii()
                && server.rsplit_once(':').is_some_and(|(host, port)| !host.is_empty() && port.parse::<u16>().is_ok_and(|p| p != 0))
        };
        if own.len() > 3 || !own.iter().all(valid) {
            return Err("Give up to three STUN servers as host:port".into());
        }
        let mut next = self.settings.clone();
        next.stun = (!own.is_empty()).then_some(own);
        self.save(&next)?;
        self.settings = next;
        // Only the UDP side uses STUN. Keep the listener and local discovery.
        let factory = self.signal_factory.take();
        self.replace_signal_factory(factory);
        Ok(())
    }
    fn issue_invite(&mut self, days: u64) -> Result<Value, String> {
        if !self.active() || !self.may_connect() {
            return Err("Enable the GlauxMail listener and set an invitation address".into());
        }
        if !matches!(days, 1 | 7 | 30) {
            return Err("Choose an invitation lifetime of 1, 7 or 30 days".into());
        }
        let (invite, expires) = self.issue_at(days, None, invitation_time()?)?;
        Ok(json!({"invite": invite, "expires": expires}))
    }
    fn issue_board_invite(&mut self, listing: [u8; 32]) -> Result<String, String> {
        if !self.active() || !self.may_connect() {
            return Err("Enable the GlauxMail listener and set an invitation address".into());
        }
        self.issue_at(1, Some(listing), invitation_time()?).map(|(wire, _)| wire)
    }
    fn issued_invitations(&self) -> Result<Value, String> {
        self.issued.list()
    }
    fn archive_damaged(&mut self) -> Result<usize, String> {
        let result = if let Some(mailbox) = self.mailbox.as_ref() {
            mailbox.archive_damaged()
        } else {
            GlauxMailbox::offline_inbox(&self.dir, &self.identity, true).map(|(count, status)| {
                self.offline_inbox = status;
                count
            })
        };
        result.map_err(|_| "Could not archive damaged GlauxMail messages".into())
    }

    fn configure(&mut self, enabled: bool, listen: &str, advertise: &str) -> Result<(), String> {
        self.configure_listener(enabled, listen, advertise, None)
    }

    fn configure_listener(&mut self, enabled: bool, listen: &str, advertise: &str, beside: Option<bool>) -> Result<(), String> {
        self.configure_route(enabled, listen, advertise, beside, None)
    }

    fn configure_route(&mut self, enabled: bool, listen: &str, advertise: &str, beside: Option<bool>, requested: Option<&str>) -> Result<(), String> {
        let route = match requested {
            Some("direct") => Route::Direct,
            Some("auto") => Route::Auto,
            Some("i2p") => Route::I2p,
            Some(_) => return Err("Unknown GlauxMail route".into()),
            None if !self.dir.join(CONFIG).exists() && !self.settings.enabled => Route::Direct,
            None => self.settings.route,
        };
        // Both addresses left empty: the wallet finds them itself. Turning
        // the listener off keeps that choice and its port.
        let mut next = if !enabled {
            Settings { enabled, ..self.settings.clone() }
        } else if route == Route::I2p {
            if !listen.trim().is_empty() || !advertise.trim().is_empty() {
                return Err("I2P-only GlauxMail does not use an IP address".into());
            }
            Settings { enabled, route, stun: self.settings.stun.clone(), ..Settings::default() }
        } else if listen.trim().is_empty() && advertise.trim().is_empty() {
            Settings { enabled, route, listen: Some(self.auto_port()?), advertise: None, auto: true, stun: self.settings.stun.clone(), beside_tor: self.settings.beside_tor }
        } else {
            let listen = address(listen)?;
            let advertise = address(advertise)?.or_else(|| listen.filter(|a| !a.ip().is_unspecified()));
            if advertise.is_some_and(|a| a.ip().is_unspecified())
                || (enabled && (listen.is_none() || advertise.is_none()))
            {
                return Err("Set a listener address and a reachable invitation address".into());
            }
            Settings { enabled, route, listen, advertise, auto: false, stun: self.settings.stun.clone(), beside_tor: self.settings.beside_tor }
        };
        next.beside_tor = enabled && route != Route::I2p && beside.unwrap_or(self.settings.beside_tor);
        if enabled && !self.allowed_with(&next) {
            return Err("GlauxMail needs permission to use a direct connection".into());
        }
        let (listen, auto) = (next.listen, next.auto);
        // Keep the extended Windows spelling for both sides of the rename.
        #[cfg(windows)]
        let directory = self.dir.canonicalize().map_err(|_| "Could not save GlauxMail settings")?;
        #[cfg(not(windows))]
        let directory = &self.dir;
        let mut tmp = tempfile::NamedTempFile::new_in(&directory)
            .map_err(|_| "Could not save GlauxMail settings")?;
        serde_json::to_writer(&mut tmp, &next).map_err(|_| "Could not save GlauxMail settings")?;
        tmp.flush()
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|_| "Could not save GlauxMail settings")?;
        let rebind = enabled
            && (self.mailbox.is_none() || self.settings.listen != listen || self.settings.auto != auto || self.settings.route != next.route);
        let mut replacement = None;
        let was_running = rebind && self.mailbox.take().is_some();
        if rebind {
            // The old router port belongs to the old listener.
            self.reach = None;
            self.signal = None;
            match self.start(&next) {
                Ok(mailbox) => replacement = Some(mailbox),
                Err(error) => {
                    if was_running {
                        self.reopen_old_listener();
                    }
                    return Err(error);
                }
            }
        }
        if tmp.persist(directory.join(CONFIG)).is_err() {
            drop(replacement);
            if was_running {
                self.reopen_old_listener();
            }
            return Err("Could not save GlauxMail settings".into());
        }
        self.settings = next;
        if !enabled || replacement.is_some() {
            self.mailbox = replacement;
        }
        if !enabled {
            self.refresh_offline_inbox();
        }
        self.sync_reach();
        self.problem = None;
        Ok(())
    }

    fn inspect_invite(&self, wire: &str) -> Result<([u8; 32], Option<[u8; 32]>, String), String> {
        let (invite, peer) = self.parse_invite(wire, Some(invitation_time()?))?;
        if self
            .contacts
            .iter()
            .any(|known| known.key == peer.key && known.recipient != peer.recipient)
        {
            return Err("The contact's GlauxMail encryption key changed".into());
        }
        if self
            .contacts
            .iter()
            .any(|known| known.key != peer.key && known.recipient == peer.recipient)
        {
            return Err("The GlauxMail encryption key is already used by another contact".into());
        }
        Ok((
            peer.key,
            invite.grin.as_deref().and_then(decode_hex::<32>),
            self.compare(&invite)?,
        ))
    }

    fn invite_addresses(
        &self, wire: &str, stored: Option<&str>, key: &[u8; 32],
    ) -> Result<(GlauxAddress, Option<GlauxAddress>), String> {
        let (_, peer) = self.parse_invite(wire, Some(invitation_time()?))?;
        if peer.key != *key {
            return Err("GlauxMail invitation uses a different contact key".into());
        }
        Ok((peer.public_address().ok_or("Invalid GlauxMail invitation")?, stored.and_then(|stored| self.previous_endpoint(stored, key))))
    }

    fn update_contacts(&mut self, invitations: &[([u8; 32], String)]) {
        let mut contacts: Vec<GlauxPeer> = invitations
            .iter()
            .filter_map(|(key, invite)| {
                if invite == fly_paycore_bridge::PERSON_I2P {
                    return self.identity.person_i2p(key);
                }
                self.parse_invite(invite, None)
                    .ok()
                    .map(|(_, peer)| peer)
                    .filter(|peer| peer.key == *key && self.identity.accepts_peer(peer))
            })
            .collect();
        // Two contacts with one encryption key are refused as a whole list, and
        // that would switch the channel off for everybody. The owner compared a
        // person's card, so it stays; an invitation only names the key.
        // Then whoever is reached now: a later invitation does not push them out.
        let mut order: Vec<usize> = (0..contacts.len()).collect();
        order.sort_by_key(|at| contacts.get(*at).map_or((true, true), |peer| (!self.identity.is_person(&peer.key),
            !self.contacts.iter().any(|old| old.key == peer.key && old.recipient == peer.recipient))));
        let (mut keys, mut recipients, mut kept) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        for at in order {
            if let Some(peer) = contacts.get(at) {
                if !recipients.contains(&peer.recipient) && keys.insert(peer.key) {
                    recipients.insert(peer.recipient.clone());
                    kept.insert(at);
                }
            }
        }
        self.shared_key = kept.len() < contacts.len();
        let mut at = 0usize;
        contacts.retain(|_| { let keep = kept.contains(&at); at = at.saturating_add(1); keep });
        // A sealed Nostr offer and queued UDP answers belong to the old
        // invitation too. Never forward either to a replacement signal key.
        let revoke_signals = self.contacts.iter()
            .any(|old| old.signal.is_some() && !contacts.contains(old));
        self.contacts = contacts;
        if revoke_signals {
            self.pause_signalling();
        }
        if let Some(mailbox) = &mut self.mailbox {
            self.problem = mailbox.update_peers(self.contacts.clone()).err();
            if self.problem.is_some() {
                // A failed replacement must never leave the previous allowlist active.
                self.mailbox = None;
            }
        } else if self.settings.enabled && self.may_connect() {
            match self.start(&self.settings) {
                Ok(mailbox) => {
                    self.mailbox = Some(mailbox);
                    self.problem = None;
                }
                Err(error) => self.problem = Some(error),
            }
        }
        if revoke_signals {
            self.ensure_punch();
        }
        self.sync_reach();
        // Last, so that no frame of a removed contact is admitted afterwards.
        self.retire_removed(invitations);
    }
}

impl Mailbox for Glaux {
    fn owns_incoming(&mut self, id: &[u8;32]) -> Result<bool, String> {
        match &mut self.mailbox {
            Some(m) => m.owns_incoming(id),
            None => Ok(false),
        }
    }
    fn finish_incoming(&mut self, id: &[u8;32]) -> Result<(), String> {
        self.mailbox.as_mut().ok_or("GlauxMail is off")?.finish_incoming(id)
    }
    fn incoming_info(&mut self, id: &[u8;32]) -> Result<(bool, Option<u64>), String> {
        self.mailbox.as_mut().ok_or("GlauxMail is off")?.incoming_info(id)
    }
    fn seal(&mut self, to: &[u8; 32], text: &str) -> Result<Envelope, String> {
        self.mailbox
            .as_mut()
            .ok_or_else(|| "GlauxMail is off".to_string())?
            .seal(to, text)
    }
    fn publish(&mut self, e: &Envelope) -> Published {
        self.mailbox
            .as_mut()
            .map_or(Published::Busy, |m| m.publish(e))
    }
    fn publish_chat(&mut self, e: &Envelope) -> Published {
        self.mailbox.as_mut().map_or(Published::Busy, |m| m.publish_chat(e))
    }
    fn next_incoming(&mut self) -> Option<Incoming> {
        // Polled often: the moment to carry punch signals as well.
        self.pump_signals();
        self.mailbox.as_mut()?.next_incoming()
    }
    fn stop_reply(&mut self, id: &[u8; 32]) {
        if let Some(mailbox) = self.mailbox.as_mut() { mailbox.stop_reply(id); }
    }
    fn resend_reply(&mut self, id: &[u8; 32]) -> Option<Published> {
        match self.mailbox.as_mut() {
            Some(m) => m.resend_reply(id),
            None => Some(Published::Busy),
        }
    }
    fn reply(&mut self, id: &[u8; 32], text: &str) -> Published {
        self.mailbox
            .as_mut()
            .map_or(Published::Busy, |m| m.reply(id, text))
    }
    fn done(&mut self, id: &[u8; 32]) {
        if let Some(m) = self.mailbox.as_mut() {
            m.done(id);
        }
    }
}

#[cfg(test)]
mod invitation_tests {
    use super::*;

    fn pair() -> TestResult<(tempfile::TempDir, Glaux, Glaux)> {
        let directory = tempfile::tempdir().checked()?;
        let a_dir = directory.path().join("alice");
        let b_dir = directory.path().join("bob");
        fs::create_dir(&a_dir).checked()?;
        fs::create_dir(&b_dir).checked()?;
        let alice = Glaux::new(&[1; 32], 1, None, a_dir).checked()?;
        let mut bob = Glaux::new(&[2; 32], 1, None, b_dir).checked()?;
        bob.settings.advertise = Some("127.0.0.1:3418".parse().checked()?);
        Ok((directory, alice, bob))
    }

    #[test]
    fn classifieds_carry_both_single_and_multi_address_signed_invites() -> TestResult {
        let (_dir, reader, mut host) = pair()?;
        let socket = std::net::TcpListener::bind("127.0.0.1:0").checked()?;
        let first = socket.local_addr().checked()?;
        drop(socket);
        host.configure(true, &first.to_string(), "").checked()?;
        for multi in [false, true] {
            if multi {
                host.settings.auto = true;
                host.reach = Some(reach::Reach::fixture(first, "[::1]:3418".parse().checked()?));
            }
            let invite = host.issue_board_invite([3; 32]).checked()?;
            assert!(invite.starts_with(if multi { PREFIX_V4 } else { PREFIX }));
            assert!(reader.parse_invite(&invite, Some(invitation_time().checked()?)).is_ok());
            assert!(fly_paycore_board_pipe::board_invite_format(&invite));
        }
        Ok(())
    }

    /// An invitation can name the encryption key of somebody else. Only one of
    /// the two is reached then: whoever was before, and the channel stays on.
    #[test]
    fn an_invitation_with_the_key_of_another_contact_does_not_push_them_out() -> TestResult {
        let (directory, mut alice, bob) = pair()?;
        let dir = directory.path().join("mallory");
        fs::create_dir(&dir).checked()?;
        let mallory = Glaux::new(&[6; 32], 1, None, dir).checked()?;
        let card = |who: &Glaux, recipient: String| -> TestResult<String> {
            let mut invite = who.invitation_contact("127.0.0.1:3418".parse().checked()?);
            invite.recipient = recipient;
            let signature = hex(&who.identity.sign_invite(&signing_bytes(INVITE_DOMAIN_V2, &invite).checked()?));
            Ok(format!("{NO_EXPIRY_PREFIX}{}", serde_json::to_string(&SignedInvite { invite, signature }).checked()?))
        };
        let (real, copy) = (card(&bob, bob.identity.recipient())?, card(&mallory, bob.identity.recipient())?);
        let (bob_key, mallory_key) = (bob.identity.key(), mallory.identity.key());
        alice.update_contacts(&[(bob_key, real.clone())]);
        assert!(!alice.shared_key);
        alice.update_contacts(&[(mallory_key, copy.clone()), (bob_key, real.clone())]);
        assert_eq!(alice.contacts.iter().map(|peer| peer.key).collect::<Vec<_>>(), vec![bob_key]);
        assert!(alice.shared_key, "the owner is told");
        assert_eq!(alice.status()["shared_key"], true);
        alice.update_contacts(&[(bob_key, real)]);
        assert!(!alice.shared_key);
        Ok(())
    }

    fn v2_card(bob: &Glaux) -> TestResult<SignedInvite<Invite>> {
        let invite = bob.invitation_contact(bob.settings.advertise.checked()?);
        let signature = hex(&bob.identity.sign_invite(&signing_bytes(INVITE_DOMAIN_V2, &invite).checked()?));
        Ok(SignedInvite { invite, signature })
    }

    #[test]
    fn live_nostr_change_replaces_signalling_and_stun_but_keeps_the_tcp_listener() -> TestResult {
        use std::{cell::Cell, net::{TcpListener, TcpStream, UdpSocket}, rc::Rc};

        let (directory, mut alice, bob) = pair()?;
        // The listener needs the same numeric port for TCP and UDP. Reserve both
        // before assigning the STUN fixture its separate UDP port.
        // Windows may assign a whole run of TCP ports reserved for UDP
        // (or vice versa). Alternate which stack allocates the port.
        let (probe, udp) = (0..32).find_map(|attempt| {
            if attempt % 2 == 0 {
                let udp = UdpSocket::bind("0.0.0.0:0").ok()?;
                let tcp = TcpListener::bind(("127.0.0.1", udp.local_addr().ok()?.port())).ok()?;
                Some((tcp, udp))
            } else {
                let tcp = TcpListener::bind("127.0.0.1:0").ok()?;
                let udp = UdpSocket::bind(("0.0.0.0", tcp.local_addr().ok()?.port())).ok()?;
                Some((tcp, udp))
            }
        }).checked()?;
        let listen = probe.local_addr().checked()?;
        let stun = UdpSocket::bind("127.0.0.1:0").checked()?;
        drop((probe, udp));
        stun.set_read_timeout(Some(Duration::from_secs(3))).checked()?;
        alice.settings.listen = Some(listen);
        alice.settings.stun = Some(vec![stun.local_addr().checked()?.to_string()]);
        alice.settings.auto = true;
        alice.mailbox = Some(GlauxMailbox::start(alice.identity.clone(), listen, vec![], &alice.dir).checked()?);
        let card = v2_card(&bob)?;
        let wire = format!("{NO_EXPIRY_PREFIX}{}", serde_json::to_string(&card).checked()?);
        let (_, mut peer) = alice.parse_invite(&wire, None).checked()?;
        peer.signal = Some([3; 32]);
        alice.contacts.push(peer);

        let make_factory = |starts: Rc<Cell<u32>>| -> MailboxFactory {
            let dir = directory.path().join("signal-test");
            Box::new(move |_| {
                starts.set(starts.get() + 1);
                let mailbox = Glaux::new(&[4; 32], 1, None, dir.clone()).map_err(|e| e.to_string())?;
                Ok(Box::new(mailbox))
            })
        };
        let first = Rc::new(Cell::new(0));
        let second = Rc::new(Cell::new(0));
        alice.pump_signals();
        assert!(alice.mailbox.as_ref().and_then(GlauxMailbox::punch).is_none());
        alice.replace_signal_factory(Some(make_factory(first.clone())));
        assert!(alice.signal_keys.is_some(), "fixture must have signalling keys");
        assert!(alice.mailbox.as_ref().and_then(GlauxMailbox::punch).is_some(), "UDP listener not started on {listen}; STUN {:?}", stun.local_addr());
        alice.pump_signals();
        assert_eq!(first.get(), 1);
        assert!(alice.signal.is_some());
        let mut packet = [0u8; 32];
        assert_eq!(stun.recv(&mut packet).checked()?, 20);

        alice.replace_signal_factory(None);
        assert!(alice.signal.is_none());
        assert!(alice.signal_public().is_none());
        alice.pump_signals();
        assert!(alice.mailbox.as_ref().and_then(GlauxMailbox::punch).is_none());
        assert!(TcpStream::connect(listen).is_ok());

        alice.replace_signal_factory(Some(make_factory(second.clone())));
        alice.pump_signals();
        assert_eq!(first.get(), 1);
        assert_eq!(second.get(), 1);
        assert!(alice.signal.is_some());
        assert_eq!(stun.recv(&mut packet).checked()?, 20);
        alice.replace_signal_factory(None);
        Ok(())
    }

    #[test]
    fn a_card_with_more_addresses_carries_them_all_under_its_signature() -> TestResult {
        let (_directory, alice, bob) = pair()?;
        let v6: SocketAddr = "[2a01:4f8::7]:3418".parse().checked()?;
        let mut invite = TimedInviteV4 {
            contact: bob.invitation_contact(bob.settings.advertise.checked()?),
            also: vec![v6],
            signal: None,
            expires: u64::MAX,
            id: [5; 16],
        };
        let sign = |invite: &TimedInviteV4, domain: &[u8]| -> TestResult<String> {
            Ok(hex(&bob.identity.sign_invite(&signing_bytes(domain, invite).checked()?)))
        };
        let card = |invite: &TimedInviteV4, signature: String| -> TestResult<String> {
            Ok(format!("{PREFIX_V4}{}", serde_json::to_string(&SignedInvite { invite, signature }).checked()?))
        };
        let wire = card(&invite, sign(&invite, INVITE_DOMAIN_V4)?)?;
        let peer = alice.parse_invite(&wire, Some(1)).checked()?.1;
        assert_eq!(peer.also, vec![v6]);
        // A signature made for the shorter card does not cover this one.
        assert!(alice.parse_invite(&card(&invite, sign(&invite, INVITE_DOMAIN_V3)?)?, Some(1)).is_err());
        // An address put in afterwards breaks the signature.
        let signature = sign(&invite, INVITE_DOMAIN_V4)?;
        invite.also.push("[2a01:4f8::8]:3418".parse().checked()?);
        assert!(alice.parse_invite(&card(&invite, signature)?, Some(1)).is_err());
        // Without more addresses the card stays readable by earlier versions.
        assert!(bob.advertised_also().is_empty());
        Ok(())
    }

    #[test]
    fn a_bad_signal_key_is_refused_in_a_new_card_and_left_out_of_a_saved_one() -> TestResult {
        let (directory, mut alice, bob) = pair()?;
        let c_dir = directory.path().join("carol");
        fs::create_dir(&c_dir).checked()?;
        let carol = Glaux::new(&[5; 32], 1, None, c_dir).checked()?;
        let endpoint: SocketAddr = "127.0.0.1:3418".parse().checked()?;
        let card = |who: &Glaux, signal: [u8; 32]| -> TestResult<String> {
            let invite = TimedInviteV4 {
                contact: who.invitation_contact(endpoint),
                also: Vec::new(),
                signal: Some(hex(&signal)),
                expires: u64::MAX,
                id: [5; 16],
            };
            let signature = hex(&who.identity.sign_invite(&signing_bytes(INVITE_DOMAIN_V4, &invite).checked()?));
            Ok(format!("{PREFIX_V4}{}", serde_json::to_string(&SignedInvite { invite, signature }).checked()?))
        };
        let own = alice.signal_keys.as_ref().checked()?.public;
        let good = carol.signal_keys.as_ref().checked()?.public;
        let good_card = card(&carol, good)?;
        let carol_key = alice.parse_invite(&good_card, Some(1)).checked()?.1.key;
        // [3; 32] is not the x of any point, [255; 32] is not even a field element.
        for bad in [[3; 32], [255; 32], own] {
            let bad_card = card(&bob, bad)?;
            assert!(alice.parse_invite(&bad_card, Some(1)).is_err());
            let saved = alice.parse_invite(&bad_card, None).checked()?.1;
            alice.update_contacts(&[(saved.key, bad_card), (carol_key, good_card.clone())]);
            let signals: Vec<_> = alice.contacts.iter().map(|peer| (peer.key, peer.endpoint, peer.signal)).collect();
            assert_eq!(signals, vec![(saved.key, Some(endpoint), None), (carol_key, Some(endpoint), Some(good))]);
        }
        Ok(())
    }

    #[test]
    fn the_signed_address_cannot_be_replaced_or_imported_from_legacy() -> TestResult {
        let (_directory, alice, bob) = pair()?;
        let mut signed = v2_card(&bob)?;
        let wire = format!("{NO_EXPIRY_PREFIX}{}", serde_json::to_string(&signed).checked()?);
        let peer = alice.parse_invite(&wire, Some(u64::MAX)).checked()?.1;
        assert!(alice.inspect_invite(&wire).is_ok());
        let legacy = format!("{LEGACY_PREFIX}{}", serde_json::to_string(&signed.invite).checked()?);
        assert!(alice.inspect_invite(&legacy).is_err());
        assert_eq!(alice.previous_endpoint(&legacy, &peer.key).checked()?.endpoint, peer.endpoint.checked()?.to_string());
        signed.invite.endpoint.as_mut().checked()?.set_port(3419);
        let modified = format!("{NO_EXPIRY_PREFIX}{}", serde_json::to_string(&signed).checked()?);
        assert!(alice.inspect_invite(&modified).is_err());
        Ok(())
    }

    #[test]
    fn a_signed_but_noncontributory_recipient_is_refused_before_saving() -> TestResult {
        use bech32::ToBase32;
        let (_directory, alice, bob) = pair()?;
        let mut signed = v2_card(&bob)?;
        signed.invite.recipient = bech32::encode("age", [0u8; 32].to_base32(), bech32::Variant::Bech32).checked()?;
        signed.signature = hex(&bob.identity.sign_invite(&signing_bytes(INVITE_DOMAIN_V2, &signed.invite).checked()?));
        let invalid = format!("{NO_EXPIRY_PREFIX}{}", serde_json::to_string(&signed).checked()?);
        assert!(alice.inspect_invite(&invalid).is_err());
        Ok(())
    }

    #[test]
    fn only_a_removed_contact_loses_its_waiting_mail() -> TestResult {
        use fly_paycore_bridge::{ContactChannel, PersonRoutes};
        for listening in [false, true] {
            let (_directory, mut alice, bob) = pair()?;
            let card = format!("{NO_EXPIRY_PREFIX}{}", serde_json::to_string(&v2_card(&bob)?).checked()?);
            let key = alice.parse_invite(&card, None).checked()?.1.key;
            let id = crate::glaux_transport::plant_mail(&alice.dir, &bob.identity, &alice.identity, b"GSTEXT1\nwaiting").checked()?;
            let waiting = alice.dir.join("glaux-mail-v1").join("inbox").join(format!("{}.pending", hex(&id)));
            if listening {
                let address = std::net::TcpListener::bind("127.0.0.1:0").checked()?.local_addr().checked()?;
                alice.configure(true, &address.to_string(), "").checked()?;
            }
            assert_eq!(alice.active(), listening);
            alice.update_contacts(&[(key, card)]);
            assert!(waiting.is_file());
            alice.update_contacts(&[(key, format!("{LEGACY_PREFIX}{{}}"))]);
            assert!(waiting.is_file(), "an unreadable invitation is still a contact");
            // The bridge leaves a switched off contact out of the list.
            let mut routes = PersonRoutes::default();
            assert!(routes.bind(key, ContactChannel {
                owner: [3; 32], network: 1, encryption: [4; 32], destination: None, i2p_only: false,
                id: [5; 32], glaux: true, active: false, checked: false, moved: false, address: None,
            }));
            alice.set_person_routes(&routes);
            alice.update_contacts(&[]);
            assert!(waiting.is_file(), "an inactive contact keeps its mail");
            alice.set_person_routes(&PersonRoutes::default());
            alice.update_contacts(&[]);
            assert!(!waiting.exists() && waiting.with_extension("done").is_file());
        }
        Ok(())
    }

    #[test]
    fn expiry_and_random_id_are_bound_to_the_card_signature() -> TestResult {
        let (_directory, alice, mut bob) = pair()?;
        for days in [1, 7, 30] {
            let (wire, expires) = bob.issue_at(days, None, 1).checked()?;
            assert_eq!(Some(expires), days.checked_mul(DAY).and_then(|lifetime| lifetime.checked_add(1)));
            let before_expiry = expires.checked_sub(1).checked()?;
            let peer = alice.parse_invite(&wire, Some(before_expiry)).checked()?.1;
            assert_eq!(alice.parse_invite(&wire, Some(expires)).err(), Some(EXPIRED.into()));
            // Import lifetime does not revoke a previously accepted contact.
            assert_eq!(alice.previous_endpoint(&wire, &peer.key).checked()?.endpoint, peer.endpoint.checked()?.to_string());
            let original = wire.strip_prefix(PREFIX).checked()?;
            for change_expiry in [false, true] {
                let mut signed: SignedInvite<TimedInvite> = serde_json::from_str(original).checked()?;
                if change_expiry {
                    signed.invite.expires = expires.saturating_add(1);
                } else {
                    *signed.invite.id.first_mut().checked()? ^= 1;
                }
                let changed = format!("{PREFIX}{}", serde_json::to_string(&signed).checked()?);
                assert_eq!(alice.parse_invite(&changed, Some(before_expiry)).err(), Some("Invalid GlauxMail invitation".into()));
            }
            let (other, _) = bob.issue_at(days, None, 1).checked()?;
            assert_ne!(other, wire);
        }
        Ok(())
    }

    #[test]
    fn issued_history_survives_reopen_and_private_cards_are_not_in_status() -> TestResult {
        let (_directory, alice, mut bob) = pair()?;
        assert_eq!(bob.status().get("invite").and_then(Value::as_str), Some(""));
        assert!(bob.issue_board_invite([3; 32]).is_err());
        let reservation = std::net::TcpListener::bind("127.0.0.1:0").checked()?;
        let listen = reservation.local_addr().checked()?.to_string();
        drop(reservation);
        bob.configure(true, &listen, "").checked()?;
        let now = invitation_time().checked()?;
        let (manual, manual_expires) = bob.issue_at(7, None, now).checked()?;
        let private = bob.issue_board_invite([3; 32]).checked()?;
        let timed: SignedInvite<TimedInvite> = serde_json::from_str(private.strip_prefix(PREFIX).checked()?).checked()?;
        let private_issued = timed.invite.expires.checked_sub(DAY).checked()?;
        assert!(private_issued >= now);
        assert!(alice.parse_invite(&private, Some(private_issued)).is_ok());
        let dir = bob.dir.clone();
        let endpoint = bob.settings.advertise;
        let disk = fs::read(dir.join("invitations-v1")).checked()?;
        assert!(!disk.windows(PREFIX.len()).any(|word| word == PREFIX.as_bytes()));
        assert!(!disk.windows(private.len()).any(|word| word == private.as_bytes()));
        drop(bob);
        let mut reopened = Glaux::new(&[2; 32], 1, None, dir.clone()).checked()?;
        assert_eq!(reopened.settings.advertise, endpoint);
        assert_eq!(reopened.status()["configured_enabled"], true);
        assert_eq!(reopened.status()["invite"], "");
        assert!(reopened.issue_invite(7).is_err());
        reopened.update_contacts(&[]);
        assert!(reopened.active());
        assert_eq!(reopened.status().get("invite").and_then(Value::as_str), Some(manual.as_str()));
        assert_eq!(reopened.issued_invitations().checked()?, json!({"invitations": [
            {"issued_at": private_issued, "expires": timed.invite.expires, "source": "board", "listing": hex(&[3; 32])},
            {"issued_at": now, "expires": manual_expires, "source": "manual"},
        ]}));
        let foreign = Glaux::new(&[7; 32], 1, None, dir).checked()?;
        assert!(foreign.issued_invitations().is_err());
        Ok(())
    }

    #[test]
    fn empty_addresses_let_the_wallet_find_its_own_and_keep_the_port() -> TestResult {
        let (_directory, _alice, mut bob) = pair()?;
        bob.settings.advertise = None;
        bob.configure(true, "", "").checked()?;
        assert!(bob.settings.auto && bob.active());
        let port = bob.settings.listen.checked()?.port();
        assert!((20_000..60_000).contains(&port));
        let status = bob.status();
        assert_eq!(status.get("auto"), Some(&json!(true)));
        assert!(matches!(status.get("reach").and_then(Value::as_str), Some("searching" | "local" | "ipv6" | "public" | "none")));
        // Off and on again: the same port, so earlier invitations stay valid.
        bob.configure(false, "", "").checked()?;
        assert!(!bob.active() && bob.reach.is_none() && bob.settings.auto);
        assert_eq!(bob.status().get("reach").and_then(Value::as_str), Some("off"));
        bob.configure(true, "", "").checked()?;
        assert_eq!(bob.settings.listen.checked()?.port(), port);
        let saved = load(&bob.dir).checked()?;
        assert!(saved.auto && saved.enabled && saved.advertise.is_none());
        // The file of a manual setting has no new field for older versions.
        let reservation = std::net::TcpListener::bind("127.0.0.1:0").checked()?;
        let manual = reservation.local_addr().checked()?.to_string();
        drop(reservation);
        bob.configure(true, &manual, "").checked()?;
        assert!(!bob.settings.auto && bob.reach.is_none());
        assert!(!fs::read_to_string(bob.dir.join(CONFIG)).checked()?.contains("auto"));
        Ok(())
    }

    /// The consent to run beside Tor is kept only when given, so a
    /// file without it still reads in earlier versions.
    #[test]
    fn offline_blocks_glaux_and_failed_setup_does_not_grant_direct_access() -> TestResult {
        use crate::connection::{Route, Way};
        let (_dir, alice, _bob) = pair()?;
        let gate = crate::chain::TorSet::managed(Route::pending_answered(1), fly_paycore_clock::LocalClock::system());
        let mut a = alice.with_connection(gate.clone(), LocalClock::system());
        a.settings.beside_tor = true;
        assert!(!a.may_connect());
        gate.set_temporary_sync(true);
        assert!(!a.may_connect());
        gate.replace_route(Route::tor(Way::Tor, String::new(), 2, None).checked()?);
        assert!(a.may_connect());
        let custom = gate.route().checked()?;
        gate.replace_route(custom.select_profile(crate::connection::RouteProfile::AllTor, 3, 10).checked()?);
        assert!(a.may_connect());
        gate.replace_route(custom);
        a.configure(false, "", "")?;
        assert!(!a.may_connect());
        assert!(a.configure_listener(true, "bad", "", Some(true)).is_err());
        assert!(!a.may_connect());
        let address = std::net::TcpListener::bind("127.0.0.1:0").checked()?.local_addr().checked()?;
        a.configure_listener(true, &address.to_string(), "", Some(true))?;
        assert!(a.mailbox.is_some());
        a.suspend_network();
        gate.replace_route(Route::pending_answered(3));
        a.update_contacts(&[]);
        assert!(a.mailbox.is_none());
        drop(std::net::TcpListener::bind(address).checked()?);
        Ok(())
    }

    #[test]
    fn selecting_a_whole_profile_keeps_glaux_only_with_saved_direct_consent() -> TestResult {
        use crate::connection::{Route as NetworkRoute, RouteProfile, Way};
        for profile in [RouteProfile::Address, RouteProfile::Custom] {
            let (_dir, alice, _) = pair()?;
            let tor = NetworkRoute::tor(Way::Tor, String::new(), 1, None).checked()?;
            let gate = crate::chain::TorSet::managed(tor.clone(), fly_paycore_clock::LocalClock::system());
            let mut mail = alice.with_connection(gate.clone(), LocalClock::system());
            let address = std::net::TcpListener::bind("127.0.0.1:0").checked()?.local_addr().checked()?;
            mail.configure_listener(true, &address.to_string(), "", Some(true))?;
            assert!(mail.active() && load(&mail.dir)?.beside_tor);

            let all_tor = tor.select_profile(RouteProfile::AllTor, 2, 10).checked()?;
            gate.replace_route(all_tor.clone());
            mail.update_contacts(&[]);
            assert!(mail.active() && mail.may_connect());

            gate.replace_route(all_tor.select_profile(profile, 3, 11).checked()?);
            mail.update_contacts(&[]);
            assert!(mail.active() && mail.may_connect());
            mail.suspend_network();
            mail.settings.beside_tor = false;
            mail.update_contacts(&[]);
            assert!(!mail.active() && !mail.may_connect());
        }
        Ok(())
    }

    #[test]
    fn i2p_only_is_independent_of_tor_and_still_respects_offline() -> TestResult {
        use crate::connection::{Route as NetworkRoute, RouteProfile, Way};
        let (_dir, alice, _) = pair()?;
        let gate = crate::chain::TorSet::managed(NetworkRoute::pending_answered(1), fly_paycore_clock::LocalClock::system());
        let mut a = alice.with_connection(gate.clone(), LocalClock::system());
        assert_eq!(a.settings.route, Route::Auto);
        let local = std::net::TcpListener::bind("127.0.0.1:0").checked()?;
        a.sam_port = local.local_addr().checked()?.port();
        assert_eq!(a.status()["chosen"], false);
        assert!(a.configure_route(true, "", "", None, Some("i2p")).is_err());
        // refused while the connection is unanswered: still nobody's choice
        assert_eq!(a.status()["chosen"], false);
        let tor = NetworkRoute::tor(Way::Tor, String::new(), 2, None).checked()?;
        gate.replace_route(tor.clone());
        assert_eq!(a.status()["chosen"], false);
        // everything over Tor is a choice: the wallet does not start I2P by itself
        gate.replace_route(tor.select_profile(RouteProfile::AllTor, 3, 10).checked()?);
        assert_eq!(a.status()["chosen"], true);
        gate.replace_route(tor.clone());
        assert_eq!(a.status()["chosen"], false);
        a.configure_route(true, "", "", Some(true), Some("i2p"))?;
        assert!(a.may_connect());
        assert!(!a.settings.beside_tor);
        assert!(a.settings.listen.is_none() && !a.settings.auto && a.reach.is_none());
        assert!(a.configure_route(true, "", "", None, Some("auto")).is_err());
        assert_eq!(a.settings.route, Route::I2p);
        assert_eq!(load(&a.dir)?.route, Route::I2p);
        gate.replace_route(tor.select_profile(RouteProfile::AllTor, 3, 10).checked()?);
        assert!(a.may_connect());
        gate.replace_route(NetworkRoute::pending_answered(4));
        assert!(!a.may_connect());
        a.suspend_network();
        a.update_contacts(&[]);
        assert!(!a.active());
        // switched off is a choice, and it is there after a restart
        a.configure_route(false, "", "", None, None)?;
        assert_eq!(a.status()["chosen"], true);
        assert!(!load(&a.dir)?.enabled);
        fs::write(a.dir.join(CONFIG), b"damaged").checked()?;
        assert_eq!(a.status()["chosen"], true);
        Ok(())
    }

    #[test]
    fn glaux5_checks_the_signed_route_and_rejects_mixed_settings_on_reopen() -> TestResult {
        let (_dir, alice, bob) = pair()?;
        let b32 = format!("{}.b32.i2p", "a".repeat(52));
        let card = bob.i2p_card(&b32, bob.settings.advertise, 100, [3; 16])?;
        assert!(fly_paycore_board_pipe::board_invite_format(&card));
        assert!(alice.parse_invite(&card, Some(99)).is_ok());
        assert!(alice.parse_invite(&card, Some(100)).is_err());
        assert!(alice.parse_invite(&card.replace("3418", "3419"), None).is_err());
        assert!(alice.parse_invite(&card.replace("glaux5:", "glaux3:"), None).is_err());
        assert!(alice.parse_invite(&bob.i2p_card("host.b32.i2p", None, 100, [3; 16])?, None).is_err());
        let path = alice.dir.join(CONFIG);
        let mut legacy = json!({"enabled":true, "listen":"127.0.0.1:3418", "advertise":"127.0.0.1:3418"});
        fs::write(&path, legacy.to_string()).checked()?;
        assert_eq!(load(&alice.dir)?.route, Route::Direct);
        legacy["route"] = "i2p".into();
        fs::write(&path, legacy.to_string()).checked()?;
        assert!(load(&alice.dir).is_err());
        Ok(())
    }

    #[test]
    fn the_consent_to_run_beside_tor_is_written_only_when_given() {
        let off = serde_json::to_string(&super::Settings::default()).unwrap_or_default();
        assert!(!off.contains("beside_tor"), "{off}");
        let on: super::Settings = serde_json::from_str(r#"{"enabled":true,"listen":null,"advertise":null,"beside_tor":true}"#)
            .unwrap_or_default();
        assert!(on.beside_tor && on.enabled);
    }
}
