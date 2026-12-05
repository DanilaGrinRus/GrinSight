//! The signal channel for punched paths: a Nostr identity of its own,
//! made from the profile's GlauxMail keys and used for nothing else, so a
//! contact never learns the wallet's main Nostr address from it. Its public
//! key travels inside the signed invitation; a signal counts only from the
//! key a contact's own invitation names.

use crate::glaux_transport::Signal;
use bip32::secp256k1::{elliptic_curve::sec1::ToEncodedPoint, SecretKey};
use fly_paycore_bridge::ports::{Envelope, Mailbox, Published, TransportSpec};
use fly_paycore_mailbox::MESSAGE_PREFIX;
use hkdf::Hkdf;
use sha2::Sha256;
use std::net::SocketAddr;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

const PREFIX: &str = "GXS1";
/// A signal older or newer than this is ignored.
const FRESH: u64 = 180;
/// How long a sealed signal is offered to the relays again.
const KEEP: std::time::Duration = std::time::Duration::from_secs(60);

pub(crate) struct Keys {
    pub(crate) secret: Zeroizing<[u8; 32]>,
    pub(crate) public: [u8; 32],
    pub(crate) store: Zeroizing<[u8; 32]>,
}

/// The signal identity of a profile, always the same for the same root.
pub(crate) fn keys(root: &[u8; 32]) -> Option<Keys> {
    let kdf = Hkdf::<Sha256>::new(Some(b"GrinSight GlauxMail signal v1"), root);
    let mut store = Zeroizing::new([0u8; 32]);
    kdf.expand(b"signal store", &mut store[..]).ok()?;
    for counter in 0u8..16 {
        let mut secret = Zeroizing::new([0u8; 32]);
        kdf.expand(&[b"Nostr secret ".as_slice(), &[counter]].concat(), &mut secret[..]).ok()?;
        let Ok(key) = SecretKey::from_slice(secret.as_ref()) else { continue };
        let point = key.public_key().to_encoded_point(true);
        let public: [u8; 32] = point.x()?.as_slice().try_into().ok()?;
        return Some(Keys { secret, public, store });
    }
    None
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|t| t.as_secs()).unwrap_or_default()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N.checked_mul(2)? || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (i, byte) in out.iter_mut().enumerate() {
        let at = i.checked_mul(2)?;
        *byte = u8::from_str_radix(text.get(at..at.checked_add(2)?)?, 16).ok()?;
    }
    Some(out)
}

/// The words of a signal.
pub(crate) fn encode(signal: &Signal, time: u64) -> String {
    let (kind, session, outside) = match signal {
        Signal::Offer { session, outside, .. } => ("offer", session, outside),
        Signal::Answer { session, outside, .. } => ("answer", session, outside),
    };
    // The dedicated signal identity sends control messages on the chat relay.
    format!("{MESSAGE_PREFIX}{PREFIX} {kind} {} {outside} {time}", hex(session))
}

/// What a contact's signal says: whether it is an offer, the session and
/// the contact's outside address. `None` for anything else or stale.
pub(crate) fn decode(text: &str, now: u64) -> Option<(bool, [u8; 16], SocketAddr)> {
    let mut words = text.strip_prefix(MESSAGE_PREFIX)?.split(' ');
    if words.next()? != PREFIX {
        return None;
    }
    let offer = match words.next()? {
        "offer" => true,
        "answer" => false,
        _ => return None,
    };
    let session = unhex::<16>(words.next()?)?;
    let outside: SocketAddr = words.next()?.parse().ok()?;
    let time: u64 = words.next()?.parse().ok()?;
    if words.next().is_some() || time.abs_diff(now) > FRESH {
        return None;
    }
    Some((offer, session, outside))
}

/// The signal mailbox and the signals still being offered to the relays.
pub(crate) struct Channel {
    mailbox: Box<dyn Mailbox>,
    contacts: Vec<[u8; 32]>,
    pending: Vec<(Envelope, Instant)>,
}

impl Channel {
    pub(crate) fn start(
        factory: &mut fly_paycore_bridge::ports::MailboxFactory,
        keys: &Keys,
        contacts: Vec<[u8; 32]>,
    ) -> Option<Self> {
        let spec = TransportSpec {
            identity_secret: keys.secret.clone(),
            identity_public: keys.public,
            store_key: keys.store.clone(),
            contacts: contacts.clone(),
        };
        factory(&spec).ok().map(|mailbox| Self { mailbox, contacts, pending: Vec::new() })
    }

    pub(crate) fn set_contacts(&mut self, contacts: Vec<[u8; 32]>) {
        if contacts != self.contacts && self.mailbox.set_contacts(&contacts).is_ok() {
            self.contacts = contacts;
        }
    }

    /// Drive the mailbox: whether it can send now.
    pub(crate) fn ready(&mut self) -> bool {
        self.mailbox.poll_startup();
        self.mailbox.ready_for_send()
    }

    pub(crate) fn send(&mut self, to: &[u8; 32], signal: &Signal) {
        if let Ok(envelope) = self.mailbox.seal(to, &encode(signal, now())) {
            self.pending.push((envelope, Instant::now()));
        }
        self.flush();
    }

    pub(crate) fn flush(&mut self) {
        let mailbox = &mut self.mailbox;
        self.pending.retain(|(envelope, at)| {
            at.elapsed() < KEEP && !matches!(mailbox.publish_chat(envelope), Published::Accepted)
        });
    }

    /// Signals that came: sender key and words.
    pub(crate) fn received(&mut self) -> Vec<([u8; 32], String)> {
        let mut got = Vec::new();
        while got.len() < 16 {
            let Some(incoming) = self.mailbox.next_incoming() else { break };
            self.mailbox.done(&incoming.id);
            got.push((incoming.from, incoming.text));
        }
        got
    }
}

pub(crate) fn current_time() -> u64 {
    now()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signal_key_is_stable_and_not_the_root() {
        let one = keys(&[9; 32]);
        let again = keys(&[9; 32]);
        let other = keys(&[10; 32]);
        assert!(one.as_ref().is_some_and(|k| again.as_ref().is_some_and(|a| a.public == k.public && *a.secret == *k.secret)));
        assert!(one.as_ref().is_some_and(|k| other.as_ref().is_some_and(|o| o.public != k.public)));
        assert!(one.is_some_and(|k| *k.secret != [9; 32]));
    }

    #[test]
    fn signals_say_what_they_mean_and_stale_ones_are_ignored() -> crate::checked::TestResult {
        use crate::checked::Checked;
        let outside = SocketAddr::from(([203, 0, 113, 7], 41000));
        let offer = Signal::Offer { to: [1; 32], session: [7; 16], outside };
        let text = encode(&offer, 1_000_000);
        let body = text.strip_prefix(MESSAGE_PREFIX).checked()?;
        assert_eq!(decode(body, 1_000_000), None);
        assert_eq!(decode(&text, 1_000_100), Some((true, [7; 16], outside)));
        assert_eq!(decode(&text, 1_000_000u64.saturating_add(FRESH).saturating_add(1)), None);
        let answer = encode(&Signal::Answer { to: [1; 32], session: [8; 16], outside }, 5);
        assert_eq!(decode(&answer, 5), Some((false, [8; 16], outside)));
        assert_eq!(decode(&format!("{answer} extra"), 5), None);
        assert_eq!(decode("hello", 5), None);
        Ok(())
    }
}
