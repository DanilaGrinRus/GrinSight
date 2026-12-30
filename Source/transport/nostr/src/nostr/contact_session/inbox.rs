//! One connection to one relay, shared by all contacts of a profile.
//!
//! Every gift wrap for our key comes under the same subscription, whoever sent
//! it, so one subscription is enough. A reader task takes the events as they
//! come, opens each of them once and keeps only what a contact signed (or, in
//! an inbox of contact requests, only the requests). What a stranger sends is
//! gone as soon as it has been looked at; what waits here is limited in bytes.
//! What found no room stays at the relay, which is asked for its list again.

use super::{
    checked_envelope, ensure_active, invitations, not_expired, protocol, recv_error, relay_message, sdk_failure,
    set_note, tags_not_expired, tor_transport, valid_timeout, Note, Publication, ReceivedMessage, SessionError,
    AUTH_RESUBSCRIBE, AUTH_RESUBSCRIBE_MAX, FULL_PAGE, INBOX_SPAN, MAX_AUTH_ROUNDS, MAX_DEFERRED,
    MAX_ENVELOPE_JSON, MAX_PAGES, MAX_PENDING, MAX_SEEN, PAGES_WAIT,
};
use crate::nostr::{backlog::Backlog, verified_unwrap::unwrap_verified_sender};
use ::nostr::prelude::{ClientMessage, Event, EventId, Filter, Keys, Kind, PublicKey, RelayMessage, SubscriptionId, Tags, Timestamp, Url};
use nostr_sdk::client::{Client, ClientNotification, ReqTarget};
use nostr_sdk::relay::Relay;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{broadcast, Notify};
use tokio::time::Instant;

/// Memory for events that came and have not been opened yet, one relay.
const UNOPENED_BYTES: usize = 4 * 1024 * 1024;
/// Memory for the opened messages of all contacts that wait to be read, one relay.
const OPENED_BYTES: usize = 8 * 1024 * 1024;
/// Ids of events that hold nothing for us, so that a repeat costs nothing.
const MAX_PASSED: usize = 8192;
/// Pause before the relay is asked again for what found no room; it doubles.
const RELIST_AFTER: Duration = Duration::from_secs(30);
const RELIST_MAX: Duration = Duration::from_secs(600);
/// An answer is waited for as long as it keeps coming, up to this many times
/// the time a silent relay gets: a stranger can make the list long, and a
/// slow connection must still get to its end.
const PATIENCE: u32 = 10;
/// Ends of answers noted while the events before them are still being opened.
const MAX_SIGNALS: usize = 64;

/// Whose mail an inbox keeps.
#[derive(Clone, Debug)]
pub enum Audience {
    /// Messages of these contacts only.
    Contacts(Vec<PublicKey>),
    /// Contact requests, which may come from anyone.
    Requests,
}

impl Audience {
    pub(super) fn includes(&self, key: &PublicKey) -> bool {
        matches!(self, Audience::Contacts(keys) if keys.contains(key))
    }
}

/// What tags take in memory, roughly: many tiny ones weigh far more than their text.
fn tags_weight(tags: &Tags) -> usize {
    tags.iter().flat_map(|tag| tag.as_slice()).fold(tags.len().saturating_mul(48), |sum, part| {
        sum.saturating_add(48).saturating_add(part.len())
    })
}

fn weight(content: &str, tags: &Tags) -> usize {
    content.len().saturating_add(tags_weight(tags)).saturating_add(512)
}

/// A set of ids that forgets the oldest.
#[derive(Default)]
struct Recent {
    ids: HashSet<EventId>,
    order: VecDeque<EventId>,
}

impl Recent {
    fn contains(&self, id: &EventId) -> bool {
        self.ids.contains(id)
    }

    fn remove(&mut self, id: &EventId) {
        if self.ids.remove(id) { self.order.retain(|kept| kept != id); }
    }

    fn insert(&mut self, id: EventId, limit: usize) {
        if !self.ids.insert(id) {
            return;
        }
        self.order.push_back(id);
        if self.order.len() > limit {
            if let Some(oldest) = self.order.pop_front() {
                self.ids.remove(&oldest);
            }
        }
    }
}

struct Waiting {
    message: ReceivedMessage,
    created: u64,
    weight: usize,
}

/// The mail of one contact.
#[derive(Default)]
struct Lane {
    waiting: VecDeque<Waiting>,
    uncommitted: Option<ReceivedMessage>,
    deferred: HashSet<EventId>,
    seen: Recent,
    /// Something of this contact found no room and is still at the relay.
    missed: bool,
}

impl Lane {
    fn knows(&self, id: &EventId) -> bool {
        self.seen.contains(id)
            || self.deferred.contains(id)
            || self.uncommitted.as_ref().is_some_and(|m| m.envelope_id == *id)
            || self.waiting.iter().any(|w| w.message.envelope_id == *id)
    }

    fn weight(&self) -> usize {
        self.waiting.iter().map(|w| w.weight).sum()
    }

    fn oldest(&self) -> Option<usize> {
        self.waiting.iter().enumerate().min_by_key(|(_, w)| w.created).map(|(at, _)| at)
    }

    fn has_room_again(&self) -> bool {
        self.missed && self.waiting.is_empty() && self.deferred.len() < MAX_DEFERRED
    }

    /// The oldest goes first when there is no room; it can be asked for again.
    fn give_up_oldest(&mut self) -> usize {
        self.missed = true;
        self.oldest().and_then(|at| self.waiting.remove(at)).map_or(0, |gone| gone.weight)
    }
}

