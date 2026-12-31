//! Separate Nostr client for classifieds. Standard IO is the board pipe.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing,
    clippy::arithmetic_side_effects, clippy::cast_possible_truncation
)]

mod listing;
#[cfg(test)]
mod tests;

#[cfg(all(feature = "loopback-test", not(debug_assertions)))]
compile_error!("The board loopback test transport requires a debug build");

use fly_nostr::nostr::{tor_transport, verified_unwrap::unwrap_verified_sender};
use fly_paycore_board_pipe::{
    BackupCopy, Category, Config, Delivery, Edit, ErrorCode, FeedState, Gone, Key, Listing, Message, MessageKind, Request, Response, Route,
    PrivateReply, MAX_BACKUP, MAX_EVENT, MAX_FEED, MAX_REPLY, MAX_REPLY_BYTES, REPLY_WINDOW, WIDE_SECS,
};
use nostr_sdk::prelude::*;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::ExitCode,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

const RECORD_KIND: Kind = Kind::Custom(30078);
const LOOK_BUDGET: Duration = Duration::from_secs(5);
/// One relay's answer to the feed. Over Tor a circuit to a relay
/// that was just added takes longer than five seconds to come up.
const FEED_BUDGET_TOR: Duration = Duration::from_secs(20);
/// The same without Tor. The feed no longer waits for the slowest relay.
const FEED_BUDGET_DIRECT: Duration = Duration::from_secs(10);
/// A call for the feed answers within this, whatever the relays do: what the
/// owner sends must not wait behind a silent relay.
const FEED_WAIT: Duration = Duration::from_secs(2);
/// After one relay answered, the quick ones beside it are waited for.
const FEED_SETTLE: Duration = Duration::from_millis(300);
const WRITE_BUDGET: Duration = Duration::from_secs(7);
// A publication answers within this, under the pipe's 45 s
const PUBLISH_BUDGET: Duration = Duration::from_secs(38);
/// How long a relay's last answer to the feed stands in for it.
const ANSWER_KEPT: Duration = Duration::from_secs(3600);
/// Listings in one answer. With the marks of those taken off it fits a frame of the pipe.
const PAGE_BYTES: usize = 160 * 1024;
/// How long a finished reading waits for the host to come for it.
const ROUND_KEPT: Duration = Duration::from_secs(300);
const RECORD_EVERY: Duration = Duration::from_secs(600);
const MAX_RELAYS: usize = 16;

#[derive(Deserialize)]
struct Record {
    name: String,
    rules: String,
    relays: Vec<String>,
}

struct Board {
    config: Config,
    read: Client,
    interact: Client,
    /// The relays of published contacts. A client of their own: neither
    /// listings nor letters are sent there or asked for.
    book: Client,
    book_urls: BTreeSet<RelayUrl>,
    record: Event,
    coordinate: String,
    last_record_lookup: Instant,
    pages: Vec<Listing>,
    page_others: bool,
    page_state: FeedState,
    /// The readings under way, by scope.
    rounds: BTreeMap<bool, Round>,
    /// Each relay's last full answer to the feed, by scope: a relay
    /// that does not answer in time keeps its listings for an hour, so one
    /// quick relay with few listings does not empty the board.
    answers: BTreeMap<(bool, RelayUrl), (Instant, Vec<Event>)>,
    /// Published events some relays have not yet taken: sent again
    /// to those relays, more rarely each time, while the process runs.
    resend: Vec<Resend>,
    delivered: BTreeSet<String>,
    delivery_order: std::collections::VecDeque<String>,
    inbox_before: BTreeMap<PublicKey, (u64, usize)>,
    /// The copy of the contact book goes on a client of its own,
    /// through Tor streams isolated from the board's, made when first needed.
    tor: Option<fly_tor::SharedTor>,
    relays: Vec<String>,
    backup: Option<Client>,
}

type RelayRead = Result<(RelayUrl, Option<Found>), tokio::task::JoinError>;

/// The listings of one relay, and whether it gave all it was asked for.
struct Found {
    events: BTreeSet<Event>,
    whole: bool,
}

#[derive(Default)]
struct Count {
    answered: usize,
    whole: usize,
}

/// One reading of the feed. Each relay has its own time to answer, and the
/// calls of the host take what has come so far.
struct Round {
    /// The last call of the host about this part.
    touched: Instant,
    asked: usize,
    /// What waited to be sent again had its turn.
    resent: bool,
    count: Count,
    reads: tokio::task::JoinSet<(RelayUrl, Option<Found>)>,
}

struct ListingEdit {
    edit: Edit,
    key: Key,
    identifier: String,
    draft: fly_paycore_board_pipe::Draft,
    locale: String,
    published_at: Option<u64>,
    previous: Option<u64>,
}
fn error(code: ErrorCode) -> Response { Response::Error { code } }

fn configured_relays(config: &Config) -> Vec<String> {
    match config.route {
        Route::Tor { .. } => config.tor_relays.iter().chain(&config.chat_relays).cloned().collect(),
        Route::Direct => config.direct_relays.iter().filter(|relay| {
            relay_host(relay).is_some_and(|host| config.chat_relays.iter()
                .filter_map(|other| relay_host(other)).all(|other| host != other))
        }).cloned().collect(),
    }
}

fn relay_host(raw: &str) -> Option<String> {
    let endpoint = Url::parse(raw).ok()?;
    let (name, _) = tor_transport::destination(&endpoint, LOOK_BUDGET).ok()?;
    Some(name.trim_end_matches('.').to_ascii_lowercase())
}

fn check_record(config: &Config, event: &Event) -> Option<Record> {
    if event.kind != RECORD_KIND || event.pubkey.to_hex() != config.identity.public_key
        || config.identity.revoked.contains(&config.identity.public_key)
        || serde_json::to_vec(event).ok()?.len() > MAX_EVENT
        || event.created_at.as_secs() > Timestamp::now().as_secs().saturating_add(3600)
        || event.tags.identifier().as_deref() != Some(config.identity.identifier.as_str())
        || event.verify().is_err()
    {
        return None;
    }
    let record: Record = serde_json::from_str(&event.content).ok()?;
    if record.name.trim().is_empty() || record.name.chars().count() > 120
        || record.rules.chars().count() > 2000 || record.relays.len() > 3
        || record.relays.iter().any(|relay| relay_host(relay).is_none())
    {
        return None;
    }
    Some(record)
}

