//! One contact's Nostr session: gift-wrapped payment and chat messages sealed
//! offline, published to one relay over Tor (or a chosen direct route) and
//! received from it. Storage of what is sent and received is the caller's.
//! It is not a production inbox, payment processor or user interface.
use std::{collections::{HashSet, VecDeque}, time::Duration};
use fly_tor::SharedTor;
use nostr_sdk::{Client, Event, EventId, EventBuilder, Filter, Keys, Kind, PublicKey, RelayMessage,
    SubscriptionId, Tag, Timestamp, UnsignedEvent, Url, pool::RelayPoolNotification};
use tokio::sync::broadcast;
use super::{protocol, tor_transport, verified_unwrap::unwrap_from_contact};

pub mod invitations;

/// For the explicit direct route only. No signer, subscription or relay redirects.
pub async fn measure_direct_wss(url: &Url, budget: Duration) -> bool {
    let Ok((host, port)) = tor_transport::destination(url, budget) else { return false };
    if host.trim_end_matches('.').ends_with(".onion") || host.trim_end_matches('.') == "localhost" { return false; }
    tokio::time::timeout(budget, async {
        let stream = tokio::net::TcpStream::connect((host, port)).await.ok()?;
        tokio_tungstenite::client_async_tls_with_config(url.as_str(), stream, None, None).await.ok()
    }).await.is_ok_and(|v| v.is_some())
}

const MAX_WAIT: Duration = Duration::from_secs(120);
const DELIVERY_TTL_SECS: u64 = 15 * 60;
/// Longest delivery window a message may ask for: a week.
pub(crate) const MAX_DELIVERY_TTL: u64 = 7 * 24 * 60 * 60;
const MAX_PENDING: usize = 256;
const MAX_SEEN: usize = 4096;
/// Maximum number of unacknowledged deliveries transferred to the mailbox per contact.
pub const MAX_DEFERRED: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionError { InvalidInput, Expired, ConnectionFailed, SubscriptionFailed, Timeout, Closed, EncryptionFailed }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Publication { RelayAccepted, Unknown }

/// Where a session leaves, for the user, how far it got and what the relay
/// answered. Empty when nothing is wrong. The relay's words are untrusted:
/// they are cut to plain printable characters and a short length, shown,
/// and never acted on.
pub type Note = std::sync::Mutex<String>;

/// After a relay asked for authentication, the subscription is sent again
/// after this pause, then after twice that, up to the limit, for as long as
/// the connection attempt lasts.
const AUTH_RESUBSCRIBE: Duration = Duration::from_millis(300);
const AUTH_RESUBSCRIBE_MAX: Duration = Duration::from_secs(3);

/// Longest part of a relay's own words kept in a [`Note`].
pub const MAX_RELAY_WORDS: usize = 120;

fn set_note(note: Option<&Note>, what: &str, relay_words: &str) {
    let Some(note) = note else { return };
    let mut text = String::from(what);
    if !relay_words.is_empty() {
        text.push_str(": ");
        text.extend(relay_words.chars().take(MAX_RELAY_WORDS)
            .map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '?' }));
    }
    if let Ok(mut slot) = note.lock() { *slot = text; }
}

/// Authenticated contact message. Tags and rumor ID are retained for later
/// protocol classification; neither they nor the outer ID authorize payments.
/// The IDs alone do not provide durable or cross-envelope replay protection.
#[derive(Clone)]
pub struct ReceivedMessage {
    envelope_id: EventId,
    sender: PublicKey,
    rumor: UnsignedEvent,
    event: Event,
}

impl ReceivedMessage {
    /// Whether the authenticated envelope may still be offered for delivery.
    /// Historical records remain readable after their delivery window.
    pub fn deliverable_at(&self, now: u64) -> bool {
        not_expired(&self.event, now) && tags_not_expired(&self.rumor.tags, now)
    }

    /// The first declared expiry in the authenticated envelope or rumor.
    pub fn delivery_deadline(&self) -> Option<u64> {
        [self.event.tags.expiration(), self.rumor.tags.expiration()]
            .into_iter()
            .flatten()
            .map(|timestamp| timestamp.as_secs())
            .min()
    }
    pub fn envelope_id(&self) -> EventId { self.envelope_id }
    pub fn sender(&self) -> PublicKey { self.sender }
    pub fn rumor(&self) -> &UnsignedEvent { &self.rumor }

}

/// Created once and kept by the caller for an identical retry; it holds the
/// sealed event only, never the plaintext.
pub struct PreparedMessage {
    pub(super) event: Event,
    pub(super) expires_at: u64,
}

pub struct ContactSession {
    client: Client,
    keys: Keys,
    contact: PublicKey,
    relay: Url,
    subscription: SubscriptionId,
    incoming: broadcast::Receiver<RelayPoolNotification>,
    pending: VecDeque<Event>,
    uncommitted: Option<ReceivedMessage>,
    deferred: HashSet<EventId>,
    relay_state: nostr_sdk::Relay,
    seen: HashSet<EventId>,
    seen_order: VecDeque<EventId>,
}

fn valid_timeout(timeout: Duration) -> bool { !timeout.is_zero() && timeout <= MAX_WAIT }

// NIP-40 expiration is optional for interoperable messages. If supplied,
// refuse ambiguous/malformed or expired events even when a relay serves them.
// This is a delivery policy based on the local clock, not a guarantee that
// other relays have deleted the event or that the sender's clock was correct.
fn not_expired(event: &Event, now: u64) -> bool { tags_not_expired(&event.tags, now) }

fn tags_not_expired(tags: &nostr_sdk::Tags, now: u64) -> bool {
    let count = tags.iter().filter(|tag| tag.as_slice().first().map(String::as_str) == Some("expiration")).count();
    match count {
        0 => true,
        1 => tags.expiration().is_some_and(|timestamp| timestamp.as_secs() > now),
        _ => false,
    }
}

/// The public key on a gift wrap is ephemeral. Only a verified inner
/// message can be credited to this contact. Keep the usual short backlog
/// lazy and pay for authentication during subscription only under pressure.
#[derive(Default)]
struct Backlog {
    pending: VecDeque<Event>,
    verified: VecDeque<u64>,
    under_pressure: bool,
}

impl Backlog {
    async fn push(&mut self, event: Event, keys: &Keys, contact: &PublicKey) {
        use nostr_sdk::JsonUtil;
        if event.kind != Kind::GiftWrap || event.content.len() > protocol::MAX_WRAP_CONTENT
            || !not_expired(&event, Timestamp::now().as_secs())
            || event.tags.public_keys().ne(std::iter::once(&keys.public_key()))
            || event.as_json().len() > MAX_ENVELOPE_JSON
        {
            return;
        }
        if !self.under_pressure && self.pending.len() < MAX_PENDING {
            self.pending.push_back(event);
            return;
        }
        if !self.under_pressure {
            self.under_pressure = true;
            for old in std::mem::take(&mut self.pending) {
                self.admit(old, keys, contact).await;
            }
        }
        self.admit(event, keys, contact).await;
    }

    async fn admit(&mut self, event: Event, keys: &Keys, contact: &PublicKey) {
        if self.pending.iter().any(|old| old.id == event.id) { return; }
        let Ok(message) = unwrap_from_contact(keys, &event, contact).await else { return };
        if !tags_not_expired(&message.rumor.tags, Timestamp::now().as_secs()) { return; }
        // The outer timestamp is deliberately randomized by NIP-59.
        let created = message.rumor.created_at.as_secs();
        if self.pending.len() == MAX_PENDING {
            let Some((index, &oldest)) = self.verified.iter().enumerate().min_by_key(|(_, time)| **time) else { return };
            if created <= oldest { return; }
            self.verified.remove(index);
            self.pending.remove(index);
        }
        self.verified.push_back(created);
        self.pending.push_back(event);
    }
}

impl ContactSession {
    /// Connect for an explicitly direct messenger. Cleartext WebSocket is
    /// limited to a local test relay; onion names must never reach system DNS.
    pub async fn connect_direct_chat(keys: Keys, contact: PublicKey, endpoint: &str, timeout: Duration, note: &Note)
        -> Result<Self, SessionError> {
        Self::connect_chat_route(keys, contact, endpoint, timeout, note, None).await
    }

    /// Send the relay hostname to an explicitly configured SOCKS5 proxy.
    pub async fn connect_proxy_chat(keys: Keys, contact: PublicKey, endpoint: &str, timeout: Duration, note: &Note, proxy: std::net::SocketAddr)
        -> Result<Self, SessionError> {
        Self::connect_chat_route(keys, contact, endpoint, timeout, note, Some(proxy)).await
    }

    async fn connect_chat_route(keys: Keys, contact: PublicKey, endpoint: &str, timeout: Duration, note: &Note, proxy: Option<std::net::SocketAddr>)
        -> Result<Self, SessionError> {
        let url = Url::parse(endpoint).map_err(|_| SessionError::InvalidInput)?;
        let host = url.host_str().ok_or(SessionError::InvalidInput)?;
        let loopback = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
        if !valid_timeout(timeout) || contact == keys.public_key() || !url.username().is_empty()
            || url.password().is_some() || url.fragment().is_some() || url.query().is_some()
            || (proxy.is_none() && host.trim_end_matches('.').ends_with(".onion")) || url.port_or_known_default().is_none_or(|p| p == 0)
            || !(url.scheme() == "wss" || (url.scheme() == "ws" && loopback)) {
            return Err(SessionError::InvalidInput);
        }
        let mut builder = nostr_sdk::ClientBuilder::new().signer(keys.clone());
        if let Some(addr) = proxy {
            let connection = nostr_sdk::client::Connection::new().proxy(addr)
                .target(nostr_sdk::client::ConnectionTarget::All);
            builder = builder.opts(nostr_sdk::ClientOptions::default().connection(connection));
        }
        Self::connect_client_noted(builder.build(), keys, contact, url, timeout, Some(note)).await
    }