/// What the reader and the owner of the inbox share.
#[derive(Default)]
struct State {
    /// `None` in an inbox of contact requests.
    lanes: Option<BTreeMap<PublicKey, Lane>>,
    requests: VecDeque<(EventId, invitations::Request)>,
    /// A request found no room and is still at the relay.
    requests_missed: bool,
    bytes: usize,
    /// Events were lost before it was known whose they are.
    missed: bool,
    /// The list goes on below what the last asking read.
    more_below: bool,
    /// A contact was added: what it sent before was let go as a stranger's.
    added: bool,
    closed: Option<SessionError>,
}

impl State {
    fn new(audience: Audience) -> Self {
        let lanes = match audience {
            Audience::Contacts(keys) => Some(keys.into_iter().map(|key| (key, Lane::default())).collect()),
            Audience::Requests => None,
        };
        Self { lanes, ..Self::default() }
    }

    fn lane(&mut self, contact: &PublicKey) -> Option<&mut Lane> {
        self.lanes.as_mut()?.get_mut(contact)
    }

    fn knows(&self, id: &EventId) -> bool {
        self.lanes.as_ref().is_some_and(|lanes| lanes.values().any(|lane| lane.knows(id)))
    }

    /// Keep a contact's message. `false`: the sender is not a contact.
    fn keep(&mut self, message: ReceivedMessage) -> bool {
        let weight = weight(&message.rumor.content, &message.rumor.tags).saturating_add(tags_weight(&message.outside));
        let created = message.rumor.created_at.as_secs();
        let sender = message.sender;
        let Some(lanes) = self.lanes.as_mut() else { return false };
        let Some(lane) = lanes.get_mut(&sender) else { return false };
        if lane.waiting.len() >= MAX_PENDING {
            let older = lane.oldest().and_then(|at| lane.waiting.get(at)).is_some_and(|w| w.created >= created);
            if older {
                lane.missed = true;
                return true;
            }
            self.bytes = self.bytes.saturating_sub(lane.give_up_oldest());
        }
        lane.waiting.push_back(Waiting { message, created, weight });
        self.bytes = self.bytes.saturating_add(weight);
        // Whoever takes the most room makes it.
        while self.bytes > OPENED_BYTES {
            let Some(largest) = lanes.values_mut().max_by_key(|lane| lane.weight()) else { break };
            let freed = largest.give_up_oldest();
            if freed == 0 { break; }
            self.bytes = self.bytes.saturating_sub(freed);
        }
        true
    }

    /// Keep a request; returns the one that had to go for it, if any: of the
    /// sender with the most, the oldest.
    fn keep_request(&mut self, id: EventId, request: invitations::Request) -> Option<EventId> {
        self.requests.push_back((id, request));
        if self.requests.len() <= MAX_PENDING { return None; }
        let mut counts: BTreeMap<PublicKey, usize> = BTreeMap::new();
        for (_, request) in &self.requests {
            let count = counts.entry(request.sender).or_default();
            *count = count.saturating_add(1);
        }
        let at = self.requests.iter().enumerate()
            .min_by_key(|(_, (_, r))| (std::cmp::Reverse(counts.get(&r.sender).copied()), r.created)).map(|(at, _)| at)?;
        self.requests_missed = true;
        self.requests.remove(at).map(|(id, _)| id)
    }

    /// Whether the relay holds something that would find room now. A contact
    /// whose mail is not being read does not hold up the others.
    fn wants_more(&self) -> bool {
        self.missed || self.more_below || (self.requests_missed && self.requests.is_empty())
            || self.lanes.iter().flat_map(|lanes| lanes.values()).any(Lane::has_room_again)
    }
}

struct Shared {
    state: Mutex<State>,
    /// Something came for the owner.
    arrived: Notify,
    /// The owner made room or changed the contacts.
    changed: Notify,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// What the relay has listed so far: which events, and how far back.
#[derive(Default)]
struct Listing {
    ids: HashSet<EventId>,
    oldest: Option<u64>,
    /// Events in the answer now being read.
    page: usize,
}

impl Listing {
    /// Take note of an event of the answer; `false` if it was listed before.
    /// `None`: more than all the pages asked for can hold.
    fn add(&mut self, event: &Event) -> Option<bool> {
        self.page = self.page.saturating_add(1);
        if self.ids.len() >= 4 * MAX_PENDING * (MAX_PAGES + 1) && !self.ids.contains(&event.id) {
            return None;
        }
        let at = event.created_at.as_secs();
        self.oldest = Some(self.oldest.map_or(at, |oldest| oldest.min(at)));
        Some(self.ids.insert(event.id))
    }
}

/// What the relay said besides events.
enum Signal {
    End(SubscriptionId),
    Closed(SubscriptionId, String),
    /// Nothing until the time that was given.
    Quiet,
    /// Time to look at what the owner and the reader want.
    Changed,
    /// Some notifications were dropped unread; which ones is not known.
    Lost,
}

struct Reader {
    client: Client,
    keys: Keys,
    relay: Url,
    relay_state: Relay,
    filter: Filter,
    subscription: SubscriptionId,
    /// The subscription an older page is being read under.
    page: Option<SubscriptionId>,
    incoming: broadcast::Receiver<ClientNotification>,
    backlog: Arc<Backlog>,
    shared: Arc<Shared>,
    /// Came and not opened yet, with what each takes.
    unopened: VecDeque<(Event, usize)>,
    unopened_bytes: usize,
    taken: u64,
    opened: u64,
    /// Each with the number of events that came before it.
    signals: VecDeque<(u64, Signal)>,
    listing: Option<Listing>,
    passed: Recent,
    /// How far back the list was read when all the pages of one asking were used
    /// up: the next asking goes on from here.
    deeper: Option<u64>,
    /// Something above that place was lost meanwhile: the list is read from the
    /// top once more when its end was reached.
    from_top: bool,
    opening: bool,
    /// When the last event of the answer being read came.
    heard: Instant,
}

impl Reader {
    fn take(&mut self, event: Event, under: &SubscriptionId) {
        // An event of the answer being read is noted whatever it is: the
        // answer tells how far back the relay's list goes. New mail that comes
        // meanwhile does not: its outer date is moved back at random.
        if under == self.page.as_ref().unwrap_or(&self.subscription) {
            self.heard = Instant::now();
            match self.listing.as_mut().map(|listing| listing.add(&event)) {
                Some(Some(false)) => return,
                Some(None) => {
                    self.shared.state().missed = true;
                    return;
                }
                _ => {}
            }
        }
        if event.kind != Kind::GiftWrap || event.content.len() > protocol::MAX_WRAP_CONTENT
            || !not_expired(&event, Timestamp::now().as_secs())
            || event.tags.public_keys().ne(std::iter::once(self.keys.public_key()))
            || event.as_json().len() > MAX_ENVELOPE_JSON
        {
            return;
        }
        if self.passed.contains(&event.id) { return; }
        let weight = weight(&event.content, &event.tags);
        if self.unopened_bytes.saturating_add(weight) > UNOPENED_BYTES {
            self.shared.state().missed = true;
            return;
        }
        self.unopened_bytes = self.unopened_bytes.saturating_add(weight);
        self.taken = self.taken.saturating_add(1);
        self.unopened.push_back((event, weight));
    }