fn client(tor: Option<&fly_tor::SharedTor>) -> Client {
    let mut limits = nostr_sdk::relay::RelayLimits::default();
    // More than relays keep. What the library drops for its size is not seen
    // here: a page would look short, and what waits behind it would never be
    // asked for. So events are measured where they are read.
    limits.messages.max_size = Some(1 << 20);
    limits.events = nostr_sdk::relay::RelayEventLimits::disable();
    let builder = ClientBuilder::new().relay_limits(limits);
    match tor {
        Some(tor) => builder.websocket_transport(tor_transport::TorWebSocketTransport::new(tor.clone())).build(),
        None => builder.build(),
    }
}


// Nostr timestamps have one-second resolution. Revisit the boundary
// inclusively, then widen a tied page within a fixed memory budget.
fn next_page(cursor: Option<(u64, usize)>, oldest: u64, floor: u64) -> Option<(u64, usize)> {
    if oldest < floor { return None; }
    match cursor {
        Some((until, limit)) if oldest == until && limit >= 256 =>
            oldest.checked_sub(1).filter(|t| *t >= floor).map(|t| (t, 64)),
        Some((until, limit)) if oldest == until => Some((oldest, limit.saturating_mul(2).min(256))),
        _ => Some((oldest, 64)),
    }
}

#[test]
fn same_second_boundary_is_revisited_without_pinning_history() {
    let boundary = next_page(None, 900, 800);
    assert_eq!(boundary, Some((900, 64)));
    assert_eq!(next_page(boundary, 900, 800), Some((900, 128)));
    assert_eq!(next_page(Some((900,128)), 899, 800), Some((899,64)));
    assert_eq!(next_page(Some((900,256)), 900, 800), Some((899,64)));
    assert_eq!(next_page(Some((800,256)), 800, 800), None);
}

// IDs are hashes. Eviction by sorted ID can cycle on the same two wraps.
fn remember_delivery(seen: &mut BTreeSet<String>, order: &mut std::collections::VecDeque<String>, id: String) {
    if !seen.insert(id.clone()) { return; }
    order.push_back(id);
    if order.len() > 4096 {
        if let Some(old) = order.pop_front() { seen.remove(&old); }
    }
}

#[test]
fn saturated_delivery_cache_advances_past_small_ids() {
    let mut seen = BTreeSet::new();
    let mut order = std::collections::VecDeque::new();
    for i in 2..4098 { remember_delivery(&mut seen, &mut order, format!("{i:064x}")); }
    for i in [0, 0, 1, 5000] { remember_delivery(&mut seen, &mut order, format!("{i:064x}")); }
    assert_eq!((seen.len(), order.len()), (4096, 4096));
    assert!([0, 1, 5000].iter().all(|i| seen.contains(&format!("{i:064x}"))));
}

