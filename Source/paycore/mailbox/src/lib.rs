//! The message-transport port of the payment core.
//!
//! This crate holds only the contract between the core and whatever carries
//! slates to a contact (today: gift-wrapped Nostr events over Tor). It has no
//! dependencies, so a transport can implement [`Mailbox`] without pulling in
//! the wallet, and the wallet can be built without any transport.
//!
//! The division of duties: the envelope of an outgoing payment is kept by the
//! core, in its journal, in the same frame as the payment itself; the mailbox
//! publishes exactly those bytes, however often it is asked. A reply to an
//! incoming payment is kept by the mailbox, because receiving without state
//! writes nothing to the journal.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// Discriminator for a chat message inside the authenticated private rumor.
pub const MESSAGE_PREFIX: &str = "GSTEXT1\n";
/// Distinguishes GlauxMail bytes persisted in the wallet outbox.
pub const GLAUX_ENVELOPE_MAGIC: &[u8] = b"GLAUX1\n";
/// Maximum size of a chat body in UTF-8 bytes.
pub const MAX_MESSAGE_LEN: usize = 2000;
/// Private conversation requests have their own transport channel.
pub const INVITATION_PREFIX: &str = "gs-invite-v1:";
/// Maximum number of authenticated requests or responses per poll.
pub const MAX_INVITATIONS: usize = 4;
/// Recipient on send, authenticated author on receive, and the full wire text.
pub type Invitation = ([u8; 32], String);
/// Acknowledgement for this outgoing item only, followed by incoming items.
pub type InvitationBatch = (bool, Vec<Invitation>);

/// Reserved in all regular delivery paths, including chat-wrapped input.
pub fn reserved_invitation(text: &str) -> bool {
    text.strip_prefix(MESSAGE_PREFIX).unwrap_or(text).starts_with(INVITATION_PREFIX)
}

/// A letter that also goes a second way names the letter it repeats, so that
/// it is shown once. Between the wallet and its mailbox the number stands
/// before the words; on the relays it is a tag older wallets do not read.
pub fn letter_copy(of: &[u8; 32], body: &str) -> String {
    let id: String = of.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{MESSAGE_PREFIX}\u{2}{id}\u{3}{body}")
}

/// The number of 64 lower-case hex digits, as [`letter_copy`] writes it.
pub fn letter_number(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) { return None; }
    let mut id = [0u8; 32];
    for (at, byte) in id.iter_mut().enumerate() {
        let from = at.checked_mul(2)?;
        *byte = u8::from_str_radix(text.get(from..from.checked_add(2)?)?, 16).ok()?;
    }
    Some(id)
}

/// The words of a letter, and the number of the one it repeats.
pub fn read_letter(text: &str) -> Option<(Option<[u8; 32]>, &str)> {
    let body = text.strip_prefix(MESSAGE_PREFIX)?;
    let copy = body.strip_prefix('\u{2}').and_then(|rest| rest.split_once('\u{3}'))
        .and_then(|(id, words)| Some((letter_number(id)?, words)));
    Some(copy.map_or((None, body), |(id, words)| (Some(id), words)))
}

/// Bound the wire representation before copying it across the pipe. The
/// bridge parses JSON and the host checks its schema and author binding.
pub fn invitation_frame(text: &str) -> bool {
    if text.len() > MAX_MESSAGE_LEN {
        return false;
    }
    let Some(body) = text.strip_prefix(INVITATION_PREFIX) else { return false };
    if !body.starts_with('{') || !body.ends_with('}') || body.chars().any(char::is_control) {
        return false;
    }
    // JSON must be compact. Spaces inside strings are part of the text.
    let mut quoted = false;
    let mut escaped = false;
    for byte in body.bytes() {
        match byte {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            b' ' if !quoted => return false,
            _ => {}
        }
    }
    !quoted
}

/// Maximum number of contacts accepted by the message transport.
pub const MAX_CONTACTS: usize = 64;

/// A sealed message for one contact. It is already encrypted; nothing in it
/// is secret from whoever stores it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    /// Identifier of the message; every retry carries the same one.
    pub event_id: [u8; 32],
    /// The encrypted message, published byte for byte.
    pub bytes: Vec<u8>,
    /// Unix seconds after which it is no longer published.
    pub expires_at: u64,
}

/// What became of one attempt to hand a message to the relays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Published {
    /// A relay acknowledged the message.
    Accepted,
    /// No definite answer; the message may or may not be stored.
    Unknown,
    /// The transport is busy; try again later.
    Busy,
    /// The transport's queue is full.
    Full,
    /// The envelope's delivery window has closed by the transport's clock;
    /// it was not sent and will not be.
    Expired,
}

/// A message the transport received and authenticated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incoming {
    /// Identifier of the message, stable across redelivery.
    pub id: [u8; 32],
    /// Transport identity of the sender, verified by the transport.
    pub from: [u8; 32],
    /// The text it carried.
    pub text: String,
}

