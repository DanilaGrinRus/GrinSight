//! The payment core's `Mailbox` port over the Nostr transport.
//!
//! One [`NostrMailbox`] belongs to one unlocked profile and lives on that
//! profile's worker thread. It keeps one connection per relay for all contacts, seals payment
//! messages with the profile's Nostr keys, publishes the envelopes the core
//! hands back byte for byte, and stores replies to incoming payments so that
//! a retry sends the same reply. Contact payments prefer the first relay. On a
//! direct or SOCKS5 connection they require separate user consent.
//!
//! What it does not decide: whether a slate is valid, whether a payment is
//! made, whether anything is signed. It moves text between contacts.
//!
//! The port is synchronous and the transport is not, so the mailbox owns a
//! small tokio runtime and must be used from a plain thread, never from
//! inside another runtime.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod invitations;
pub mod store;

use fly_nostr::nostr::contact_session::{
    seal_chat, seal_chat_copy, seal_payment, COPY_TAG, Note, Publication, SessionError, MAX_DEFERRED,
};
use fly_nostr::nostr::protocol;
use fly_paycore_mailbox::{letter_copy, letter_number, read_letter, reserved_invitation, Envelope, Incoming, Mailbox, Published, MAX_MESSAGE_LEN, MESSAGE_PREFIX};
pub use fly_nostr::nostr::contact_session::{Audience, RelayInbox};
use ::nostr::prelude::{Event, EventId, Keys, PublicKey};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};
use store::{ReplyStore, StoreError, StoredReply};

pub use fly_paycore_mailbox::MAX_CONTACTS;
/// Maximum relay addresses per delivery channel (K203).
pub const MAX_RELAYS: usize = 5;
/// Pause before a contact whose relay connection failed is tried again.
pub const RECONNECT_AFTER: Duration = Duration::from_secs(5);
/// A session that lived this long is opened again at once when it ends.
const STEADY: Duration = Duration::from_secs(300);
/// The pause doubles with every failed attempt, up to this: a relay that
/// turns us away is not knocked on every few seconds for hours.
pub const RECONNECT_MAX: Duration = Duration::from_secs(300);
/// The longest a publication waits, for a connection and for the relays'
/// answers together. The wallet's worker asks the transport between the
/// window's requests: a slow relay must cost a relay, never the window
/// (K203). Connections are opened in the background and never waited for
/// longer than this.
pub const CALL_BUDGET: Duration = Duration::from_secs(10);
/// The longest one look for new messages takes, over all sessions.
pub const LOOK_BUDGET: Duration = Duration::from_secs(2);
/// After the first relay took a message, how long the others are still
/// given to say so.
pub const AFTER_FIRST: Duration = Duration::from_millis(1500);
/// A cold Tor circuit and WSS upgrade can take over 20 s. This only
/// bounds the background connection. Calls still stop at their own budget.
pub const TOR_CONNECT: Duration = Duration::from_secs(30);
/// Longest wait for a connection to one relay without Tor.
pub const DIRECT_CONNECT: Duration = Duration::from_secs(6);
/// A connection on its way. It runs in the background, on the mailbox's
/// runtime, between the calls of the port.
pub type Connecting = Pin<Box<dyn Future<Output = Result<RelayInbox, SessionError>> + Send + 'static>>;

/// Where a connection leaves how far it got and what the relay said.
pub type SharedNote = std::sync::Arc<Note>;

/// How sessions are made. The product connects through Tor; tests connect
/// to relays on the same machine.
pub trait Connector {
    /// How many relays there are; sessions are made to relay `0..relays()`.
    fn relays(&self) -> usize;
    /// The longest one call of [`Connector::connect`] may take.
    fn timeout(&self) -> Duration;
    /// Open the inbox of the profile's `keys` at relay number `relay`, for
    /// the mail of `audience`. `note` is where it leaves how far it got
    /// and what the relay said, for the user.
    fn connect(&mut self, keys: &Keys, audience: Audience, relay: usize, note: SharedNote) -> Connecting;
    /// The relay's name for the user, where there is more than one.
    fn name(&self, _relay: usize) -> String {
        String::new()
    }

}

/// Timing of a mailbox.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// How long a sealed payment message may wait at relays (whole
    /// seconds). Chat waits no longer than [`CHAT_WINDOW`].
    pub delivery_window: Duration,
    /// Longest wait for a relay to acknowledge a publication.
    pub publish_timeout: Duration,
    /// How long one contact's session is asked for a new message.
    pub poll: Duration,
    /// Pause before a session that failed to open is tried again; it
    /// doubles with every failure up to `reconnect_max`.
    pub reconnect: Duration,
    /// Longest pause between two attempts to open a session.
    pub reconnect_max: Duration,
    /// The longest a publication waits, for a connection and the relays'
    /// answers together (K203).
    pub call_budget: Duration,
    /// The longest one look for new messages takes (K203).
    pub look_budget: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            delivery_window: Duration::from_secs(15 * 60),
            publish_timeout: Duration::from_secs(20),
            poll: Duration::from_millis(100),
            reconnect: RECONNECT_AFTER,
            reconnect_max: RECONNECT_MAX,
            call_budget: CALL_BUDGET,
            look_budget: LOOK_BUDGET,
        }
    }
}

/// One publication on its way.
type Publishing<'a> = Pin<Box<dyn Future<Output = Result<Publication, SessionError>> + 'a>>;

/// A chat publication can wait for a subscription alongside open relays.
/// Keep its result even if another relay wins and the send is cancelled.
/// The inbox still owns the session, including any backlog before EOSE.
struct Opening {
    task: tokio::task::JoinHandle<Result<RelayInbox, SessionError>>,
    note: SharedNote,
    result: Option<Result<RelayInbox, SessionError>>,
}

impl Opening {
    async fn finish(&mut self) -> Result<&RelayInbox, SessionError> {
        if self.result.is_none() {
            self.result = Some((&mut self.task).await.unwrap_or(Err(SessionError::ConnectionFailed)));
        }
        self.result.as_ref().ok_or(SessionError::ConnectionFailed)?.as_ref().map_err(|e| *e)
    }
}

