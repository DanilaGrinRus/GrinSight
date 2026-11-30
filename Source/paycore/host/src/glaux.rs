//! GlauxMail contact invitations and the explicitly enabled local listener.
#[cfg(test)]
#[path = "../../../test-support/checked.rs"]
mod checked;
#[cfg(test)]
use checked::{Checked, TestResult};

use crate::glaux_transport::{validate_peer, GlauxIdentity, GlauxMailbox, GlauxPeer};
use fly_paycore_bridge::ports::{Envelope, GlauxControl, Incoming, Mailbox, Published};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

const PREFIX: &str = "glaux2:";
const LEGACY_PREFIX: &str = "glaux1:";
const INVITE_DOMAIN: &[u8] = b"GrinSight GlauxMail signed invitation v2\0";
const MAX_INVITE: usize = 1024;
const CONFIG: &str = "listener.json";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    enabled: bool,
    listen: Option<SocketAddr>,
    advertise: Option<SocketAddr>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Invite {
    network: u8,
    endpoint: SocketAddr,
    key: String,
    recipient: String,
    grin: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SignedInvite {
    invite: Invite,
    signature: String,
}

impl Invite {
    fn signing_bytes(&self) -> serde_json::Result<Vec<u8>> {
        let mut bytes = INVITE_DOMAIN.to_vec();
        serde_json::to_writer(&mut bytes, self)?;
        Ok(bytes)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(_) => return Err("Could not open GlauxMail settings".into()),
    };
    let mut data = Vec::new();
    file.take(2049)
        .read_to_end(&mut data)
        .map_err(|_| "Could not read GlauxMail settings")?;
    let result: Settings =
        serde_json::from_slice(&data).map_err(|_| "Invalid GlauxMail settings")?;
    if data.len() > 2048
        || result.enabled && (result.listen.is_none() || result.advertise.is_none())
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
    settings: Settings,
    contacts: Vec<GlauxPeer>,
    mailbox: Option<GlauxMailbox>,
    offline_inbox: (bool, Option<&'static str>),
    problem: Option<String>,
    connection: Option<crate::chain::TorSwitch>,
}

impl Glaux {
    pub(crate) fn new(
        root: &[u8; 32],
        network: u8,
        address: Option<[u8; 32]>,
        dir: PathBuf,
    ) -> std::io::Result<Self> {
        let mut this = Self {
            identity: GlauxIdentity::from_profile_root(root)?,
            address,
            network,
            dir,
            settings: Settings::default(),
            contacts: Vec::new(),
            mailbox: None,
            offline_inbox: (false, None),
            problem: None,
            connection: None,
        };
        match load(&this.dir) {
            Ok(settings) => this.settings = settings,
            Err(e) => this.problem = Some(e),
        }
        this.refresh_offline_inbox();
        Ok(this)
    }

    pub(crate) fn with_connection(mut self, connection: crate::chain::TorSwitch) -> Self {
        self.connection = Some(connection);
        self
    }

    fn may_connect(&self) -> bool {
        self.connection.as_ref().and_then(|connection| connection.way()).is_none_or(|way| way == crate::connection::Way::Direct)
    }

    fn refresh_offline_inbox(&mut self) {
        self.offline_inbox = GlauxMailbox::offline_inbox(&self.dir, &self.identity, false)
            .map_or((false, Some("inbox_read_retry")), |(_, status)| status);
    }

    fn invite(&self) -> String {
        self.settings
            .advertise
            .and_then(|endpoint| {
                let invite = Invite {
                    network: self.network,
                    endpoint,
                    key: self.identity.public(),
                    recipient: self.identity.recipient(),
                    grin: self.address.map(|a| hex(&a)),
                };
                let signature = hex(&self.identity.sign_invite(&invite.signing_bytes().ok()?));
                serde_json::to_string(&SignedInvite { invite, signature }).ok()
            })
            .map(|json| format!("{PREFIX}{json}"))
            .unwrap_or_default()
    }

    fn parse_invite(&self, wire: &str) -> Result<(Invite, GlauxPeer), String> {
        let invalid = || "Invalid GlauxMail invitation".to_string();
        if wire.len() > MAX_INVITE {
            return Err(invalid());
        }
        if wire.starts_with(LEGACY_PREFIX) {
            return Err("Ask the contact for a new signed GlauxMail invitation".into());
        }
        let SignedInvite { invite, signature } =
            serde_json::from_str(wire.strip_prefix(PREFIX).ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        if invite.network != self.network {
            return Err("The GlauxMail contact uses another Grin network".into());
        }
        let who = decode_hex::<32>(&invite.key)
            .filter(|k| hex(k) == invite.key)
            .ok_or_else(invalid)?;
        if invite.key == self.identity.public() {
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
        };
        validate_peer(&self.identity, &peer)?;
        let verify = ed25519_dalek::VerifyingKey::from_bytes(&who).map_err(|_| invalid())?;
        let signature = ed25519_dalek::Signature::from_bytes(
            &decode_hex::<64>(&signature).ok_or_else(invalid)?,
        );
        verify.verify_strict(&invite.signing_bytes().map_err(|_| invalid())?, &signature)
            .map_err(|_| invalid())?;
        Ok((invite, peer))
    }

    fn previous_endpoint(&self, stored: &str, key: &[u8; 32]) -> Option<SocketAddr> {
        if let Some(legacy) = stored.strip_prefix(LEGACY_PREFIX) {
            let invite: Invite = serde_json::from_str(legacy).ok()?;
            return (invite.network == self.network && decode_hex::<32>(&invite.key).as_ref() == Some(key))
                .then_some(invite.endpoint);
        }
        self.parse_invite(stored).ok().and_then(|(_, peer)| (peer.key == *key).then_some(peer.endpoint))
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
        Ok(digest.chunks_exact(2).take(3).map(hex).collect::<Vec<_>>().join("-"))
    }

    fn start(&self, listen: SocketAddr) -> Result<GlauxMailbox, String> {
        if !self.may_connect() {
            return Err("GlauxMail needs permission to use a direct connection".into());
        }
        GlauxMailbox::start(
            self.identity.clone(),
            listen,
            self.contacts.clone(),
            &self.dir,
        )
    }

    fn reopen_old_listener(&mut self) {
        if let Some(listen) = self.settings.listen {
            match self.start(listen) {
                Ok(mailbox) => self.mailbox = Some(mailbox),
                Err(error) => self.problem = Some(error),
            }
        }
    }
}

impl GlauxControl for Glaux {
    fn suspend_network(&mut self) {
        self.mailbox = None;
    }
    fn payment_dial(&self, event: &[u8;32]) -> Option<bool> {
        self.mailbox.as_ref()?.payment_dial(event)
    }
    fn discard_ready_dial(&mut self, event: &[u8;32]) {
        if let Some(m) = self.mailbox.as_mut() { m.discard_ready_dial(event); }
    }
    fn note_confirmed_time(&mut self, time: u64) {
        if let Some(m) = &self.mailbox { m.confirmed_time(time); }
    }
    fn active(&self) -> bool {
        self.mailbox.is_some()
    }

    fn status(&self) -> Value {
        let (damaged, issue) = self.mailbox.as_ref().map_or(self.offline_inbox, GlauxMailbox::inbox_status);
        json!({
            "enabled": self.mailbox.is_some(),
            "listen": self.settings.listen.map(|a| a.to_string()).unwrap_or_default(),
            "advertise": self.settings.advertise.map(|a| a.to_string()).unwrap_or_default(),
            "invite": self.invite(),
            "damaged_inbox": damaged,
            "inbox_issue": issue,
            "problem": self.problem.as_deref().or_else(|| self.mailbox.as_ref().and_then(GlauxMailbox::current_problem)),
        })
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
        let listen = address(listen)?;
        let advertise = address(advertise)?.or_else(|| listen.filter(|a| !a.ip().is_unspecified()));
        if advertise.is_some_and(|a| a.ip().is_unspecified())
            || (enabled && (listen.is_none() || advertise.is_none()))
        {
            return Err("Set a listener address and a reachable invitation address".into());
        }
        let next = Settings {
            enabled,
            listen,
            advertise,
        };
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
        let rebind = enabled && (self.mailbox.is_none() || self.settings.listen != listen);
        let mut replacement = None;
        let was_running = rebind && self.mailbox.take().is_some();
        if rebind {
            match self.start(listen.ok_or("Set a listener address")?) {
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
        self.problem = None;
        Ok(())
    }

    fn inspect_invite(&self, wire: &str) -> Result<([u8; 32], Option<[u8; 32]>, String), String> {
        let (invite, peer) = self.parse_invite(wire)?;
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
    ) -> Result<(SocketAddr, Option<SocketAddr>), String> {
        let (_, peer) = self.parse_invite(wire)?;
        if peer.key != *key {
            return Err("GlauxMail invitation uses a different contact key".into());
        }
        Ok((peer.endpoint, stored.and_then(|stored| self.previous_endpoint(stored, key))))
    }

    fn update_contacts(&mut self, invitations: &[([u8; 32], String)]) {
        self.contacts = invitations
            .iter()
            .filter_map(|(key, invite)| {
                self.parse_invite(invite)
                    .ok()
                    .map(|(_, peer)| peer)
                    .filter(|peer| peer.key == *key)
            })
            .collect();
        if let Some(mailbox) = &mut self.mailbox {
            self.problem = mailbox.update_peers(self.contacts.clone()).err();
            if self.problem.is_some() {
                // A failed replacement must never leave the previous allowlist active.
                self.mailbox = None;
            }
        } else if self.settings.enabled && self.may_connect() {
            if let Some(listen) = self.settings.listen {
                match self.start(listen) {
                    Ok(mailbox) => {
                        self.mailbox = Some(mailbox);
                        self.problem = None;
                    }
                    Err(error) => self.problem = Some(error),
                }
            }
        }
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
        self.mailbox.as_mut()?.next_incoming()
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
        let alice = Glaux::new(&[1; 32], 1, None, directory.path().join("alice")).checked()?;
        let mut bob = Glaux::new(&[2; 32], 1, None, directory.path().join("bob")).checked()?;
        bob.settings.advertise = Some("127.0.0.1:3418".parse().checked()?);
        Ok((directory, alice, bob))
    }

    #[test]
    fn the_signed_address_cannot_be_replaced_or_imported_from_legacy() -> TestResult {
        let (_directory, alice, bob) = pair()?;
        let wire = bob.invite();
        let mut signed: SignedInvite = serde_json::from_str(wire.strip_prefix(PREFIX).checked()?).checked()?;
        let peer = alice.parse_invite(&wire).checked()?.1;
        let legacy = format!("{LEGACY_PREFIX}{}", serde_json::to_string(&signed.invite).checked()?);
        assert!(alice.inspect_invite(&legacy).is_err());
        assert_eq!(alice.previous_endpoint(&legacy, &peer.key), Some(peer.endpoint));
        signed.invite.endpoint.set_port(3419);
        let modified = format!("{PREFIX}{}", serde_json::to_string(&signed).checked()?);
        assert!(alice.inspect_invite(&modified).is_err());
        Ok(())
    }

    #[test]
    fn a_signed_but_noncontributory_recipient_is_refused_before_saving() -> TestResult {
        use bech32::ToBase32;
        let (_directory, alice, bob) = pair()?;
        let wire = bob.invite();
        let mut signed: SignedInvite = serde_json::from_str(wire.strip_prefix(PREFIX).checked()?).checked()?;
        signed.invite.recipient = bech32::encode("age", [0u8; 32].to_base32(), bech32::Variant::Bech32).checked()?;
        signed.signature = hex(&bob.identity.sign_invite(&signed.invite.signing_bytes().checked()?));
        let invalid = format!("{PREFIX}{}", serde_json::to_string(&signed).checked()?);
        assert!(alice.inspect_invite(&invalid).is_err());
        Ok(())
    }
}