impl Board {
    async fn start(config: Config) -> Result<Self, &'static str> {
        if config.backup_only && !matches!(config.route, Route::Tor { .. }) {
            return Err("board_backup_route");
        }
        if config.data_dir.is_empty() || !Path::new(&config.data_dir).is_absolute()
            || config.chat_relays.len() > MAX_RELAYS || config.direct_relays.len() > MAX_RELAYS
            || config.tor_relays.len() > MAX_RELAYS || config.book_relays.len() > MAX_RELAYS
            || !matches!(config.identity.identifier.as_str(), "grinsight-board-v1" | "grinsight-board-test")
        {
            return Err("board_configuration");
        }
        let record = Event::from_json(&config.identity.record).map_err(|_| "board_record")?;
        let data = check_record(&config, &record).ok_or("board_record")?;
        let coordinate = format!("30078:{}:{}", config.identity.public_key, config.identity.identifier);
        #[cfg(feature = "loopback-test")]
        if config.route != Route::Direct || config.identity.identifier != "grinsight-board-test" {
            return Err("board_test_route");
        }
        let mut relays = configured_relays(&config);
        let tor = match &config.route {
            Route::Tor { bridges } => {
                relays.extend(data.relays);
                Some(fly_tor::SharedTor::bootstrap_through(
                    Path::new(&config.data_dir), Duration::from_secs(120), bridges,
                ).await.map_err(|_| "board_tor")?)
            }
            Route::Direct => None,
        };
        relays.retain(|url| relay_host(url).is_some());
        relays.sort();
        relays.dedup();
        if relays.is_empty() || relays.len() > MAX_RELAYS {
            return Err("board_relays");
        }
        // Exercise the regular SDK and host pipe while keeping every test connection on loopback.
        #[cfg(feature = "loopback-test")]
        let relays = {
            // Unit tests each reserve their own local port. Only a separate
            // board process uses the port supplied by its integration runner.
            #[cfg(test)]
            let port = match config.direct_relays.as_slice() {
                [url] => url.strip_prefix("wss://localhost:")
                    .and_then(|raw| raw.parse::<std::num::NonZeroU16>().ok()),
                _ => None,
            };
            #[cfg(not(test))]
            let port = {
                let executable = std::env::current_exe().map_err(|_| "board_test_port")?;
                std::fs::read_to_string(executable.with_file_name("board-test-port")).ok()
                    .and_then(|raw| raw.trim().parse::<std::num::NonZeroU16>().ok())
            };
            let port = port.ok_or("board_test_port")?;
            vec![format!("ws://127.0.0.1:{port}")]
        };
        let read = client(tor.as_ref());
        let interact = client(tor.as_ref());
        let book = client(tor.as_ref());
        if !config.backup_only {
            // The loopback build speaks to its one local relay only.
            if !cfg!(feature = "loopback-test") {
                for relay in config.book_relays.iter().filter(|url| relay_host(url).is_some() && !relays.contains(url)) {
                    let _ = book.add_relay(relay.as_str()).await;
                    let _ = read.add_relay(relay.as_str()).await;
                }
            }
            Self::add_relays(&read, &interact, &relays).await;
        }
        let book_urls = book.relays().await.into_keys().collect();
        let now = Instant::now();
        Ok(Self {
            config, read, interact, book, book_urls, record, coordinate, pages: Vec::new(),
            page_others: false, page_state: FeedState::Reading, rounds: BTreeMap::new(), answers: BTreeMap::new(), resend: Vec::new(), delivered: BTreeSet::new(), delivery_order:std::collections::VecDeque::new(), inbox_before:BTreeMap::new(),
            tor, relays, backup: None,
            last_record_lookup: now.checked_sub(RECORD_EVERY).unwrap_or(now),
        })
    }

    async fn add_relays(read: &Client, interact: &Client, relays: &[String]) {
        for relay in relays {
            let _ = read.add_relay(relay.as_str()).await;
            let _ = interact.add_relay(relay.as_str()).await;
        }
        // Only the anonymous reader connects until an explicit interaction.
        read.connect().await;
    }

    async fn refresh_record(&mut self) {
        if self.last_record_lookup.elapsed() < RECORD_EVERY ||
            matches!(self.config.route, Route::Direct)
        {
            return;
        }
        self.last_record_lookup = Instant::now();
        let filter = Filter::new().kind(RECORD_KIND).author(self.record.pubkey)
            .identifier(self.config.identity.identifier.clone()).limit(10);
        let Ok(events) = self.read.fetch_events(filter).timeout(LOOK_BUDGET).await else { return };
        for event in events {
            if event.created_at < self.record.created_at
                || (event.created_at == self.record.created_at && event.id >= self.record.id)
            {
                continue;
            }
            if let Some(record) = check_record(&self.config, &event) {
                let mut relays = configured_relays(&self.config);
                relays.extend(record.relays.iter().cloned());
                relays.sort();
                relays.dedup();
                if relays.len() > MAX_RELAYS { continue; }
                // The new directory entry augments the pinned relays. Only
                // record-added relays absent from its new version are retired.
                if let Some(old) = check_record(&self.config, &self.record) {
                    let pinned = configured_relays(&self.config);
                    for relay in old.relays {
                        if !pinned.contains(&relay) && !record.relays.contains(&relay) {
                            let _ = self.read.remove_relay(relay.as_str()).await;
                            let _ = self.interact.remove_relay(relay.as_str()).await;
                        }
                    }
                }
                Self::add_relays(&self.read, &self.interact, &relays).await;
                self.update_backup_relays(relays).await;
                self.record = event;
            }
        }
    }

    async fn feed(&mut self, others: bool, offset: Option<usize>) -> Response {
        let mut gone = Vec::new();
        if offset.is_none() {
            let mut state = FeedState::Reading;
            let mut round = self.round(others).await;
            let fresh = self.gather(others, &mut round).await;
            let done = round.reads.is_empty();
            // What waits its turn at the relays is sent after the listings are
            // shown, one thing in a call, so that each call stays short.
            let resend = self.resend_waits() && !round.resent;
            if !done || resend || self.record_due() {
                if done && !fresh {
                    // A silent relay can leave some of it for the next reading.
                    if resend {
                        round.resent = true;
                        self.resend_due().await;
                    } else {
                        self.refresh_record().await;
                    }
                }
                self.rounds.insert(others, round);
                if !fresh { return Response::FeedPending; }
            } else {
                // At least one relay must complete its subscription before
                // an empty feed is authoritative.
                if round.count.answered == 0 { return error(ErrorCode::Unavailable); }
                state = if round.count.whole < round.asked { FeedState::Missing } else { FeedState::Whole };
            }
            let relays = self.read.relays().await;
            self.answers.retain(|(_, url), (at, _)| relays.contains_key(url) && at.elapsed() < ANSWER_KEPT);
            let events = self.answers.iter().filter(|((scope, _), _)| *scope == others)
                .flat_map(|(_, (_, page))| page.iter().cloned());
            (self.pages, gone) = collect_listings(events, &self.coordinate, others, Timestamp::now().as_secs());
            self.page_others = others;
            self.page_state = state;
        }
        let from = offset.unwrap_or_default();
        if self.page_others != others || from > self.pages.len() {
            return error(ErrorCode::BadRequest);
        }
        if let Some(round) = self.rounds.get_mut(&others) { round.touched = Instant::now(); }
        // The host takes an answer every other second: as many as fit go at once.
        let mut room = PAGE_BYTES;
        let listings: Vec<Listing> = self.pages.iter().skip(from).take_while(|view| {
            let size = serde_json::to_vec(view).map_or(usize::MAX, |bytes| bytes.len());
            let fits = size <= room;
            room = room.saturating_sub(size);
            fits
        }).cloned().collect();
        let read = from.saturating_add(listings.len());
        Response::Feed { listings, next: (read < self.pages.len()).then_some(read), state: self.page_state, gone }
    }

    /// The reading under way, or a new one: every relay is asked at once.
    async fn round(&mut self, others: bool) -> Round {
        let budget = match self.config.route { Route::Tor { .. } => FEED_BUDGET_TOR, Route::Direct => FEED_BUDGET_DIRECT };
        if let Some(mut round) = self.rounds.remove(&others) {
            // A finished one waits longer, but not until its answers are old.
            let kept = if round.reads.is_empty() { ROUND_KEPT } else { budget.saturating_mul(2) };
            if round.touched.elapsed() < kept { return round; }
            // Left long ago, when the owner went to another part of the board.
            // What came meanwhile is kept.
            while let Some(result) = round.reads.try_join_next() { self.answered(others, &mut round.count, result); }
        }
        let now = Timestamp::now().as_secs();
        let filter = feed_filter(&self.config.route, &self.coordinate, others, now);
        // A pool fetch discards individual relay failures: each relay is read by itself.
        let mut reads = tokio::task::JoinSet::new();
        let mut relays = self.read.relays().await;
        // other boards have no contacts of ours
        if others { relays.retain(|url, _| !self.book_urls.contains(url)); }
        let asked = relays.len();
        for (url, relay) in relays {
            let query = filter.clone();
            let coordinate = self.coordinate.clone();
            reads.spawn(async move { (url, read_listings(relay, query, &coordinate, others, now, budget).await) });
        }
        Round { touched: Instant::now(), asked, resent: false, count: Count::default(), reads }
    }

    /// Waits a little for the relays. True when at least one more answered.
    async fn gather(&mut self, others: bool, round: &mut Round) -> bool {
        let mut fresh = false;
        round.touched = Instant::now();
        let mut end = Instant::now().checked_add(FEED_WAIT);
        while let Ok(Some(result)) = tokio::time::timeout(remaining(end), round.reads.join_next()).await {
            if self.answered(others, &mut round.count, result) && !fresh {
                fresh = true;
                end = end.min(Instant::now().checked_add(FEED_SETTLE));
            }
        }
        fresh
    }

    fn answered(&mut self, others: bool, count: &mut Count, result: RelayRead) -> bool {
        let Ok((url, Some(Found { events, whole }))) = result else { return false };
        count.answered = count.answered.saturating_add(1);
        count.whole = count.whole.saturating_add(usize::from(whole));
        self.answers.insert((others, url), (Instant::now(), events.into_iter().collect()));
        true
    }

    fn resend_waits(&self) -> bool {
        let now = Instant::now();
        self.resend.iter().any(|item| item.next <= now)
    }

    fn record_due(&self) -> bool {
        self.last_record_lookup.elapsed() >= RECORD_EVERY && matches!(self.config.route, Route::Tor { .. })
    }

    async fn publish(&mut self, update: ListingEdit) -> Response {
        // The whole call has CALL_BUDGET (45 s) in the pipe; the
        // tries below stop in time to answer within it
        let deadline = Instant::now().checked_add(PUBLISH_BUDGET);
        let ListingEdit { edit,key,identifier,draft,locale,published_at,previous } = update;
        let Some(keys) = keys(&key) else { return error(ErrorCode::BadRequest) };
        let now = Timestamp::now().as_secs();
        let event_time = if edit == Edit::Publish { published_at.unwrap_or(now) } else { now };
        let Some(at) = listing_timestamp(edit, event_time, previous) else { return error(ErrorCode::BadRequest) };
        let Some(event) = listing::build(listing::Publication {
            key: &keys, identifier: &identifier, coordinate: &self.coordinate, draft: &draft,
            locale: &locale, created_at: at, published_at: published_at.unwrap_or(now),
            sold: edit == Edit::Withdraw,
        }, &AtomicBool::new(false)) else { return error(ErrorCode::BadRequest) };
        let Some(view) = listing::read(&event, &self.coordinate, now) else { return error(ErrorCode::BadRequest) };
        let deletion = if edit == Edit::Withdraw {
            let coordinate = format!("30402:{}:{identifier}", keys.public_key().to_hex());
            let Some(event) = listing::deletion(&keys, coordinate, at.saturating_sub(1)) else {
                return error(ErrorCode::BadRequest);
            };
            Some(event)
        } else {
            None
        };
        let person = draft.category == Category::People;
        if person { self.book.connect().await; }
        // The two events share one pipe deadline. Keep time for the sold listing.
        let first = first_deadline(deadline, deletion.is_some());
        let wait = match self.config.route { Route::Tor { .. } => FEED_BUDGET_TOR, Route::Direct => LOOK_BUDGET };
        let budget = remaining(first).saturating_sub(WRITE_BUDGET).min(wait);
        if !budget.is_zero() {
            let _ = tokio::time::timeout(budget, async {
                self.interact.connect().and_wait(budget).await;
            }).await;
        }
        let deletion = match deletion {
            Some(event) => Some(self.send_everywhere(event, person, first).await),
            None => None,
        };
        let status = self.send_everywhere(event, person, deadline).await;
        Response::Published { status, deletion, listing: view }
    }

    /// Sends to every relay; those that did not take the event are
    /// tried again later. Accepted when at least one relay took it.
    /// Bound all attempts, including setup. A fast refusal must not spin.
    /// A published contact goes to the relays of the book too.
    async fn send_everywhere(&mut self, event: Event, person: bool, deadline: Option<Instant>) -> Delivery {
        let mut taken = BTreeSet::new();
        let mut required = None;
        let _ = tokio::time::timeout(remaining(deadline), async {
            let book = if person { self.book_urls.len() } else { 0 };
            required = Some(self.interact.relays().await.len().saturating_add(book));
            for attempt in 0..=2 {
                if attempt > 0 {
                    let pause = Duration::from_secs(1 << attempt);
                    if remaining(deadline) < pause.saturating_add(WRITE_BUDGET) { break; }
                    tokio::time::sleep(pause).await;
                    let wait = remaining(deadline).saturating_sub(WRITE_BUDGET).min(LOOK_BUDGET);
                    if wait.is_zero() {
                        self.interact.connect().await;
                    } else {
                        let _ = tokio::time::timeout(wait, async {
                            self.interact.connect().and_wait(wait).await;
                        }).await;
                    }
                }
                if remaining(deadline).is_zero() { break; }
                let book = async {
                    if person && !self.book_urls.is_empty() { send_output(&self.book, &event).await } else { BTreeSet::new() }
                };
                let (board, book) = tokio::join!(send_output(&self.interact, &event), book);
                taken = board;
                taken.extend(book);
                if !taken.is_empty() { break; }
            }
        }).await;
        let status = if taken.is_empty() { Delivery::Unknown } else { Delivery::Accepted };
        if taken.is_empty() || required.is_none_or(|count| taken.len() < count) {
            self.resend.retain(|item| item.event.id != event.id);
            let now = Instant::now();
            if self.resend.len() >= MAX_RESEND { self.resend.remove(0); }
            self.resend.push(Resend { event, person, taken, tries: 0, next: now.checked_add(RESEND_FIRST).unwrap_or(now) });
        }
        status
    }

    /// One more try for published events some relays lack.
    async fn resend_due(&mut self) {
        let now = Instant::now();
        if !self.resend.iter().any(|item| item.next <= now) { return; }
        let relays: BTreeSet<RelayUrl> = self.interact.relays().await.into_keys().collect();
        self.interact.connect().await;
        if self.resend.iter().any(|item| item.person) { self.book.connect().await; }
        // The whole retry queue shares one write budget. A slow relay must
        // not make a feed call wait for 32 consecutive seven-second writes.
        let deadline = now.checked_add(WRITE_BUDGET);
        let mut kept = Vec::new();
        for mut item in std::mem::take(&mut self.resend) {
            let left = remaining(deadline);
            if item.next <= now && !left.is_zero() {
                let missing: Vec<RelayUrl> = relays.difference(&item.taken).cloned().collect();
                let book: Vec<RelayUrl> = self.book_urls.difference(&item.taken).filter(|_| item.person).cloned().collect();
                let (board, book) = tokio::join!(send_missing(&self.interact, &item.event, missing, left),
                    send_missing(&self.book, &item.event, book, left));
                item.taken.extend(board);
                item.taken.extend(book);
                item.tries = item.tries.saturating_add(1);
                let later = RESEND_FIRST.checked_mul(u32::from(item.tries).saturating_add(1)).unwrap_or(RESEND_FIRST);
                let time = Instant::now();
                item.next = time.checked_add(later).unwrap_or(time);
            }
            let missing = relays.difference(&item.taken).next().is_some()
                || item.person && self.book_urls.difference(&item.taken).next().is_some();
            if item.tries < RESEND_TRIES && missing { kept.push(item); }
        }
        self.resend = kept;
    }

    async fn prepare_reply(key: Key, recipient: String, listing: String, message: Message, ticket: String) -> Response {
        let Some(keys) = keys(&key) else { return error(ErrorCode::BadRequest) };
        let Ok(recipient) = PublicKey::from_hex(&recipient) else { return error(ErrorCode::BadRequest) };
        if recipient == keys.public_key() || !hash(&listing) || !valid_message(&message)
            || ticket.len() != 32 || !ticket.bytes().all(|b| b.is_ascii_hexdigit()) {
            return error(ErrorCode::BadRequest);
        }
        let Ok(body) = serde_json::to_string(&PrivateReply { version: 1, listing, message }) else {
            return error(ErrorCode::BadRequest);
        };
        if body.len() > MAX_REPLY { return error(ErrorCode::BadRequest); }
        let rumor = EventBuilder::new(Kind::PrivateDirectMessage, body).tag(Tag::public_key(recipient)).tag(Tag::identifier(ticket)).finalize_unsigned(keys.public_key());
        let Ok(event) = GiftWrapBuilder::new(recipient, rumor).finalize_async(&keys).await else {
            return error(ErrorCode::BadRequest);
        };
        Response::Prepared { id: event.id.to_hex(), envelope: event.as_json() }
    }

    async fn deliver_reply(client: &Client, recipient: String, event_id: String, envelope: String) -> Response {
        let Ok(event) = Event::from_json(&envelope) else { return error(ErrorCode::BadRequest) };
        let Ok(recipient) = PublicKey::from_hex(&recipient) else { return error(ErrorCode::BadRequest) };
        if event.kind != Kind::GiftWrap || event.id.to_hex() != event_id
            || event.tags.as_slice() != [Tag::public_key(recipient)] || event.verify().is_err() {
            return error(ErrorCode::BadRequest);
        }
        client.connect().and_wait(LOOK_BUDGET).await;
        Response::Sent { status: send(client, &event).await, id: event.id.to_hex() }
    }

    async fn next(&mut self, key: Key, expected: &str, since: u64) -> Response {
        let Some(keys) = keys(&key) else { return error(ErrorCode::BadRequest) };
        let now = Timestamp::now().as_secs();
        let reader = keys.public_key();
        let floor = since.max(now.saturating_sub(REPLY_WINDOW)).saturating_sub(172_800);
        let cursor = self.inbox_before.get(&reader).copied().filter(|(t, _)| *t >= floor);
        let limit = cursor.map_or(64, |(_, cap)| cap);
        let mut filter = Filter::new().kind(Kind::GiftWrap).pubkey(reader)
            .since(Timestamp::from_secs(floor)).limit(limit);
        if let Some((until, _)) = cursor {
            filter = filter.until(Timestamp::from_secs(until));
        }
        self.interact.connect().await;
        // A failed pool read can look like an empty page and reset the cursor,
        // so an intermittent relay would keep us on the newest replies.
        let Some(Replies { events, before }) = completed_page(&self.interact, filter, LOOK_BUDGET, MAX_WRAP).await else {
            return error(ErrorCode::Unavailable);
        };
        for event in events {
            let outer_id = event.id.to_hex();
            if self.delivered.contains(&outer_id) { continue; }
            let Ok(gift) = unwrap_verified_sender(&keys, &event).await else { continue };
            let mut rumor = gift.rumor;
            if rumor.content.len() > MAX_REPLY || gift.sender == keys.public_key() { continue; }
            let Ok(payload) = serde_json::from_str::<PrivateReply>(&rumor.content) else { continue };
            let at = rumor.created_at.as_secs();
            if payload.version != 1 || payload.listing != expected || !valid_message(&payload.message)
                || at < now.saturating_sub(REPLY_WINDOW) || at > now.saturating_add(3600)
            {
                continue;
            }
            // The authenticated rumor ID is stable across rewrapped copies.
            return Response::Incoming {
                id: rumor.id().to_hex(), outer_id, sender: gift.sender.to_hex(), listing: payload.listing,
                created_at: at, message: payload.message,
            };
        }
        // A full page of already seen or irrelevant wraps must not pin the
        // reader to the newest page forever. Return to the head when caught up.
        if let Some(until) = before.and_then(|t| next_page(cursor, t.as_secs(), floor)) {
            if self.inbox_before.len() >= 256 && !self.inbox_before.contains_key(&reader) { self.inbox_before.pop_first(); }
            self.inbox_before.insert(reader,until);
        } else {
            self.inbox_before.remove(&reader);
        }
        Response::Empty
    }

    /// Retire the isolated pool when its directory changes. Recreate it
    /// only on the next explicit backup request, with fresh Tor isolation.
    async fn update_backup_relays(&mut self, relays: Vec<String>) {
        if self.relays != relays {
            self.relays = relays;
            if let Some(old) = self.backup.take() {
                old.shutdown().await;
            }
        }
    }

    /// The client of the copy, made on first use: its own relay
    /// connections, its own Tor circuits, larger events than the board's.
    async fn backup_client(&mut self) -> Client {
        if let Some(client) = &self.backup {
            return client.clone();
        }
        let isolated = self.tor.as_ref().map(fly_tor::SharedTor::isolated);
        let made = backup_client(isolated.as_ref());
        for relay in &self.relays {
            let _ = made.add_relay(relay.as_str()).await;
        }
        self.backup = Some(made.clone());
        made
    }

    async fn backup_read(&mut self, key: &Key, d: &str) -> Response {
        let Some(keys) = keys(key) else { return error(ErrorCode::BadRequest) };
        if !backup_d(d) { return error(ErrorCode::BadRequest); }
        let client = self.backup_client().await;
        client.connect().and_wait(LOOK_BUDGET).await;
        let author = keys.public_key();
        let filter = Filter::new().kind(RECORD_KIND).author(author).identifier(d.to_owned()).limit(10);
        // As the feed: no copy is an answer only when a relay finished its
        // stored events; a pool fetch would take failures for no copy.
        let Some(Replies { events, .. }) = completed_page(&client, filter, FEED_BUDGET_TOR, usize::MAX).await else {
            return error(ErrorCode::Unavailable);
        };
        let now = Timestamp::now().as_secs();
        let mut copies: Vec<BackupCopy> = events.into_iter()
            .filter(|event| backup_event(event, &author, d, now))
            .map(|event| BackupCopy { content: event.content.clone(), created_at: event.created_at.as_secs() })
            .collect();
        copies.sort_by_key(|copy| std::cmp::Reverse(copy.created_at));
        copies.dedup();
        copies.truncate(5);
        Response::Backups { copies }
    }

    async fn backup_write(&mut self, key: &Key, d: &str, content: String, created_at: u64, forget: bool) -> Response {
        let Some(keys) = keys(key) else { return error(ErrorCode::BadRequest) };
        let now = Timestamp::now().as_secs();
        if !backup_d(d) || content.len() > MAX_BACKUP || created_at > now.saturating_add(600) {
            return error(ErrorCode::BadRequest);
        }
        let Ok(tag) = Tag::parse(["d", d]) else { return error(ErrorCode::BadRequest) };
        let Ok(event) = EventBuilder::new(RECORD_KIND, content).tags([tag])
            .custom_created_at(Timestamp::from_secs(created_at)).finalize(&keys) else {
            return error(ErrorCode::BadRequest);
        };
        let client = self.backup_client().await;
        client.connect().and_wait(LOOK_BUDGET).await;
        let status = send(&client, &event).await;
        if forget && status == Delivery::Accepted {
            let coordinate = format!("30078:{}:{d}", keys.public_key().to_hex());
            let tags = [Tag::parse(["a", &coordinate]), Tag::parse(["k", "30078"])];
            if let [Ok(a), Ok(k)] = tags {
                if let Ok(deletion) = EventBuilder::new(Kind::EventDeletion, "").tags([a, k])
                    .custom_created_at(Timestamp::from_secs(created_at)).finalize(&keys) {
                    let _ = send(&client, &deletion).await;
                }
            }
        }
        Response::BackupWritten { status }
    }

    async fn handle(&mut self, request: Request) -> Response {
        if self.config.backup_only && !matches!(request, Request::BackupRead { .. } | Request::BackupWrite { .. }) {
            return error(ErrorCode::Unavailable);
        }
        match request {
            Request::Feed { others, offset } => self.feed(others, offset).await,
            Request::Publish { edit, key, identifier, draft, locale, published_at, previous_created_at, direct_confirmed } => {
                if matches!(self.config.route, Route::Direct) && !direct_confirmed {
                    return error(ErrorCode::DirectConsent);
                }
                self.publish(ListingEdit {edit,key,identifier,draft,locale,published_at,previous:previous_created_at}).await
            }
            Request::PrepareReply { key, recipient, listing, message, ticket } =>
                Self::prepare_reply(key, recipient, listing, message, ticket).await,
            Request::DeliverReply { recipient, event_id, envelope, direct_confirmed } => {
                if matches!(self.config.route, Route::Direct) && !direct_confirmed {
                    return error(ErrorCode::DirectConsent);
                }
                Self::deliver_reply(&self.interact, recipient, event_id, envelope).await
            }
            Request::NextIncoming { key, listing, since } => self.next(key, &listing, since).await,
            Request::Done { id } => {
                if !hash(&id) { return error(ErrorCode::BadRequest); }
                remember_delivery(&mut self.delivered, &mut self.delivery_order, id);
                Response::Empty
            }
            // the copy goes through Tor only, whatever the window asks
            Request::BackupRead { .. } | Request::BackupWrite { .. }
                if !matches!(self.config.route, Route::Tor { .. }) || self.tor.is_none() => error(ErrorCode::Unavailable),
            Request::BackupRead { key, d } => self.backup_read(&key, &d).await,
            Request::BackupWrite { key, d, content, created_at, forget, direct_confirmed: _ } =>
                self.backup_write(&key, &d, content, created_at, forget).await,
        }
    }
}