    fn ours(&self, id: &SubscriptionId) -> bool {
        *id == self.subscription || self.page.as_ref() == Some(id)
    }

    fn hear(&mut self, notice: ClientNotification) -> Result<(), SessionError> {
        let signal = match relay_message(notice)? {
            Some(RelayMessage::Event { subscription_id, event }) if self.ours(subscription_id.as_ref()) => {
                self.take(event.into_owned(), subscription_id.as_ref());
                return Ok(());
            }
            Some(RelayMessage::EndOfStoredEvents(id)) if self.ours(id.as_ref()) => Signal::End(id.into_owned()),
            Some(RelayMessage::Closed { subscription_id, message }) if self.ours(subscription_id.as_ref()) =>
                Signal::Closed(subscription_id.into_owned(), message.into_owned()),
            _ => return Ok(()),
        };
        if self.signals.len() < MAX_SIGNALS {
            self.signals.push_back((self.taken, signal));
        }
        Ok(())
    }

    /// Repeat the first subscription. The SDK rejects a second one with an
    /// existing ID, so just the REQ is sent; the tracked subscription stays.
    async fn ask_again(&mut self) -> Result<(), SessionError> {
        let request = ClientMessage::req(self.subscription.clone(), [self.filter.clone()]);
        self.relay_state.send_msg(request).await.map(|_| ()).map_err(|_| SessionError::SubscriptionFailed)
    }

    /// Open the next event and keep what is in it, if it is for the owner.
    async fn open_next(&mut self) {
        let Some((event, weight)) = self.unopened.pop_front() else { return };
        self.unopened_bytes = self.unopened_bytes.saturating_sub(weight);
        self.opened = self.opened.saturating_add(1);
        if self.passed.contains(&event.id) || self.shared.state().knows(&event.id) {
            return;
        }
        let requests = self.shared.state().lanes.is_none();
        let kept = if requests {
            match invitations::open(&self.keys, &event).await {
                Some(request) => {
                    let gone = self.shared.state().keep_request(event.id, request);
                    self.shared.arrived.notify_one();
                    if let Some(gone) = gone {
                        // it can be asked for again
                        self.passed.remove(&gone);
                        if gone == event.id { return; }
                    }
                    // handed out once, whoever repeats it
                    false
                }
                None => false,
            }
        } else {
            match open_message(&self.keys, &event).await {
                Some(message) => {
                    let kept = self.shared.state().keep(message);
                    if kept { self.shared.arrived.notify_one(); }
                    kept
                }
                None => false,
            }
        };
        if !kept {
            self.passed.insert(event.id, MAX_PASSED);
        }
    }