/// How long a sealed chat message may wait at relays, whatever the payment
/// window is. A conversation recognises a repeated message only among the
/// messages it still keeps, so a relay must not hand back older ones after
/// every restart. The second way of a letter waits as long as a payment: it is
/// for somebody who is away, and is remembered as taken all that time.
pub const CHAT_WINDOW: Duration = Duration::from_secs(15 * 60);

/// Ids of messages that were marked done, kept so that the same message
/// coming from another relay is let go there too.
const MAX_DONE: usize = 4096;

// Keep authenticated input independent of a particular live socket. Only
// done() completes delivery, including when it comes from another relay.
struct Held {
    message: Incoming,
    deadline: Option<u64>,
}

impl Drop for Held {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.message.text.zeroize();
    }
}

/// The `Mailbox` of one profile.
pub struct NostrMailbox<C: Connector> {
    rt: tokio::runtime::Runtime,
    defer_first_reply: bool,
    keys: Keys,
    connector: C,
    payment_relays: Vec<usize>,
    chat_relays: Vec<usize>,
    invitations: invitations::Invitations,
    chat_only: bool,
    timing: Timing,
    contacts: Vec<[u8; 32]>,
    sessions: BTreeMap<usize, RelayInbox>,
    /// When a session that failed to open may be tried again, and the pause
    /// that led there.
    retry_at: BTreeMap<usize, (Instant, Duration)>,
    /// When each open session began, and the pause that led to it.
    opened: BTreeMap<usize, (Instant, Option<Duration>)>,
    /// Connections on their way, each with where it leaves its words.
    connecting: BTreeMap<usize, Opening>,
    /// One per relay, filled by publications with what the relay answered.
    notes: Vec<Note>,
    /// What is in the way at each relay, in words for the user; `None`
    /// where nothing is known to be wrong.
    trouble: Vec<Option<String>>,
    /// Last affected relay, and sockets the SDK is reconnecting in place.
    last_trouble: Option<usize>,
    disconnected: BTreeSet<usize>,
    /// Until when the call in progress may take its time.
    call_until: Instant,
    /// At most MAX_DEFERRED per authorized contact, shared by all its relays.
    held: VecDeque<Held>,
    /// Handed out since the last "nothing more".
    round: BTreeSet<[u8; 32]>,
    /// Marked done, oldest first.
    finished: BTreeSet<[u8; 32]>,
    finished_order: std::collections::VecDeque<[u8; 32]>,
    /// The contact the next look for messages begins with.
    begin_at: usize,
    /// Each contact needs its own cursor: a busy relay must not starve
    /// a payment or chat delivered exclusively through another relay.
    begin_relay: BTreeMap<[u8; 32], usize>,
    replies: ReplyStore,
    confirmed_reply_time: u64,
    last_reclaim_time: u64,
    reply_store_full: bool,
}

/// Build the mailbox a transport process serves, from the start-up message
/// of the pipe. `connect` makes the connector on the mailbox's runtime.
/// Replies are kept in `<data_dir>/replies`.
pub fn from_config<C, F>(config: &fly_paycore_mailbox_pipe::Config, connect: F) -> Result<NostrMailbox<C>, String>
where
    C: Connector,
    F: FnOnce(&tokio::runtime::Runtime) -> Result<C, String>,
{
    let secret = ::nostr::prelude::SecretKey::from_slice(&config.identity_secret)
        .map_err(|_| "the identity key is not usable".to_string())?;
    let keys = Keys::new(secret);
    if keys.public_key().to_bytes() != config.identity_public {
        return Err("the identity key is not usable".into());
    }
    let data = std::path::Path::new(&config.data_dir);
    if !data.is_absolute() || !data.is_dir() {
        return Err("the data directory must exist and be given in full".into());
    }
    let replies = ReplyStore::open(&data.join("replies"), config.store_key)
        .map_err(|_| "the reply store could not be opened".to_string())?;
    let timing = Timing {
        delivery_window: Duration::from_secs(u64::from(config.delivery_window_secs)),
        publish_timeout: Duration::from_millis(u64::from(config.publish_timeout_ms)),
        poll: Duration::from_millis(u64::from(config.poll_ms)),
        ..Timing::default()
    };
    let groups = RelayGroups::from_config(config)?;
    let mut mailbox = NostrMailbox::start_with_groups(keys, &config.contacts, replies, timing, connect, Some(groups))?;
    mailbox.chat_only = (config.direct_chat || !config.socks_proxy.is_empty()) && !config.payments_without_tor;
    mailbox.start_subscriptions();
    Ok(mailbox)
}

struct RelayGroups {
    urls: Vec<String>,
    payments: Vec<usize>,
    chat: Vec<usize>,
}

impl RelayGroups {
    fn from_config(config: &fly_paycore_mailbox_pipe::Config) -> Result<Self, String> {
        let mut urls = Vec::new();
        let mut group = |list: &str| -> Result<Vec<usize>, String> {
            let mut indices = Vec::new();
            for url in list.lines().map(str::trim).filter(|s| !s.is_empty()) {
                let index = match urls.iter().position(|saved| saved == url) {
                    Some(index) => index,
                    None => {
                        let index = urls.len();
                        urls.push(url.to_owned());
                        index
                    }
                };
                if !indices.contains(&index) {
                    indices.push(index);
                }
                if indices.len() > MAX_RELAYS {
                    return Err("choose one to five relays per channel".into());
                }
            }
            if indices.is_empty() {
                return Err("choose at least one relay per channel".into());
            }
            Ok(indices)
        };
        let payments = group(&config.relay)?;
        let chat = if config.chat_relay.is_empty() { payments.clone() } else { group(&config.chat_relay)? };
        Ok(Self { urls, payments, chat })
    }
}

/// Unique relay destinations in the order expected by the mailbox connector.
pub fn relays_of(config: &fly_paycore_mailbox_pipe::Config) -> Result<Vec<String>, String> {
    Ok(RelayGroups::from_config(config)?.urls)
}

fn now() -> u64 {
    fly_nostr::nostr::device_time::now()
}