fn listing_timestamp(edit: Edit, now: u64, previous: Option<u64>) -> Option<u64> {
    match (edit, previous) {
        (Edit::Publish, None) => Some(now),
        (Edit::Extend | Edit::Withdraw, Some(previous)) if previous <= now.saturating_add(5) => {
            let current = now.max(previous.checked_add(1)?);
            if edit == Edit::Withdraw { current.checked_add(1) } else { Some(current) }
        }
        _ => None,
    }
}

// Event::Ord sorts newest first. Bound both each relay and the combined page.
fn insert_recent(events: &mut BTreeSet<Event>, event: Event, filter: &Filter) {
    events.insert(event);
    if events.len() > filter.limit.unwrap_or(usize::MAX) {
        events.pop_last();
    }
}

/// An envelope of a reply is not larger: `MAX_REPLY` sealed twice, with room to spare.
const MAX_WRAP: usize = 32 * 1024;

/// What the relays gave together, and the time before which one of them has more.
struct Replies {
    events: BTreeSet<Event>,
    before: Option<Timestamp>,
}

/// Merge independently completed subscriptions. Only EOSE can establish
/// an empty answer. A refusal or disconnection is not a successful read.
async fn completed_page(client: &Client, filter: Filter, budget: Duration, largest: usize) -> Option<Replies> {
    let mut reads = tokio::task::JoinSet::new();
    for relay in client.relays().await.into_values() {
        reads.spawn(read_relay_feed(relay, filter.clone(), budget, largest));
    }
    let limit = filter.limit.unwrap_or(usize::MAX);
    let mut events = BTreeSet::new();
    let mut before = None;
    let mut completed = false;
    while let Some(result) = reads.join_next().await {
        if let Ok(Some(page)) = result {
            completed = true;
            if page.seen >= limit { before = before.max(page.oldest); }
            // Not cut to the limit again: each page keeps to it, and a relay that
            // answers with fresh junk would push out what an honest one gave.
            events.extend(page.events);
        }
    }
    completed.then_some(Replies { events, before })
}