    /// Take events and open them until the relay says something else, the
    /// owner changes something, or `until` comes. Both the queue of the
    /// library and ours are emptied in turn, so neither grows with a flood.
    async fn next(&mut self, until: Option<Instant>) -> Result<Signal, SessionError> {
        loop {
            for _ in 0..MAX_PENDING {
                match self.incoming.try_recv() {
                    Ok(notice) => self.hear(notice)?,
                    Err(broadcast::error::TryRecvError::Empty) => {
                        self.backlog.emptied();
                        break;
                    }
                    Err(broadcast::error::TryRecvError::Lagged(_)) => return Ok(Signal::Lost),
                    Err(broadcast::error::TryRecvError::Closed) => return Err(SessionError::Closed),
                }
            }
            if self.signals.front().is_some_and(|(after, _)| *after <= self.opened) {
                if let Some((_, signal)) = self.signals.pop_front() {
                    return Ok(signal);
                }
            }
            // While the first answer comes in, only silence is waited for: the
            // relay must not be asked again in the middle of it.
            let answering = self.opening && self.page.is_none() && !self.unopened.is_empty();
            if !answering && until.is_some_and(|at| Instant::now() >= at) {
                return Ok(Signal::Quiet);
            }
            if !self.unopened.is_empty() {
                self.open_next().await;
                tokio::task::yield_now().await;
                // a flood must not keep the reader from the owner's wishes
                if self.listing.is_none() && self.opened.is_multiple_of(64) { return Ok(Signal::Changed); }
                continue;
            }
            // something lost in this very call is asked for again
            if !self.opening && self.listing.is_none() && until.is_none() && self.shared.state().wants_more() {
                return Ok(Signal::Changed);
            }
            ensure_active(&self.relay_state)?;
            let shared = self.shared.clone();
            let received = tokio::select! {
                received = self.incoming.recv() => received,
                () = self.backlog.held() => continue,
                () = shared.changed.notified(), if !self.opening => return Ok(Signal::Changed),
                () = async {
                    match until {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => return Ok(Signal::Quiet),
            };
            match received {
                Ok(notice) => self.hear(notice)?,
                Err(broadcast::error::RecvError::Lagged(_)) => return Ok(Signal::Lost),
                Err(error) => return Err(recv_error(error)),
            }
        }
    }

    /// The stored events under the first subscription, with the proof of our
    /// key if the relay asks for one (NIP-42).
    async fn first_answer(&mut self, wait: Duration, note: Option<&Note>) -> Result<(), SessionError> {
        // Set once the relay has asked for authentication: when to send the
        // subscription again, and the pause that led there. The client
        // answers the challenge by itself; whether it also repeats the
        // subscription is not relied on.
        let mut again: Option<(Instant, Duration)> = None;
        let (mut auth_rounds, mut losses) = (0usize, 0usize);
        self.listing = Some(Listing::default());
        self.heard = Instant::now();
        loop {
            let silent = self.heard.checked_add(wait).ok_or(SessionError::Timeout)?;
            match self.next(Some(again.map_or(silent, |(at, _)| at.min(silent)))).await? {
                Signal::Quiet => {
                    if self.heard.elapsed() >= wait { return Err(SessionError::Timeout); }
                    let Some((_, pause)) = again else { continue };
                    // The answer is coming: asking again would start it over.
                    if self.heard.elapsed() < pause {
                        again = Some((self.heard.checked_add(pause).ok_or(SessionError::Timeout)?, pause));
                        continue;
                    }
                    let next = pause.saturating_mul(2).min(AUTH_RESUBSCRIBE_MAX);
                    again = Some((Instant::now().checked_add(next).ok_or(SessionError::Timeout)?, next));
                    // The relay starts over. What it listed stays noted: a
                    // repeat costs at most one more page.
                    self.ask_again().await?;
                }
                Signal::Lost => {
                    losses = losses.saturating_add(1);
                    if losses > MAX_AUTH_ROUNDS { return Err(SessionError::Lagged); }
                    self.ask_again().await?;
                }
                Signal::End(id) if id == self.subscription => return Ok(()),
                Signal::Closed(id, message) if id == self.subscription => {
                    if !message.starts_with("auth-required:") {
                        set_note(note, "the relay closed the subscription", &message);
                        return Err(SessionError::SubscriptionFailed);
                    }
                    auth_rounds = auth_rounds.saturating_add(1);
                    if auth_rounds > MAX_AUTH_ROUNDS {
                        set_note(note, "the relay keeps asking for authentication", &message);
                        return Err(SessionError::SubscriptionFailed);
                    }
                    set_note(note, "the relay asked for authentication and has not reopened the subscription", &message);
                    if again.is_none() {
                        again = Some((Instant::now().checked_add(AUTH_RESUBSCRIBE).ok_or(SessionError::Timeout)?, AUTH_RESUBSCRIBE));
                    }
                }
                _ => {}
            }
        }
    }

    /// Ask for the pages older than what is listed, or for the newest one if
    /// nothing is, each within `wait` and all before `end`. `false` if the
    /// relay did not give them all in time, or more is left than one asking takes.
    async fn pages(&mut self, wait: Duration, end: Option<Instant>, note: Option<&Note>) -> Result<bool, SessionError> {
        let since = Timestamp::now().as_secs().saturating_sub(INBOX_SPAN);
        let mut asked = None;
        let newest = usize::from(self.listing.as_ref().is_some_and(|listing| listing.oldest.is_none()));
        for _ in 0..MAX_PAGES.saturating_add(newest) {
            let Some(listing) = self.listing.as_mut() else { return Ok(true) };
            // the newest page has no lower end: a new contact may have sent
            // something without a deadline long ago
            let mut older = self.filter.clone();
            if listing.oldest.is_some() { older = older.since(Timestamp::from_secs(since)); }
            let mut stepped = false;
            let known = listing.ids.len();
            if let Some(oldest) = listing.oldest {
                if listing.page < FULL_PAGE || oldest <= since { return Ok(true); }
                // Events of one second can be split between two pages, so that
                // second is asked for again, and stepped over only the next time.
                stepped = asked == Some(oldest);
                older = older.until(Timestamp::from_secs(if stepped { oldest.saturating_sub(1) } else { oldest }));
                asked = Some(oldest);
            }
            listing.page = 0;
            let limit = |at: Option<Instant>| -> Result<Instant, SessionError> {
                let at = at.ok_or(SessionError::Timeout)?;
                Ok(end.map_or(at, |end| at.min(end)))
            };
            let last = limit(Instant::now().checked_add(wait.saturating_mul(PATIENCE)))?;
            let mut deadline = limit(Instant::now().checked_add(wait))?;
            let request = self.client.subscribe(ReqTarget::single(self.relay.as_str(), [older]));
            let Ok(Ok(output)) = tokio::time::timeout_at(deadline, request).await else { return Ok(false) };
            let page = output.value;
            self.page = Some(page.clone());
            let whole = loop {
                match self.next(Some(deadline)).await? {
                    Signal::End(id) if id == page => break true,
                    Signal::Closed(id, _) if id == page => break false,
                    Signal::Closed(id, message) if id == self.subscription => {
                        set_note(note, "the relay closed the subscription", &message);
                        return Err(SessionError::SubscriptionFailed);
                    }
                    Signal::Quiet => {
                        let later = limit(self.heard.checked_add(wait))?.min(last);
                        if later <= Instant::now() { break false; }
                        deadline = later;
                    }
                    Signal::Lost => return Err(SessionError::Lagged),
                    _ => {}
                }
            };
            self.page = None;
            let _ = tokio::time::timeout(Duration::from_secs(1), self.client.unsubscribe(&page)).await;
            if !whole { return Ok(false); }
            let listing = self.listing.get_or_insert_default();
            // an empty first page, or a second that holds nothing new
            if listing.oldest.is_none() || (listing.ids.len() == known && stepped) { return Ok(true); }
        }
        // Newer mail of strangers can fill every page: what waits behind it is
        // asked for the next time.
        self.deeper = self.listing.as_ref().filter(|listing| listing.page >= FULL_PAGE).and_then(|listing| listing.oldest)
            .filter(|oldest| *oldest > since);
        Ok(self.deeper.is_none())
    }

    /// Ask the relay for its whole list again. What is known is passed over.
    async fn relist(&mut self, wait: Duration) -> Result<(), SessionError> {
        {
            let mut state = self.shared.state();
            // a new contact's mail can stand anywhere in the list
            if state.added { self.passed = Recent::default(); self.deeper = None; }
            state.added = false;
            let lost = state.missed || state.requests_missed
                || state.lanes.iter().flat_map(|lanes| lanes.values()).any(|lane| lane.missed);
            self.from_top = self.deeper.is_some() && (self.from_top || lost);
            state.missed = false;
            state.more_below = false;
            state.requests_missed = false;
            for lane in state.lanes.iter_mut().flat_map(|lanes| lanes.values_mut()) { lane.missed = false; }
        }
        let from = self.deeper.take();
        self.listing = Some(Listing { oldest: from, page: from.map_or(0, |_| FULL_PAGE), ..Listing::default() });
        let whole = self.pages(wait, None, None).await;
        self.listing = None;
        self.page = None;
        if !whole? {
            // a relay that stopped halfway is asked from the same place again
            if self.deeper.is_none() { self.deeper = from; }
            let mut state = self.shared.state();
            if self.deeper.is_some() { state.more_below = true; } else { state.missed = true; }
        } else if std::mem::take(&mut self.from_top) {
            self.shared.state().missed = true;
        }
        Ok(())
    }

    /// Read until the connection or the subscription ends for good.
    async fn run(mut self, wait: Duration) {
        let mut pause = RELIST_AFTER;
        let mut after = Instant::now();
        let error = loop {
            let (added, wants) = {
                let state = self.shared.state();
                (state.added, state.wants_more())
            };
            if added || (wants && Instant::now() >= after) {
                let before = self.deeper;
                if let Err(error) = self.relist(wait).await { break error; }
                // a reading that got further down is not a failed one
                let further = self.deeper.is_some() && self.deeper != before;
                pause = if !further && { let state = self.shared.state(); state.missed || state.more_below } { pause.saturating_mul(2).min(RELIST_MAX) } else { RELIST_AFTER };
                after = Instant::now().checked_add(pause).unwrap_or_else(Instant::now);
                continue;
            }
            match self.next(wants.then_some(after)).await {
                Ok(Signal::Closed(id, _)) if id == self.subscription => break SessionError::SubscriptionFailed,
                // The library connected again and repeated the subscription.
                // The answer holds the newest events only.
                Ok(Signal::End(id)) if id == self.subscription => {
                    // Mail sent meanwhile may carry an older date.
                    self.deeper = None;
                    self.shared.state().missed = true;
                    pause = RELIST_AFTER;
                    after = Instant::now();
                }
                // What was lost may be the relay's word that it closed the
                // subscription; the mailbox opens the inbox again.
                Ok(Signal::Lost) => break SessionError::Lagged,
                Ok(_) => {}
                Err(error) => break error,
            }
        };
        self.shared.state().closed = Some(error);
        self.shared.arrived.notify_one();
    }
}

/// A message anyone sent us, with its author verified and its deadlines kept.
pub(super) async fn open_message(keys: &Keys, event: &Event) -> Option<ReceivedMessage> {
    let opened = unwrap_verified_sender(keys, event).await.ok()?;
    // a deadline the sender put inside the sealed part (see `seal_payment`)
    if !tags_not_expired(&opened.rumor.tags, Timestamp::now().as_secs()) { return None; }
    Some(ReceivedMessage { envelope_id: event.id, sender: opened.sender, rumor: opened.rumor, outside: event.tags.clone() })
}

/// The mail at one relay for one profile. See the module's description.
pub struct RelayInbox {
    pub(super) client: Client,
    pub(super) keys: Keys,
    pub(super) relay: Url,
    subscription: SubscriptionId,
    relay_state: Relay,
    shared: Arc<Shared>,
    reader: tokio::task::JoinHandle<()>,
}

impl Drop for RelayInbox {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl RelayInbox {
    /// Report progress and relay responses when a note is supplied.
    /// When a relay requests authentication (NIP-42), answer with the
    /// profile's key and repeat the subscription within the same deadline.
    #[cfg(any(test, feature = "loopback-testing"))]
    pub(super) async fn open(client: Client, keys: Keys, audience: Audience, relay: Url, timeout: Duration,
        note: Option<&Note>) -> Result<Self, SessionError> {
        Self::open_paced(client, Arc::default(), keys, audience, relay, timeout, note).await
    }

    /// The same for a client whose connection shares `backlog` with this inbox.
    pub(super) async fn open_paced(client: Client, backlog: Arc<Backlog>, keys: Keys, audience: Audience, relay: Url, timeout: Duration,
        note: Option<&Note>) -> Result<Self, SessionError> {
        let incoming = client.raw_notifications();
        client.add_relay(relay.as_str()).await.map_err(|_| SessionError::ConnectionFailed)?;
        set_note(note, "connecting to the relay", "");
        tokio::time::timeout(timeout, client.try_connect_relay(relay.as_str(), timeout)).await
            .map_err(|_| SessionError::Timeout)?
            .map_err(|err| {
                if let Some(stage) = tor_transport::connection_stage(&err) {
                    set_note(note, stage, "");
                }
                sdk_failure(err.kind(), SessionError::ConnectionFailed)
            })?;
        let relay_state = client.relay(relay.as_str()).await
            .map_err(|_| SessionError::ConnectionFailed)?.ok_or(SessionError::ConnectionFailed)?;
        ensure_active(&relay_state)?;
        set_note(note, "subscribing", "");
        let filter = Filter::new().kind(Kind::GiftWrap).pubkey(keys.public_key()).limit(4 * MAX_PENDING);
        let output = tokio::time::timeout(timeout, client.subscribe(ReqTarget::single(relay.as_str(), [filter.clone()]))).await
            .map_err(|_| SessionError::Timeout)?
            .map_err(|err| sdk_failure(err.kind(), SessionError::SubscriptionFailed))?;
        if output.success.len() != 1 {
            set_note(note, "the relay did not take the subscription", output.failed.values().next().map_or("", String::as_str));
            return Err(SessionError::SubscriptionFailed);
        }
        set_note(note, "waiting for the relay's stored events", "");
        let subscription = output.value;
        let shared = Arc::new(Shared { state: Mutex::new(State::new(audience)), arrived: Notify::new(), changed: Notify::new() });
        let mut reader = Reader {
            client: client.clone(), keys: keys.clone(), relay: relay.clone(), relay_state: relay_state.clone(),
            filter, subscription: subscription.clone(), page: None, incoming, backlog, shared: shared.clone(),
            unopened: VecDeque::new(), unopened_bytes: 0, taken: 0, opened: 0, signals: VecDeque::new(),
            listing: None, passed: Recent::default(), deeper: None, from_top: false, opening: true, heard: Instant::now(),
        };
        tokio::time::timeout(timeout.saturating_mul(PATIENCE), reader.first_answer(timeout, note)).await.map_err(|_| SessionError::Timeout)??;
        // Pages that do not come leave the inbox with what the relay did list.
        let deadline = Instant::now().checked_add(PAGES_WAIT.min(timeout)).ok_or(SessionError::Timeout)?;
        if reader.listing.as_ref().is_some_and(|listing| listing.oldest.is_some()) {
            if !reader.pages(PAGES_WAIT, Some(deadline), note).await? {
                let mut state = shared.state();
                if reader.deeper.is_some() { state.more_below = true; } else { state.missed = true; }
            }
        }
        reader.listing = None;
        reader.page = None;
        reader.opening = false;
        set_note(note, "", "");
        ensure_active(&relay_state)?;
        let reader = tokio::spawn(reader.run(timeout));
        Ok(Self { client, keys, relay, subscription, relay_state, shared, reader })
    }

    /// Whose mail is kept from now on. What a new contact sent earlier is
    /// asked for again, over the same connection.
    pub fn set_contacts(&self, contacts: &[PublicKey]) {
        let mut state = self.shared.state();
        let Some(lanes) = state.lanes.as_mut() else { return };
        lanes.retain(|key, _| contacts.contains(key));
        let before = lanes.len();
        for key in contacts {
            lanes.entry(*key).or_default();
        }
        let added = lanes.len() > before;
        let bytes = lanes.values().map(Lane::weight).sum();
        state.bytes = bytes;
        state.added |= added;
        drop(state);
        self.shared.changed.notify_one();
    }

    /// Return one authenticated message repeatedly until explicitly acked.
    /// The caller must first durably store it and its processing identity. This
    /// in-memory retry is not persistence, exactly-once delivery, anti-rollback
    /// or permission to sign. A relay may delete an event while disconnected.
    pub async fn receive_pending(&self, contact: &PublicKey, timeout: Duration) -> Result<ReceivedMessage, SessionError> {
        self.receive_beside(contact, &[], timeout).await
    }

    /// The same, when the caller reads nothing of the `unread` contacts now:
    /// their mail does not put off the word that the connection has ended.
    pub async fn receive_beside(&self, contact: &PublicKey, unread: &[PublicKey], timeout: Duration) -> Result<ReceivedMessage, SessionError> {
        if !valid_timeout(timeout) { return Err(SessionError::InvalidInput); }
        tokio::time::timeout(timeout, async {
            loop {
                if let Some(message) = self.pick(contact, unread)? { return Ok(message); }
                self.shared.arrived.notified().await;
            }
        }).await.map_err(|_| SessionError::Timeout)?
    }

    fn pick(&self, contact: &PublicKey, unread: &[PublicKey]) -> Result<Option<ReceivedMessage>, SessionError> {
        let mut state = self.shared.state();
        let lane = state.lane(contact).ok_or(SessionError::InvalidInput)?;
        if let Some(message) = &lane.uncommitted { return Ok(Some(message.clone())); }
        let (mut freed, mut found) = (0usize, None);
        while let Some(next) = lane.waiting.pop_front() {
            freed = freed.saturating_add(next.weight);
            // it may have waited past its deadline
            if next.message.deliverable_at(Timestamp::now().as_secs()) {
                lane.uncommitted = Some(next.message.clone());
                found = Some(next.message);
                break;
            }
        }
        let room = lane.missed && lane.waiting.is_empty();
        state.bytes = state.bytes.saturating_sub(freed);
        let closed = state.closed;
        // The end of the connection is told when nobody's mail is left to read:
        // the owner of the inbox drops it whole.
        let others = state.lanes.iter().flatten()
            .any(|(key, lane)| !unread.contains(key) && !lane.waiting.is_empty() && lane.deferred.len() < MAX_DEFERRED);
        drop(state);
        if room { self.shared.changed.notify_one(); }
        if found.is_some() { return Ok(found); }
        if others { return Ok(None); }
        self.alive(closed)?;
        Ok(None)
    }

    fn alive(&self, closed: Option<SessionError>) -> Result<(), SessionError> {
        if let Some(error) = closed { return Err(error); }
        if self.reader.is_finished() { return Err(SessionError::Closed); }
        ensure_active(&self.relay_state)
    }

    /// The next contact request that came, its author and its deadline.
    pub(super) fn next_request(&self) -> Result<Option<invitations::Request>, SessionError> {
        let mut state = self.shared.state();
        let now = Timestamp::now().as_secs();
        while let Some((_, request)) = state.requests.pop_front() {
            if request.deadline > now { return Ok(Some(request)); }
        }
        let (closed, more) = (state.closed, state.requests_missed);
        drop(state);
        if more { self.shared.changed.notify_one(); }
        self.alive(closed)?;
        Ok(None)
    }

    /// The SDK reconnects in the background. This is connection state only,
    /// never evidence that a message has been accepted or delivered.
    pub fn connected(&self) -> bool { self.relay_state.status().is_connected() }

    /// Transfer retry responsibility to a bounded mailbox queue. The caller
    /// must hold the authenticated message until done or expired. This does
    /// not add the ID to the acknowledged set or send anything on the wire.
    pub fn defer_received(&self, contact: &PublicKey, id: EventId) -> Result<(), SessionError> {
        let mut state = self.shared.state();
        let lane = state.lane(contact).ok_or(SessionError::InvalidInput)?;
        if lane.uncommitted.as_ref().map(|m| m.envelope_id) != Some(id) || lane.deferred.len() >= MAX_DEFERRED {
            return Err(SessionError::InvalidInput);
        }
        lane.deferred.insert(id);
        lane.uncommitted = None;
        Ok(())
    }

    /// Call only after the exact message has been committed to durable storage.
    /// This API cannot verify that commitment or prevent storage rollback.
    pub fn acknowledge_received(&self, contact: &PublicKey, id: EventId) -> Result<(), SessionError> {
        let mut state = self.shared.state();
        let lane = state.lane(contact).ok_or(SessionError::InvalidInput)?;
        if lane.uncommitted.as_ref().map(|message| message.envelope_id) == Some(id) {
            lane.uncommitted = None;
        } else if !lane.deferred.remove(&id) {
            return Err(SessionError::InvalidInput);
        }
        lane.seen.insert(id, MAX_SEEN);
        let room = lane.missed && lane.waiting.is_empty();
        drop(state);
        if room { self.shared.changed.notify_one(); }
        Ok(())
    }

    /// Publish an envelope the caller stored, byte for byte: the event is
    /// parsed and checked, never rebuilt, so every retry carries the same
    /// event id. `RelayAccepted` means acceptance by this relay, not delivery
    /// and not payment; `Unknown` covers every send error and timeout.
    ///
    /// `deadline` (Unix seconds) is the one the caller kept with the
    /// envelope; the envelope itself does not show it. `note` is where it is
    /// left why the relay did not accept: its own answer, or that there was none.
    pub async fn publish_envelope(&self, contact: PublicKey, envelope_json: &str, deadline: u64, timeout: Duration,
        note: Option<&Note>) -> Result<Publication, SessionError> {
        if !valid_timeout(timeout) { return Err(SessionError::InvalidInput); }
        let event = checked_envelope(envelope_json, contact)?;
        let now = Timestamp::now().as_secs();
        if now >= deadline { return Err(SessionError::Expired); }
        let bounded = timeout.min(Duration::from_secs(deadline.saturating_sub(now)));
        let result = tokio::time::timeout(bounded, self.client.send_event(&event).to([self.relay.as_str()])).await;
        Ok(match result {
            Ok(Ok(output)) if output.value == event.id && output.success.len() == 1
                && output.success.values().all(|status| status.is_ack()) => { set_note(note, "", ""); Publication::RelayAccepted },
            Ok(Ok(output)) => {
                set_note(note, "the relay did not accept the message", output.failed.values().next().map_or("", String::as_str));
                Publication::Unknown
            },
            Ok(Err(_)) => { set_note(note, "the message could not be sent to the relay", ""); Publication::Unknown },
            Err(_) => { set_note(note, "the relay did not answer in time", ""); Publication::Unknown },
        })
    }

    pub async fn close(self) {
        self.reader.abort();
        // A failed CLOSE must not prevent disconnecting the underlying socket.
        let _ = self.client.unsubscribe(&self.subscription).await;
        self.client.disconnect().await;
    }

    /// Messages that wait to be read and what they take, for tests.
    #[cfg(any(test, feature = "loopback-testing"))]
    pub fn waiting(&self) -> (usize, usize) {
        let state = self.shared.state();
        let count = state.lanes.iter().flat_map(|lanes| lanes.values()).map(|lane| lane.waiting.len()).sum::<usize>();
        (count.saturating_add(state.requests.len()), state.bytes)
    }

    #[cfg(test)]
    pub(super) fn seen(&self, contact: &PublicKey) -> usize {
        self.shared.state().lane(contact).map_or(0, |lane| lane.seen.ids.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};
    use crate::nostr::contact_session::{seal_rumor, MAX_DELIVERY_TTL};

    fn message(sender: &Keys, id: u16, created: u64, size: usize) -> TestResult<ReceivedMessage> {
        use ::nostr::prelude::{EventBuilder, FinalizeUnsignedEvent as _};
        let rumor = EventBuilder::new(Kind::PrivateDirectMessage, "x".repeat(size))
            .custom_created_at(Timestamp::from_secs(created)).finalize_unsigned(sender.public_key());
        let mut bytes = [0u8; 32];
        bytes[..2].copy_from_slice(&id.to_be_bytes());
        Ok(ReceivedMessage { envelope_id: EventId::from_slice(&bytes).checked()?, sender: sender.public_key(), rumor, outside: Tags::new() })
    }

    #[test]
    fn a_full_lane_keeps_the_newest_and_remembers_that_more_is_at_the_relay() -> TestResult {
        let (alice, other) = (Keys::generate(), Keys::generate());
        let mut state = State::new(Audience::Contacts(vec![alice.public_key()]));
        assert!(!state.keep(message(&other, 9999, 5, 10)?), "a stranger has no lane");
        for n in 0..=MAX_PENDING as u16 {
            assert!(state.keep(message(&alice, n, 1000 + u64::from(n), 10)?));
        }
        let lane = state.lane(&alice.public_key()).checked()?;
        assert_eq!(lane.waiting.len(), MAX_PENDING);
        assert_eq!(lane.waiting.iter().map(|w| w.created).min(), Some(1001));
        assert!(lane.missed);
        // one older than all that wait does not push out a newer one
        assert!(state.keep(message(&alice, 5000, 1, 10)?));
        assert!(!state.knows(&message(&alice, 5000, 1, 10)?.envelope_id));
        assert!(!state.wants_more(), "there is no room yet");
        // what others lost is not held up by a contact nobody reads
        state.missed = true;
        assert!(state.wants_more());
        state.missed = false;
        state.lane(&alice.public_key()).checked()?.waiting.clear();
        assert!(state.wants_more());
        Ok(())
    }

    #[test]
    fn one_contact_that_fills_the_memory_gives_up_its_own_mail_only() -> TestResult {
        let (alice, noisy) = (Keys::generate(), Keys::generate());
        let mut state = State::new(Audience::Contacts(vec![alice.public_key(), noisy.public_key()]));
        for n in 0..4 { assert!(state.keep(message(&alice, n, 1, 100)?)); }
        for n in 10..(MAX_PENDING as u16) { assert!(state.keep(message(&noisy, n, 2, 60_000)?)); }
        assert!(state.bytes <= OPENED_BYTES);
        let counted: usize = state.lanes.iter().flat_map(|l| l.values()).map(Lane::weight).sum();
        assert_eq!(state.bytes, counted);
        assert_eq!(state.lane(&alice.public_key()).checked()?.waiting.len(), 4);
        assert!(!state.lane(&alice.public_key()).checked()?.missed);
        assert!(state.lane(&noisy.public_key()).checked()?.missed);
        Ok(())
    }

    #[test]
    fn tiny_tags_count_for_what_they_take() -> TestResult {
        use ::nostr::prelude::Tag;
        let tags = Tags::from_list((0..1000).map(|_| Tag::hashtag("a")).collect());
        assert!(tags_weight(&tags) > 100_000);
        Ok(())
    }

    // Requests of anyone are bounded, and the newest stay.
    #[tokio::test]
    async fn requests_are_bounded() -> TestResult {
        let (alice, bob) = (Keys::generate(), Keys::generate());
        let text = r#"gs-invite-v1:{"id":1}"#.to_owned();
        let event = seal_rumor(&alice, bob.public_key(), text, vec![], Duration::from_secs(MAX_DELIVERY_TTL)).await.checked()?.event;
        let mut state = State::new(Audience::Requests);
        for n in 0..=MAX_PENDING as u64 {
            let mut request = invitations::open(&bob, &event).await.checked()?;
            request.created = n;
            assert_eq!(state.keep_request(event.id, request).is_some(), n == MAX_PENDING as u64);
        }
        assert_eq!(state.requests.len(), MAX_PENDING);
        assert!(state.requests.iter().all(|(_, request)| request.created > 0));
        assert!(!state.wants_more());
        state.requests.clear();
        assert!(state.wants_more(), "the one that had to go is asked for again");
        Ok(())
    }
}