/// The message transport as the payment core sees it.
pub trait Mailbox {
    /// Observe the local helper starting without sending wallet or mailbox requests.
    fn poll_startup(&mut self) {}
    /// Whether the local transport is ready to seal new payments.
    fn ready_for_send(&mut self) -> bool {
        true
    }
    /// True only while a publication occupies the helper's local command
    /// channel. A stopped helper or a network bootstrap is not a publication.
    fn publication_busy(&mut self) -> bool {
        false
    }
    /// Replace the contacts of a transport that supports live updates.
    fn set_contacts(&mut self, _contacts: &[[u8; 32]]) -> Result<(), String> {
        Err("this transport cannot update contacts".into())
    }
    /// One Nostr-only step, separate from ordinary chat and slates. Never
    /// poll for new items unless requested. Other transports refuse it.
    fn invitation_step(&mut self, _listen: bool, _outgoing: Option<Invitation>) -> Result<InvitationBatch, String> {
        Err("conversation requests are unavailable".into())
    }
    /// A confirmed lower bound on time from the wallet's chain view. A
    /// transport can use it for irreversible expiry of retained replies.
    fn note_reply_expiry_time(&mut self, _time: u64) {}
    /// Seal `text` for `to`. Must not publish and must not touch the network.
    fn seal(&mut self, to: &[u8; 32], text: &str) -> Result<Envelope, String>;
    /// Publish a sealed envelope byte for byte.
    fn publish(&mut self, envelope: &Envelope) -> Published;
    /// An outgoing payment awaiting a result from the relay helper.
    fn publishing_payment(&self) -> Option<[u8; 32]> { None }
    /// Stop that attempt before cancellation. Report a completed receipt, if any.
    fn stop_payment(&mut self, _event: &[u8; 32]) -> Option<Published> { None }
    /// Stop a reply to this incoming payment that is being handed to a relay:
    /// the owner gave the receipt up. What a relay has already is not taken back.
    fn stop_reply(&mut self, _incoming: &[u8; 32]) {}
    /// Publish an envelope from the wallet's separate text-message outbox.
    fn publish_chat(&mut self, envelope: &Envelope) -> Published {
        self.publish(envelope)
    }
    /// The next received message that has not been marked done. A message
    /// that is not marked done is delivered again later.
    fn next_incoming(&mut self) -> Option<Incoming>;
    /// Local evidence that the incoming ID belongs to this transport. A failed
    /// lookup must not send a reply down a different transport.
    fn owns_incoming(&mut self, _id: &[u8; 32]) -> Result<bool, String> {
        Ok(false)
    }
    /// Read-only local evidence: durable response present and request expiry, if known.
    /// An unavailable lookup must not be treated as proof of a queued response.
    fn incoming_info(&mut self, _id: &[u8; 32]) -> Result<(bool, Option<u64>), String> {
        Err("Incoming message status unavailable".into())
    }
    /// Explicit user refusal, distinct from normal end-of-processing acknowledgments.
    fn decline_incoming(&mut self, id: &[u8; 32]) -> Result<(), String> {
        self.finish_incoming(id)
    }
    /// If a reply to this incoming message is already stored, publish the
    /// stored bytes again and say what happened; `None` if there is none.
    fn resend_reply(&mut self, incoming: &[u8; 32]) -> Option<Published>;
    /// Seal a reply to an incoming message, store it durably, then publish
    /// it. Repeating the call for the same incoming message must publish the
    /// stored reply, not a new one.
    fn reply(&mut self, incoming: &[u8; 32], text: &str) -> Published;
    /// The incoming message has been dealt with and need not come again.
    fn done(&mut self, incoming: &[u8; 32]);
    /// Finish a known incoming record, reporting failures to manual callers.
    fn finish_incoming(&mut self, incoming: &[u8; 32]) -> Result<(), String> {
        self.done(incoming);
        Ok(())
    }
    /// Why the transport is not getting through, in words for the user;
    /// `None` when nothing is known to be wrong. It is a description to
    /// show, never a fact about a payment: nothing may be decided on it.
    fn problem(&mut self) -> Option<String> {
        None
    }
    /// What hinders a transport that still gets through, in words for the
    /// user: some of its relays do not answer while others do. `None` when
    /// there is nothing of the kind or `problem` already says more. Like
    /// `problem`, it is a description to show and decides nothing.
    fn notice(&mut self) -> Option<String> {
        None
    }
}

/// Longest text a transport may report as its problem.
pub const MAX_PROBLEM_LEN: usize = 240;

/// A problem text made safe to show: plain printable characters only, cut
/// to [`MAX_PROBLEM_LEN`]. The text may quote a relay, which is anybody.
pub fn plain_problem(text: &str) -> String {
    text.chars()
        .take(MAX_PROBLEM_LEN)
        .map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '?' })
        .collect()
}