/// The publications of `all` side by side, the answers in order. Once one
/// relay took the message the others get `grace` more to say so; what has
/// not answered by then is `None`.
async fn until_taken<'a>(mut all: Vec<Publishing<'a>>, grace: Duration) -> Vec<Option<Result<Publication, SessionError>>> {
    let mut out: Vec<Option<Result<Publication, SessionError>>> = all.iter().map(|_| None).collect();
    let mut enough: Option<Pin<Box<tokio::time::Sleep>>> = None;
    std::future::poll_fn(|cx| {
        let mut waiting = false;
        for (future, slot) in all.iter_mut().zip(out.iter_mut()) {
            if slot.is_none() {
                match future.as_mut().poll(cx) {
                    std::task::Poll::Ready(v) => *slot = Some(v),
                    std::task::Poll::Pending => waiting = true,
                }
            }
        }
        if !waiting {
            return std::task::Poll::Ready(());
        }
        if enough.is_none() && out.iter().any(|o| matches!(o, Some(Ok(Publication::RelayAccepted)))) {
            enough = Some(Box::pin(tokio::time::sleep(grace)));
        }
        match enough.as_mut().map(|e| e.as_mut().poll(cx)) {
            Some(std::task::Poll::Ready(())) => std::task::Poll::Ready(()),
            _ => std::task::Poll::Pending,
        }
    })
    .await;
    out
}

impl<C: Connector> NostrMailbox<C> {
    /// The profile host can poll RESEND separately from the durable REPLY.
    /// This leaves local output bookkeeping independent of a relay timeout.
    pub fn defer_first_reply(mut self) -> Self {
        self.defer_first_reply = true;
        self
    }

    fn contact_list(me: [u8; 32], contacts: &[[u8; 32]]) -> Result<Vec<[u8; 32]>, String> {
        if contacts.len() > MAX_CONTACTS {
            return Err("too many contacts".into());
        }
        let mut list = Vec::with_capacity(contacts.len());
        for contact in contacts {
            if *contact == me || PublicKey::from_slice(contact).is_err() {
                return Err("a contact key is not usable".into());
            }
            if !list.contains(contact) {
                list.push(*contact);
            }
        }
        Ok(list)
    }

    /// Only registered contacts can exchange chat and payment messages.
    /// Invitations use a dedicated opt-in subscription.
    /// `replies` is where replies to incoming payments are kept. Nothing is
    /// connected here; sessions are opened when first needed.
    pub fn new(
        keys: Keys,
        contacts: &[[u8; 32]],
        connector: C,
        replies: ReplyStore,
        timing: Timing,
    ) -> Result<Self, String> {
        Self::start_with_groups(keys, contacts, replies, timing, move |_| Ok(connector), None)
    }

    fn start_with_groups<F>(
        keys: Keys,
        contacts: &[[u8; 32]],
        replies: ReplyStore,
        timing: Timing,
        connect: F,
        groups: Option<RelayGroups>,
    ) -> Result<Self, String>
    where
        F: FnOnce(&tokio::runtime::Runtime) -> Result<C, String>,
    {
        let list = Self::contact_list(keys.public_key().to_bytes(), contacts)?;
        if timing.delivery_window.subsec_nanos() != 0
            || timing.delivery_window.is_zero()
            || timing.publish_timeout.is_zero()
            || timing.poll.is_zero()
            || timing.call_budget.is_zero()
            || timing.look_budget.is_zero()
        {
            return Err("timing is not usable".into());
        }
        // sealing refuses a longer window every time; say so once, here
        if timing.delivery_window.as_secs() > fly_nostr::nostr::contact_session::MAX_DELIVERY_TTL {
            return Err("the delivery window is longer than a week".into());
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|_| "the runtime could not be started".to_string())?;
        let connector = connect(&rt)?;
        let relays = connector.relays();
        let (payment_relays, chat_relays) = match groups {
            Some(groups) if groups.urls.len() == relays => (groups.payments, groups.chat),
            None if (1..=MAX_RELAYS).contains(&relays) => ((0..relays).collect(), (0..relays).collect()),
            _ => return Err("relay list does not match the connector".into()),
        };
        let reply_store_full = replies.is_full()
            .map_err(|_| "the reply store could not be read".to_string())?;
        Ok(NostrMailbox {
            chat_only: false,
            defer_first_reply: false,
            rt,
            keys,
            connector,
            payment_relays,
            chat_relays,
            invitations: invitations::Invitations::default(),
            timing,
            contacts: list,
            sessions: BTreeMap::new(),
            retry_at: BTreeMap::new(),
            opened: BTreeMap::new(),
            connecting: BTreeMap::new(),
            notes: (0..relays).map(|_| Note::default()).collect(),
            trouble: vec![None; relays],
            last_trouble: None,
            disconnected: BTreeSet::new(),
            call_until: Instant::now(),
            held: VecDeque::new(),
            round: BTreeSet::new(),
            finished: BTreeSet::new(),
            finished_order: std::collections::VecDeque::new(),
            begin_at: 0,
            begin_relay: BTreeMap::new(),
            replies,
            confirmed_reply_time: 0,
            last_reclaim_time: 0,
            reply_store_full,
        })
    }

    /// A call of the port begins: its time is counted from here, and the
    /// connections that ended meanwhile are taken in.
    fn begin_call(&mut self, budget: Duration) {
        self.call_until = Instant::now().checked_add(budget).unwrap_or_else(Instant::now);
        self.reap();
    }

    /// What is left of the call's time.
    fn left(&self) -> Duration {
        self.call_until.saturating_duration_since(Instant::now())
    }

    fn relays(&self) -> usize {
        self.notes.len()
    }

    fn contact_keys(&self) -> Vec<PublicKey> {
        self.contacts.iter().filter_map(|key| PublicKey::from_slice(key).ok()).collect()
    }