    /// Contact identity must already be authenticated by the caller.
    pub async fn connect(tor: SharedTor, keys: Keys, contact: PublicKey, relay: &str, timeout: Duration)
        -> Result<Self, SessionError> {
        if !valid_timeout(timeout) || contact == keys.public_key() { return Err(SessionError::InvalidInput); }
        let relay = Url::parse(relay).map_err(|_| SessionError::InvalidInput)?;
        tor_transport::destination(&relay, timeout).map_err(|_| SessionError::InvalidInput)?;
        let client = tor_transport::client(tor, keys.clone());
        Self::connect_client(client, keys, contact, relay, timeout).await
    }

    /// [`ContactSession::connect`] that also leaves in `note` how far it
    /// got and what the relay said (see [`Note`]).
    pub async fn connect_noted(tor: SharedTor, keys: Keys, contact: PublicKey, relay: &str, timeout: Duration, note: &Note)
        -> Result<Self, SessionError> {
        if !valid_timeout(timeout) || contact == keys.public_key() { return Err(SessionError::InvalidInput); }
        let relay = Url::parse(relay).map_err(|_| SessionError::InvalidInput)?;
        tor_transport::destination(&relay, timeout).map_err(|_| SessionError::InvalidInput)?;
        let client = tor_transport::client(tor, keys.clone());
        Self::connect_client_noted(client, keys, contact, relay, timeout, Some(note)).await
    }

    async fn connect_client(client: Client, keys: Keys, contact: PublicKey, relay: Url, timeout: Duration)
        -> Result<Self, SessionError> {
        Self::connect_client_noted(client, keys, contact, relay, timeout, None).await
    }

    /// `connect_client` that also says, in `note`, how far it got and what
    /// the relay answered. A relay that closes the subscription asking for
    /// authentication (NIP-42) is not a failure yet: the client answers the
    /// challenge with the profile's key and sends the subscription again,
    /// so the wait goes on until the stored events end or the time is up.
    async fn connect_client_noted(client: Client, keys: Keys, contact: PublicKey, relay: Url, timeout: Duration,
        note: Option<&Note>) -> Result<Self, SessionError> {
        let mut incoming = client.notifications();
        client.add_relay(relay.clone()).await.map_err(|_| SessionError::ConnectionFailed)?;
        set_note(note, "connecting to the relay", "");
        tokio::time::timeout(timeout, client.try_connect_relay(relay.clone(), timeout)).await
            .map_err(|_| SessionError::Timeout)?.map_err(|_| SessionError::ConnectionFailed)?;
        set_note(note, "subscribing", "");
        let filter = Filter::new().kind(Kind::GiftWrap).pubkey(keys.public_key()).limit(4 * MAX_PENDING);
        let output = tokio::time::timeout(timeout, client.subscribe_to([relay.clone()], filter.clone(), None)).await
            .map_err(|_| SessionError::Timeout)?.map_err(|_| SessionError::SubscriptionFailed)?;
        if output.success.len() != 1 {
            set_note(note, "the relay did not take the subscription", output.failed.values().next().map_or("", String::as_str));
            return Err(SessionError::SubscriptionFailed);
        }
        set_note(note, "waiting for the relay's stored events", "");
        let subscription = output.val;
        let mut backlog = Backlog::default();
        // Set once the relay has asked for authentication: when to send the
        // subscription again, and the pause that led there. The client
        // answers the challenge by itself; whether it also repeats the
        // subscription is not relied on.
        let mut again: Option<(tokio::time::Instant, Duration)> = None;
        tokio::time::timeout(timeout, async {
            loop {
                let received = match again {
                    None => incoming.recv().await,
                    Some((at, pause)) => match tokio::time::timeout_at(at, incoming.recv()).await {
                        Ok(received) => received,
                        Err(_) => {
                            let next = pause.saturating_mul(2).min(AUTH_RESUBSCRIBE_MAX);
                            again = Some((tokio::time::Instant::now().checked_add(next).ok_or(SessionError::Timeout)?, next));
                            // the relay starts over; so does the backlog
                            backlog = Backlog::default();
                            let _ = client.subscribe_with_id_to([relay.clone()], subscription.clone(), filter.clone(), None).await;
                            continue;
                        }
                    },
                };
                match received.map_err(|_| SessionError::Closed)? {
                    RelayPoolNotification::Message { message: RelayMessage::EndOfStoredEvents(id), .. }
                        if id.as_ref() == &subscription => return Ok(()),
                    RelayPoolNotification::Message { message: RelayMessage::Event { subscription_id, event }, .. }
                        if subscription_id.as_ref() == &subscription => {
                        backlog.push(event.into_owned(), &keys, &contact).await;
                    },
                    RelayPoolNotification::Message { message: RelayMessage::Closed { subscription_id, message }, .. }
                        if subscription_id.as_ref() == &subscription => {
                        if message.starts_with("auth-required:") {
                            set_note(note, "the relay asked for authentication and has not reopened the subscription", &message);
                            if again.is_none() {
                                again = Some((tokio::time::Instant::now().checked_add(AUTH_RESUBSCRIBE).ok_or(SessionError::Timeout)?, AUTH_RESUBSCRIBE));
                            }
                            continue;
                        }
                        set_note(note, "the relay closed the subscription", &message);
                        return Err(SessionError::SubscriptionFailed);
                    },
                    RelayPoolNotification::Shutdown => return Err(SessionError::Closed),
                    _ => (),
                }
            }
        }).await.map_err(|_| SessionError::Timeout)??;
        set_note(note, "", "");
        let relay_state = client.relay(relay.clone()).await.map_err(|_| SessionError::ConnectionFailed)?;
        Ok(Self { client, keys, contact, relay, subscription, incoming, pending: backlog.pending, uncommitted: None,
            deferred: HashSet::new(), relay_state,
            seen: HashSet::new(), seen_order: VecDeque::new() })
    }

    /// Create an encrypted v2 envelope; no network request is made here.
    pub async fn prepare(&self, text: &str) -> Result<PreparedMessage, SessionError> {
        seal_chat(&self.keys, self.contact, text, Duration::from_secs(DELIVERY_TTL_SECS)).await
    }

    /// Format a Goblin-compatible rumor around one supplied armor block.
    /// This checks only its textual framing, not slate validity, recipient,
    /// wallet authorization or replay safety. It performs no network I/O and
    /// must not be used to enable payments without those independent checks.
    #[cfg(test)]
    pub async fn prepare_payment_rumor(&self, armor: &str, note: Option<&str>) -> Result<PreparedMessage, SessionError> {
        seal_payment(&self.keys, self.contact, armor, note, Duration::from_secs(DELIVERY_TTL_SECS)).await
    }

    /// Convenience for text-only experiments. This immediately acknowledges in
    /// memory and must not be used to process or persist incoming payments.
    pub async fn receive(&mut self, timeout: Duration) -> Result<String, SessionError> {
        Ok(self.receive_message(timeout).await?.rumor.content)
    }

    /// Text-only convenience; immediately acknowledges in memory. Payment
    /// processing must use `receive_pending` and durably store before ack.
    pub async fn receive_message(&mut self, timeout: Duration) -> Result<ReceivedMessage, SessionError> {
        let message = self.receive_pending(timeout).await?;
        self.acknowledge_received(message.envelope_id)?;
        Ok(message)
    }

    /// Return one authenticated message repeatedly until explicitly acked.
    /// The caller must first durably store it and its processing identity. This
    /// in-memory retry is not persistence, exactly-once delivery, anti-rollback
    /// or permission to sign. A relay may delete an event while disconnected.
    pub async fn receive_pending(&mut self, timeout: Duration) -> Result<ReceivedMessage, SessionError> {
        if !valid_timeout(timeout) { return Err(SessionError::InvalidInput); }
        if let Some(message) = &self.uncommitted { return Ok(message.clone()); }
        tokio::time::timeout(timeout, async {
            loop {
                // Do not remove an event across an await: cancellation while
                // decrypting must leave it available for another attempt.
                if let Some(event) = self.pending.front().cloned() {
                    let message = self.accept_event(&event).await;
                    self.pending.pop_front();
                    if let Some(message) = message {
                        self.uncommitted = Some(message.clone());
                        return Ok(message);
                    }
                    continue;
                }
                match self.incoming.recv().await.map_err(|_| SessionError::Closed)? {
                    RelayPoolNotification::Message { message: RelayMessage::Event { subscription_id, event }, .. }
                        if subscription_id.as_ref() == &self.subscription => {
                        self.pending.push_back(event.into_owned());
                    },
                    RelayPoolNotification::Message { message: RelayMessage::Closed { subscription_id, .. }, .. }
                        if subscription_id.as_ref() == &self.subscription => return Err(SessionError::SubscriptionFailed),
                    RelayPoolNotification::Shutdown => return Err(SessionError::Closed),
                    _ => (),
                }
            }
        }).await.map_err(|_| SessionError::Timeout)?
    }