/// Pages of one relay read in a row when most of them is junk.
const FEED_PAGES: usize = 6;

/// Listings of one author that count, and the marks of sold ones.
const AUTHOR_LISTINGS: usize = 5;
const AUTHOR_SOLD: usize = 20;

/// Which events of a relay count as listings. Only these fill the page: an event
/// that has the work but is no listing, or the sixth of one author, would take the
/// place of a real one and be thrown away afterwards.
struct Countable<'a> {
    coordinate: &'a str,
    others: bool,
    now: u64,
    authors: BTreeMap<String, (usize, usize)>,
}

impl Countable<'_> {
    /// Events are taken newest first.
    fn take(&mut self, event: &Event) -> bool {
        let Some(view) = listing::read(event, self.coordinate, self.now).filter(|view| view.others == self.others) else { return false };
        let (open, sold) = self.authors.entry(view.author).or_default();
        let (count, most) = if view.sold { (sold, AUTHOR_SOLD) } else { (open, AUTHOR_LISTINGS) };
        *count = count.saturating_add(1);
        *count <= most
    }
}

/// The listings of one relay. A page full of events that are no listings of this
/// board, or of one busy author, hides the others behind it: then the page
/// before it is asked for.
async fn read_listings(relay: Relay, mut filter: Filter, coordinate: &str, others: bool, now: u64, budget: Duration) -> Option<Found> {
    let end = Instant::now().checked_add(budget);
    let mut found = BTreeSet::new();
    let mut countable = Countable { coordinate, others, now, authors: BTreeMap::new() };
    for page in 0..FEED_PAGES {
        let Some(Page { events, seen, oldest }) = read_relay_feed(relay.clone(), filter.clone(), remaining(end), MAX_EVENT).await else {
            // the relay said nothing at all, or stopped halfway: what it gave still counts
            return (page > 0).then_some(Found { events: found, whole: false });
        };
        // a relay that gives fewer at a time than asked, and mostly junk, has more too
        let before = found.len();
        for event in events {
            // the second between two pages is asked for twice
            if !found.contains(&event) && countable.take(&event) { insert_recent(&mut found, event, &filter); }
        }
        let junk = seen.saturating_sub(found.len().saturating_sub(before));
        let more = seen >= MAX_FEED || seen >= 100 && junk.saturating_mul(2) > seen;
        let Some(oldest) = oldest.filter(|_| more && found.len() < MAX_FEED) else { return Some(Found { events: found, whole: true }) };
        // a second full of junk is stepped over
        let next = if filter.until == Some(oldest) { oldest.as_secs().checked_sub(1).map(Timestamp::from_secs) } else { Some(oldest) };
        let Some(next) = next else { break };
        filter = filter.until(next);
    }
    // there is more behind the pages read
    Some(Found { events: found, whole: false })
}