    /// Whether the session at a relay is open. If it is not, a connection is begun in the background - unless one is on its
    /// way already or the pause after a failure is not over; it is never
    /// waited for here. A failure waits [`RECONNECT_AFTER`], then twice as
    /// long each time.
    fn session(&mut self, relay: usize) -> bool {
        if self.contacts.is_empty() || relay >= self.relays() {
            return false;
        }
        if self.sessions.contains_key(&relay) {
            return true;
        }
        if self.connecting.contains_key(&relay) || self.retry_at.get(&relay).is_some_and(|(t, _)| Instant::now() < *t) {
            return false;
        }
        let note = SharedNote::default();
        let way = self.connector.connect(&self.keys, Audience::Contacts(self.contact_keys()), relay, note.clone());
        self.connecting.insert(relay, Opening { task: self.rt.spawn(way), note, result: None });
        false
    }

    fn start_subscriptions(&mut self) {
        for relay in 0..self.relays() {
            if !self.chat_only || self.chat_relays.contains(&relay) {
                self.session(relay);
            }
        }
    }

    /// Take in the connections that ended: a session, or the words of
    /// the failure and the pause before the next attempt.
    fn reap(&mut self) {
        let ended: Vec<usize> = self.connecting.iter()
            .filter(|(_, opening)| opening.result.is_some() || opening.task.is_finished())
            .map(|(relay, _)| *relay).collect();
        for relay in ended {
            let Some(Opening { task, note, result }) = self.connecting.remove(&relay) else { continue };
            match result.unwrap_or_else(|| self.rt.block_on(task).unwrap_or(Err(SessionError::ConnectionFailed))) {
                Ok(s) => {
                    fly_debug_log::dlog!(Nostr, Debug, "relay {relay}: subscription ready");
                    let pause = self.retry_at.remove(&relay).map(|(_, pause)| pause);
                    self.opened.insert(relay, (Instant::now(), pause));
                    // they may have changed while it was opening
                    s.set_contacts(&self.contact_keys());
                    self.sessions.insert(relay, s);
                    self.well(relay);
                }
                Err(error) => {
                    let words = self.describe(relay, Some(error), Some(&note));
                    self.trouble_at(relay, Some(error), words);
                    let pause = match self.retry_at.get(&relay) {
                        Some((_, last)) => last.saturating_mul(2).min(self.timing.reconnect_max),
                        None => self.timing.reconnect,
                    };
                    if let Some(at) = Instant::now().checked_add(pause) {
                        self.retry_at.insert(relay, (at, pause));
                    }
                }
            }
        }
    }

    fn well(&mut self, relay: usize) {
        if let Some(t) = self.trouble.get_mut(relay) {
            if t.is_some() {
                // the debug log (`GRINSIGHT_LOG=nostr=...`): a relay that is well again
                fly_debug_log::dlog!(Nostr, Info, "relay {relay}: well again");
            }
            *t = None;
        }
    }

    fn trouble_at(&mut self, relay: usize, kind: Option<SessionError>, words: String) {
        // the kind of failure only: the relay's own words can name the owner's address
        fly_debug_log::dlog!(Nostr, Warn, "relay {relay}: {kind:?}");
        if let Some(t) = self.trouble.get_mut(relay) {
            *t = Some(words);
        }
        self.last_trouble = Some(relay);
    }

    /// What went wrong at a relay, for the user: the kind of failure and,
    /// if the session left any, how far it got and what the relay said.
    /// With more than one relay, which one.
    fn describe(&self, relay: usize, error: Option<SessionError>, note: Option<&Note>) -> String {
        let kind = match error {
            None => "",
            Some(SessionError::ConnectionFailed) => "the relay could not be reached",
            Some(SessionError::Timeout) => "the relay did not answer in time",
            Some(SessionError::SubscriptionFailed) => "the relay refused the subscription",
            Some(SessionError::Closed) => "the connection to the relay closed",
            Some(SessionError::InvalidInput) => "the relay address or the contact is not usable",
            Some(_) => "the session with the relay failed",
        };
        let note = note
            .or_else(|| self.notes.get(relay))
            .and_then(|n| n.lock().ok().map(|n| n.clone()))
            .unwrap_or_default();
        let text = match (kind.is_empty(), note.is_empty()) {
            (false, false) => format!("{kind} ({note})"),
            (false, true) => kind.to_string(),
            (true, false) => note,
            (true, true) => "the relay did not accept the message".to_string(),
        };
        let name = self.connector.name(relay);
        let text = if self.relays() > 1 && !name.is_empty() { format!("{name}: {text}") } else { text };
        // Role prefixes belong to the mailbox, never to a connector name
        // or remote text. Even a custom connector cannot supply one.
        let text = if text.starts_with("Payments: ") || text.starts_with("Chat: ") {
            format!("relay: {text}")
        } else { text };
        fly_paycore_mailbox::plain_problem(&text)
    }

    fn refresh_connections(&mut self) {
        // The SDK can lose and reopen a socket without ending the pool or
        // notifying the subscription. An empty poll alone says nothing.
        for relay in 0..self.relays() {
            let Some(session) = self.sessions.get(&relay) else {
                self.disconnected.remove(&relay);
                continue;
            };
            if session.connected() {
                if self.disconnected.remove(&relay) {
                    self.well(relay);
                }
            } else if self.disconnected.insert(relay) {
                let words = self.describe(relay, Some(SessionError::Closed), None);
                self.trouble_at(relay, Some(SessionError::Closed), words);
            }
        }
    }

    fn group_problem(&self, relays: &[usize]) -> Option<String> {
        if !relays.iter().all(|r| self.trouble.get(*r).is_some_and(Option::is_some)) {
            return None;
        }
        self.last_trouble.filter(|r| relays.contains(r))
            .and_then(|r| self.trouble.get(r)?.clone())
            .or_else(|| relays.iter().find_map(|r| self.trouble.get(*r)?.clone()))
    }

    /// Close a session that failed. One that did not live long is not opened
    /// again at once: a relay that ends every subscription, or a flood the
    /// device cannot take in, would keep it connecting without end.
    fn session_failed(&mut self, relay: usize) {
        if let Some((_, last)) = self.opened.remove(&relay).filter(|(since, _)| since.elapsed() < STEADY) {
            let pause = last.map_or(self.timing.reconnect, |last| last.saturating_mul(2).min(self.timing.reconnect_max));
            if let Some(at) = Instant::now().checked_add(pause) { self.retry_at.insert(relay, (at, pause)); }
        }
        self.drop_session(relay);
    }