    async fn accept_event(&mut self, event: &Event) -> Option<ReceivedMessage> {
        if self.seen.contains(&event.id) || self.deferred.contains(&event.id)
            || !not_expired(event, Timestamp::now().as_secs()) { return None; }
        let opened = unwrap_from_contact(&self.keys, event, &self.contact).await.ok()?;
        // a deadline the sender put inside the sealed part (see `seal_payment`)
        if !tags_not_expired(&opened.rumor.tags, Timestamp::now().as_secs()) { return None; }
        Some(ReceivedMessage { envelope_id: event.id, sender: opened.sender, rumor: opened.rumor, event: event.clone() })
    }

    /// The SDK reconnects in the background. This is connection state only,
    /// never evidence that a message has been accepted or delivered.
    pub fn connected(&self) -> bool { self.relay_state.is_connected() }

    /// Transfer retry responsibility to a bounded mailbox queue. The caller
    /// must hold the authenticated message until done or expired. This does
    /// not add the ID to the acknowledged set or send anything on the wire.
    pub fn defer_received(&mut self, id: EventId) -> Result<(), SessionError> {
        if self.uncommitted.as_ref().map(|m| m.envelope_id) != Some(id)
            || self.deferred.len() >= MAX_DEFERRED {
            return Err(SessionError::InvalidInput);
        }
        self.deferred.insert(id);
        self.uncommitted = None;
        Ok(())
    }

    /// Call only after the exact message has been committed to durable storage.
    /// This API cannot verify that commitment or prevent storage rollback.
    pub fn acknowledge_received(&mut self, id: EventId) -> Result<(), SessionError> {
        if self.uncommitted.as_ref().map(|message| message.envelope_id) == Some(id) {
            self.uncommitted = None;
        } else if !self.deferred.remove(&id) {
            return Err(SessionError::InvalidInput);
        }
        self.remember(id);
        Ok(())
    }

    fn remember(&mut self, id: EventId) {
        if self.seen.len() == MAX_SEEN {
            if let Some(oldest) = self.seen_order.pop_front() { self.seen.remove(&oldest); }
        }
        self.seen.insert(id);
        self.seen_order.push_back(id);
    }

    pub async fn close(self) { self.client.unsubscribe(&self.subscription).await; self.client.disconnect().await; }
}

// ---- GrinSight v0.2: envelopes kept by the payment core ---------------
// Added in the core-v0.2 working copy on 2026-11-21; nothing above is changed.
// The payment core stores the sealed envelope in its own journal, in the same
// frame as the payment and its reserve, and hands back the exact bytes for
// every publication. These entry points give it that without the file queue.

/// Largest envelope accepted for publication, as JSON text.
pub const MAX_ENVELOPE_JSON: usize = 128 * 1024;

impl PreparedMessage {
    /// What the caller keeps: the event id, the gift wrap as JSON and the
    /// delivery deadline in Unix seconds. Contains no plaintext.
    pub fn envelope(&self) -> ([u8; 32], String, u64) {
        use nostr_sdk::JsonUtil;
        (*self.event.id.as_bytes(), self.event.as_json(), self.expires_at)
    }
}

/// Seal one payment message for `contact` using keys only: no session, no
/// relay and no network. The same checks as `prepare_payment_for`; nothing is
/// stored here, the caller must make the result durable before publishing it.
///
/// The gift wrap carries nothing but its addressee, like any private message:
/// relays that refuse an expiration on gift wraps take it, and it does not
/// stand out among other wallets' messages. The delivery deadline is inside
/// the sealed part, where only the recipient reads it, and in what the
/// caller keeps ([`PreparedMessage::envelope`]). A relay therefore does not
/// drop the message when the deadline passes; the recipient does.
pub async fn seal_payment(keys: &Keys, contact: PublicKey, armor: &str, note: Option<&str>,
    delivery_window: Duration) -> Result<PreparedMessage, SessionError> {
    if contact == keys.public_key() { return Err(SessionError::InvalidInput); }
    let trimmed = armor.trim();
    if protocol::extract_slatepack(trimmed).as_deref() != Some(trimmed) { return Err(SessionError::InvalidInput); }
    let content = protocol::build_payment_content(trimmed);
    seal_rumor(keys, contact, content, protocol::build_rumor_tags(note), delivery_window).await
}

/// Encrypt a private text message for one contact without payment-protocol tags.
pub async fn seal_chat(keys: &Keys, contact: PublicKey, text: &str, delivery_window: Duration)
    -> Result<PreparedMessage, SessionError> {
    if text.is_empty() || text.starts_with(invitations::PREFIX) || contact == keys.public_key() { return Err(SessionError::InvalidInput); }
    seal_rumor(keys, contact, text.to_owned(), Vec::new(), delivery_window).await
}

async fn seal_rumor(keys: &Keys, contact: PublicKey, content: String, tags: Vec<Tag>, delivery_window: Duration)
    -> Result<PreparedMessage, SessionError> {
    if content.is_empty() || content.len() > protocol::MAX_RUMOR_CONTENT { return Err(SessionError::InvalidInput); }
    if delivery_window.subsec_nanos() != 0 || delivery_window.is_zero()
        || delivery_window.as_secs() > MAX_DELIVERY_TTL {
        return Err(SessionError::InvalidInput);
    }
    let expiry = Timestamp::now().as_secs().checked_add(delivery_window.as_secs()).ok_or(SessionError::InvalidInput)?;
    let rumor = EventBuilder::new(Kind::PrivateDirectMessage, content)
        .tag(Tag::public_key(contact)).tags(tags)
        .tag(Tag::expiration(Timestamp::from(expiry))).build(keys.public_key());
    let event = EventBuilder::gift_wrap(keys, &contact, rumor, [])
        .await.map_err(|_| SessionError::EncryptionFailed)?;
    if event.content.len() > protocol::MAX_WRAP_CONTENT { return Err(SessionError::InvalidInput); }
    Ok(PreparedMessage { event, expires_at: expiry })
}

/// Checks on an envelope read back from the caller's storage before it is
/// sent: a correctly signed gift wrap of bounded size that carries its one
/// addressee, this contact, and nothing else.
fn checked_envelope(envelope_json: &str, contact: PublicKey) -> Result<Event, SessionError> {
    use nostr_sdk::JsonUtil;
    if envelope_json.len() > MAX_ENVELOPE_JSON { return Err(SessionError::InvalidInput); }
    let event = Event::from_json(envelope_json).map_err(|_| SessionError::InvalidInput)?;
    if event.kind != Kind::GiftWrap || event.content.len() > protocol::MAX_WRAP_CONTENT || event.verify().is_err() {
        return Err(SessionError::InvalidInput);
    }
    if event.tags.len() != 1 || event.tags.public_keys().next() != Some(&contact) { return Err(SessionError::InvalidInput); }
    Ok(event)
}

impl ContactSession {
    /// Publish an envelope the caller stored, byte for byte: the event is
    /// parsed and checked, never rebuilt, so every retry carries the same
    /// event id. `RelayAccepted` means acceptance by this relay, not delivery
    /// and not payment; `Unknown` covers every send error and timeout.
    pub async fn publish_envelope(&self, envelope_json: &str, deadline: u64, timeout: Duration) -> Result<Publication, SessionError> {
        self.publish_envelope_noted(envelope_json, deadline, timeout, None).await
    }

    /// `deadline` (Unix seconds) is the one the caller kept with the
    /// envelope; the envelope itself does not show it.
    ///
    /// [`ContactSession::publish_envelope`] that also leaves in `note` why
    /// the relay did not accept: its own answer, or that there was none.
    pub async fn publish_envelope_noted(&self, envelope_json: &str, deadline: u64, timeout: Duration, note: Option<&Note>)
        -> Result<Publication, SessionError> {
        if !valid_timeout(timeout) { return Err(SessionError::InvalidInput); }
        let event = checked_envelope(envelope_json, self.contact)?;
        let now = Timestamp::now().as_secs();
        if now >= deadline { return Err(SessionError::Expired); }
        let bounded = timeout.min(Duration::from_secs(deadline.saturating_sub(now)));
        let result = tokio::time::timeout(bounded, self.client.send_event_to([self.relay.clone()], &event)).await;
        Ok(match result {
            Ok(Ok(output)) if output.success.len() == 1 => { set_note(note, "", ""); Publication::RelayAccepted },
            Ok(Ok(output)) => {
                set_note(note, "the relay did not accept the message", output.failed.values().next().map_or("", String::as_str));
                Publication::Unknown
            },
            Ok(Err(_)) => { set_note(note, "the message could not be sent to the relay", ""); Publication::Unknown },
            Err(_) => { set_note(note, "the relay did not answer in time", ""); Publication::Unknown },
        })
    }

    /// A session without Tor to a relay on this machine: `ws://` and a
    /// numeric loopback address, nothing else. Exists only with the feature
    /// "loopback-testing"; it cannot be pointed at the network.
    #[cfg(feature = "loopback-testing")]
    pub async fn connect_loopback(keys: Keys, contact: PublicKey, relay: &str, timeout: Duration)
        -> Result<Self, SessionError> {
        if !valid_timeout(timeout) || contact == keys.public_key() { return Err(SessionError::InvalidInput); }
        let relay = Url::parse(relay).map_err(|_| SessionError::InvalidInput)?;
        let loopback = relay.host_str().and_then(|h| h.parse::<std::net::IpAddr>().ok()).is_some_and(|ip| ip.is_loopback());
        if relay.scheme() != "ws" || !loopback { return Err(SessionError::InvalidInput); }
        let client = nostr_sdk::ClientBuilder::new().build();
        Self::connect_client(client, keys, contact, relay, timeout).await
    }