/// What a relay gave for one question: the events of a bearable size, how many
/// there were in all, and the time of the oldest one.
struct Page {
    events: BTreeSet<Event>,
    seen: usize,
    oldest: Option<Timestamp>,
}

async fn read_relay_feed(relay: Relay, filter: Filter, budget: Duration, largest: usize) -> Option<Page> {
    use nostr_sdk::relay::RelayNotification;
    let id = SubscriptionId::generate();
    let mut notices = relay.raw_notifications();
    let result = tokio::time::timeout(budget, async {
        // a relay still connecting (a Tor circuit) is waited for within the budget
        relay.wait_for_connection(budget).await;
        if !relay.status().is_connected() { return None; }
        relay.subscribe(filter.clone()).with_id(id.clone()).await.ok()?;
        let mut page = Page { events: BTreeSet::new(), seen: 0, oldest: None };
        loop {
            let message = match notices.recv().await.ok()? {
                RelayNotification::Message { message } => *message,
                RelayNotification::RelayStatus { status: RelayStatus::Terminated | RelayStatus::Banned | RelayStatus::Shutdown } => return None,
                _ => continue,
            };
            match message {
                RelayMessage::EndOfStoredEvents(sub)
                    if sub.as_ref() == &id => {
                        // more than asked for: the oldest of them were let go
                        if filter.limit.is_some_and(|limit| page.seen > limit) {
                            page.oldest = page.events.last().map(|event| event.created_at).or(page.oldest);
                        }
                        return Some(page);
                    }
                RelayMessage::Event { subscription_id, event }
                    if subscription_id.as_ref() == &id => {
                        // a relay that does not keep to `until` would lead back to the top
                        if filter.until.is_some_and(|until| event.created_at > until) { continue; }
                        page.seen = page.seen.saturating_add(1);
                        page.oldest = Some(page.oldest.map_or(event.created_at, |old| old.min(event.created_at)));
                        if largest == usize::MAX || event.as_json().len() <= largest {
                            insert_recent(&mut page.events, event.into_owned(), &filter);
                        }
                    }
                RelayMessage::Closed { subscription_id, .. }
                    if subscription_id.as_ref() == &id => return None,
                _ => {}
            }
        }
    }).await.ok().flatten();
    let _ = tokio::time::timeout(LOOK_BUDGET, relay.unsubscribe(&id)).await;
    result
}