    /// Close a session whose connection failed; it is reopened on demand.
    fn drop_session(&mut self, relay: usize) {
        if let Some(s) = self.sessions.remove(&relay) {
            self.rt.spawn(s.close());
        }
        // The mailbox still owns deferred items, even if this was the last
        // session. The next socket may redeliver the IDs.
    }

    /// Chat uses the open relays in parallel. For payments, try the primary
    /// relay first, keeping part of the same time budget for the others.
    fn publish_json(&mut self, contact: &[u8; 32], json: &str, deadline: u64, chat: bool) -> Published {
        if !self.contacts.contains(contact) { return Published::Unknown; }
        let relays = if chat { self.chat_relays.clone() } else { self.payment_relays.clone() };
        let open_now = |m: &mut Self| {
            let mut any = false;
            for &relay in &relays {
                if m.session(relay) {
                    any = true;
                }
            }
            any
        };
        while !open_now(self) && relays.iter().any(|r| self.connecting.contains_key(r)) && self.left() > Duration::from_secs(1) {
            self.rt.block_on(async { tokio::time::sleep(Duration::from_millis(25)).await });
            self.reap();
        }
        let timeout = self.timing.publish_timeout.min(self.left());
        let started = Instant::now();
        let mut candidates = relays.as_slice();
        if let Some((&first, fallback)) = candidates.split_first() {
            if !chat && !fallback.is_empty() && self.sessions.contains_key(&first) {
                let primary = self.publish_at(contact, json, deadline, &[first], timeout.checked_div(2).unwrap_or_default());
                if primary != Published::Unknown {
                    return primary;
                }
                candidates = fallback;
            }
        }
        self.reap();
        // A fast primary failure can precede the backup handshake. Wait only
        // for already-started backups, inside the original publication budget.
        while !chat && candidates.len() < relays.len()
            && !candidates.iter().any(|r| self.sessions.contains_key(r))
            && candidates.iter().any(|r| self.connecting.contains_key(r))
        {
            let left = timeout.saturating_sub(started.elapsed()).min(self.left());
            if left.is_zero() { break; }
            self.rt.block_on(async { tokio::time::sleep(left.min(Duration::from_millis(25))).await });
            self.reap();
        }
        let targets: Vec<usize> = candidates.iter().copied()
            .filter(|r| chat || self.sessions.contains_key(r)).collect();
        self.publish_at(contact, json, deadline, &targets, timeout.saturating_sub(started.elapsed()).min(self.left()))
    }

    /// Publish one sealed envelope using the remaining call budget.
    fn publish_at(&mut self, contact: &[u8; 32], json: &str, deadline: u64, candidates: &[usize], timeout: Duration) -> Published {
        if candidates.is_empty() || timeout.is_zero() {
            return Published::Unknown;
        }
        let Ok(to) = PublicKey::from_slice(contact) else { return Published::Unknown };
        let mut targets = Vec::new();
        let outcomes = {
            let mut all: Vec<Publishing<'_>> = Vec::new();
            for relay in candidates {
                let (Some(session), Some(note)) = (self.sessions.get(relay), self.notes.get(*relay)) else {
                    continue;
                };
                clear(note);
                targets.push(*relay);
                all.push(Box::pin(session.publish_envelope(to, json, deadline, timeout, Some(note))));
            }
            // The first handshake may be on a relay the other wallet cannot
            // reach. Give later chat relays the same deadline and grace.
            let ready = targets.len();
            for (relay, opening) in &mut self.connecting {
                if !candidates.contains(relay) { continue; }
                let Some(note) = self.notes.get(*relay) else { continue };
                clear(note);
                targets.push(*relay);
                all.push(Box::pin(async move {
                    let start = Instant::now();
                    let session = tokio::time::timeout(timeout, opening.finish()).await
                        .map_err(|_| SessionError::Timeout)??;
                    let left = timeout.saturating_sub(start.elapsed());
                    if left.is_zero() { return Err(SessionError::Timeout); }
                    session.publish_envelope(to, json, deadline, left, Some(note)).await
                }));
            }
            fly_debug_log::dlog!(Nostr, Debug, "publish: {ready} open, {} connecting", targets.len().saturating_sub(ready));
            self.rt.block_on(until_taken(all, AFTER_FIRST))
        };
        self.reap();
        let (mut taken, mut late) = (false, false);
        for (relay, outcome) in targets.into_iter().zip(outcomes) {
            // A failed handshake already has a diagnostic and a retry time.
            if !self.sessions.contains_key(&relay) { continue; }
            // not answered before the others were done: nothing is known of it
            let Some(outcome) = outcome else { continue };
            match outcome {
                Ok(Publication::RelayAccepted) => {
                    fly_debug_log::dlog!(Nostr, Debug, "relay {relay}: publication accepted");
                    taken = true;
                    self.well(relay);
                }
                Ok(Publication::Unknown) => {
                    // A fresh failure just after a reconnect must not be
                    // cleared by a delayed observation of socket recovery.
                    self.disconnected.remove(&relay);
                    let words = self.describe(relay, None, None);
                    self.trouble_at(relay, None, words);
                }
                Err(SessionError::Expired) => late = true,
                Err(SessionError::InvalidInput) => {}
                Err(e) => {
                    let words = self.describe(relay, Some(e), None);
                    self.trouble_at(relay, Some(e), words);
                    self.session_failed(relay);
                }
            }
        }
        if taken {
            Published::Accepted
        } else if late {
            Published::Expired
        } else {
            Published::Unknown
        }
    }

    /// Release completed or expired messages on every current session.
    fn release(&mut self, contact: &[u8; 32], id: &[u8; 32]) {
        self.round.remove(id);
        if let (Ok(event), Ok(contact)) = (EventId::from_slice(id), PublicKey::from_slice(contact)) {
            for session in self.sessions.values() {
                let _ = session.acknowledge_received(&contact, event);
            }
        }
    }

    fn finish(&mut self, contact: &[u8; 32], id: &[u8; 32]) {
        self.release(contact, id);
        if self.finished.insert(*id) {
            self.finished_order.push_back(*id);
            if self.finished_order.len() > MAX_DONE {
                if let Some(oldest) = self.finished_order.pop_front() {
                    self.finished.remove(&oldest);
                }
            }
        }
    }