    /// [`ContactSession::connect_loopback`] with the client built as the
    /// product builds it (it signs with the profile's key, so it can answer
    /// a relay's authentication challenge) and with a [`Note`].
    #[cfg(feature = "loopback-testing")]
    pub async fn connect_loopback_noted(keys: Keys, contact: PublicKey, relay: &str, timeout: Duration, note: &Note)
        -> Result<Self, SessionError> {
        if !valid_timeout(timeout) || contact == keys.public_key() { return Err(SessionError::InvalidInput); }
        let relay = Url::parse(relay).map_err(|_| SessionError::InvalidInput)?;
        let loopback = relay.host_str().and_then(|h| h.parse::<std::net::IpAddr>().ok()).is_some_and(|ip| ip.is_loopback());
        if relay.scheme() != "ws" || !loopback { return Err(SessionError::InvalidInput); }
        let client = nostr_sdk::ClientBuilder::new().signer(keys.clone()).build();
        Self::connect_client_noted(client, keys, contact, relay, timeout, Some(note)).await
    }
}

#[cfg(test)]
mod tests {
    use crate::checked::{Checked, TestResult};
    use super::*;
    use std::{fmt, pin::Pin, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}, task::{Context, Poll}};
    use async_wsocket::{ConnectionMode, Message};
    use futures_util::Sink;
    use nostr_sdk::{ClientBuilder, ClientMessage, JsonUtil, nostr::util::BoxedFuture,
        pool::transport::{error::TransportError, websocket::{WebSocketSink, WebSocketStream, WebSocketTransport}}};
    use tokio::sync::mpsc::{self, UnboundedSender};

    #[derive(Clone, Default)]
    struct FakeRelay {
        backlog: Vec<Event>,
        published: Arc<Mutex<Vec<String>>>,
        published_events: Arc<Mutex<Vec<String>>>,
        acknowledge: Arc<AtomicBool>,
    }
    impl fmt::Debug for FakeRelay { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("FakeRelay") } }
    struct FakeSink { relay: FakeRelay, tx: UnboundedSender<Message> }
    impl Sink<Message> for FakeSink {
        type Error = TransportError;
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> { Poll::Ready(Ok(())) }
        fn start_send(self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
            if let Message::Text(text) = item {
                match ClientMessage::from_json(&text) {
                    Ok(ClientMessage::Req { subscription_id, .. }) => {
                        for event in &self.relay.backlog {
                            let json = format!("[\"EVENT\",\"{}\",{}]", subscription_id, event.as_json());
                            self.tx.send(Message::Text(json)).map_err(|_| TransportError::backend(std::io::Error::other("test relay stopped")))?;
                        }
                        self.tx.send(Message::Text(format!("[\"EOSE\",\"{}\"]", subscription_id))).map_err(|_| TransportError::backend(std::io::Error::other("test relay stopped")))?;
                    },
                    Ok(ClientMessage::Event(event)) => {
                        self.relay.published.lock().map_err(|_| TransportError::backend(std::io::Error::other("test relay state poisoned")))?.push(event.id.to_string());
                        self.relay.published_events.lock().map_err(|_| TransportError::backend(std::io::Error::other("test relay state poisoned")))?.push(event.as_json());
                        if self.relay.acknowledge.load(Ordering::SeqCst) {
                            self.tx.send(Message::Text(format!("[\"OK\",\"{}\",true,\"\"]", event.id))).map_err(|_| TransportError::backend(std::io::Error::other("test relay stopped")))?;
                        }
                    },
                    _ => (),
                }
            }
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> { Poll::Ready(Ok(())) }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> { Poll::Ready(Ok(())) }
    }
    impl WebSocketTransport for FakeRelay {
        fn support_ping(&self) -> bool { false }
        fn connect<'a>(&'a self, _: &'a Url, _: &'a ConnectionMode, _: Duration)
            -> BoxedFuture<'a, Result<(WebSocketSink, WebSocketStream), TransportError>> {
            Box::pin(async move {
                let (tx, rx) = mpsc::unbounded_channel();
                let sink: WebSocketSink = Box::new(FakeSink { relay: self.clone(), tx });
                let stream: WebSocketStream = Box::pin(futures_util::stream::unfold(rx, |mut rx| async {
                    rx.recv().await.map(|message| (Ok(message), rx))
                }));
                Ok((sink, stream))
            })
        }
    }
    // Invoked only by the isolated chain fixture. Loopback and test keys only.
    // This is a test bridge, not an application API or a signing authority.

    #[tokio::test]
    async fn backlog_before_eose_survives_and_filters_other_senders() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate(); let mallory = Keys::generate();
        let make = |sender: &Keys, text: &str| {
            super::super::wrapv3::wrap(sender, &bob.public_key(), text.to_owned(), vec![]).checked()
        };
        let relay = FakeRelay { backlog: vec![make(&mallory, "unknown")?, make(&alice, "known")?], ..Default::default() };
        let client = ClientBuilder::new().websocket_transport(relay).build();
        let mut session = ContactSession::connect_client(client, bob, alice.public_key(),
            Url::parse("wss://relay.example").checked()?, Duration::from_secs(3)).await.checked()?;
        assert_eq!(session.receive(Duration::from_secs(3)).await, Ok("known".to_owned()));
        session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn local_websocket_relay_stores_and_delivers_to_later_client() -> TestResult {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message as WireMessage;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.checked()?;
        let address = listener.local_addr().checked()?;
        assert!(address.ip().is_loopback());
        let stored: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(Vec::new()));
        let relay_store = stored.clone();
        let server = tokio::spawn(async move {
            loop {
                let (socket, peer) = match listener.accept().await.checked() {
                    Ok(pair) => pair,
                    Err(error) => return TestResult::<()>::Err(error),
                };
                assert!(peer.ip().is_loopback());
                let relay_store = relay_store.clone();
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(socket).await else { return Ok(()); };
                    while let Some(Ok(frame)) = ws.next().await {
                        let WireMessage::Text(text) = frame else { continue; };
                        match ClientMessage::from_json(text.as_str()) {
                            Ok(ClientMessage::Req { subscription_id, .. }) => {
                                let events = relay_store.lock().checked()?.clone();
                                for event in events {
                                    let msg = format!("[\"EVENT\",\"{}\",{}]", subscription_id, event.as_json());
                                    if ws.send(WireMessage::Text(msg.into())).await.is_err() { return Ok(()); }
                                }
                                let msg = format!("[\"EOSE\",\"{}\"]", subscription_id);
                                if ws.send(WireMessage::Text(msg.into())).await.is_err() { return Ok(()); }
                            }
                            Ok(ClientMessage::Event(event)) => {
                                if event.verify().is_err() { return Ok(()); }
                                { let mut events = relay_store.lock().checked()?;
                                  if !events.iter().any(|saved| saved.id == event.id) { events.push(event.as_ref().clone()); } }
                                let msg = format!("[\"OK\",\"{}\",true,\"\"]", event.id);
                                if ws.send(WireMessage::Text(msg.into())).await.is_err() { return Ok(()); }
                            }
                            _ => (),
                        }
                    }
                    TestResult::Ok(())
                });
            }
        });
        let alice = Keys::generate(); let bob = Keys::generate();
        let url = Url::parse(&format!("ws://{address}")).checked()?;
        let client = ClientBuilder::new().build();
        let sender = ContactSession::connect_client(client, alice.clone(), bob.public_key(), url.clone(), Duration::from_secs(5)).await.checked()?;
        let prepared = sender.prepare("synthetic local relay only").await.checked()?;
        assert_eq!({ let (_, json, deadline) = prepared.envelope(); sender.publish_envelope(&json, deadline, Duration::from_secs(5)).await }, Ok(Publication::RelayAccepted));
        sender.close().await;
        let client = ClientBuilder::new().build();
        let mut recipient = ContactSession::connect_client(client, bob, alice.public_key(), url, Duration::from_secs(5)).await.checked()?;
        assert_eq!(recipient.receive(Duration::from_secs(5)).await.checked()?, "synthetic local relay only");
        assert_eq!(stored.lock().checked()?.len(), 1);
        recipient.close().await;
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn authenticated_rumor_keeps_payment_tags_and_envelope_identity() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate();
        let event = super::super::wrapv3::wrap(&alice, &bob.public_key(),
            "synthetic payment content".to_owned(), protocol::build_rumor_tags(Some("test note"))).checked()?;
        let expected_id = event.id;
        let relay = FakeRelay { backlog: vec![event], ..Default::default() };
        let client = ClientBuilder::new().websocket_transport(relay).build();
        let mut session = ContactSession::connect_client(client, bob, alice.public_key(),
            Url::parse("wss://relay.example").checked()?, Duration::from_secs(3)).await.checked()?;
        let message = session.receive_message(Duration::from_secs(3)).await.checked()?;
        assert_eq!(message.envelope_id, expected_id);
        assert_eq!(message.sender, alice.public_key());
        assert_eq!(message.rumor.pubkey, alice.public_key());
        assert_eq!(message.rumor.content, "synthetic payment content");
        assert_eq!(protocol::extract_subject(&message.rumor.tags).as_deref(), Some("test note"));
        assert!(message.rumor.tags.iter().any(|tag| tag.as_slice().first().map(String::as_str) == Some("goblin")));
        session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn prepares_payment_message_with_tags_without_claiming_slate_validity() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate();
        let client = ClientBuilder::new().websocket_transport(FakeRelay::default()).build();
        let session = ContactSession::connect_client(client, alice.clone(), bob.public_key(),
            Url::parse("wss://relay.example").checked()?, Duration::from_secs(3)).await.checked()?;
        let armor = "BEGINSLATEPACK. synthetic ENDSLATEPACK.";
        assert!(matches!(session.prepare_payment_rumor("not armor", None).await, Err(SessionError::InvalidInput)));
        assert!(matches!(session.prepare_payment_rumor(&format!("{armor} {armor}"), None).await, Err(SessionError::InvalidInput)));
        let prepared = session.prepare_payment_rumor(armor, Some("memo")).await.checked()?;
        let opened = unwrap_from_contact(&bob, &prepared.event, &alice.public_key()).await.checked()?;
        assert_eq!(protocol::extract_slatepack(&opened.rumor.content).as_deref(), Some(armor));
        assert_eq!(protocol::extract_subject(&opened.rumor.tags).as_deref(), Some("memo"));
        assert!(opened.rumor.tags.iter().any(|tag| tag.as_slice().first().map(String::as_str) == Some("goblin")));
        assert!(prepared.expires_at > Timestamp::now().as_secs());
        session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn backlog_discards_expired_and_ambiguous_expiration_without_rejecting_unlimited_messages() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate();
        let now = Timestamp::now().as_secs();
        let rumor = |text: &str| EventBuilder::new(Kind::PrivateDirectMessage, text)
            .tag(Tag::public_key(bob.public_key())).build(alice.public_key());
        let expired = EventBuilder::gift_wrap(&alice, &bob.public_key(), rumor("expired"),
            [Tag::expiration(Timestamp::from(now))]).await.checked()?;
        let ambiguous = EventBuilder::gift_wrap(&alice, &bob.public_key(), rumor("ambiguous"),
            [Tag::expiration(Timestamp::from(now + 60)), Tag::expiration(Timestamp::from(now + 120))]).await.checked()?;
        let active = EventBuilder::gift_wrap(&alice, &bob.public_key(), rumor("active"),
            [Tag::expiration(Timestamp::from(now + 60))]).await.checked()?;
        let unlimited = EventBuilder::gift_wrap(&alice, &bob.public_key(), rumor("unlimited"), []).await.checked()?;
        assert!(!not_expired(&expired, now));
        assert!(!not_expired(&ambiguous, now));
        assert!(not_expired(&active, now));
        assert!(not_expired(&unlimited, now));
        let mut backlog = vec![expired; 2];
        backlog.extend([ambiguous, active, unlimited]);
        let relay = FakeRelay { backlog, ..Default::default() };
        let client = ClientBuilder::new().websocket_transport(relay).build();
        let mut session = ContactSession::connect_client(client, bob, alice.public_key(),
            Url::parse("wss://relay.example").checked()?, Duration::from_secs(3)).await.checked()?;
        assert_eq!(session.receive(Duration::from_secs(3)).await, Ok("active".to_owned()));
        assert_eq!(session.receive(Duration::from_secs(3)).await, Ok("unlimited".to_owned()));
        session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn duplicate_event_is_suppressed_only_after_authentication() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate();
        let valid = super::super::wrapv3::wrap(&alice, &bob.public_key(), "known".to_owned(), vec![]).checked()?;
        let mut tampered = valid.clone(); tampered.content.push('x');
        let relay = FakeRelay { backlog: vec![valid.clone(), valid], ..Default::default() };
        let client = ClientBuilder::new().websocket_transport(relay).build();
        let mut session = ContactSession::connect_client(client, bob, alice.public_key(),
            Url::parse("wss://relay.example").checked()?, Duration::from_secs(3)).await.checked()?;
        assert!(session.accept_event(&tampered).await.is_none());
        assert_eq!(session.receive(Duration::from_secs(3)).await, Ok("known".to_owned()));
        assert_eq!(session.receive(Duration::from_millis(100)).await, Err(SessionError::Timeout));
        session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn pending_message_is_repeated_until_the_matching_acknowledgement() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate();
        let first = super::super::wrapv3::wrap(&alice, &bob.public_key(), "first".to_owned(), vec![]).checked()?;
        let second = super::super::wrapv3::wrap(&alice, &bob.public_key(), "second".to_owned(), vec![]).checked()?;
        let first_id = first.id; let second_id = second.id;
        let relay = FakeRelay { backlog: vec![first.clone(), first, second], ..Default::default() };
        let client = ClientBuilder::new().websocket_transport(relay).build();
        let mut session = ContactSession::connect_client(client, bob, alice.public_key(),
            Url::parse("wss://relay.example").checked()?, Duration::from_secs(3)).await.checked()?;
        assert_eq!(session.receive_pending(Duration::from_secs(3)).await.checked()?.envelope_id(), first_id);
        assert_eq!(session.acknowledge_received(second_id), Err(SessionError::InvalidInput));
        assert_eq!(session.receive_pending(Duration::from_secs(3)).await.checked()?.envelope_id(), first_id);
        assert_eq!(session.acknowledge_received(first_id), Ok(()));
        assert_eq!(session.receive_pending(Duration::from_secs(3)).await.checked()?.envelope_id(), second_id);
        assert_eq!(session.acknowledge_received(second_id), Ok(()));
        assert_eq!(session.receive_pending(Duration::from_millis(100)).await.err(), Some(SessionError::Timeout));
        session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn deferral_suppresses_duplicates_without_acknowledging_either_item() -> TestResult {
        let alice = Keys::generate();
        let bob = Keys::generate();
        let first = super::super::wrapv3::wrap(&alice, &bob.public_key(), "first".into(), vec![]).checked()?;
        let second = super::super::wrapv3::wrap(&alice, &bob.public_key(), "second".into(), vec![]).checked()?;
        let (one, two) = (first.id, second.id);
        let relay = FakeRelay { backlog: vec![first.clone(), first, second], ..Default::default() };
        let client = ClientBuilder::new().websocket_transport(relay).build();
        let wait = Duration::from_secs(3);
        let mut session = ContactSession::connect_client(client, bob, alice.public_key(),
            Url::parse("wss://relay.example").checked()?, wait).await.checked()?;
        assert_eq!(session.receive_pending(wait).await.checked()?.envelope_id(), one);
        assert_eq!(session.defer_received(two), Err(SessionError::InvalidInput));
        session.defer_received(one).checked()?;
        assert_eq!(session.receive_pending(wait).await.checked()?.envelope_id(), two);
        assert!(session.seen.is_empty());
        session.acknowledge_received(one).checked()?;
        assert_eq!(session.receive_pending(wait).await.checked()?.envelope_id(), two);
        session.acknowledge_received(two).checked()?;
        assert_eq!(session.seen.len(), 2);
        session.close().await;
        Ok(())
    }

    // SECURITY PROBE (audit 16.12.2026): wraps from a stranger, not from the contact.
    #[tokio::test]
    async fn sec_probe_strangers_backlog_blocks_the_session() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate();
        for count in [MAX_PENDING, MAX_PENDING + 1] {
            let mut backlog = Vec::new();
            for _ in 0..count {
                let mallory = Keys::generate();
                backlog.push(super::super::wrapv3::wrap(&mallory, &bob.public_key(), "junk".to_owned(), vec![]).checked()?);
            }
            let relay = FakeRelay { backlog, ..Default::default() };
            let client = ClientBuilder::new().websocket_transport(relay).build();
            let result = ContactSession::connect_client(client, bob.clone(), alice.public_key(),
                Url::parse("wss://relay.example").checked()?, Duration::from_secs(3)).await;
            println!("PROBE {count} wraps from strangers -> session {}", match &result { Ok(_) => "READY".to_owned(), Err(e) => format!("REFUSED {e:?}") });
            if let Ok(session) = result { session.close().await; }
        }
        Ok(())
    }

    #[tokio::test]
    async fn backlog_preserves_contact_among_a_thousand_unrelated_envelopes() -> TestResult {
        let alice = Keys::generate();
        let bob = Keys::generate();
        let other = Keys::generate();
        let make = |sender: &Keys, text| {
            super::super::wrapv3::wrap(sender, &bob.public_key(), text, vec![]).checked()
        };
        let mut backlog = Vec::new();
        for i in 0..1000 {
            if i == 500 { backlog.push(make(&alice, "known".to_owned())?); }
            backlog.push(make(&other, format!("foreign-{i}"))?);
        }
        let client = ClientBuilder::new().websocket_transport(FakeRelay { backlog, ..Default::default() }).build();
        let mut session = ContactSession::connect_client(client, bob, alice.public_key(),
            Url::parse("wss://relay.example").checked()?, Duration::from_secs(45)).await.checked()?;
        assert!(session.pending.len() <= MAX_PENDING);
        assert_eq!(session.receive(Duration::from_secs(5)).await, Ok("known".to_owned()));
        session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_full_contact_backlog_keeps_the_freshest_authenticated_rumors() -> TestResult {
        let alice = Keys::generate();
        let bob = Keys::generate();
        let mut backlog = Backlog::default();
        let now = Timestamp::now().as_secs();
        for age in (0..=MAX_PENDING).rev() {
            let rumor = EventBuilder::new(Kind::PrivateDirectMessage, format!("notice-{age}"))
                .tag(Tag::public_key(bob.public_key()))
                .custom_created_at(Timestamp::from(now.saturating_sub(age as u64)))
                .build(alice.public_key());
            let event = EventBuilder::gift_wrap(&alice, &bob.public_key(), rumor, []).await.checked()?;
            backlog.push(event, &bob, &alice.public_key()).await;
        }
        assert_eq!(backlog.pending.len(), MAX_PENDING);
        assert_eq!(backlog.verified.len(), MAX_PENDING);
        assert_eq!(backlog.verified.iter().max(), Some(&now));
        assert!(!backlog.verified.contains(&now.saturating_sub(MAX_PENDING as u64)));
        Ok(())
    }

    #[tokio::test]
    async fn oversized_duplicate_backlog_produces_one_message() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate();
        let event = super::super::wrapv3::wrap(&alice, &bob.public_key(), "synthetic".to_owned(), vec![]).checked()?;
        let relay = FakeRelay { backlog: vec![event; MAX_PENDING + 1], ..Default::default() };
        let client = ClientBuilder::new().websocket_transport(relay).build();
        let mut session = ContactSession::connect_client(client, bob, alice.public_key(),
            Url::parse("wss://relay.example").checked()?, Duration::from_secs(3)).await.checked()?;
        assert_eq!(session.receive(Duration::from_secs(3)).await, Ok("synthetic".to_owned()));
        assert_eq!(session.receive(Duration::from_millis(100)).await, Err(SessionError::Timeout));
        session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn uncertain_send_retries_same_event_and_id() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate();
        let relay = FakeRelay::default();
        let ids = relay.published.clone(); let ack = relay.acknowledge.clone();
        let client = ClientBuilder::new().websocket_transport(relay).build();
        let session = ContactSession::connect_client(client, alice, bob.public_key(),
            Url::parse("wss://relay.example").checked()?, Duration::from_secs(3)).await.checked()?;
        let prepared = session.prepare("synthetic").await.checked()?;
        assert_eq!({ let (_, json, deadline) = prepared.envelope(); session.publish_envelope(&json, deadline, Duration::from_millis(100)).await }, Ok(Publication::Unknown));
        ack.store(true, Ordering::SeqCst);
        assert_eq!({ let (_, json, deadline) = prepared.envelope(); session.publish_envelope(&json, deadline, Duration::from_secs(3)).await }, Ok(Publication::RelayAccepted));
        let ids = ids.lock().checked()?;
        assert_eq!(ids.len(), 2);
        assert_eq!(ids.first().checked()?, ids.get(1).checked()?);
        drop(ids);
        session.close().await;
        Ok(())
    }

    // ---- GrinSight v0.2: envelopes kept by the payment core -----------
    const FLY_ARMOR: &str = "BEGINSLATEPACK. 4H1qx1wHe668tFW yC2gfL8PPd8kSgv pcXQhyRkHbyKHZg GN75o7uWoT3dkib R2tj1fFGN2FoRLY GWmtgsneoXf7N4D uVWuyZSamPhfF1u AHRaYWvhF7jQvKx wNJAc7qmVm9JVcm NJLEw4k5BU7jY6S eb. ENDSLATEPACK.";

    #[tokio::test]
    async fn fly_envelope_is_sealed_offline_and_published_byte_for_byte() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate(); let mallory = Keys::generate();
        let window = Duration::from_secs(900);
        // sealing needs keys only
        let prepared = seal_payment(&alice, bob.public_key(), FLY_ARMOR, None, window).await.checked()?;
        let (id, json, deadline) = prepared.envelope();
        assert!(json.len() <= MAX_ENVELOPE_JSON);
        assert!(!json.contains("BEGINSLATEPACK"), "the envelope holds the slatepack in the clear");
        let now = Timestamp::now().as_secs();
        assert!(deadline > now && deadline <= now + 901);
        // on the outside: the addressee and nothing else; no deadline for a
        // relay to object to or an observer to tell our messages by
        let outside = Event::from_json(&json).checked()?;
        assert_eq!(outside.tags.len(), 1);
        assert_eq!(outside.tags.public_keys().next(), Some(&bob.public_key()));
        assert!(!json.contains("expiration"));
        // sealing again gives another message: the stored one must be reused
        let again = seal_payment(&alice, bob.public_key(), FLY_ARMOR, None, window).await.checked()?;
        assert_ne!(again.envelope().0, id);
        // what cannot be sealed
        assert_eq!(seal_payment(&alice, alice.public_key(), FLY_ARMOR, None, window).await.err(), Some(SessionError::InvalidInput));
        assert_eq!(seal_payment(&alice, bob.public_key(), "{\"not\":\"armor\"}", None, window).await.err(), Some(SessionError::InvalidInput));
        assert_eq!(seal_payment(&alice, bob.public_key(), FLY_ARMOR, None, Duration::ZERO).await.err(), Some(SessionError::InvalidInput));
        assert_eq!(seal_payment(&alice, bob.public_key(), FLY_ARMOR, None, Duration::from_secs(8 * 24 * 3600)).await.err(), Some(SessionError::InvalidInput));

        // the recipient opens it and sees who sent it
        let opened = unwrap_from_contact(&bob, &Event::from_json(&json).checked()?, &alice.public_key()).await.checked()?;
        assert_eq!(opened.sender, alice.public_key());
        assert_eq!(protocol::extract_slatepack(&opened.rumor.content).as_deref(), Some(FLY_ARMOR));
        // the deadline travels inside, where only the recipient reads it
        assert_eq!(opened.rumor.tags.expiration().map(|t| t.as_secs()), Some(deadline));
        assert!(tags_not_expired(&opened.rumor.tags, deadline - 1));
        assert!(!tags_not_expired(&opened.rumor.tags, deadline));

        // published twice from the stored text: the relay sees the same event both times
        let relay = FakeRelay::default();
        relay.acknowledge.store(true, Ordering::SeqCst);
        let published = relay.published.clone(); let events = relay.published_events.clone();
        let client = ClientBuilder::new().websocket_transport(relay.clone()).build();
        let session = ContactSession::connect_client(client, alice.clone(), bob.public_key(),
            Url::parse("wss://relay.example").checked()?, Duration::from_secs(3)).await.checked()?;
        let wait = Duration::from_secs(3);
        assert_eq!(session.publish_envelope(&json, deadline, wait).await, Ok(Publication::RelayAccepted));
        assert_eq!(session.publish_envelope(&json, deadline, wait).await, Ok(Publication::RelayAccepted));
        {
            let ids = published.lock().checked()?;
            assert_eq!(ids.len(), 2);
            let expected = EventId::from_slice(&id).checked()?.to_string();
            assert!(ids.iter().all(|sent| *sent == expected));
            let sent = events.lock().checked()?.iter().map(Event::from_json).collect::<Result<Vec<Event>, _>>().checked()?;
            let expected = Event::from_json(&json).checked()?;
            assert!(sent.iter().all(|e| *e == expected));
        }
        // a relay that does not acknowledge is "unknown", never "accepted"
        relay.acknowledge.store(false, Ordering::SeqCst);
        assert_eq!(session.publish_envelope(&json, deadline, Duration::from_secs(1)).await, Ok(Publication::Unknown));

        // what is refused before anything reaches the relay
        let before = published.lock().checked()?.len();
        let for_mallory = seal_payment(&alice, mallory.public_key(), FLY_ARMOR, None, window).await.checked()?.envelope().1;
        assert_eq!(session.publish_envelope(&for_mallory, deadline, wait).await, Err(SessionError::InvalidInput));
        let mut tampered = json.clone();
        let at = tampered.find("\"content\":\"").checked()? + 14;
        tampered.replace_range(at..at + 1, if &tampered[at..at + 1] == "A" { "B" } else { "A" });
        assert_eq!(session.publish_envelope(&tampered, deadline, wait).await, Err(SessionError::InvalidInput));
        assert_eq!(session.publish_envelope("{}", deadline, wait).await, Err(SessionError::InvalidInput));
        assert_eq!(session.publish_envelope(&"x".repeat(MAX_ENVELOPE_JSON + 1), deadline, wait).await, Err(SessionError::InvalidInput));
        assert_eq!(session.publish_envelope(&json, deadline, Duration::ZERO).await, Err(SessionError::InvalidInput));
        let plain = EventBuilder::new(Kind::TextNote, "hello").tag(Tag::public_key(bob.public_key()))
            .tag(Tag::expiration(Timestamp::from(now + 60))).sign_with_keys(&alice).checked()?;
        assert_eq!(session.publish_envelope(&plain.as_json(), deadline, wait).await, Err(SessionError::InvalidInput));
        // a gift wrap with anything more on it than its addressee is not ours
        let rumor = EventBuilder::new(Kind::PrivateDirectMessage, "hello")
            .tag(Tag::public_key(bob.public_key())).build(alice.public_key());
        let marked = EventBuilder::gift_wrap(&alice, &bob.public_key(), rumor, [Tag::expiration(Timestamp::from(now + 60))])
            .await.checked()?.as_json();
        assert!(marked.contains("expiration"));
        assert_eq!(session.publish_envelope(&marked, deadline, wait).await, Err(SessionError::InvalidInput));
        // past the deadline the caller kept, nothing is sent
        let (_, short, short_deadline) = seal_payment(&alice, bob.public_key(), FLY_ARMOR, None, Duration::from_secs(1)).await.checked()?.envelope();
        tokio::time::sleep(Duration::from_millis(2100)).await;
        assert_eq!(session.publish_envelope(&short, short_deadline, wait).await, Err(SessionError::Expired));
        assert_eq!(session.publish_envelope(&json, now, wait).await, Err(SessionError::Expired));
        // and the recipient does not take a message whose inner deadline has passed
        let client = ClientBuilder::new().websocket_transport(FakeRelay::default()).build();
        let mut bobs = ContactSession::connect_client(client, bob.clone(), alice.public_key(),
            Url::parse("wss://relay.example").checked()?, Duration::from_secs(3)).await.checked()?;
        assert!(bobs.accept_event(&Event::from_json(&json).checked()?).await.is_some());
        assert!(bobs.accept_event(&Event::from_json(&short).checked()?).await.is_none(), "a message past its deadline was taken");
        bobs.close().await;
        assert_eq!(published.lock().checked()?.len(), before, "a refused envelope reached the relay");
        session.close().await;
        Ok(())
    }

    // ---- SECURITY PROBES (audit 16.12.2026): a hostile relay ----
    // A relay whose answer to every REQ is scripted by the probe. It also
    // counts the REQ and AUTH frames it receives and keeps the way to push
    // frames later ("live").
    type SecProbeScript = Arc<dyn Fn(&str, &UnboundedSender<Message>, usize) + Send + Sync>;
    #[derive(Clone)]
    struct SecProbeHostile {
        script: SecProbeScript,
        reqs: Arc<std::sync::atomic::AtomicUsize>,
        auths: Arc<std::sync::atomic::AtomicUsize>,
        live: Arc<Mutex<Option<(String, UnboundedSender<Message>)>>>,
    }
    impl SecProbeHostile {
        fn new(script: impl Fn(&str, &UnboundedSender<Message>, usize) + Send + Sync + 'static) -> Self {
            Self { script: Arc::new(script), reqs: Arc::default(), auths: Arc::default(), live: Arc::default() }
        }
    }
    impl fmt::Debug for SecProbeHostile { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("SecProbeHostile") } }
    struct SecProbeSink { relay: SecProbeHostile, tx: UnboundedSender<Message> }
    impl Sink<Message> for SecProbeSink {
        type Error = TransportError;
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> { Poll::Ready(Ok(())) }
        fn start_send(self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
            if let Message::Text(text) = item {
                match ClientMessage::from_json(&text) {
                    Ok(ClientMessage::Req { subscription_id, .. }) => {
                        let number = self.relay.reqs.fetch_add(1, Ordering::SeqCst) + 1;
                        let sub = subscription_id.to_string();
                        if let Ok(mut live) = self.relay.live.lock() { *live = Some((sub.clone(), self.tx.clone())); }
                        (self.relay.script)(&sub, &self.tx, number);
                    },
                    Ok(ClientMessage::Auth(event)) => {
                        self.relay.auths.fetch_add(1, Ordering::SeqCst);
                        let _ = self.tx.send(Message::Text(format!("[\"OK\",\"{}\",true,\"\"]", event.id)));
                    },
                    _ => (),
                }
            }
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> { Poll::Ready(Ok(())) }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> { Poll::Ready(Ok(())) }
    }
    impl WebSocketTransport for SecProbeHostile {
        fn support_ping(&self) -> bool { false }
        fn connect<'a>(&'a self, _: &'a Url, _: &'a ConnectionMode, _: Duration)
            -> BoxedFuture<'a, Result<(WebSocketSink, WebSocketStream), TransportError>> {
            Box::pin(async move {
                let (tx, rx) = mpsc::unbounded_channel();
                let sink: WebSocketSink = Box::new(SecProbeSink { relay: self.clone(), tx });
                let stream: WebSocketStream = Box::pin(futures_util::stream::unfold(rx, |mut rx| async {
                    rx.recv().await.map(|message| (Ok(message), rx))
                }));
                Ok((sink, stream))
            })
        }
    }
    fn sec_probe_frame(sub: &str, event: &Event) -> Message { Message::Text(format!("[\"EVENT\",\"{sub}\",{}]", event.as_json())) }
    fn sec_probe_eose(sub: &str) -> Message { Message::Text(format!("[\"EOSE\",\"{sub}\"]")) }
    /// A correctly signed kind-1059 event addressed to `to` by a throwaway key.
    fn sec_probe_wrap_shell(to: &PublicKey, content: &str) -> TestResult<Event> {
        Ok(EventBuilder::new(Kind::GiftWrap, content).tag(Tag::public_key(*to)).sign_with_keys(&Keys::generate()).checked()?)
    }
    async fn sec_probe_connect(relay: SecProbeHostile, me: &Keys, contact: &Keys, wait: Duration)
        -> (Result<ContactSession, SessionError>, Duration, String) {
        let note = Note::default();
        let client = ClientBuilder::new().signer(me.clone()).websocket_transport(relay).build();
        let began = std::time::Instant::now();
        let result = match Url::parse("wss://relay.example") {
            Ok(url) => ContactSession::connect_client_noted(client, me.clone(), contact.public_key(), url, wait, Some(&note)).await,
            Err(_) => Err(SessionError::InvalidInput),
        };
        let words = note.lock().map(|text| text.clone()).unwrap_or_default();
        (result, began.elapsed(), words)
    }
    fn sec_probe_outcome(result: &Result<ContactSession, SessionError>) -> String {
        match result {
            Ok(session) => format!("READY (backlog held: {} events, {} bytes of content)", session.pending.len(),
                session.pending.iter().map(|event| event.content.len()).sum::<usize>()),
            Err(error) => format!("ERROR {error:?}"),
        }
    }

    // SECURITY PROBE (audit 16.12.2026): (a) events of another subscription, of
    // another kind, or addressed to somebody else, sent under or beside our subscription.
    #[tokio::test]
    async fn sec_probe_hostile_relay_foreign_events() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate(); let carol = Keys::generate();
        let wait = Duration::from_secs(3);
        let good = |text: &str| super::super::wrapv3::wrap(&alice, &bob.public_key(), text.to_owned(), vec![]).checked();
        // 1. the contact's real message, but under a subscription id that is not ours
        let foreign = good("under a foreign subscription")?;
        let relay = SecProbeHostile::new(move |sub, tx, _| {
            let _ = tx.send(sec_probe_frame("somebody-elses-subscription", &foreign));
            let _ = tx.send(sec_probe_eose(sub));
        });
        let (result, took, _) = sec_probe_connect(relay, &bob, &alice, wait).await;
        println!("PROBE hostile(a1) event under a foreign subscription id: {} in {took:.1?}", sec_probe_outcome(&result));
        if let Ok(mut session) = result {
            println!("PROBE hostile(a1) receive -> {:?}", session.receive(Duration::from_millis(300)).await);
            session.close().await;
        }
        // 2. under our subscription: a text note, a wrap addressed to somebody else, then a real message
        let note = EventBuilder::new(Kind::TextNote, "not a gift wrap").tag(Tag::public_key(bob.public_key())).sign_with_keys(&alice).checked()?;
        let elsewhere = super::super::wrapv3::wrap(&alice, &carol.public_key(), "for carol".to_owned(), vec![]).checked()?;
        let control = good("control")?;
        let relay = SecProbeHostile::new(move |sub, tx, _| {
            for event in [&note, &elsewhere, &control] { let _ = tx.send(sec_probe_frame(sub, event)); }
            let _ = tx.send(sec_probe_eose(sub));
        });
        let (result, took, _) = sec_probe_connect(relay, &bob, &alice, wait).await;
        println!("PROBE hostile(a2) kind-1 note + wrap for another key + real message under our subscription: {} in {took:.1?}", sec_probe_outcome(&result));
        if let Ok(mut session) = result {
            println!("PROBE hostile(a2) receive -> {:?}; then -> {:?}", session.receive(Duration::from_millis(500)).await,
                session.receive(Duration::from_millis(300)).await);
            session.close().await;
        }
        // 3. do events that do not match our filter count against the backlog limit?
        let mut notes = Vec::new();
        for n in 0..=MAX_PENDING {
            notes.push(EventBuilder::new(Kind::TextNote, format!("note {n}")).sign_with_keys(&carol).checked()?);
        }
        let relay = SecProbeHostile::new(move |sub, tx, _| {
            for event in &notes { let _ = tx.send(sec_probe_frame(sub, event)); }
            let _ = tx.send(sec_probe_eose(sub));
        });
        let (result, took, words) = sec_probe_connect(relay, &bob, &alice, wait).await;
        println!("PROBE hostile(a3) {} unrelated kind-1 notes (no p-tag) under our subscription: {} in {took:.1?}; note = {words:?}",
            MAX_PENDING + 1, sec_probe_outcome(&result));
        if let Ok(session) = result { session.close().await; }
        Ok(())
    }

    // SECURITY PROBE (audit 16.12.2026): (b) the same event many times, before
    // the stored events end and after.
    #[tokio::test]
    async fn sec_probe_hostile_relay_repeats_one_event() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate();
        let wait = Duration::from_secs(3);
        let event = super::super::wrapv3::wrap(&alice, &bob.public_key(), "once".to_owned(), vec![]).checked()?;
        for copies in [MAX_PENDING, MAX_PENDING + 1] {
            let again = event.clone();
            let relay = SecProbeHostile::new(move |sub, tx, _| {
                for _ in 0..copies { let _ = tx.send(sec_probe_frame(sub, &again)); }
                let _ = tx.send(sec_probe_eose(sub));
            });
            let live = relay.live.clone();
            let (result, took, _) = sec_probe_connect(relay, &bob, &alice, wait).await;
            println!("PROBE hostile(b) one event sent {copies} times before EOSE: {} in {took:.1?}", sec_probe_outcome(&result));
            let Ok(mut session) = result else { continue };
            let first = session.receive(Duration::from_secs(1)).await;
            let second = session.receive(Duration::from_millis(300)).await;
            println!("PROBE hostile(b) receive -> {first:?}; again -> {second:?}; backlog now {} events, remembered ids {}",
                session.pending.len(), session.seen.len());
            // after EOSE: the same event 20000 times while nobody is reading
            let flood = 20_000usize;
            if let Some((sub, tx)) = live.lock().checked()?.clone() {
                for _ in 0..flood { let _ = tx.send(sec_probe_frame(&sub, &event)); }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
            let after = session.receive_pending(Duration::from_millis(500)).await.map(|message| message.rumor.content);
            println!("PROBE hostile(b) after {flood} live repeats: receive -> {after:?}; backlog {} events; unread notifications waiting {}; relay still connected = {}",
                session.pending.len(), session.incoming.len(), session.connected());
            let later = session.receive_pending(Duration::from_millis(500)).await.map(|message| message.rumor.content);
            println!("PROBE hostile(b) next receive -> {later:?}; unread notifications waiting {}", session.incoming.len());
            // a real new message after the flood
            let fresh = super::super::wrapv3::wrap(&alice, &bob.public_key(), "fresh".to_owned(), vec![]).checked()?;
            if let Some((sub, tx)) = live.lock().checked()?.clone() { let _ = tx.send(sec_probe_frame(&sub, &fresh)); }
            println!("PROBE hostile(b) a new real message after the flood -> {:?}",
                session.receive(Duration::from_secs(2)).await);
            session.close().await;
        }
        Ok(())
    }

    // SECURITY PROBE (audit 16.12.2026): (c) a relay that never ends the stored events.
    #[tokio::test]
    async fn sec_probe_hostile_relay_never_sends_eose() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate();
        for secs in [3u64, 6] {
            let relay = SecProbeHostile::new(|_, _, _| {});
            let reqs = relay.reqs.clone();
            let (result, took, words) = sec_probe_connect(relay, &bob, &alice, Duration::from_secs(secs)).await;
            println!("PROBE hostile(c) silent after REQ, timeout {secs}s: {} in {took:.1?}; REQ frames = {}; note = {words:?}",
                sec_probe_outcome(&result), reqs.load(Ordering::SeqCst));
        }
        // no EOSE, and an endless trickle of events that are already expired
        let target = bob.public_key();
        let relay = SecProbeHostile::new(move |sub, tx, _| {
            let (sub, tx) = (sub.to_owned(), tx.clone());
            tokio::spawn(async move {
                loop {
                    let past = Timestamp::from(Timestamp::now().as_secs().saturating_sub(60));
                    let Ok(event) = EventBuilder::new(Kind::GiftWrap, "expired").tag(Tag::public_key(target))
                        .tag(Tag::expiration(past)).sign_with_keys(&Keys::generate()) else { return };
                    if tx.send(sec_probe_frame(&sub, &event)).is_err() { return; }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            });
        });
        let (result, took, _) = sec_probe_connect(relay, &bob, &alice, Duration::from_secs(3)).await;
        println!("PROBE hostile(c) no EOSE + endless expired events, timeout 3s: {} in {took:.1?}", sec_probe_outcome(&result));
        // no EOSE, a slow trickle of live wraps from strangers
        let relay = SecProbeHostile::new(move |sub, tx, _| {
            let (sub, tx) = (sub.to_owned(), tx.clone());
            tokio::spawn(async move {
                loop {
                    let Ok(event) = EventBuilder::new(Kind::GiftWrap, "junk").tag(Tag::public_key(target))
                        .sign_with_keys(&Keys::generate()) else { return };
                    if tx.send(sec_probe_frame(&sub, &event)).is_err() { return; }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            });
        });
        let (result, took, _) = sec_probe_connect(relay, &bob, &alice, Duration::from_secs(3)).await;
        println!("PROBE hostile(c) no EOSE + endless fresh wraps (one per 2 ms), timeout 3s: {} in {took:.1?}", sec_probe_outcome(&result));
        Ok(())
    }

    // SECURITY PROBE (audit 16.12.2026): (d) a relay that answers every
    // subscription with auth-required, whatever proof it is given.
    #[tokio::test]
    async fn sec_probe_hostile_relay_demands_auth_forever() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate();
        for secs in [5u64, 12] {
            let relay = SecProbeHostile::new(|sub, tx, _| {
                let _ = tx.send(Message::Text(format!("[\"CLOSED\",\"{sub}\",\"auth-required: prove it again\"]")));
                let _ = tx.send(Message::Text("[\"AUTH\",\"a-probe-challenge\"]".to_owned()));
            });
            let (reqs, auths) = (relay.reqs.clone(), relay.auths.clone());
            let (result, took, words) = sec_probe_connect(relay, &bob, &alice, Duration::from_secs(secs)).await;
            println!("PROBE hostile(d) auth-required forever, timeout {secs}s: {} in {took:.1?}; REQ frames = {}, AUTH answers = {}; note = {words:?}",
                sec_probe_outcome(&result), reqs.load(Ordering::SeqCst), auths.load(Ordering::SeqCst));
        }
        // auth-required after a full page of events each time: does the backlog add up?
        let target = bob.public_key();
        let relay = SecProbeHostile::new(move |sub, tx, _| {
            for _ in 0..200 {
                if let Ok(event) = EventBuilder::new(Kind::GiftWrap, "junk").tag(Tag::public_key(target)).sign_with_keys(&Keys::generate()) {
                    let _ = tx.send(sec_probe_frame(sub, &event));
                }
            }
            let _ = tx.send(Message::Text(format!("[\"CLOSED\",\"{sub}\",\"auth-required: prove it again\"]")));
            let _ = tx.send(Message::Text("[\"AUTH\",\"a-probe-challenge\"]".to_owned()));
        });
        let reqs = relay.reqs.clone();
        let (result, took, _) = sec_probe_connect(relay, &bob, &alice, Duration::from_secs(5)).await;
        println!("PROBE hostile(d) 200 junk wraps then auth-required on every REQ, timeout 5s: {} in {took:.1?}; REQ frames = {}",
            sec_probe_outcome(&result), reqs.load(Ordering::SeqCst));
        Ok(())
    }

    // SECURITY PROBE (audit 16.12.2026): (e) wraps whose content is damaged or
    // cannot be opened, broken frames, and very large wraps.
    #[tokio::test]
    async fn sec_probe_hostile_relay_corrupt_and_huge_wraps() -> TestResult {
        let alice = Keys::generate(); let bob = Keys::generate(); let carol = Keys::generate();
        let wait = Duration::from_secs(5);
        let real = super::super::wrapv3::wrap(&alice, &bob.public_key(), "from the contact".to_owned(), vec![]).checked()?;
        let for_carol = super::super::wrapv3::wrap(&alice, &carol.public_key(), "for carol".to_owned(), vec![]).checked()?;
        let mut damaged = real.content.clone();
        let middle = damaged.len() / 2;
        damaged.replace_range(middle..middle + 1, if &damaged[middle..middle + 1] == "A" { "B" } else { "A" });
        let mut bad_signature = super::super::wrapv3::wrap(&alice, &bob.public_key(), "bad signature".to_owned(), vec![]).checked()?;
        bad_signature.content.push('x');
        let junk = vec![
            sec_probe_wrap_shell(&bob.public_key(), "this is not a ciphertext")?,
            sec_probe_wrap_shell(&bob.public_key(), "")?,
            sec_probe_wrap_shell(&bob.public_key(), &for_carol.content)?,
            sec_probe_wrap_shell(&bob.public_key(), &damaged)?,
        ];
        let control = super::super::wrapv3::wrap(&alice, &bob.public_key(), "control".to_owned(), vec![]).checked()?;
        let relay = SecProbeHostile::new(move |sub, tx, _| {
            for event in &junk { let _ = tx.send(sec_probe_frame(sub, event)); }
            let _ = tx.send(sec_probe_frame(sub, &bad_signature));
            let _ = tx.send(Message::Text(format!("[\"EVENT\",\"{sub}\",{{\"id\":\"zz\"")));
            let _ = tx.send(Message::Text("not json at all".to_owned()));
            let _ = tx.send(Message::Binary(vec![0, 159, 146, 150]));
            let _ = tx.send(sec_probe_frame(sub, &control));
            let _ = tx.send(sec_probe_eose(sub));
        });
        let (result, took, words) = sec_probe_connect(relay, &bob, &alice, wait).await;
        println!("PROBE hostile(e) 4 unopenable wraps + bad signature + broken frames + 1 real: {} in {took:.1?}; note = {words:?}", sec_probe_outcome(&result));
        if let Ok(mut session) = result {
            let first = session.receive(Duration::from_secs(1)).await;
            let second = session.receive(Duration::from_millis(300)).await;
            println!("PROBE hostile(e) receive -> {first:?}; then -> {second:?}; backlog {} events; remembered ids {}; connected = {}",
                session.pending.len(), session.seen.len(), session.connected());
            session.close().await;
        }
        // size: is there a limit on one wrap, and on what the backlog holds before EOSE?
        for (count, size) in [(1usize, 4_000_000usize), (1, 6_000_000), (MAX_PENDING, 400_000)] {
            let mut big = Vec::new();
            for _ in 0..count { big.push(sec_probe_wrap_shell(&bob.public_key(), &"A".repeat(size))?); }
            let relay = SecProbeHostile::new(move |sub, tx, _| {
                for event in &big { let _ = tx.send(sec_probe_frame(sub, event)); }
                let _ = tx.send(sec_probe_eose(sub));
            });
            let (result, took, _) = sec_probe_connect(relay, &bob, &alice, Duration::from_secs(30)).await;
            println!("PROBE hostile(e) {count} unopenable wrap(s) of {size} bytes each before EOSE: {} in {took:.1?}", sec_probe_outcome(&result));
            if let Ok(mut session) = result {
                let began = std::time::Instant::now();
                let got = session.receive(Duration::from_secs(20)).await;
                println!("PROBE hostile(e) receive -> {got:?} after {:.1?}; backlog {} events", began.elapsed(), session.pending.len());
                session.close().await;
            }
        }
        Ok(())
    }
}