fn feed_filter(route: &Route, coordinate: &str, others: bool, now: u64) -> Filter {
    let filter = Filter::new().kind(listing::KIND).limit(MAX_FEED);
    match route {
        Route::Direct => filter.since(Timestamp::from_secs(now.saturating_sub(WIDE_SECS))),
        Route::Tor { .. } if others => filter.custom_tag(SingleLetterTag::LOWERCASE_T, "grin"),
        Route::Tor { .. } => filter.custom_tag(SingleLetterTag::LOWERCASE_A, coordinate),
    }
}

fn collect_listings(events: impl Iterator<Item = Event>, coordinate: &str, others: bool, now: u64) -> (Vec<Listing>, Vec<Gone>) {
    let mut newest = BTreeMap::<String, Listing>::new();
    for event in events.take(MAX_FEED.saturating_mul(MAX_RELAYS)) {
        let Some(view) = listing::read(&event, coordinate, now) else { continue };
        if view.others != others { continue; }
        if newest.get(&view.id).is_none_or(|current| view.created_at > current.created_at ||
            (view.created_at == current.created_at && view.event_id < current.event_id))
        {
            newest.insert(view.id.clone(), view);
        }
    }
    let (sold, mut items): (Vec<_>, Vec<_>) = newest.into_values().partition(|view| view.sold);
    let mut gone: Vec<_> = sold.into_iter().map(|view| Gone { id: view.id, at: view.created_at }).collect();
    gone.sort_unstable_by_key(|mark| std::cmp::Reverse(mark.at));
    gone.truncate(MAX_FEED);
    items.sort_unstable_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.event_id.cmp(&b.event_id)));
    let mut per_author = BTreeMap::<(String, bool), usize>::new();
    items.retain(|view| {
        // one person, one contact: the newest
        let person = view.category == Some(Category::People);
        let kept = per_author.entry((view.author.clone(), person)).or_default();
        *kept = kept.saturating_add(1);
        *kept <= if person { 1 } else { AUTHOR_LISTINGS }
    });
    items.truncate(MAX_FEED);
    (items, gone)
}