    fn publish_envelope(&mut self, envelope: &Envelope, chat: bool) -> Published {
        self.begin_call(self.timing.call_budget);
        let Ok(json) = std::str::from_utf8(&envelope.bytes) else {
            return Published::Unknown;
        };
        // the addressee is read from the envelope itself; the session checks
        // the signature, the size and the deadline before sending
        let Some(contact) = Event::from_json(json)
            .ok()
            .and_then(|e| e.tags.public_keys().next().map(|k| k.to_bytes()))
        else {
            return Published::Unknown;
        };
        // the deadline is the one the core kept with the envelope: the
        // envelope itself does not show it
        self.publish_json(&contact, json, envelope.expires_at, chat)
    }

    // Store both manual refusals and sealed replies under the same create-only key.
    fn remember(&mut self, incoming: &[u8; 32], stored: &StoredReply, deadline: Option<u64>) -> Result<(), StoreError> {
        let mut saved = self.replies.put_for_request(incoming, stored, deadline);
        if matches!(saved, Err(StoreError::Full)) {
            // One contact at its own limit is no trouble of the store.
            self.reply_store_full = self.replies.is_full().unwrap_or(true);
            if self.confirmed_reply_time > self.last_reclaim_time {
                self.last_reclaim_time = self.confirmed_reply_time;
                saved = self.replies.reclaim_confirmed(self.confirmed_reply_time)
                    .map_err(|error| StoreError::Io(error.kind()))
                    .and_then(|()| self.replies.put_for_request(incoming, stored, deadline));
            }
        }
        if saved.is_ok() {
            self.reply_store_full = false;
        }
        saved
    }

    // Retry just one deferred item per contact per round in rotation, so
    // waiting for a human decision doesn't consume the whole receive slice.
    fn look(&mut self, contact: &[u8; 32], relay: usize) -> Option<Result<Incoming, ()>> {
        let mut waiting = 0;
        let mut offered = false;
        for item in self.held.iter().filter(|h| h.message.from == *contact) {
            waiting += 1;
            offered |= self.round.contains(&item.message.id);
        }
        if waiting > 0 && !offered {
            let at = self.held.iter().position(|h| h.message.from == *contact)?;
            let held = self.held.remove(at)?;
            let next = held.message.clone();
            self.held.push_back(held);
            self.round.insert(next.id);
            return Some(Ok(next));
        }
        // Backpressure before reading the next item; never displace an
        // older request or acknowledge it merely to make room.
        if waiting >= MAX_DEFERRED || !self.session(relay) {
            return Some(Err(()));
        }
        // Letters held from one relay count for all: whoever has no place left
        // is not read at the others either.
        let mut counts: BTreeMap<[u8; 32], usize> = BTreeMap::new();
        for item in &self.held {
            let count = counts.entry(item.message.from).or_default();
            *count = count.saturating_add(1);
        }
        let unread: Vec<PublicKey> = counts.iter().filter(|(_, count)| **count >= MAX_DEFERRED)
            .filter_map(|(from, _)| PublicKey::from_slice(from).ok()).collect();
        let poll = self.timing.poll;
        let (Some(session), Ok(key)) = (self.sessions.get(&relay), PublicKey::from_slice(contact)) else {
            return Some(Err(()));
        };
        let message = match self.rt.block_on(session.receive_beside(&key, &unread, poll)) {
            Ok(m) => m,
            Err(SessionError::Timeout) => return Some(Err(())),
            Err(error) => {
                let words = self.describe(relay, Some(error), None);
                self.trouble_at(relay, Some(error), words);
                self.session_failed(relay);
                return Some(Err(()));
            }
        };
        let id = *message.envelope_id().as_bytes();
        // done already, taken from another relay: let go here too
        if self.finished.contains(&id) || self.replies.letter_taken(&id) || !message.deliverable_at(now().max(self.replies.expiry_floor())) {
            if session.acknowledge_received(&key, message.envelope_id()).is_err() {
                return Some(Err(()));
            }
            return None;
        }
        // Another relay or a reopened session has the same envelope.
        if self.held.iter().any(|h| h.message.id == id) {
            return session.defer_received(&key, message.envelope_id()).err().map(|_| Err(()));
        }
        let content = &message.rumor().content;
        let text = if reserved_invitation(content) {
            // A malformed request cannot fall through to either regular parser.
            None
        } else if let Some(body) = content.strip_prefix(MESSAGE_PREFIX) {
            (self.chat_relays.contains(&relay) && !body.is_empty() && body.len() <= MAX_MESSAGE_LEN).then(|| {
                message.rumor().tags.iter().map(|tag| tag.as_slice()).find(|tag| tag.first().is_some_and(|name| name == COPY_TAG))
                    .and_then(|tag| letter_number(tag.get(1)?)).map_or_else(|| content.clone(), |of| letter_copy(&of, body))
            })
        } else if !self.chat_only && self.payment_relays.contains(&relay) {
            protocol::extract_slatepack(content)
        } else {
            None
        };
        match text {
            Some(text) if message.sender().to_bytes() == *contact => {
                if !text.starts_with(MESSAGE_PREFIX)
                    && matches!(self.replies.get(&id), Ok(Some(reply)) if reply.declined())
                {
                    return session.acknowledge_received(&key, message.envelope_id()).err().map(|_| Err(()));
                }
                let incoming = Incoming { id, from: *contact, text };
                self.held.push_back(Held { message: incoming.clone(), deadline: message.delivery_deadline() });
                if session.defer_received(&key, message.envelope_id()).is_err() {
                    self.held.pop_back();
                    return Some(Err(()));
                }
                self.round.insert(id);
                Some(Ok(incoming))
            }
            _ => {
                // not a payment message: nothing for the core, and nothing
                // this session needs to see again
                if session.acknowledge_received(&key, message.envelope_id()).is_err() {
                    return Some(Err(()));
                }
                None
            }
        }
    }
}

fn clear(note: &Note) {
    if let Ok(mut note) = note.lock() {
        note.clear();
    }
}