/// The client of the copy of the contact book.
fn backup_client(tor: Option<&fly_tor::SharedTor>) -> Client {
    let mut limits = nostr_sdk::relay::RelayLimits::default();
    limits.messages.max_size = Some(65_536);
    limits.events.max_size = Some(60_000);
    let builder = ClientBuilder::new().relay_limits(limits);
    match tor {
        Some(tor) => builder.websocket_transport(tor_transport::TorWebSocketTransport::new(tor.clone())).build(),
        None => builder.build(),
    }
}

/// A `d` tag of a copy: 32 lowercase hex characters.
fn backup_d(d: &str) -> bool {
    d.len() == 32 && d.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// An event is a copy of ours: its kind, author and only `d` tag,
/// a signature that holds, no time far ahead and no more than its size.
fn backup_event(event: &Event, author: &PublicKey, d: &str, now: u64) -> bool {
    let tags: Vec<_> = event.tags.iter().map(Tag::as_slice).collect();
    event.kind == RECORD_KIND && event.pubkey == *author && event.content.len() <= MAX_BACKUP
        && event.created_at.as_secs() <= now.saturating_add(600)
        && matches!(tags.as_slice(), [[name, value]] if name == "d" && value == d)
        && event.verify().is_ok()
}

fn keys(key: &Key) -> Option<Keys> {
    Some(Keys::new(SecretKey::from_slice(&key.0).ok()?))
}

fn hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_message(message: &Message) -> bool {
    !message.text.trim().is_empty() && message.text.len() <= MAX_REPLY_BYTES && match message.kind {
        MessageKind::Text => !listing::has_wallet_reference(&message.text) &&
            !listing::has_wallet_reference(&listing::display(&message.text, 3000)),
        MessageKind::ContactCard => message.text.starts_with("grinsight:contact?"),
        MessageKind::GlauxOffer => fly_paycore_board_pipe::board_invite_format(&message.text),
    }
}

fn remaining(deadline: Option<Instant>) -> Duration {
    deadline.map_or(Duration::ZERO, |at| at.saturating_duration_since(Instant::now()))
}

fn first_deadline(end: Option<Instant>, withdrawal: bool) -> Option<Instant> {
    if withdrawal { end.and_then(|at| at.checked_sub(WRITE_BUDGET)) } else { end }
}

#[test]
fn withdrawal_preserves_time_for_the_listing() {
    let now = Instant::now();
    let end = now.checked_add(PUBLISH_BUDGET);
    assert_eq!(first_deadline(end, true), now.checked_add(PUBLISH_BUDGET - WRITE_BUDGET));
    assert_eq!(first_deadline(end, false), end);
    assert!(remaining(Some(now)).is_zero());
    assert!(remaining(None).is_zero());
}

/// The relays that took an event.
fn acknowledged(output: SendEventOutput) -> BTreeSet<RelayUrl> {
    output.success.into_iter()
        .filter_map(|(url, status)| status.is_ack().then_some(url)).collect()
}

async fn send_output(client: &Client, event: &Event) -> BTreeSet<RelayUrl> {
    match tokio::time::timeout(WRITE_BUDGET, client.send_event(event)).await {
        Ok(Ok(output)) if output.value == event.id => acknowledged(output),
        _ => BTreeSet::new(),
    }
}

/// The event once more, to those relays that lack it.
async fn send_missing(client: &Client, event: &Event, missing: Vec<RelayUrl>, left: Duration) -> BTreeSet<RelayUrl> {
    if missing.is_empty() { return BTreeSet::new(); }
    match tokio::time::timeout(left, client.send_event(event).to(missing)).await {
        Ok(Ok(output)) if output.value == event.id => acknowledged(output),
        _ => BTreeSet::new(),
    }
}

/// A published event, the relays that took it, and its next try.
struct Resend {
    event: Event,
    /// A published contact: the relays of the book want it too.
    person: bool,
    taken: BTreeSet<RelayUrl>,
    tries: u8,
    next: Instant,
}

const RESEND_FIRST: Duration = Duration::from_secs(120);
const RESEND_TRIES: u8 = 8;
const MAX_RESEND: usize = 32;

async fn send(client: &Client, event: &Event) -> Delivery {
    if send_output(client, event).await.is_empty() { Delivery::Unknown } else { Delivery::Accepted }
}

fn main() -> ExitCode {
    #[cfg(feature = "loopback-test")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--check-test-route")) {
        println!("board-test-loopback-only");
        return ExitCode::SUCCESS;
    }
    if std::env::args_os().nth(1).is_some() {
        return ExitCode::from(2);
    }
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(2).build() else {
        return ExitCode::from(2);
    };
    let result = fly_paycore_board_pipe::serve(
        &mut std::io::stdin().lock(), &mut std::io::stdout().lock(),
        |config| runtime.block_on(Board::start(config)),
        |state, request| runtime.block_on(state.handle(request)),
    );
    if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::from(2) }
}