impl<C: Connector> Mailbox for NostrMailbox<C> {
    fn invitation_step(
        &mut self,
        listen: bool,
        outgoing: Option<fly_paycore_mailbox::Invitation>,
    ) -> Result<fly_paycore_mailbox::InvitationBatch, String> {
        self.poll_invitations(listen, outgoing)
    }

    fn set_contacts(&mut self, contacts: &[[u8; 32]]) -> Result<(), String> {
        let contacts = Self::contact_list(self.keys.public_key().to_bytes(), contacts)?;
        if contacts == self.contacts {
            return Ok(());
        }

        let round = &mut self.round;
        self.held.retain(|held| {
            let keep = contacts.contains(&held.message.from);
            if !keep {
                round.remove(&held.message.id);
            }
            keep
        });
        self.contacts = contacts;
        // the connections stay; only whose mail they keep changes
        let keys = self.contact_keys();
        for session in self.sessions.values() {
            session.set_contacts(&keys);
        }
        if self.contacts.is_empty() {
            for opening in std::mem::take(&mut self.connecting).into_values() {
                opening.task.abort();
            }
            for relay in 0..self.relays() {
                self.drop_session(relay);
            }
            self.retry_at.clear();
            self.opened.clear();
            self.disconnected.clear();
            self.trouble.fill(None);
            self.last_trouble = None;
        }
        self.begin_at = 0;
        self.begin_relay.retain(|contact, _| self.contacts.contains(contact));
        self.start_subscriptions();
        Ok(())
    }

    fn note_reply_expiry_time(&mut self, time: u64) {
        self.confirmed_reply_time = self.confirmed_reply_time.max(time);
        fly_nostr::nostr::device_time::note(time);
    }

    fn seal(&mut self, to: &[u8; 32], text: &str) -> Result<Envelope, String> {
        if reserved_invitation(text) {
            return Err("reserved conversation request".into());
        }
        if !self.contacts.contains(to) {
            return Err("not a contact".into());
        }
        let contact = PublicKey::from_slice(to).map_err(|_| "not a contact".to_string())?;
        let prepared = if let Some((copy, body)) = read_letter(text) {
            let plain = format!("{MESSAGE_PREFIX}{body}");
            if body.is_empty() || body.len() > MAX_MESSAGE_LEN || reserved_invitation(&plain) {
                return Err("the chat message is not usable".into());
            }
            let window = self.timing.delivery_window.min(CHAT_WINDOW);
            match copy {
                Some(of) => {
                    let of: String = of.iter().map(|byte| format!("{byte:02x}")).collect();
                    self.rt.block_on(seal_chat_copy(&self.keys, contact, &plain, &of, self.timing.delivery_window))
                }
                None => self.rt.block_on(seal_chat(&self.keys, contact, text, window)),
            }
        } else if self.chat_only {
            return Err("this route carries chat only".into());
        } else {
            self.rt.block_on(seal_payment(&self.keys, contact, text, None, self.timing.delivery_window))
        }
            .map_err(|_| "the message could not be sealed".to_string())?;
        let (event_id, json, expires_at) = prepared.envelope();
        Ok(Envelope {
            event_id,
            bytes: json.into_bytes(),
            expires_at,
        })
    }

    fn publish(&mut self, envelope: &Envelope) -> Published {
        if self.chat_only { return Published::Busy; }
        self.publish_envelope(envelope, false)
    }

    fn publish_chat(&mut self, envelope: &Envelope) -> Published {
        self.publish_envelope(envelope, true)
    }

    fn next_incoming(&mut self) -> Option<Incoming> {
        self.begin_call(self.timing.look_budget);
        let floor = now().max(self.replies.expiry_floor());
        while let Some(at) = self.held.iter().position(|h| h.deadline.is_some_and(|t| t <= floor)) {
            let expired = self.held.remove(at)?;
            self.release(&expired.message.from, &expired.message.id);
        }
        self.start_subscriptions();
        // Wait only for the first usable session. A slow contact must not
        // consume the receive slice when others can already be polled.
        while self.held.is_empty() && self.sessions.is_empty() && !self.connecting.is_empty()
            && self.left() > self.timing.poll.saturating_mul(2)
        {
            self.rt.block_on(async { tokio::time::sleep(Duration::from_millis(25)).await });
            self.reap();
        }
        let count = self.contacts.len();
        let first = if self.begin_at < count { self.begin_at } else { 0 };
        for step in 0..count {
            let Some(at) = first.checked_add(step).map(|n| n.checked_rem(count).unwrap_or(0)) else {
                break;
            };
            let Some(contact) = self.contacts.get(at).copied() else {
                break;
            };
            if !self.connecting.is_empty() {
                self.reap();
            }
            let start = self.begin_relay.get(&contact).copied().unwrap_or_default();
            let total = self.relays();
            for relay in (0..total).cycle().skip(start).take(total) {
                if self.chat_only && !self.chat_relays.contains(&relay) {
                    continue;
                }
                // K203: a call that has no time left ends here; the next one
                // goes on from this contact
                if self.left() <= self.timing.poll {
                    self.begin_at = at;
                    self.begin_relay.insert(contact, relay);
                    self.round.clear();
                    return None;
                }
                let next = relay.saturating_add(1);
                self.begin_relay.insert(contact, if next == total { 0 } else { next });
                // A deferred item stays in the mailbox while we read on.
                loop {
                    match self.look(&contact, relay) {
                        None if self.left() > self.timing.poll => continue,
                        None => break,
                        Some(Ok(incoming)) => {
                            // A busy contact must not monopolise successive
                            // calls while another sender has a reply ready.
                            self.begin_at = at.saturating_add(1) % count;
                            return Some(incoming);
                        }
                        Some(Err(())) => break,
                    }
                }
            }
        }
        self.begin_at = 0;
        self.round.clear();
        None
    }

    fn owns_incoming(&mut self, incoming: &[u8; 32]) -> Result<bool, String> {
        if self.held.iter().any(|h| h.message.id == *incoming) { return Ok(true); }
        self.replies.get(incoming).map(|r| r.is_some()).map_err(|_| "Could not read stored relay reply".into())
    }
    fn incoming_info(&mut self, id: &[u8; 32]) -> Result<(bool, Option<u64>), String> {
        let stored = self.replies.get(id).map_err(|_| "Could not read stored relay reply")?;
        let deadline = self.held.iter().find(|h| h.message.id == *id).and_then(|h| h.deadline);
        Ok((stored.is_some_and(|reply| !reply.declined()), deadline))
    }

    fn decline_incoming(&mut self, id: &[u8; 32]) -> Result<(), String> {
        match self.replies.get(id) {
            Ok(Some(reply)) if reply.declined() => {}
            Ok(Some(_)) => return Err("Payment already answered".into()),
            Err(_) => return Err("Could not read stored relay reply".into()),
            Ok(None) => {
                let held = self.held.iter().find(|h| h.message.id == *id).ok_or("Unknown payment")?;
                let refusal = StoredReply::refusal(held.message.from);
                self.remember(id, &refusal, held.deadline).map_err(|_| "Could not save refusal")?;
            }
        }
        self.done(id);
        Ok(())
    }

    fn resend_reply(&mut self, incoming: &[u8; 32]) -> Option<Published> {
        if self.chat_only { return Some(Published::Busy); }
        self.begin_call(self.timing.call_budget);
        match self.replies.get(incoming) {
            Ok(Some(reply)) if reply.deadline <= self.confirmed_reply_time.max(self.replies.expiry_floor()) => {
                Some(Published::Expired)
            }
            Ok(Some(reply)) => Some(self.publish_json(&reply.contact, &reply.envelope, reply.deadline, false)),
            Ok(None) => None,
            // a stored reply that cannot be read must not be replaced by a
            // new one; report it as not sent
            Err(_) => Some(Published::Busy),
        }
    }

    fn reply(&mut self, incoming: &[u8; 32], text: &str) -> Published {
        if reserved_invitation(text) {
            return Published::Unknown;
        }
        if let Some(outcome) = self.resend_reply(incoming) {
            return outcome;
        }
        let Some((contact, request_deadline)) = self.held.iter().find(|h| h.message.id == *incoming)
            .map(|h| (h.message.from, h.deadline)) else {
            return Published::Unknown;
        };
        if request_deadline.is_some_and(|expires| expires <= self.confirmed_reply_time.max(self.replies.expiry_floor())) {
            return Published::Expired;
        }
        let Ok(key) = PublicKey::from_slice(&contact) else {
            return Published::Unknown;
        };
        let Ok(prepared) = self
            .rt
            .block_on(seal_payment(&self.keys, key, text, None, self.timing.delivery_window))
        else {
            return Published::Unknown;
        };
        let (_, envelope, deadline) = prepared.envelope();
        // durable first, then the network
        let stored = StoredReply { contact, deadline, envelope };
        match self.remember(incoming, &stored, request_deadline) {
            Ok(()) if self.defer_first_reply => Published::Busy,
            Ok(()) => self.publish_json(&contact, &stored.envelope, deadline, false),
            Err(StoreError::Full) => Published::Full,
            Err(StoreError::Io(_)) => Published::Busy,
        }
    }

    fn done(&mut self, incoming: &[u8; 32]) {
        let Some(at) = self.held.iter().position(|h| h.message.id == *incoming) else { return };
        if let Some(held) = self.held.remove(at) {
            let floor = now().max(self.replies.expiry_floor());
            // A letter that waits longer would come back after a restart.
            if let Some(until) = held.deadline.filter(|until| *until > floor.saturating_add(CHAT_WINDOW.as_secs())
                && held.message.text.starts_with(MESSAGE_PREFIX))
            {
                let _ = self.replies.take_letter(incoming, until, floor);
            }
            self.finish(&held.message.from, incoming);
        }
    }

    /// Apply K203 per role. Keep the old pipe format for a general outage.
    /// The optional role prefix is local, and is only for presentation.
    fn problem(&mut self) -> Option<String> {
        self.refresh_connections();
        let chat = self.group_problem(&self.chat_relays);
        let payment = if self.chat_only {
            None
        } else if self.reply_store_full {
            Some("Saved payment replies are full. A confirmed clock may free expired replies.".to_string())
        } else {
            self.group_problem(&self.payment_relays)
        };
        let text = match (payment, chat) {
            (None, None) => return None,
            (Some(p), None) => format!("Payments: {p}"),
            (None, Some(c)) => format!("Chat: {c}"),
            (Some(p), Some(c)) if p != c => format!("Both channels failed. {p} / {c}"),
            (Some(p), Some(_)) => p,
        };
        Some(fly_paycore_mailbox::plain_problem(&text))
    }

    /// Some relays do not answer while every role still has one that does.
    /// A role with no relay left is `problem`'s to say.
    fn notice(&mut self) -> Option<String> {
        if self.problem().is_some() {
            return None;
        }
        let mut used: Vec<usize> = self.chat_relays.clone();
        if !self.chat_only {
            used.extend(self.payment_relays.iter().copied());
        }
        used.sort_unstable();
        used.dedup();
        let down: Vec<usize> = used.iter().copied().filter(|r| self.trouble.get(*r).is_some_and(Option::is_some)).collect();
        if down.is_empty() {
            return None;
        }
        let words = self.last_trouble.filter(|r| down.contains(r))
            .or_else(|| down.first().copied())
            .and_then(|r| self.trouble.get(r)?.clone())
            .unwrap_or_default();
        let text = format!("{} of {} relays: {words}", down.len(), used.len());
        Some(fly_paycore_mailbox::plain_problem(&text))
    }
}

impl<C: Connector> Drop for NostrMailbox<C> {
    fn drop(&mut self) {
        self.invitations.stop();
        for opening in self.connecting.values() {
            opening.task.abort();
        }
        let sessions = std::mem::take(&mut self.sessions);
        self.rt.block_on(async {
            let mut closing = tokio::task::JoinSet::new();
            for session in sessions.into_values() { closing.spawn(session.close()); }
            let _ = tokio::time::timeout(Duration::from_millis(500), async {
                while closing.join_next().await.is_some() {}
            }).await;
        });
    }
}
