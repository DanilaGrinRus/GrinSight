//! Classifieds profile state. Wallet keys never enter the classifieds pipe.
mod transfer;
pub(crate) use transfer::BoardSnapshot;

use fly_paycore_clock::LocalClock;
use crate::board_identity;
use crate::connection::{local_seconds as now, Way, DEFAULT_RELAYS};
use crate::module_file::{ModuleDirectGrant, ModuleFile};
use crate::profile::{hex, Secrets};
use crate::session::{HostBridge, Places};
use crate::{bad_params, fail, HostFail};
use fly_paycore_board_pipe::{
    listing_body_limit, listing_words, Config, Delivery, Draft, Edit, ErrorCode, FeedState, Key, Listing, Message, MessageKind, PipeBoard,
    Request, Response, Route, Starting, MAX_FEED, PAGE_SIZE,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const MAX_ACTIVE: usize = 20;
const MAX_ARCHIVE: usize = 100;
const MAX_FAVORITES: usize = 100;
const MAX_BOOKMARKS: usize = 100;
const MAX_HIDDEN: usize = 1000;
const MAX_MESSAGES: usize = 100;
/// The room for all conversations under the owner's listings, as it is written: the
/// file they lie in must never grow past what can be written ([`MAX_STORE`]).
const MAX_THREADS_TEXT: usize = 8 * 1024 * 1024;
/// The fields of a message beside its text.
const MESSAGE_FIELDS: usize = 220;
const MAX_RETIRED_REPLIES: usize = 4096;
const MAX_THREADS: usize = 50;
// Above the automatic limit each new thread needs the owner's consent.
const MAX_REQUESTS: usize = 64;
/// Threads and requests of one listing together: a transfer refuses more.
const MAX_ADMITTED: usize = MAX_THREADS + MAX_REQUESTS;
/// The most threads the owner can let in. Below [`MAX_ADMITTED`], so that some
/// places are always left for new requests.
const MAX_OPEN: usize = 100;
/// Senders the owner turned away for good, for one listing. Beyond it the first goes.
const MAX_BLOCKED: usize = 256;
const MAX_STORE: usize = 16 * 1024 * 1024;
const INBOX_POLL: Duration = Duration::from_secs(8);
const INBOX_QUIET: Duration = Duration::from_secs(30);
const FEED_POLL: Duration = Duration::from_secs(45);
const FEED_RETRY: Duration = Duration::from_secs(10);
const RESTART: Duration = Duration::from_secs(10);
/// The longest pause before a failed board process is started again.
const LONGEST_RESTART: Duration = Duration::from_secs(120);
const DOMAIN: &[u8] = b"GrinSight classifieds v1";
/// An own contact is renewed when it has less than this left.
const RENEW_AHEAD: u64 = 3 * 24 * 3600;
/// And tried at most this often, whatever the answer was.
const RENEW_EVERY: Duration = Duration::from_secs(3600);

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    enabled: bool,
    // Preserve the old field for readers of this snapshot format, but never
    // grant network access from it.
    #[serde(default, rename = "direct_allowed", deserialize_with = "crate::module_file::discard_legacy_grant")]
    _legacy_direct_allowed: bool,
    own: BTreeMap<String, Own>,
    favorites: BTreeMap<String, Favorite>,
    // Local snapshots only. The older favorites map owns the actual conversation keys.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    bookmarks: BTreeMap<String, Listing>,
    hidden: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    photo_host: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    auto_photos: bool,
    // The visible history already covers live IDs. Keep only IDs evicted
    // during the relay replay window, in the same encrypted snapshot.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    retired_replies: BTreeMap<String, u64>,
    /// Contacts taken from a person of the address book, by the key
    /// of the contact. Not written while empty: a file without it reads as before.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    links: BTreeMap<String, Link>,
    /// The copy of the contact book on Nostr. Not written while it
    /// was never switched on.
    #[serde(default, skip_serializing_if = "BackupState::untouched")]
    backup: BackupState,
    /// Reply keys the owner confirmed for a direct connection, see
    /// `direct_inbox`. Not written while empty: a file without it reads as before.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    direct_inbox: BTreeSet<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BackupState {
    enabled: bool,
    /// The number of the last copy written, and its time on the relays.
    seq: u64,
    created: u64,
    /// A hash of the cards last written: a copy is written again only
    /// when the book changed.
    written: String,
    /// Switched off, and the last copy not yet replaced by an empty one.
    #[serde(default)]
    forget: bool,
    /// When a changed book is to be written, in unix seconds; 0 for none.
    #[serde(default)]
    due: u64,
}

impl BackupState {
    fn untouched(&self) -> bool { !self.enabled && !self.forget && self.seq == 0 }

    fn wants_write(&self, forget: bool) -> bool {
        if forget { self.forget && !self.enabled } else { self.enabled && !self.forget }
    }

    fn wants_job(&self, job: &Job) -> bool {
        match job {
            // An explicit lookup is allowed even if automatic backups are off.
            Job::BackupRead(BackupRead::Offer) => true,
            Job::BackupRead(BackupRead::Merge { .. }) => self.wants_write(false),
            Job::BackupWrite { forget, .. } => self.wants_write(*forget),
            _ => false,
        }
    }
}

/// A changed book is written after a random wait of one to six
/// hours, so that the time of a copy does not follow the conversation that
/// changed the book.
const BACKUP_WAIT_MIN: u64 = 3600;
const BACKUP_WAIT_SPREAD: u64 = 5 * 3600;

/// What a read of the copies is for.
enum BackupRead {
    /// The owner looks for a copy: its cards the book lacks are offered.
    Offer,
    /// A copy is about to be written: the cards of the book, to be joined
    /// with those of the newest copy, and their hash.
    Merge { cards: Vec<crate::backup::Card>, hash: String },
}

/// The copy as the window sees it.
#[derive(Default)]
struct BackupView {
    state: &'static str,
    /// Cards of the newest copy that the book lacks, and when it was written.
    found: Vec<crate::backup::Card>,
    found_at: u64,
    /// Looked at the relays once this session, before anything is written.
    looked: bool,
    /// The highest number of a copy seen this session: an older answer is
    /// a relay's failure, not the copy.
    seen_seq: u64,
    /// A copy this build cannot open: nothing is written over it.
    unreadable: bool,
    /// The last failure: the next try waits ten minutes.
    tried: Option<Instant>,
    /// When the queued job was queued: given up after ten minutes.
    queued_at: Option<Instant>,
    /// The cards of the book as the window last told them, and their hash.
    cards: Option<(Vec<crate::backup::Card>, String)>,
}

/// The person of the address book a contact came from, and the name
/// last offered from there, so that a refused name is not offered again.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Link {
    listing: String,
    #[serde(default)]
    offered: String,
}

/// The most contacts followed on the board.
const MAX_LINKS: usize = 200;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Own {
    draft: Draft,
    view: Listing,
    key: Key,
    locale: String,
    published_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publication_token: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    publication_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_change: Option<Edit>,
    archived: bool,
    notifications: bool,
    threads: BTreeMap<String, Vec<Chat>>,
    // Pending replies are encrypted with the listing. A new one may take the
    // place of an older one here, never of a conversation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    waiting: Vec<(String, Chat)>,
    /// Kept for earlier versions and the transfer; the window is told the
    /// present state, see `requests_full`.
    #[serde(default)]
    overflow: bool,
    /// Keys whose messages are not taken any more, the first blocked first. A
    /// person has another key under every listing, and can make a new one. Not
    /// written while empty: 0.6.6 does not read a file that has it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    blocked: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Favorite {
    view: Listing,
    key: Key,
    messages: Vec<Chat>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Chat {
    id: String,
    kind: MessageKind,
    text: String,
    incoming: bool,
    created_at: u64,
    delivery: Option<Delivery>,
    // Stored only in the encrypted board snapshot while relay acceptance is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry_envelope: Option<String>,
    #[serde(default)]
    reviewed: bool,
    /// The card of this message was taken into the contacts; a declined one is
    /// only `reviewed`. Not written while false: a version before 0.6.4 does
    /// not read a file that has it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    accepted: bool,
    /// An incoming message the owner has not had on screen yet. Not
    /// written while false, so a file with every message seen reads as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unseen: bool,
}

impl Chat {
    /// Its size in the file: quotes and control characters take more there than in the text.
    fn weight(&self) -> usize {
        serde_json::to_string(&self.text).map_or(usize::MAX, |text| text.len())
            .saturating_add(self.retry_envelope.as_ref().map_or(0, String::len)).saturating_add(MESSAGE_FIELDS)
    }
}

/// Incoming messages not yet on screen.
fn unseen(messages: &[Chat]) -> usize {
    messages.iter().filter(|message| message.incoming && message.unseen).count()
}

/// The owner wrote here, or let in or answered something of it.
fn answered(messages: &[Chat]) -> bool {
    messages.iter().any(|message| !message.incoming || message.reviewed)
}

/// The owner's word was for the conversation, not for the message that went.
fn keep_let_in(messages: &mut [Chat]) {
    if answered(messages) { return; }
    if let Some(next) = messages.iter_mut().find(|m| m.kind == MessageKind::Text) { next.reviewed = true; }
}

/// Remembers a message that is gone, so that a relay does not bring it back.
fn retire(replies: &mut BTreeMap<String, u64>, id: String, at: u64) {
    if replies.len() >= MAX_RETIRED_REPLIES {
        let oldest = replies.iter().min_by_key(|(_, at)| **at).map(|(id, _)| id.clone());
        if let Some(id) = oldest { replies.remove(&id); }
    }
    replies.insert(id, at);
}

impl Own {
    fn request_room(&self) -> usize {
        // More conversations than now are let in can come from 0.6.6. A few who
        // write still get a place, so that the owner can see that somebody waits.
        MAX_REQUESTS.min(MAX_ADMITTED.saturating_sub(self.threads.len())).max(8)
    }

    fn requests_full(&self) -> bool { self.waiting.len() >= self.request_room() }

    /// Adds a request; `false` if it has no place. In a full list the sender
    /// with the most requests loses the oldest one, so that one sender cannot
    /// push out the others.
    fn add_request(&mut self, sender: &str, mut message: Chat) -> bool {
        // the sender sets the time: one in the future would stay the newest
        message.created_at = message.created_at.min(now());
        let id = message.id.clone();
        self.waiting.push((sender.to_owned(), message));
        let mut kept = true;
        while self.waiting.len() > self.request_room() {
            let Some(at) = self.first_to_go() else { break };
            let (_, gone) = self.waiting.remove(at);
            kept &= gone.id != id;
        }
        self.overflow = self.requests_full();
        kept
    }

    fn first_to_go(&self) -> Option<usize> {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for (sender, _) in &self.waiting {
            let count = counts.entry(sender.as_str()).or_default();
            *count = count.saturating_add(1);
        }
        self.waiting.iter().enumerate()
            .min_by_key(|(_, (sender, m))| (std::cmp::Reverse(counts.get(sender.as_str()).copied()), m.created_at))
            .map(|(at, _)| at)
    }

    fn take_requests(&mut self, sender: &str) -> Vec<Chat> {
        let (taken, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waiting)
            .into_iter().partition(|(key, _)| key == sender);
        self.waiting = rest;
        self.overflow &= taken.is_empty();
        taken.into_iter().map(|(_, m)| m).collect()
    }

    /// The request the owner can let in now. With all places taken nobody is,
    /// until the owner lets a conversation go: none is removed by itself.
    fn next_request(&self) -> Option<&(String, Chat)> {
        self.waiting.first().filter(|_| !self.crowded())
    }

    fn block(&mut self, sender: &str) {
        self.blocked.retain(|key| key != sender);
        if self.blocked.len() >= MAX_BLOCKED { self.blocked.remove(0); }
        self.blocked.push(sender.to_owned());
    }

    fn crowded(&self) -> bool { self.excess() > 0 }

    /// How many conversations have to go before one more is let in.
    fn excess(&self) -> usize { self.threads.len().saturating_add(1).saturating_sub(MAX_OPEN) }

    fn retryable_publication(&self, time: u64) -> bool {
        (self.publication_pending || self.view.event_id.is_empty())
            && self.pending_change.is_none() && !self.archived && !self.view.sold
            && self.published_at.saturating_add(fly_paycore_board_pipe::LISTING_SECS) > time
    }

    /// Counted only where the owner wants to hear of replies.
    fn unseen(&self) -> usize {
        if !self.notifications { return 0; }
        self.threads.values().map(|messages| unseen(messages)).sum::<usize>().saturating_add(self.waiting.len())
    }
}

impl Saved {
    /// Lets the oldest messages of strangers go until the text of all
    /// conversations under the owner's listings fits `limit`, first in the
    /// conversations the owner never answered. They are remembered as retired,
    /// so that a relay does not bring them back.
    fn trim_threads(&mut self, limit: usize, cutoff: u64) {
        // those who wait to be let in lie in the same file, and cannot push out all the rest
        let waiting = self.own.values().flat_map(|own| &own.waiting).map(|(_, m)| m.weight())
            .fold(0, usize::saturating_add).min(limit / 2);
        let mut size: usize = self.own.values().flat_map(|own| own.threads.values()).flatten()
            .map(Chat::weight).fold(waiting, usize::saturating_add);
        if size <= limit { return; }
        let mut old: Vec<(bool, u64, String, usize)> = self.own.values().flat_map(|own| own.threads.values())
            .flat_map(|rows| {
                let answered = answered(rows);
                rows.iter().filter(|m| m.incoming).map(move |m| (answered, m.created_at, m.id.clone(), m.weight()))
            }).collect();
        old.sort_unstable();
        let mut gone = BTreeSet::new();
        for (_, at, id, len) in old {
            if size <= limit { break; }
            size = size.saturating_sub(len);
            if at >= cutoff && self.retired_replies.len() < MAX_RETIRED_REPLIES { self.retired_replies.insert(id.clone(), at); }
            gone.insert(id);
        }
        for messages in self.own.values_mut().flat_map(|own| own.threads.values_mut()) {
            let let_in = answered(messages);
            messages.retain(|m| !gone.contains(&m.id));
            if let_in { keep_let_in(messages); }
        }
    }

    fn unseen(&self) -> usize {
        let own: usize = self.own.values().map(Own::unseen).sum();
        let favorites: usize = self.favorites.values().map(|item| unseen(&item.messages)).sum();
        own.saturating_add(favorites)
    }
}

#[derive(Clone, Serialize)]
struct Activity {
    id: String,
    action: &'static str,
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    ticket: Option<String>,
}

enum Job {
    BackupRead(BackupRead),
    // Consume the pending reply without applying it after a change of mind.
    RetiredBackupRead,
    BackupWrite { seq: u64, created: u64, hash: String, forget: bool },
    Feed { others: bool, first: bool },
    Edit { id: String, edit: Edit },
    PrepareReply { id: String, thread: String, message: Message, ticket: String, direct_confirmed: bool },
    DeliverReply { id: String, thread: String, event_id: String, ticket: String },
    Inbox { id: String },
    Done,
}

/// What the board process has been through, for the owner to see
/// when the feed does not come: nothing of the listings or keys in it.
#[derive(Default)]
struct Diag {
    restarts: u32,
    /// Failures in a row: the process did not start, did not become ready,
    /// or stopped by itself before it had worked for five minutes.
    failures: u32,
    ready_since: Option<Instant>,
    pauses: u32,
    last_pause: &'static str,
    job_since: Option<Instant>,
    feed: Option<(Instant, String)>,
}

fn job_name(job: &Job) -> &'static str {
    match job {
        Job::Feed { .. } => "feed",
        Job::Edit { .. } => "edit",
        Job::PrepareReply { .. } | Job::DeliverReply { .. } => "reply",
        Job::Inbox { .. } => "inbox",
        Job::Done => "done",
        Job::BackupRead(_) | Job::RetiredBackupRead | Job::BackupWrite { .. } => "backup",
    }
}

enum Process {
    Off,
    Starting(Starting),
    Ready(PipeBoard),
    Failed(Instant),
}

pub(super) struct Service {
    clock: LocalClock,
    tor: crate::chain::TorSwitch,
    network: crate::profile::Network,
    program: Option<PathBuf>,
    profile: PathBuf,
    relays: Vec<String>,
    file: Option<ModuleFile>,
    hidden_titles: Option<ModuleFile>,
    direct_grant: ModuleDirectGrant,
    direct_address: ModuleDirectGrant,
    direct_only: ModuleDirectGrant,
    witness: Option<[u8; 16]>,
    saved: Saved,
    damaged: bool,
    process: Process,
    active_config: Option<Config>,
    in_flight: Option<Job>,
    queued: Option<(Job, Request)>,
    pending_done: VecDeque<String>,
    activity: Option<Activity>,
    /// The question being answered: the listing, the person, their card. Not
    /// kept: after a start the question is simply asked again.
    answering: Option<(String, String, String)>,
    feed: [Vec<Listing>; 2],
    feeds: feed::Feeds,
    feed_read: [Option<bool>; 2],
    next_feed: [Instant; 2],
    wanted_feed: [bool; 2],
    page: Option<(bool, usize)>,
    selected_scope: bool,
    inbox_cursors: [usize; 3],
    inbox_slot: usize,
    next_inbox: Instant,
    /// Listings asked for in a row that had no mail.
    inbox_empty: usize,
    last_background_was_inbox: bool,
    diag: Diag,
    next_renew: Instant,
    /// The keys of the copy, from the seed; never written anywhere.
    backup_keys: Option<crate::backup::Keys>,
    /// The key of the published contact, from the seed too.
    contact_key: Option<Key>,
    backup_queued: Option<(Job, Request)>,
    backup: BackupView,
}

/// The own published contact that has less than three days left:
/// not withdrawn, sent once already, not waiting for a publication.
// The encrypted snapshot can also contain a card from a test board.
// Require its signed event on the current board before automatic renewal.
// A renewal that was cut short, or that no relay answered, is due again.
fn renewal_due(own: &BTreeMap<String, Own>, feed: &[Listing], time: u64, confirmed: impl Fn(&str) -> bool) -> Option<String> {
    let again = |entry: &Own| entry.pending_change == Some(Edit::Extend);
    own.iter().find(|(id, entry)| confirmed(id) && entry.draft.category == fly_paycore_board_pipe::Category::People
        && !entry.archived && (again(entry) || !entry.publication_pending && entry.pending_change.is_none()) && !entry.view.event_id.is_empty()
        && entry.view.expires_at > time && entry.view.expires_at.saturating_sub(time) < RENEW_AHEAD
        && feed.iter().any(|item| !item.others && item.id == entry.view.id
            && item.author == entry.view.author && (again(entry) || item.event_id == entry.view.event_id)
            && item.category == Some(fly_paycore_board_pipe::Category::People) && !item.sold))
        .map(|(id, _)| id.clone())
}

/// The contacts of the wallet by key: the name and the address.
pub(super) fn contact_names(list: &Value) -> BTreeMap<String, (String, Option<String>)> {
    list.get("contacts").and_then(Value::as_array).into_iter().flatten().filter_map(|contact| {
        let key = contact.get("key").and_then(Value::as_str)?;
        let name = contact.get("name").and_then(Value::as_str).unwrap_or_default();
        let address = contact.get("address").and_then(Value::as_str).filter(|a| !a.is_empty()).map(str::to_owned);
        Some((key.to_owned(), (name.to_owned(), address)))
    }).collect()
}

/// Whether another contact already goes by a name that reads the same.
pub(super) fn taken_by_another(names: &BTreeMap<String, (String, Option<String>)>, key: &str, name: &str) -> bool {
    let wanted = crate::board_contact::name_as_read(name);
    names.iter().any(|(other, (taken, _))| other != key && crate::board_contact::name_as_read(taken) == wanted)
}

pub(super) fn directory(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("board-{}", hex(instance)))
}

pub(super) fn settings(places: &Places, secrets: &Secrets) -> std::io::Result<ModuleFile> {
    ModuleFile::new(directory(&places.profile, &secrets.instance), &secrets.root, DOMAIN, MAX_STORE)
}

/// A new profile starts with the board on. Never overwrite an existing
/// directory or change the saved choice of an older profile. Direct grants,
/// the publishing key and contact backups remain separate: without Tor the
/// board still asks before it shows this device's address.
pub(super) fn initialize_new(file: ModuleFile) -> std::io::Result<()> {
    crate::session::create_directory(file.directory(), false)?;
    file.save(&Saved { enabled: true, ..Saved::default() })
}

pub(super) fn hash_bytes(text: &str) -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    ::hex::decode_to_slice(text, &mut bytes).ok()?;
    Some(bytes)
}

pub(super) fn module_error(name: &'static str) -> HostFail { fail(-32055, name, "") }

fn text<'a>(p: &'a Value, name: &str) -> Result<&'a str, HostFail> {
    p.get(name).and_then(Value::as_str).ok_or_else(|| bad_params(name))
}

fn flag(p: &Value, name: &str) -> bool {
    p.get(name).and_then(Value::as_bool) == Some(true)
}

fn field(p: &Value, name: &str) -> Option<bool> { p.get(name).and_then(Value::as_bool) }

/// A listing as the window gets it: the author's words alone. What is saved
/// and what is published keep the warning.
fn shown(listing: &Listing) -> Listing {
    let mut shown = listing.clone();
    shown.text = listing_words(&listing.text).to_owned();
    shown
}

fn as_shown<S: serde::Serializer>(listing: &&Listing, to: S) -> Result<S::Ok, S::Error> {
    shown(listing).serialize(to)
}

#[derive(Serialize)]
struct DialogRow<'a> {
    #[serde(flatten, serialize_with = "as_shown")]
    listing: &'a Listing,
    own: bool,
    unseen: usize,
    archived: bool,
}

#[derive(Serialize)]
struct FeedRow<'a> {
    #[serde(flatten, serialize_with = "as_shown")]
    listing: &'a Listing,
    #[serde(skip_serializing_if = "Option::is_none")]
    bookmarked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expired: Option<bool>,
}

fn feed_slot<T>(slots: &mut [T; 2], others: bool) -> &mut T {
    let [native, external] = slots;
    if others { external } else { native }
}

fn page_offset(p: &Value) -> usize {
    p.get("offset").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok()).unwrap_or_default()
}

fn route_name(config: &Option<Config>) -> &'static str {
    match config.as_ref().map(|config| &config.route) {
        Some(Route::Tor { .. }) => "tor",
        Some(Route::Direct) => "direct",
        None => "offline",
    }
}

/// Characters that are never drawn: they change direction, hide, join, tag
/// or break text, so what is seen is not what is there. The one list for
/// every text filter of the host; not weaker than `fly-safe-display`.
pub(crate) fn never_drawn(c: char) -> bool {
    matches!(c,
        '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
        | '\u{fff9}'..='\u{fffb}'
        | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0000}'..='\u{e007f}')
}

pub(super) fn tag_room(text: &str) -> String {
    text.chars()
        .filter(|&c| !c.is_control() || c == '\n')
        .filter(|&c| !never_drawn(c))
        .collect()
}

fn public_reference(raw: &str) -> bool {
    fly_paycore_board_pipe::has_wallet_reference(raw)
}

// Only for the host's own previously issued invitation in encrypted history.
// A retry can contain a previously disclosed IP. Never reuse one after a
// change of destination or a switch to I2P-only mode.
fn same_glaux_destination(wire: &str, status: &Value) -> bool {
    let Some((_, body)) = wire.split_once(':') else { return false };
    let Ok(card) = serde_json::from_str::<Value>(body) else { return false };
    let address = |key: &str| status.get(key).and_then(Value::as_str).filter(|v| !v.is_empty());
    let ip = address("advertise");
    let i2p = address("i2p");
    (ip.is_some() || i2p.is_some())
        && card.pointer("/invite/contact/endpoint").and_then(Value::as_str) == ip
        && card.pointer("/invite/contact/i2p").and_then(Value::as_str) == i2p
        && (status["route"] != "i2p" || (ip.is_none() && wire.starts_with("glaux5:")))
}

// The lifetime starts when the invitation was signed, before the relay send.
fn live_board_invitation(text: &str, time: u64) -> bool {
    text.strip_prefix("glaux3:").or_else(|| text.strip_prefix("glaux4:")).or_else(|| text.strip_prefix("glaux5:"))
        .and_then(|body| serde_json::from_str::<Value>(body).ok())
        .and_then(|card| card.pointer("/invite/expires").and_then(Value::as_u64))
        .is_some_and(|expires| expires > time)
}

/// The name every published contact is kept under.
const CONTACT: &str = "contact";

fn secret_key() -> Result<(Key, String), HostFail> {
    with_author(Key(*crate::random::<32>()?))
}

/// The key and its public half, as a listing names its author.
fn with_author(key: Key) -> Result<(Key, String), HostFail> {
    use grin_util::secp::{key::{PublicKey, SecretKey}, Secp256k1};
    let secp = Secp256k1::new();
    let mut secret = SecretKey::from_slice(&secp, &key.0).map_err(|_| module_error("board_key"))?;
    let public = PublicKey::from_secret_key(&secp, &secret);
    // The legacy secp library exposes its key buffer and does not wipe it.
    use zeroize::Zeroize;
    secret.0.zeroize();
    let public = public.map_err(|_| module_error("board_key"))?;
    let public = public.serialize_vec(&secp, true);
    let x = public.get(1..33).ok_or_else(|| module_error("board_key"))?;
    let author = hex(x);
    Ok((key, author))
}

fn listing_id(public: &str, identifier: &str) -> Result<String, HostFail> {
    let wire = serde_json::to_vec(&[public, identifier]).map_err(|_| module_error("board_key"))?;
    Ok(hex(&Sha256::digest(wire)))
}

fn helper() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let directory = executable.parent()?;
    ["fly-board", "grinsight-board", "libfly_board.so"].into_iter()
        .map(|name| directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
        .find(|path| path.is_file())
}

pub(super) fn through_bridge(bridge: &mut HostBridge, method: &str, params: Value) -> Result<Value, HostFail> {
    let request = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
    let result: Value = serde_json::from_str(&bridge.call(&request)).map_err(|_| module_error("board_wallet"))?;
    if let Some(done) = result.get("result") { return Ok(done.clone()); }
    // the owner can do something about this one (ADR-079)
    Err(if bridge.core().may_receive().is_err() && result.pointer("/error/code").and_then(Value::as_i64) == Some(-32026) { words_first() }
        else { module_error("board_wallet") })
}

fn words_first() -> HostFail { fail(-32026, "words_first", "") }

fn own_reference(bridge: &mut HostBridge, fields: &[&str]) -> Result<bool, HostFail> {
    if fields.iter().any(|field| public_reference(&tag_room(field))) { return Ok(true); }
    let identity = through_bridge(bridge, "paycore.identity.get", json!({}))?;
    // Only compared with, and shown to nobody: also before the words are written down.
    let address = hex::encode(bridge.core().receive_address().map_err(|_| module_error("board_wallet"))?);
    let own: Vec<_> = [identity.get("public").and_then(Value::as_str), Some(address.as_str())].into_iter().flatten().collect();
    Ok(fields.iter().any(|field| {
        let field = tag_room(field).to_ascii_lowercase();
        own.iter().any(|value| field.contains(value))
    }))
}

impl Service {
    #[cfg(test)]
    pub(super) fn new(places: &Places, secrets: &Secrets) -> Self {
        Self::with_witness(places, secrets, crate::module_file::RouteWitnesses::load(places, secrets).board)
    }

    pub(super) fn with_witness(places: &Places, secrets: &Secrets, witness: Option<[u8; 16]>) -> Self {
        let file = settings(places, secrets).ok();
        let loaded = file.as_ref().and_then(|file| file.load::<Saved>().ok());
        // Older board readers reject unknown fields. Keep optional labels
        // separate, under a distinct key, and read them only on user action.
        let hidden_titles = file.as_ref().and_then(|file| ModuleFile::new(
            file.directory().join("hidden-names"), &secrets.root,
            b"GrinSight hidden board authors v1", 1024 * 1024,
        ).ok());
        let legacy = places.tor.route().filter(|r| {
            r.board_choice.is_none() && loaded.as_ref().is_some_and(|s| s.enabled)
                && r.way != Way::Pending && !r.board_forced_tor()
        });
        let direct_grant = ModuleDirectGrant::new(
            crate::session::guard_path(places, &secrets.instance),
            "board-direct", &secrets.root, b"GrinSight board direct grant v1",
        ).retain_if(legacy.as_ref().is_some_and(|r| r.way == Way::Direct));
        let direct_address = ModuleDirectGrant::new(
            crate::session::guard_path(places, &secrets.instance),
            "board-direct-address", &secrets.root, b"GrinSight board direct address grant v1",
        ).retain_if(legacy.as_ref().is_some_and(|r| r.way.uses_tor() && r.board_direct()));
        let direct_only = ModuleDirectGrant::new(
            crate::session::guard_path(places, &secrets.instance),
            "board-direct-only", &secrets.root, b"GrinSight board independent route v1",
        ).retain_if(legacy.is_some());
        let damaged = loaded.is_none();
        let time = places.clock.now();
        let feeds = feed::Feeds::new(file.as_ref(), &secrets.root, places.clock.clone());
        let relays: BTreeSet<String> = match &places.nostr {
            Some(nostr) => nostr.launcher.chat_relay.lines().chain(nostr.launcher.relay.lines())
                .chain(DEFAULT_RELAYS.lines()).map(str::to_owned).collect(),
            None => DEFAULT_RELAYS.lines().map(str::to_owned).collect(),
        };
        let mut service = Self {
            clock: places.clock.clone(),
            tor: places.tor.clone(), network: secrets.network, program: helper(), profile: places.profile.clone(),
            witness,
            relays: relays.into_iter().collect(), file, hidden_titles, direct_grant, direct_address, direct_only,
            saved: loaded.unwrap_or_default(), damaged, process: Process::Off, active_config: None,
            in_flight: None, queued: None, pending_done: VecDeque::new(), activity: None, answering: None,
            feed: [Vec::new(), Vec::new()], feeds, feed_read: [None; 2], next_feed: [time; 2], wanted_feed: [false; 2],
            page: None, selected_scope: false, inbox_cursors: [0; 3], inbox_slot: 0, next_inbox: time, inbox_empty: 0,
            last_background_was_inbox: false, diag: Diag::default(), next_renew: time,
            contact_key: crate::backup::contact_secret(&secrets.seed, secrets.network).map(|key| Key(*key)),
            backup_keys: crate::backup::derive(&secrets.seed, secrets.network), backup_queued: None,
            backup: BackupView::default(),
        };
        if service.enabled() { service.feed = service.feeds.load(); } else { service.feeds.clear(); }
        service
    }

    fn empty_feed(&mut self) {
        for rows in &mut self.feed { rows.clear(); }
        self.feeds.clear();
    }

    fn store(&mut self, saved: Saved) -> Result<(), HostFail> {
        if self.damaged { return Err(module_error("board_storage")); }
        self.file.as_ref().ok_or_else(|| module_error("board_storage"))?.save(&saved)
            .map_err(|_| module_error("board_storage"))?;
        self.saved = saved;
        Ok(())
    }

    // The existing grant for Tor-off never authorizes the mixed Address
    // profile, including an individual route derived from that profile.
    fn enabled(&self) -> bool {
        use crate::connection::ServiceRoute;
        self.tor.service_choice(|r| r.board_choice)
            .map_or(self.saved.enabled, |m| m.effective(self.witness) != ServiceRoute::Off)
    }

    fn direct_allowed(&self, route: &crate::connection::Route) -> bool {
        if route.way == Way::Pending || route.board_forced_tor() { return false; }
        if let Some(choice) = route.board_choice {
            return !self.damaged && choice.effective(self.witness) == crate::connection::ServiceRoute::Direct;
        }
        self.direct_only.allowed() || (route.board_direct() && if route.way == Way::Direct {
            self.direct_grant.allowed()
        } else {
            self.direct_address.allowed()
        })
    }

    fn config(&self) -> Option<Config> {
        let enabled = self.enabled();
        if self.damaged || !(enabled || self.backup_wanted()) || self.program.is_none() { return None; }
        let route = self.tor.route()?;
        let route = match route.way {
            Way::Pending => return None,
            _ if enabled && self.direct_allowed(&route) => Route::Direct,
            _ if enabled && route.board_direct() => return None,
            way if way.uses_tor() => Route::Tor { bridges: route.bridges },
            _ => return None,
        };
        let direct_relays = board_identity::direct_relays();
        if route == Route::Direct && direct_relays.is_empty() { return None; }
        let chat: BTreeSet<String> = match crate::saved_relay_preferences(&self.profile) {
            Some(preferences) => preferences.relay.lines().chain(preferences.chat_relay.lines())
                .chain(DEFAULT_RELAYS.lines()).map(str::to_owned).collect(),
            None => self.relays.iter().cloned().collect(),
        };
        let data_dir = self.file.as_ref()?.directory().join("network");
        let data_dir = std::path::absolute(data_dir).ok()?.to_str()?.to_owned();
        Some(Config {
            backup_only: !enabled, route, identity: board_identity::identity()?, tor_relays: board_identity::tor_relays(),
            chat_relays: chat.into_iter().collect(), direct_relays, book_relays: board_identity::book_relays(), data_dir,
        })
    }

    pub(super) fn running_direct(&self) -> bool {
        // A disabled board can still have a Tor-only contact backup helper.
        self.enabled() && self.active_config.as_ref().is_some_and(|c| matches!(c.route, Route::Direct))
            && self.tor.route().is_some_and(|route| self.direct_allowed(&route))
    }

    /// The wallet's network is being set up anew.
    pub(super) fn pause_for_network(&mut self) {
        self.pause_with_reason("network");
    }

    pub(super) fn pause(&mut self) {
        self.pause_with_reason("other");
    }

    fn stopped(&mut self, reason: &'static str) {
        if matches!(self.process, Process::Starting(_) | Process::Ready(_)) {
            self.diag.pauses = self.diag.pauses.saturating_add(1);
            self.diag.last_pause = reason;
        }
    }

    fn pause_with_reason(&mut self, reason: &'static str) {
        self.stopped(reason);
        self.diag.feed = None;
        self.diag.job_since = None;
        // A pause by the settings or the owner is not a failure of the process.
        self.diag.failures = 0;
        self.diag.ready_since = None;
        self.process = Process::Off;
        if self.in_flight.take().is_some_and(|job| self.saved.backup.wants_job(&job)) {
            self.backup_failed();
        }
        self.queued = None;
        self.pending_done.clear();
        self.page = None;
        // A change of the way or a restart of the process does not empty the board:
        // what was read is shown until the relays answer again.
        if !self.enabled() { self.empty_feed(); }
        self.feed_read = [None; 2];
        self.next_feed = [self.clock.now(); 2];
        self.active_config = None;
        if let Some(activity) = &mut self.activity {
            if activity.state == "working" { activity.state = "unknown"; }
        }
    }

    fn connection_lost(&mut self) {
        self.stopped("lost");
        // Never retry a public upload after an interruption.
        // Cursors belong to the old fly-board process.
        self.page = None;
        self.next_feed = [self.clock.now(); 2];
        if self.in_flight.as_ref().is_some_and(|job| matches!(job, Job::Feed { .. })) {
            self.diag.feed = Some((self.clock.now(), "lost".to_owned()));
        }
        self.diag.job_since = None;
        self.failed();
        self.feed_read = [Some(false); 2];
        // The replacement process cannot answer a request sent to its predecessor.
        // Preserve jobs still in the queue. An interrupted write may have reached the relay.
        match self.in_flight.take() {
            Some(Job::Edit { .. } | Job::PrepareReply { .. } | Job::DeliverReply { .. }) => self.finish("unknown"),
            Some(job) if self.saved.backup.wants_job(&job) => self.backup_failed(),
            _ => {}
        }
    }

    /// The process did not start, or stopped by itself.
    fn failed(&mut self) {
        if self.diag.ready_since.take().is_some_and(|since| self.clock.since(since) >= crate::chain::STEADY) {
            self.diag.failures = 0;
        }
        self.diag.failures = self.diag.failures.saturating_add(1);
        self.process = Process::Failed(self.clock.now());
    }

    fn advance_connection(&mut self) {
        // The board can be switched off in the connection form too, after the pause.
        if self.feeds.any() && !self.enabled() { self.empty_feed(); }
        let config = self.config();
        if config != self.active_config {
            self.pause_with_reason("settings");
            self.active_config = config;
        }
        let (Some(config), Some(program)) = (&self.active_config, &self.program) else { return; };
        match &mut self.process {
            Process::Ready(link) if !link.alive() => {
                self.connection_lost();
            }
            Process::Starting(starting) => match starting.poll() {
                Some(Ok(link)) => {
                    self.process = Process::Ready(link);
                    self.diag.ready_since = Some(self.clock.now());
                }
                Some(Err(_)) => self.connection_lost(),
                None => {}
            },
            Process::Off | Process::Failed(_) => {
                let wait = crate::chain::pause(RESTART, self.diag.failures, LONGEST_RESTART);
                if matches!(self.process, Process::Failed(at) if self.clock.since(at) < wait) { return; }
                let started = if crate::private_dir(Path::new(&config.data_dir)).is_ok() {
                    PipeBoard::spawn_begin(program, config).ok()
                } else {
                    None
                };
                match started {
                    Some(starting) => {
                        self.process = Process::Starting(starting);
                        self.diag.restarts = self.diag.restarts.saturating_add(1);
                    }
                    None => self.failed(),
                }
            }
            Process::Ready(_) => {}
        }
    }

    fn status(&mut self) -> Value {
        self.advance_connection();
        let (effective_way, allowed) = self.tor.route().map_or((Way::Pending, false), |route| {
            let allowed = self.direct_allowed(&route);
            let effective = if route.board_direct() || allowed {
                Way::Direct
            } else if route.way == Way::Direct {
                Way::Pending
            } else { route.way };
            (effective, allowed)
        });
        let (phase, reason) = match (&self.process, self.enabled()) {
            (_, false) if self.damaged => ("unavailable", "board_storage"),
            (_, false) => ("off", ""),
            (Process::Ready(_), _) => ("ready", ""),
            (Process::Starting(_), _) => ("starting", ""),
            (Process::Failed(_), _) => ("unavailable", "board_transport"),
            (Process::Off, _) if effective_way == Way::Direct && !allowed => ("consent", "board_direct_consent"),
            (Process::Off, _) if effective_way == Way::Direct && board_identity::direct_relays().is_empty() =>
                ("unavailable", "board_direct_relays"),
            (Process::Off, _) => ("unavailable", "board_route"),
        };
        json!({
            "available":self.program.is_some() && board_identity::identity().is_some() && !self.damaged,
            "enabled": self.enabled(), "direct_allowed":allowed,
            "direct_only":self.tor.service_choice(|r| r.board_choice).is_none() && self.direct_only.allowed(),
            "route": if effective_way == Way::Direct { "direct" } else { route_name(&self.active_config) },
            "phase":phase, "reason":reason, "activity":self.activity,
            "feed_read":self.feed_read.get(usize::from(self.selected_scope)).copied().flatten(), "feed_others":self.selected_scope,
            "feed_saved_at": self.feeds.read_at(self.selected_scope),
            "unseen": self.saved.unseen(), "people": self.people(),
            "diag": {
                "restarts": self.diag.restarts, "failures": self.diag.failures, "pauses": self.diag.pauses, "last_pause": self.diag.last_pause,
                "wanted": self.wanted_feed.get(usize::from(self.selected_scope)).copied().unwrap_or(false),
                "job": self.in_flight.as_ref().map(job_name),
                "job_secs": self.diag.job_since.map(|since| self.clock.since(since).as_secs()),
                "feed": self.diag.feed.as_ref().map(|(_, what)| what.as_str()),
                "feed_secs": self.diag.feed.as_ref().map(|(at, _)| self.clock.since(*at).as_secs()),
            },
        })
    }

    fn ready_for_action(&mut self, _params: &Value) -> Result<bool, HostFail> {
        if !self.enabled() { return Err(module_error("board_offline")); }
        self.advance_connection();
        if !matches!(self.process, Process::Ready(_)) { return Err(module_error("board_offline")); }
        if self.queued.is_some() || self.activity.as_ref().is_some_and(|work| work.state == "working") {
            return Err(module_error("board_busy"));
        }
        // A request cannot grant network access. Forward the running,
        // independently authorised route to the helper, even on retries.
        let direct = self.running_direct();
        if !direct && self.active_config.as_ref().is_some_and(|c| c.route == Route::Direct) {
            return Err(module_error("board_direct_consent"));
        }
        Ok(direct)
    }

    fn queue(&mut self, id: String, action: &'static str, job: Job, request: Request) -> Value {
        let ticket = match &job { Job::PrepareReply {ticket, ..} | Job::DeliverReply {ticket, ..} => Some(ticket.clone()), _ => None };
        self.activity = Some(Activity { id: id.clone(), action, state:"working", ticket });
        self.queued = Some((job, request));
        self.start_job();
        json!({"id":id,"activity":self.activity})
    }

    fn configure(&mut self, params: &Value) -> Result<Value, HostFail> {
        if self.tor.route().is_some_and(|r| r.board_choice.is_some())
            && ["enabled", "direct_allowed", "direct_only"].iter().any(|key| params.get(*key).is_some())
        {
            return Err(bad_params("use the connection form to change the board route"));
        }
        let mut saved = self.saved.clone();
        if let Some(enabled) = field(params, "enabled") {
            if enabled && !flag(params, "confirmed") {
                return Err(module_error("board_notice_required"));
            }
            if !enabled {
                self.wanted_feed = [false; 2];
                self.pause();
                self.empty_feed();
            }
            saved.enabled = enabled;
        }
        let direct = field(params, "direct_allowed");
        let only = field(params, "direct_only");
        if (direct == Some(true) || only == Some(true)) && (!saved.enabled || !flag(params, "confirmed")) {
            return Err(module_error("board_direct_consent"));
        }
        let revoke = direct == Some(false) || only == Some(false) || !saved.enabled;
        if revoke {
            if self.active_config.as_ref().is_some_and(|config| config.route == Route::Direct) {
                self.pause();
            }
            let regular = self.direct_grant.set(false);
            let separate = self.direct_only.set(false);
            let address = self.direct_address.set(false);
            regular.and(separate).and(address).map_err(|_| module_error("board_storage"))?;
        }
        self.store(saved)?;
        if !revoke && only == Some(true) {
            self.direct_only.set(true).map_err(|_| module_error("board_storage"))?;
        }
        if !revoke && direct == Some(true) {
            let grant = if self.tor.route().is_some_and(|r| r.way.uses_tor() && r.board_direct()) {
                &mut self.direct_address
            } else {
                &mut self.direct_grant
            };
            grant.set(true).map_err(|_| module_error("board_storage"))?;
        }
        Ok(self.status())
    }

    fn hide(&mut self, params: &Value) -> Result<Value, HostFail> {
        let id = text(params, "id")?;
        let listing = self.lookup(id).filter(|_| !self.saved.own.contains_key(id))
            .ok_or_else(|| bad_params("listing"))?;
        if self.saved.hidden.len() >= MAX_HIDDEN && !self.saved.hidden.contains(&listing.author) {
            return Err(module_error("board_hidden_full"));
        }
        let mut saved = self.saved.clone();
        saved.hidden.insert(listing.author.clone());
        let title = listing.title.chars().take(120).collect();
        let author = listing.author.clone();
        saved.bookmarks.retain(|_, row| row.author != author);
        self.store(saved)?;
        self.update_hidden_titles(Some((author.clone(), title)));
        Ok(json!({"author":author}))
    }

    fn hidden_titles(&self) -> BTreeMap<String, String> {
        self.hidden_titles.as_ref().and_then(|file| file.load().ok()).unwrap_or_default()
    }

    fn update_hidden_titles(&self, add: Option<(String, String)>) {
        if let Some(file) = &self.hidden_titles {
            let mut titles = self.hidden_titles();
            titles.retain(|key, _| self.saved.hidden.contains(key));
            if let Some((key, title)) = add { titles.insert(key, title); }
            // The authoritative filter was committed first. A failed hint
            // write must not change it or prevent recovery by key.
            let _ = file.save(&titles);
        }
    }

    // Local only. Do not start a relay query or change the public feed scope.
    fn hidden_page(&self, offset: usize) -> Value {
        let titles = self.hidden_titles();
        let count = self.saved.hidden.len();
        let last = offset.min(count.saturating_sub(1));
        let offset = last.saturating_div(PAGE_SIZE).saturating_mul(PAGE_SIZE);
        let page: Vec<_> = self.saved.hidden.iter().skip(offset).take(PAGE_SIZE).map(|key| {
            let title = titles.get(key).filter(|s| !s.trim().is_empty()).unwrap_or(key);
            json!({"id": key, "title": title})
        }).collect();
        json!({"hidden":page, "offset":offset, "total":count})
    }

    fn unhide(&mut self, params: &Value) -> Result<Value, HostFail> {
        let author = text(params, "id")?;
        let mut saved = self.saved.clone();
        if !saved.hidden.remove(author) { return Err(bad_params("author")); }
        self.store(saved)?;
        self.update_hidden_titles(None);
        Ok(self.hidden_page(page_offset(params)))
    }

    fn bookmark(&mut self, params: &Value) -> Result<Value, HostFail> {
        let id = text(params, "id")?;
        let enabled = field(params, "enabled").ok_or_else(|| bad_params("enabled"))?;
        if self.saved.bookmarks.contains_key(id) != enabled {
            let mut saved = self.saved.clone();
            if enabled {
                let row = self.feed.iter().flatten().find(|row| row.id == id)
                    .filter(|row| !row.sold && row.expires_at > now()
                        && row.category != Some(fly_paycore_board_pipe::Category::People)
                        && !saved.own.contains_key(id) && !saved.hidden.contains(&row.author))
                    .ok_or_else(|| bad_params("listing"))?;
                if saved.bookmarks.len() >= MAX_BOOKMARKS { return Err(module_error("board_bookmarks_full")); }
                saved.bookmarks.insert(id.to_owned(), row.clone());
            } else {
                saved.bookmarks.remove(id);
            }
            self.store(saved)?;
        }
        Ok(json!({"bookmarked":enabled}))
    }

    // A single row opens the existing conversation chooser, including pending requests.
    fn dialogs(&self, offset: usize) -> Value {
        let mut rows = Vec::new();
        for own in self.saved.own.values() {
            let last = own.threads.values().flatten().chain(own.waiting.iter().map(|(_, m)| m))
                .map(|m| m.created_at).max();
            if let Some(time) = last {
                rows.push((time, &own.view, true, own.unseen(), own.archived));
            }
        }
        for item in self.saved.favorites.values() {
            let last = item.messages.iter().map(|m| m.created_at).max().unwrap_or(0);
            rows.push((last, &item.view, false, unseen(&item.messages), false));
        }
        rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
        let page: Vec<_> = rows.iter().skip(offset).take(PAGE_SIZE)
            .map(|&(_, listing, own, unseen, archived)| DialogRow { listing, own, unseen, archived })
            .collect();
        let next = offset.saturating_add(page.len());
        json!({"dialogs":page,"next_offset":(next < rows.len()).then_some(next)})
    }

    fn feed(&mut self, params: &Value) -> Result<Value, HostFail> {
        let view = params.get("view").and_then(Value::as_str).unwrap_or("public");
        // The book reads only native listings, without changing the visible board.
        let people = view == "people";
        let others = !people && flag(params, "others");
        let offset = page_offset(params).min(MAX_FEED);
        let index = usize::from(others);
        match view {
            "public" | "people" => {
                if !people && self.selected_scope != others {
                    self.diag.feed = None;
                    self.selected_scope = others;
                    *feed_slot(&mut self.wanted_feed, !others) = false;
                }
                let refresh = flag(params, "refresh");
                let at = self.clock.now();
                let next = feed_slot(&mut self.next_feed, others);
                if !people || !self.selected_scope || refresh || at >= *next {
                    *feed_slot(&mut self.wanted_feed, others) = true;
                }
                if refresh {
                    *next = (*next).min(at);
                }
                self.advance_connection();
                self.start_job();
                let time = now();
                let mut found = self.feed.get(index).into_iter().flatten().filter(|listing| {
                    listing.expires_at > time && !self.saved.hidden.contains(&listing.author) && !self.saved.own.contains_key(&listing.id)
                        && (!people || listing.category == Some(fly_paycore_board_pipe::Category::People))
                }).skip(offset);
                let page: Vec<_> = found.by_ref().take(PAGE_SIZE).map(|listing| FeedRow {
                    listing,
                    bookmarked: (!people && self.saved.bookmarks.contains_key(&listing.id)).then_some(true),
                    expired: None,
                }).collect();
                Ok(json!({"listings":page, "next_offset":found.next().map(|_| offset.saturating_add(page.len()))}))
            }
            "dialogs" => Ok(self.dialogs(offset)),
            "bookmarks" => {
                let time = now();
                let mut found = self.saved.bookmarks.values()
                    .filter(|row| !self.saved.hidden.contains(&row.author)).skip(offset);
                let page: Vec<_> = found.by_ref().take(PAGE_SIZE).map(|saved| {
                    let row = self.feed.iter().flatten().find(|row| row.id == saved.id
                        && row.author == saved.author && row.created_at >= saved.created_at).unwrap_or(saved);
                    FeedRow { listing: row, bookmarked: Some(true), expired: Some(row.expires_at <= time) }
                }).collect();
                Ok(json!({"bookmarks":page,"next_offset":found.next().map(|_| offset.saturating_add(page.len()))}))
            }
            "mine" => {
                let time = now();
                let mut own: Vec<_> = self.saved.own.values().collect();
                own.sort_by_key(|entry| std::cmp::Reverse(entry.view.created_at));
                let mut found = own.into_iter().skip(offset);
                let page: Vec<_> = found.by_ref().take(PAGE_SIZE).filter_map(|entry| {
                    let mut view = serde_json::to_value(shown(&entry.view)).ok()?;
                    let fields = view.as_object_mut()?;
                    fields.insert("own".into(), Value::Bool(true));
                    fields.insert("archived".into(), Value::Bool(entry.archived));
                    let pending = entry.publication_pending || entry.pending_change.is_some() || entry.view.event_id.is_empty();
                    let working = self.activity.as_ref().is_some_and(|a| a.id == entry.view.id
                        && a.state == "working" && matches!(a.action, "publish" | "extend" | "withdraw"));
                    fields.insert("publication_pending".into(), json!(pending));
                    fields.insert("publication_working".into(), json!(working));
                    fields.insert("retryable_publication".into(), json!(entry.retryable_publication(time)));
                    fields.insert("expired".into(), json!(entry.view.expires_at <= time));
                    if entry.pending_change == Some(Edit::Withdraw) { fields.insert("sold".into(), json!(true)); }
                    fields.insert("notifications".into(), Value::Bool(entry.notifications));
                    fields.insert("unseen".into(), Value::from(entry.unseen()));
                    Some(view)
                }).collect();
                Ok(json!({"my_listings":page,"next_offset":found.next().map(|_| offset.saturating_add(page.len()))}))
            }
            "favorites" => {
                let mut found = self.saved.favorites.values().skip(offset);
                let page: Vec<_> = found.by_ref().take(PAGE_SIZE).filter_map(|entry| {
                    let mut view = serde_json::to_value(shown(&entry.view)).ok()?;
                    view.as_object_mut()?.insert("unseen".into(), Value::from(unseen(&entry.messages)));
                    Some(view)
                }).collect();
                Ok(json!({"favorites":page,"next_offset":found.next().map(|_| offset.saturating_add(page.len()))}))
            }
            _ => Err(bad_params("view")),
        }
    }

    fn prepare_listing(&mut self, bridge: &mut HostBridge, params: &Value) -> Result<Value, HostFail> {
        let direct_confirmed = self.ready_for_action(params)?;
        let mut fields = params.as_object().ok_or_else(|| bad_params("params"))?.clone();
        let locale = fields.remove("locale").and_then(|value| value.as_str().map(str::to_owned)).unwrap_or_else(|| "en".into());
        let notifications = match fields.remove("notifications") {
            Some(value) => value.as_bool().ok_or_else(|| bad_params("notifications"))?,
            None => true,
        };
        fields.remove("direct_confirmed");
        let token = fields.remove("publication_token").map(|v| v.as_str()
            .filter(|s| !s.is_empty() && s.len() <= 80 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
            .map(str::to_owned).ok_or_else(|| bad_params("publication_token"))).transpose()?;
        let mut draft: Draft = serde_json::from_value(Value::Object(fields)).map_err(|_| bad_params("listing"))?;
        draft.location = draft.location.filter(|s| !s.trim().is_empty());
        let mut reference = vec![draft.title.as_str(), draft.text.as_str()];
        reference.extend(draft.tags.iter().map(String::as_str));
        reference.extend(draft.location.as_deref());
        if !draft.photos.is_empty() { return Err(bad_params("listing")); }
        if draft.category != fly_paycore_board_pipe::Category::People {
            draft.icon = fly_paycore_board_pipe::board_icon(&draft.icon).to_owned();
        } else if !draft.icon.is_empty() { return Err(bad_params("icon")); }
        if own_reference(bridge, &reference)? { return Err(module_error("board_private_reference")); }
        let limit = fly_paycore_board_pipe::hashtag_limit(draft.price.is_some(), draft.location.is_some(),
            draft.category == fly_paycore_board_pipe::Category::People,
            usize::from(!draft.icon.is_empty()));
        if draft.category == fly_paycore_board_pipe::Category::People && draft.tags.len() < limit
            && !draft.tags.iter().any(|tag| tag == people::READS_LINKS) {
            draft.tags.push(people::READS_LINKS.into());
        }
        if draft.title.chars().count() > 120 || draft.text.chars().count() > listing_body_limit(&locale) || draft.tags.len() > limit {
            return Err(bad_params("listing"));
        }
        self.publish_draft(draft, locale, token, notifications, direct_confirmed)
    }

    fn publish_draft(&mut self, draft: Draft, locale: String, token: Option<String>,
        notifications: bool, direct_confirmed: bool) -> Result<Value, HostFail> {
        if let Some((id, entry)) = self.saved.own.iter().find(|(_, entry)| {
            if token.is_some() && entry.publication_token == token { return true; }
            entry.retryable_publication(now()) && entry.draft == draft && entry.locale == locale
        }) {
            if entry.draft != draft || entry.locale != locale { return Err(bad_params("publication_token")); }
            if entry.pending_change.is_some() || entry.archived || entry.view.sold {
                return Err(bad_params("publication_token"));
            }
            if !entry.publication_pending && !entry.view.event_id.is_empty() {
                return Ok(json!({"id":id,"activity":{"id":id,"action":"publish","state":"accepted"}}));
            }
            return self.queue_edit("retry", id.clone(), direct_confirmed);
        }
        if self.saved.own.values().filter(|entry| !entry.archived).count() >= MAX_ACTIVE {
            return Err(module_error("board_listings_full"));
        }
        let time = now();
        let person = draft.category == fly_paycore_board_pipe::Category::People;
        // One contact of a wallet: a second one beside it would be a double in the book.
        if person && self.saved.own.values().any(|entry| entry.draft.category == draft.category
            && !entry.archived && entry.view.expires_at > time) {
            return Err(module_error("board_contact_exists"));
        }
        // A listing has a key of its own. A contact always has the same key and
        // name, so that on every relay the new one takes the place of the former.
        let ((key, author), identifier) = match self.contact_key.clone().filter(|_| person) {
            Some(key) => (with_author(key)?, CONTACT.to_owned()),
            None => (secret_key()?, hex(crate::random::<16>()?.as_ref())),
        };
        let id = listing_id(&author, &identifier)?;
        let mut saved = self.saved.clone();
        // The former one under this name: its letters and refusals go on.
        let former = saved.own.remove(&id);
        let created_at = former.as_ref().map_or(time, |entry| time.max(entry.view.created_at.saturating_add(1)));
        let (threads, waiting, overflow, blocked) = former
            .map(|entry| (entry.threads, entry.waiting, entry.overflow, entry.blocked)).unwrap_or_default();
        let view = Listing {
            id:id.clone(), event_id:String::new(), author, identifier:identifier.clone(),
            title:tag_room(&draft.title), text:tag_room(&draft.text), category:Some(draft.category),
            price:draft.price.clone(), location:draft.location.clone(), tags:draft.tags.clone(),
            photos: Vec::new(), icon: draft.icon.clone(),
            created_at, expires_at:created_at.saturating_add(fly_paycore_board_pipe::LISTING_SECS),
            others:false,sold:false,
        };
        let new = Own {
            draft:draft.clone(), view, key:key.clone(), locale:locale.clone(), published_at:created_at,
            publication_token:token, publication_pending:true, pending_change:None, archived:false, notifications, threads, waiting, overflow, blocked,
        };
        saved.own.insert(id.clone(), new);
        self.store(saved)?;
        self.confirm_direct_inbox(&id, direct_confirmed);
        let request = Request::Publish {
            edit:Edit::Publish,key,identifier,draft,locale,published_at:Some(created_at),
            previous_created_at:None,direct_confirmed,
        };
        Ok(self.queue(id.clone(), "publish", Job::Edit { id, edit:Edit::Publish }, request))
    }

    fn edit(&mut self, method: &str, params: &Value) -> Result<Value, HostFail> {
        let direct_confirmed = self.ready_for_action(params)?;
        self.queue_edit(method, text(params, "id")?.to_owned(), direct_confirmed)
    }

    fn queue_edit(&mut self, method: &str, id: String, direct_confirmed: bool) -> Result<Value, HostFail> {
        let entry = self.saved.own.get(&id).filter(|entry| !entry.archived)
            .ok_or_else(|| bad_params("listing"))?;
        let (edit, action) = match method {
            "retry" if entry.retryable_publication(now()) => (Edit::Publish, "publish"),
            "extend" => (Edit::Extend, "extend"),
            "withdraw" => (Edit::Withdraw, "withdraw"),
            _ => return Err(bad_params("listing")),
        };
        let request = Request::Publish {
            edit, key:entry.key.clone(), identifier:entry.view.identifier.clone(), draft:entry.draft.clone(),
            locale:entry.locale.clone(), published_at:Some(entry.published_at),
            previous_created_at:(edit != Edit::Publish).then_some(entry.view.created_at), direct_confirmed,
        };
        if edit != Edit::Publish {
            let mut saved = self.saved.clone();
            saved.own.get_mut(&id).ok_or_else(|| bad_params("listing"))?.pending_change = Some(edit);
            self.store(saved)?;
        }
        self.confirm_direct_inbox(&id, direct_confirmed);
        Ok(self.queue(id.clone(), action, Job::Edit { id, edit }, request))
    }

    fn lookup(&self, id: &str) -> Option<&Listing> {
        self.saved.own.get(id).map(|item| &item.view)
            .or_else(|| self.saved.favorites.get(id).map(|item| &item.view))
            .or_else(|| self.feed.iter().flatten().find(|item| item.id == id))
            .or_else(|| self.saved.bookmarks.get(id))
    }

    fn thread(&self, params: &Value) -> Result<Value, HostFail> {
        let id = text(params, "id")?;
        let selected = params.get("thread").and_then(Value::as_str);
        let before = params.get("before").and_then(Value::as_u64).and_then(|count| usize::try_from(count).ok());
        let all: Vec<(&str, &[Chat])> = if let Some(own) = self.saved.own.get(id) {
            own.threads.iter().map(|(key, messages)| (key.as_str(), messages.as_slice())).collect()
        } else if let Some(favorite) = self.saved.favorites.get(id) {
            vec![(favorite.view.author.as_str(), favorite.messages.as_slice())]
        } else {
            Vec::new()
        };
        // A first reply to a public listing already has a definite recipient,
        // even before the owner's local favorite and reply key are created.
        let all = if all.is_empty() && !self.saved.own.contains_key(id) {
            self.lookup(id).map(|listing| vec![(listing.author.as_str(), &[][..])]).unwrap_or_default()
        } else { all };
        let selected = selected.or_else(|| all.first().map(|(key,_)| *key));
        let threads: Vec<_> = all.into_iter().map(|(key, messages)| {
            if Some(key) != selected { return json!({"id":key,"messages":[]}); }
            let end = before.unwrap_or(messages.len()).min(messages.len());
            let start = end.saturating_sub(40);
            let page: Vec<_> = messages.get(start..end).unwrap_or_default().iter().map(|msg| json!({
                "id":msg.id, "kind":msg.kind, "text":msg.text, "incoming":msg.incoming, "created_at":msg.created_at,
                "delivery":msg.delivery, "reviewed":msg.reviewed, "unseen":msg.unseen
            })).collect();
            let card = messages.iter().rev().find(|msg| msg.incoming && msg.accepted && msg.kind == MessageKind::ContactCard).map(|msg| &msg.text);
            json!({"id":key,"messages":page,"card":card,"before":(start > 0).then_some(start),"has_older":start > 0})
        }).collect();
        let owner = self.saved.own.get(id);
        Ok(json!({"threads":threads,"selected":selected,
            "waiting":owner.map_or(0, |o| o.waiting.len()),
            "overflow":owner.is_some_and(Own::requests_full),
            "own":owner.is_some(),
            "to_remove":owner.map_or(0, Own::excess),
            "blocked":owner.map_or(0, |o| o.blocked.len()),
            // what the first who waits wrote: the owner turns away somebody, not a number
            "next_waiting":owner.and_then(|o| o.waiting.first()).map(|(from, m)| json!({"id":m.id,"kind":m.kind,"text":m.text,
                "count":owner.map_or(0, |o| o.waiting.iter().filter(|(sender, _)| sender == from).count())})),
            "next_request":owner.and_then(Own::next_request).map(|(_, m)| &m.id)}))
    }

    fn admit_thread(&mut self, params: &Value) -> Result<Value, HostFail> {
        let id = text(params, "id")?;
        let expected = text(params, "message_id")?;
        let mut saved = self.saved.clone();
        let own = saved.own.get_mut(id).ok_or_else(|| bad_params("listing"))?;
        let sender = own.next_request().filter(|(_, m)| m.id == expected)
            .map(|(key, _)| key.clone()).ok_or_else(|| bad_params("request"))?;
        let mut log = own.take_requests(&sender);
        // the owner's word for this conversation; a card or an offer still waits for its own
        for message in &mut log { message.reviewed |= message.kind == MessageKind::Text; }
        log.sort_by_key(|m| m.created_at);
        own.threads.insert(sender.clone(), log);
        self.store(saved)?;
        Ok(json!({"admitted":sender}))
    }

    /// The owner lets a conversation go, by `thread`, or turns a request away,
    /// by `message_id`. What was read is not brought back by a relay. With
    /// `block` nothing this sender writes later is taken either.
    fn decline_thread(&mut self, params: &Value) -> Result<Value, HostFail> {
        if !flag(params, "confirmed") { return Err(bad_params("confirmed")); }
        let id = text(params, "id")?;
        if self.activity.as_ref().is_some_and(|a| a.id == id && a.state == "working") {
            return Err(module_error("board_busy"));
        }
        let mut saved = self.saved.clone();
        let own = saved.own.get_mut(id).ok_or_else(|| bad_params("listing"))?;
        let named = |field: &str| params.get(field).and_then(Value::as_str);
        let sender = match (named("thread"), named("message_id")) {
            (Some(key), None) => key.to_owned(),
            (None, Some(message)) => own.waiting.iter().find(|(_, m)| m.id == message)
                .map(|(key, _)| key.clone()).ok_or_else(|| bad_params("request"))?,
            _ => return Err(bad_params("thread")),
        };
        let mut gone = own.take_requests(&sender);
        match own.threads.remove(&sender) {
            Some(rows) => gone.extend(rows),
            None if gone.is_empty() => return Err(bad_params("thread")),
            None => {}
        }
        if flag(params, "block") { own.block(&sender); }
        let cutoff = now().saturating_sub(fly_paycore_board_pipe::REPLY_WINDOW);
        for message in gone.into_iter().filter(|m| m.incoming && m.created_at >= cutoff) {
            retire(&mut saved.retired_replies, message.id, message.created_at);
        }
        self.store(saved)?;
        Ok(json!({"declined":sender}))
    }

    /// Everybody blocked under this listing can write again. They have no
    /// names here, only keys, so there is nobody to choose.
    fn unblock_senders(&mut self, params: &Value) -> Result<Value, HostFail> {
        let mut saved = self.saved.clone();
        let own = saved.own.get_mut(text(params, "id")?).ok_or_else(|| bad_params("listing"))?;
        let count = std::mem::take(&mut own.blocked).len();
        if count > 0 { self.store(saved)?; }
        Ok(json!({"unblocked":count}))
    }

    /// The conversation on screen: its incoming messages are seen.
    /// Without `thread`, the one conversation of a saved listing.
    fn seen(&mut self, params: &Value) -> Result<Value, HostFail> {
        let id = text(params, "id")?;
        let ids = params.get("messages").and_then(Value::as_array)
            .filter(|ids| !ids.is_empty() && ids.len() <= MAX_MESSAGES)
            .ok_or_else(|| bad_params("messages"))?;
        let shown = ids.iter().map(|id| id.as_str().filter(|id| hash_bytes(id).is_some())
            .ok_or_else(|| bad_params("message id"))).collect::<Result<BTreeSet<_>, _>>()?;
        let thread = params.get("thread").and_then(Value::as_str);
        let mut saved = self.saved.clone();
        let messages = if let Some(own) = saved.own.get_mut(id) {
            own.threads.get_mut(thread.ok_or_else(|| bad_params("thread"))?)
        } else {
            saved.favorites.get_mut(id).filter(|item| thread.is_none_or(|key| key == item.view.author))
                .map(|item| &mut item.messages)
        }.ok_or_else(|| bad_params("thread"))?;
        let mut changed = false;
        for message in messages.iter_mut().filter(|message| message.incoming && message.unseen && shown.contains(message.id.as_str())) {
            message.unseen = false;
            changed = true;
        }
        if changed { self.store(saved)?; }
        Ok(json!({"unseen": self.saved.unseen()}))
    }

    fn peer_for(&self, id: &str, thread: Option<&str>) -> Result<(Key, String, Option<Favorite>), HostFail> {
        if let Some(own) = self.saved.own.get(id) {
            let recipient = match thread {
                Some(key) if own.threads.contains_key(key) => Some(key),
                None if own.threads.len() == 1 => own.threads.keys().next().map(String::as_str),
                _ => None,
            };
            return recipient.map(|key| (own.key.clone(), key.to_owned(), None)).ok_or_else(|| bad_params("thread"));
        }
        if let Some(favorite) = self.saved.favorites.get(id) {
            if thread.is_some_and(|key| key != favorite.view.author) { return Err(bad_params("thread")); }
            return Ok((favorite.key.clone(), favorite.view.author.clone(), None));
        }
        let view = self.lookup(id).filter(|view| !view.sold && view.expires_at > now() && !self.saved.hidden.contains(&view.author))
            .cloned().ok_or_else(|| bad_params("listing"))?;
        if thread.is_some_and(|key| key != view.author) { return Err(bad_params("thread")); }
        if self.saved.favorites.len() >= MAX_FAVORITES { return Err(module_error("board_favorites_full")); }
        let (key, _) = secret_key()?;
        let author = view.author.clone();
        let favorite = Favorite { view, key:key.clone(), messages:Vec::new() };
        Ok((key, author, Some(favorite)))
    }

    fn reply(&mut self, bridge: &mut HostBridge, method: &str, params: &Value) -> Result<Value, HostFail> {
        let direct_confirmed = self.ready_for_action(params)?;
        let id = text(params, "id")?.to_owned();
        let thread = params.get("thread").and_then(Value::as_str);
        // Anything may open a conversation, a card or an offer as well as words.
        let (key, recipient, favorite) = self.peer_for(&id, thread)?;
        let ticket = hex(crate::random::<16>()?.as_ref());
        if method == "glaux_offer" {
            let status = through_bridge(bridge, "host.glaux.status", json!({}))?;
            let expected = params.get("expected_route").and_then(Value::as_str);
            if expected.is_some_and(|route| status.get("route").and_then(Value::as_str) != Some(route))
                || (expected != Some("i2p") && !flag(params, "ip_confirmed"))
            {
                return Err(module_error("board_glaux_consent"));
            }
            let previous = self.last_sent(&id, &recipient, MessageKind::GlauxOffer, None)
                .filter(|m| same_glaux_destination(&m.text, &status)).map(|m| m.text.clone());
            if let Some(wire) = previous {
                if let Some(result) = self.retry_reply(&id, &recipient, MessageKind::GlauxOffer, Some(&wire), &ticket, direct_confirmed) {
                    return Ok(result);
                }
            }
        }
        let message = match method {
            "reply" => {
                let body = tag_room(text(params, "text")?);
                if !fly_paycore_board_pipe::reply_fits(&body) || body.trim().is_empty() {
                    return Err(module_error("board_reply_length"));
                }
                if own_reference(bridge, &[&body])? {
                    return Err(module_error("board_private_reference"));
                }
                Message { kind:MessageKind::Text, text:body }
            }
            // A wallet that said it reads them gets a link for one person, with
            // the keys of every way; an earlier one gets the plain card.
            "contact_card" => Message {
                kind:MessageKind::ContactCard, text:match params.get("link").and_then(Value::as_str) {
                    Some(link) if crate::contact_v2::one_time(link, self.network).is_some() => link.to_owned(),
                    Some(_) => return Err(bad_params("link")),
                    None => crate::board_contact::make_card(bridge, params, self.network)?,
                },
            },
            "glaux_offer" => {
                let bytes = hash_bytes(&id).ok_or_else(|| bad_params("listing"))?;
                bridge.core().may_receive().map_err(|_| words_first())?;
                let card = bridge.issue_board_glaux_invite(bytes).map_err(|_| module_error("board_glaux_settings"))?;
                Message { kind:MessageKind::GlauxOffer,text:card }
            }
            _ => return Err(bad_params("method")),
        };
        if let Some(result) = self.retry_reply(&id, &recipient, message.kind, Some(&message.text), &ticket, direct_confirmed) {
            return Ok(result);
        }
        self.post(id, (key, recipient, favorite), message, ticket, direct_confirmed)
    }

    /// Queue a new message; the first one to a listing starts its conversation.
    fn post(&mut self, id: String, (key, recipient, favorite): (Key, String, Option<Favorite>), message: Message,
            ticket: String, direct_confirmed: bool) -> Result<Value, HostFail> {
        if let Some(favorite) = favorite {
            let mut saved = self.saved.clone();
            saved.favorites.insert(id.clone(), favorite);
            self.store(saved)?;
        }
        let request = Request::PrepareReply {
            key, recipient:recipient.clone(), listing:id.clone(), message:message.clone(), ticket:ticket.clone(),
        };
        Ok(self.queue(id.clone(), "reply", Job::PrepareReply { id, thread:recipient,message,ticket,direct_confirmed }, request))
    }

    fn last_sent(&self, id: &str, thread: &str, kind: MessageKind, text: Option<&str>) -> Option<&Chat> {
        let messages = self.saved.own.get(id).and_then(|own| own.threads.get(thread))
            .or_else(|| self.saved.favorites.get(id).filter(|f| f.view.author == thread).map(|f| &f.messages))?;
        messages.iter().rev().find(|m| !m.incoming && m.kind == kind && text.is_none_or(|t| t == m.text))
    }

    fn retry_reply(&mut self, id: &str, thread: &str, kind: MessageKind, text: Option<&str>, ticket: &str, direct_confirmed: bool) -> Option<Value> {
        let previous = self.last_sent(id, thread, kind, text)?;
        if previous.delivery != Some(Delivery::Unknown) { return None; }
        let time = now();
        // Only the user's explicit offer action (including IP confirmation)
        // may issue a replacement. Never resend an expired invitation.
        if kind == MessageKind::GlauxOffer && !live_board_invitation(&previous.text, time) { return None; }
        if let Some(envelope) = previous.retry_envelope.clone().filter(|_| time.saturating_sub(previous.created_at) < fly_paycore_board_pipe::REPLY_WINDOW) {
            return Some(self.deliver(id.to_owned(), thread.to_owned(), previous.id.clone(), envelope, ticket.to_owned(), direct_confirmed));
        }
        // Older snapshots lack the signed envelope; an expired rumor would be ignored.
        // Preserve the ambiguous result rather than generating a second message.
        self.activity = Some(Activity { id:id.into(), action:"reply", state:"unknown", ticket:Some(ticket.into()) });
        Some(json!({"id":id, "activity":self.activity}))
    }

    fn deliver(&mut self, id: String, thread: String, event_id: String, envelope: String, ticket: String, direct_confirmed: bool) -> Value {
        self.confirm_direct_inbox(&id, direct_confirmed);
        let request = Request::DeliverReply { recipient:thread.clone(), event_id:event_id.clone(), envelope, direct_confirmed };
        self.queue(id.clone(), "reply", Job::DeliverReply { id, thread, event_id, ticket }, request)
    }

    fn forget(&mut self, params: &Value) -> Result<Value, HostFail> {
        if !flag(params, "confirmed") { return Err(bad_params("confirmed")); }
        let id = text(params, "id")?;
        if self.activity.as_ref().is_some_and(|a| a.id == id && a.state == "working") {
            return Err(module_error("board_busy"));
        }
        let mut saved = self.saved.clone();
        if saved.favorites.remove(id).is_none() { return Err(bad_params("listing")); }
        self.store(saved)?;
        Ok(json!({}))
    }

    fn review(&mut self, bridge: &mut HostBridge, method: &str, params: &Value) -> Result<Value, HostFail> {
        let id = text(params, "id")?;
        let message_id = text(params, "message_id")?;
        let thread = params.get("thread").and_then(Value::as_str);
        let kind = match method {
            "accept_card" => Some(MessageKind::ContactCard),
            "accept_glaux" => Some(MessageKind::GlauxOffer),
            _ => None,
        };
        let selectable = |message: &&mut Chat| message.incoming && message.id == message_id
            && message.kind != MessageKind::Text && kind.is_none_or(|kind| message.kind == kind);
        let person = self.saved.favorites.get(id)
            .is_some_and(|item| item.view.category == Some(fly_paycore_board_pipe::Category::People));
        let mut saved = self.saved.clone();
        let message = if let Some(own) = saved.own.get_mut(id) {
            own.threads.iter_mut().filter(|(key, _)| thread.is_none_or(|thread| thread == *key))
                .find_map(|(_, messages)| messages.iter_mut().find(selectable))
        } else {
            saved.favorites.get_mut(id).filter(|item| thread.is_none_or(|thread| thread == item.view.author))
                .and_then(|entry| entry.messages.iter_mut().find(selectable))
        }.ok_or_else(|| bad_params("offer"))?;
        if message.reviewed { return Err(bad_params("offer reviewed")); }
        let result = if kind == Some(MessageKind::ContactCard) {
            crate::board_contact::accept_card(bridge, &message.text, self.network)
        } else if kind == Some(MessageKind::GlauxOffer) {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("GlauxMail");
            let preview = through_bridge(bridge, "host.glaux.preview", json!({"invite":message.text}))?;
            let endpoint = preview.get("endpoint").and_then(Value::as_str).ok_or_else(|| bad_params("offer"))?;
            // every such offer comes with the same name, so the second one needs a mark too
            let key = preview.get("key").and_then(Value::as_str).ok_or_else(|| bad_params("offer"))?;
            let names = contact_names(&through_bridge(bridge, "paycore.contacts.list", json!({}))?);
            let saved_as = crate::board_contact::distinct_name(&names, key, name)?;
            through_bridge(bridge, "host.glaux.add", json!({"invite":message.text,"name":saved_as,"endpoint":endpoint,"direct_endpoint":preview.get("direct_endpoint")}))
                .map(|mut reply| {
                    if saved_as != name { crate::board_contact::tell_saved_as(&mut reply, &saved_as); }
                    reply
                })
        } else { Ok(json!({})) }?;
        message.reviewed = true;
        message.accepted = kind == Some(MessageKind::ContactCard);
        if person && kind == Some(MessageKind::ContactCard) {
            if let Some(key) = result.get("key").and_then(Value::as_str).filter(|key| hash_bytes(key).is_some()) {
                if saved.links.len() < MAX_LINKS || saved.links.contains_key(key) {
                    saved.links.insert(key.to_owned(), Link { listing: id.to_owned(), offered: String::new() });
                }
            }
        }
        self.store(saved)?;
        Ok(result)
    }

    /// The names the linked people now have on the board, where they
    /// differ from the contact's and were not refused before.
    fn contact_updates(&self, bridge: &mut HostBridge) -> Result<Value, HostFail> {
        if self.saved.links.is_empty() { return Ok(json!({"updates":[]})); }
        let names = contact_names(&through_bridge(bridge, "paycore.contacts.list", json!({}))?);
        let fresh = |listing: &str| self.feed[0].iter().filter(|item| item.expires_at > now())
            .find(|item| item.id == listing && item.category == Some(fly_paycore_board_pipe::Category::People));
        let updates: Vec<_> = self.saved.links.iter().filter_map(|(key, link)| {
            let (name, _) = names.get(key)?;
            let now = &fresh(&link.listing)?.title;
            // 0.5.2B-ref: the author of a listing chooses its title. A title that is
            // the name of another contact is never offered: accepting it would
            // make two contacts look alike in the list the owner pays from.
            (now != name && *now != link.offered && !now.trim().is_empty() && now.len() <= 64 && !taken_by_another(&names, key, now))
                .then(|| json!({"key":key, "name":name, "now":now}))
        }).collect();
        Ok(json!({"updates":updates}))
    }

    /// The owner's answer to a name offered from the board: the new
    /// name goes to the contact, or is not offered again.
    fn contact_update(&mut self, bridge: &mut HostBridge, params: &Value) -> Result<Value, HostFail> {
        let key = text(params, "key")?.to_owned();
        let accept = field(params, "accept").ok_or_else(|| bad_params("accept"))?;
        let link = self.saved.links.get(&key).ok_or_else(|| bad_params("key"))?;
        let now = self.feed[0].iter().filter(|item| item.expires_at > now())
            .find(|item| item.id == link.listing && item.category == Some(fly_paycore_board_pipe::Category::People))
            .map(|item| item.title.clone()).ok_or_else(|| bad_params("listing"))?;
        if accept {
            let names = contact_names(&through_bridge(bridge, "paycore.contacts.list", json!({}))?);
            let (_, address) = names.get(&key).ok_or_else(|| bad_params("key"))?;
            if taken_by_another(&names, &key, &now) {
                return Err(bad_params("name"));
            }
            let mut change = json!({"key":key, "name":now});
            if let (Some(address), Some(map)) = (address, change.as_object_mut()) { map.insert("address".into(), json!(address)); }
            through_bridge(bridge, "paycore.contacts.set", change)?;
        }
        let mut saved = self.saved.clone();
        if let Some(link) = saved.links.get_mut(&key) { link.offered = now; }
        self.store(saved)?;
        Ok(json!({}))
    }

    pub(super) fn call(&mut self, bridge: &mut HostBridge, method: &str, params: Value) -> Result<Value, HostFail> {
        match method {
            "status" => Ok(self.status()),
            "configure" => self.configure(&params),
            "feed" if self.enabled() => self.feed(&params),
            "bookmark" if self.enabled() => self.bookmark(&params),
            "thread" if self.enabled() => self.thread(&params),
            "admit_thread" if self.enabled() => self.admit_thread(&params),
            "decline_thread" if self.enabled() => self.decline_thread(&params),
            "unblock_senders" if self.enabled() => self.unblock_senders(&params),
            "seen" if self.enabled() => self.seen(&params),
            "publish" => self.prepare_listing(bridge, &params),
            "cancel" => {
                let requested = params.get("id").and_then(Value::as_str);
                if self.activity.as_ref().is_some_and(|work| work.state == "working" && requested.is_none_or(|id| id == work.id)) {
                    self.pause();
                }
                Ok(self.status())
            }
            "extend" | "withdraw" | "retry" => self.edit(method, &params),
            "reply" | "contact_card" | "glaux_offer" => self.reply(bridge, method, &params),
            "answer_ask" if self.enabled() => self.answer_ask(bridge, &params),
            "accept_card" | "accept_glaux" | "done" if self.enabled() => self.review(bridge, method, &params),
            "hide" if self.enabled() => self.hide(&params),
            "hidden" => Ok(self.hidden_page(page_offset(&params))),
            "unhide" => self.unhide(&params),
            "forget" if self.enabled() => self.forget(&params),
            "contact_updates" if self.enabled() => self.contact_updates(bridge),
            "backup" => self.backup_call(bridge, &params),
            "contact_update" if self.enabled() => self.contact_update(bridge, &params),
            "notifications" if self.enabled() => {
                let mut saved = self.saved.clone();
                let own = saved.own.get_mut(text(&params, "id")?).ok_or_else(|| bad_params("listing"))?;
                own.notifications = field(&params, "enabled").ok_or_else(|| bad_params("enabled"))?;
                self.store(saved)?;
                Ok(json!({}))
            }
            _ => Err(fail(-32601, "method_not_found", "")),
        }
    }

    fn next_job(&mut self) -> Option<(Job, Request)> {
        if self.enabled() {
            if let Some(user) = self.queued.take() { return Some(user); }
        }
        if self.backup_queued.as_ref().is_some_and(|(job, _)| !self.saved.backup.wants_job(job)) {
            self.backup_queued = None;
            self.backup.queued_at = None;
        }
        if self.backup_queued.is_some() && self.backup_ready() {
            self.backup.queued_at = None;
            return self.backup_queued.take();
        }
        if !self.enabled() { return None; }
        if let Some(id) = self.pending_done.pop_front() { return Some((Job::Done, Request::Done { id })); }
        let time = self.clock.now();
        // A slow or multi-page feed and an overdue inbox each get a turn.
        if !self.last_background_was_inbox {
            if let Some(inbox) = self.next_inbox_job(time) {
                self.last_background_was_inbox = true;
                return Some(inbox);
            }
        }
        if let Some((others, offset)) = self.page.take() {
            self.last_background_was_inbox = false;
            return Some((Job::Feed { others, first:false }, Request::Feed { others,offset:Some(offset) }));
        }
        // A book request during an external feed gets its own turn. Keep
        // a single page sequence, since the helper has one paging cursor.
        for others in [self.selected_scope, false] {
            let wanted = feed_slot(&mut self.wanted_feed, others);
            let next = feed_slot(&mut self.next_feed, others);
            if *wanted && time >= *next {
                self.last_background_was_inbox = false;
                if others != self.selected_scope { *wanted = false; }
                *next = time.checked_add(FEED_POLL).unwrap_or(time);
                return Some((Job::Feed { others, first:true }, Request::Feed { others,offset:None }));
            }
        }
        let inbox = self.next_inbox_job(time);
        if inbox.is_some() { self.last_background_was_inbox = true; }
        inbox
    }

    fn next_inbox_job(&mut self, time: Instant) -> Option<(Job, Request)> {
        if time < self.next_inbox { return None; }
        let mut groups = [Vec::new(), Vec::new(), Vec::new()];
        for (id, item) in &self.saved.own {
            let group = if item.archived { &mut groups[2] } else { &mut groups[0] };
            group.push((id, &item.key));
        }
        groups[1].extend(self.saved.favorites.iter().map(|(id, item)| (id, &item.key)));
        for group in &mut groups { group.retain(|(_, key)| self.inbox_key_allowed(key)); }
        // Four slots for live listings, two for favorites and one for archives.
        // Empty groups give their slots back. Each group keeps its own cursor.
        const SLOTS: [usize; 7] = [0, 1, 0, 2, 0, 1, 0];
        let count: usize = groups.iter().map(Vec::len).sum();
        // Every listing was asked for and none has mail: the same letters are not
        // fetched from the relays again so soon. A group gets its share of the
        // slots, so a long one takes more turns than it has listings.
        let whole = groups.iter().enumerate().map(|(at, group)| {
            let share = SLOTS.iter().filter(|slot| **slot == at).count().max(1);
            group.len().div_ceil(share).saturating_mul(SLOTS.len())
        }).max().unwrap_or(0);
        let quiet = count > 0 && self.inbox_empty >= whole;
        let interval = match (quiet, count > 3) {
            (false, true) => Duration::from_secs(2),
            (true, true) => Duration::from_secs(4),
            (false, false) => INBOX_POLL,
            (true, false) => INBOX_QUIET,
        };
        self.next_inbox = time.checked_add(interval).unwrap_or(time);
        for _ in SLOTS {
            let group = *SLOTS.get(self.inbox_slot)?;
            self.inbox_slot = self.inbox_slot.saturating_add(1).checked_rem(SLOTS.len())?;
            let entries = groups.get(group)?;
            if entries.is_empty() { continue; }
            let cursor = self.inbox_cursors.get_mut(group)?;
            let index = cursor.checked_rem(entries.len())?;
            *cursor = index.saturating_add(1);
            let &(id, key) = entries.get(index)?;
            return Some((Job::Inbox { id: id.clone() },
                Request::NextIncoming { key: key.clone(), listing: id.clone(), since: 0 }));
        }
        None
    }

    fn start_job(&mut self) {
        if self.in_flight.is_some() || !matches!(self.process, Process::Ready(_)) { return; }
        let Some((job, request)) = self.next_job() else { return; };
        if let Process::Ready(link) = &mut self.process {
            if link.begin(&request) { self.in_flight = Some(job); self.diag.job_since = Some(self.clock.now()); }
            else if matches!(job, Job::Edit { .. } | Job::PrepareReply { .. } | Job::DeliverReply { .. }) { self.finish("unknown"); }
            else if matches!(job, Job::BackupRead(_) | Job::BackupWrite { .. }) { self.backup_failed(); }
        }
    }

    fn finish(&mut self, state: &'static str) {
        if let Some(activity) = &mut self.activity { activity.state = state; }
    }

    fn published(&mut self, id: &str, edit: Edit, listing: Listing, status: Delivery, deletion: Option<Delivery>) {
        let mut saved = self.saved.clone();
        let Some(own) = saved.own.get_mut(id) else { self.finish("unknown"); return; };
        if listing.id != id || listing.author != own.view.author || listing.identifier != own.view.identifier
            || !listing.photos.is_empty()
            || (edit != Edit::Withdraw && own.draft.category != fly_paycore_board_pipe::Category::People
                && listing.icon != fly_paycore_board_pipe::board_icon(&own.draft.icon)) {
            self.finish("unknown");
            return;
        }
        own.draft.photos.clear();
        own.draft.icon = listing.icon.clone();
        own.view = listing;
        let accepted = status == Delivery::Accepted && (edit != Edit::Withdraw || deletion == Some(Delivery::Accepted));
        own.publication_pending = !accepted;
        own.pending_change = (!accepted && edit != Edit::Publish).then_some(edit);
        own.archived = edit == Edit::Withdraw && accepted;
        if own.archived {
            let mut archives: Vec<_> = saved.own.iter().filter(|(_, item)| item.archived)
                .map(|(id,item)| (item.view.created_at,id.clone())).collect();
            archives.sort_unstable();
            let excess = archives.len().saturating_sub(MAX_ARCHIVE);
            for (_,id) in archives.into_iter().take(excess) { saved.own.remove(&id); }
        }
        if self.store(saved).is_err() { self.finish("unknown"); return; }
        self.next_feed = [self.clock.now(); 2];
        self.finish(if accepted { "accepted" } else { "unknown" });
    }

    fn append(&mut self, listing: &str, thread: &str, message: Chat) -> Result<bool, HostFail> {
        let cutoff = now().saturating_sub(fly_paycore_board_pipe::REPLY_WINDOW);
        if message.incoming && (message.created_at < cutoff || self.saved.retired_replies.contains_key(&message.id)) {
            return Ok(false);
        }
        if message.incoming && self.saved.own.get(listing).is_some_and(|own| own.blocked.iter().any(|key| key == thread)) {
            return Ok(false);
        }
        let mut saved = self.saved.clone();
        saved.retired_replies.retain(|_, stamp| *stamp >= cutoff);
        let (messages, notify) = if let Some(own) = saved.own.get_mut(listing) {
            // trimming can leave a thread with nothing in it
            if message.incoming { own.threads.retain(|_, rows| !rows.is_empty()); }
            if own.threads.len() >= MAX_THREADS && !own.threads.contains_key(thread) {
                if !message.incoming { return Err(module_error("board_storage")); }
                if own.waiting.iter().any(|(_, m)| m.id == message.id) { return Ok(false); }
                let notify = own.notifications;
                if !own.add_request(thread, message) { return Ok(false); }
                self.store(saved)?;
                return Ok(notify);
            }
            // room came back while this sender was waiting: the whole conversation moves
            let earlier = own.take_requests(thread);
            let rows = own.threads.entry(thread.to_owned()).or_default();
            rows.extend(earlier);
            (rows, own.notifications)
        } else {
            let favorite = saved.favorites.get_mut(listing).filter(|item| item.view.author == thread)
                .ok_or_else(|| bad_params("reply"))?;
            (&mut favorite.messages, true)
        };
        if messages.iter().any(|existing| existing.id == message.id) {
            return if message.incoming { Ok(false) } else { Err(module_error("board_storage")) };
        }
        if messages.len() >= MAX_MESSAGES {
            // A pending outgoing envelope is the only safe way to retry this send.
            // The owner's only line stays: by it the conversation is known as answered.
            let own = messages.iter().filter(|row| !row.incoming).count();
            let evict = messages.iter().position(|row| (row.incoming || own > 1) && (row.retry_envelope.is_none() || row.created_at <= cutoff))
                .ok_or_else(|| module_error("board_storage"))?;
            let retired = messages.remove(evict);
            if retired.reviewed { keep_let_in(messages); }
            if retired.incoming && retired.created_at >= cutoff {
                retire(&mut saved.retired_replies, retired.id, retired.created_at);
            }
        }
        let incoming = message.incoming;
        messages.push(message);
        messages.sort_by_key(|message| message.created_at);
        saved.trim_threads(MAX_THREADS_TEXT, cutoff);
        self.store(saved)?;
        Ok(notify && incoming)
    }

    /// Some relays are still being read: their part is asked for at once. The
    /// board process waits a little in each call, and other work goes between them.
    fn read_on(&mut self, others: bool) {
        *feed_slot(&mut self.wanted_feed, others) = true;
        *feed_slot(&mut self.next_feed, others) = self.clock.now();
    }

    fn response(&mut self, job: Job, response: Response) -> Option<String> {
        match (job, response) {
            (Job::BackupRead(purpose), Response::Backups { copies }) => self.backup_read(purpose, &copies),
            (Job::BackupWrite { seq, created, hash, forget }, Response::BackupWritten { status }) =>
                self.backup_written(seq, created, hash, forget, status),
            (job, _) if self.saved.backup.wants_job(&job) => self.backup_failed(),
            (Job::Feed { others,first }, Response::Feed { listings,next,state,gone }) => {
                let reading = state == FeedState::Reading;
                let told = self.take_page(feed::FeedPage { others, first, listings, next, state, gone });
                let index = usize::from(others);
                let ads = self.feed.get(index).into_iter().flatten()
                    .filter(|item| item.category != Some(fly_paycore_board_pipe::Category::People)).count();
                // An empty answer of the first relay does not make the board empty.
                if told {
                    if let Some(read) = self.feed_read.get_mut(index) { *read = Some(true); }
                    if self.selected_scope == others { self.diag.feed = Some((self.clock.now(), format!("ok {ads}"))); }
                }
                if reading { self.read_on(others); }
            }
            (Job::Feed { others, .. }, Response::FeedPending) => self.read_on(others),
            (Job::Feed {others, ..}, Response::Error {..}) => {
                if self.selected_scope == others { self.diag.feed = Some((self.clock.now(), "unavailable".to_owned())); }
                if let Some(state) = self.feed_read.get_mut(usize::from(others)) { *state = Some(false); }
                // No relay answered in time: asked again soon, not in 45 seconds
                let time = self.clock.now();
                if let Some(at) = self.next_feed.get_mut(usize::from(others)) {
                    *at = time.checked_add(FEED_RETRY).unwrap_or(time);
                }
            }
            (Job::Edit { id,edit }, Response::Published { status,deletion,listing }) =>
                self.published(&id,edit,listing,status,deletion),
            (Job::Edit { id,edit:Edit::Publish }, Response::Error { code:ErrorCode::BadRequest }) => {
                let mut saved = self.saved.clone();
                if saved.own.get(&id).is_some_and(|e| e.view.event_id.is_empty() && e.threads.is_empty()) {
                    saved.own.remove(&id);
                }
                let state = if self.store(saved).is_ok() { "refused" } else { "unknown" };
                self.finish(state);
            }
            (Job::PrepareReply { id,thread,message,ticket,direct_confirmed }, Response::Prepared { id:event_id,envelope }) => {
                if hash_bytes(&event_id).is_none() || envelope.is_empty() || envelope.len() > 32 * 1024 {
                    self.finish("refused");
                    return None;
                }
                let logged = Chat { id:event_id.clone(),kind:message.kind,text:message.text,incoming:false,
                    created_at:now(),delivery:Some(Delivery::Unknown),retry_envelope:Some(envelope.clone()),reviewed:false,accepted:false,unseen:false };
                let card = message.kind == MessageKind::ContactCard;
                if self.append(&id, &thread, logged).is_ok() {
                    // not saved: the question stays, and is answered again
                    if card { let _ = self.card_back_goes(&id, &thread); }
                    self.deliver(id, thread, event_id, envelope, ticket, direct_confirmed);
                } else { self.finish("refused"); }
            }
            (Job::DeliverReply { id,thread,event_id,.. }, Response::Sent { status,id:sent }) if event_id == sent => {
                if status == Delivery::Unknown { self.finish("unknown"); return None; }
                let mut saved = self.saved.clone();
                let messages = if let Some(own) = saved.own.get_mut(&id) { own.threads.get_mut(&thread) }
                    else { saved.favorites.get_mut(&id).filter(|f| f.view.author == thread).map(|f| &mut f.messages) };
                let Some(row) = messages.and_then(|rows| rows.iter_mut().find(|m| !m.incoming && m.id == event_id)) else {
                    self.finish("unknown"); return None;
                };
                row.delivery = Some(status);
                row.retry_envelope = None;
                // an answer can come soon
                self.inbox_empty = 0;
                let stored = self.store(saved).is_ok();
                self.finish(if !stored { "unknown" } else if status == Delivery::Accepted { "accepted" } else { "refused" });
            }
            (Job::Inbox { id }, Response::Incoming { id:message_id, outer_id, sender, listing, created_at, message }) => {
                self.inbox_empty = 0;
                hash_bytes(&outer_id)?;
                if id != listing || hash_bytes(&sender).is_none() || hash_bytes(&message_id).is_none() {
                    self.pending_done.push_back(outer_id);
                    return None;
                }
                if self.saved.favorites.get(&listing).is_some_and(|item| item.view.author != sender) {
                    self.pending_done.push_back(outer_id);
                    return None;
                }
                let kind = message.kind;
                let stored = self.append(&listing, &sender, Chat {
                    id:message_id,kind:message.kind,text:tag_room(&message.text),incoming:true,created_at,delivery:None,retry_envelope:None,reviewed:false,accepted:false,unseen:true,
                });
                if let Ok(notify) = stored {
                    self.pending_done.push_back(outer_id);
                    if notify {
                        return Some(json!({"jsonrpc":"2.0","method":"paycore.event","params":{
                            "source":"board","event":{"listing":listing,"kind":kind}
                        }}).to_string());
                    }
                }
            }
            (Job::Inbox { .. }, Response::Empty) => self.inbox_empty = self.inbox_empty.saturating_add(1),
            (Job::Edit { .. } | Job::PrepareReply { .. }, Response::Error { .. }) => self.finish("refused"),
            (Job::Edit { .. } | Job::PrepareReply { .. } | Job::DeliverReply { .. }, _) => self.finish("unknown"),
            _ => {}
        }
        None
    }

    /// A relay gives the very event that no relay had acknowledged: it is
    /// published after all, and nothing waits for it any more.
    fn seen_on_board(&mut self) {
        let there = |entry: &Own| (entry.publication_pending || entry.pending_change == Some(Edit::Extend))
            && matches!(entry.pending_change, None | Some(Edit::Extend)) && !entry.archived && !entry.view.event_id.is_empty()
            && self.feed[0].iter().any(|item| !item.others && item.id == entry.view.id && item.author == entry.view.author
                && item.event_id == entry.view.event_id);
        let seen: Vec<String> = self.saved.own.iter().filter(|(id, entry)| there(entry) && self.feeds.confirmed(id) && entry.publication_pending)
            .map(|(id, _)| id.clone()).collect();
        if seen.is_empty() { return; }
        let mut saved = self.saved.clone();
        for id in &seen {
            if let Some(entry) = saved.own.get_mut(id) { entry.publication_pending = false; entry.pending_change = None; }
        }
        let _ = self.store(saved);
    }

    /// The owner's published contact lives 30 days like a listing;
    /// the wallet renews it before then, through Tor only: going direct
    /// needs the owner's word each time.
    fn renew_contact(&mut self) {
        // An existing local card may have been published on the test board.
        // In public previews only an explicit owner action can publish it.
        if cfg!(feature = "preview-public-board") { return; }
        self.seen_on_board();
        let time = self.clock.now();
        if !self.enabled() || time < self.next_renew || !matches!(self.process, Process::Ready(_)) || self.queued.is_some()
            || self.in_flight.is_some() || self.activity.as_ref().is_some_and(|work| work.state == "working")
            || !matches!(self.active_config.as_ref().map(|config| &config.route), Some(Route::Tor { .. })) {
            return;
        }
        // The feed of the last time does not show that the card is on the board now.
        let Some(id) = renewal_due(&self.saved.own, &self.feed[0], now(), |id| self.feeds.confirmed(id)) else { return };
        self.next_renew = time.checked_add(RENEW_EVERY).unwrap_or(time);
        let _ = self.queue_edit("extend", id, false);
    }

    /// Whether the board process is wanted for the copy: switched
    /// on, an erase owed to the relays, or a look asked for.
    fn backup_wanted(&self) -> bool {
        self.backup_keys.is_some() && (self.saved.backup.enabled || self.saved.backup.forget
            || self.backup_queued.is_some() || matches!(self.backup.state, "looking" | "writing" | "erasing"))
    }

    /// The copy goes through Tor only, on a process that is up.
    fn backup_ready(&self) -> bool {
        matches!(self.process, Process::Ready(_))
            && matches!(self.active_config.as_ref().map(|config| &config.route), Some(Route::Tor { .. }))
    }

    /// The cards of the book, as a copy holds them.
    fn book_cards(bridge: &mut HostBridge) -> Result<Vec<crate::backup::Card>, HostFail> {
        let list = through_bridge(bridge, "paycore.contacts.list", json!({}))?;
        // The copy is of Nostr contacts: a GlauxMail one comes back by its invitation only.
        let glaux: BTreeSet<&str> = list.get("contacts").and_then(Value::as_array).into_iter().flatten()
            .filter(|c| c.get("transport").and_then(Value::as_str) == Some("glaux"))
            .filter_map(|c| c.get("key").and_then(Value::as_str)).collect();
        let mut cards: Vec<crate::backup::Card> = contact_names(&list).into_iter()
            .filter(|(k, _)| !glaux.contains(k.as_str()))
            .map(|(k, (n, a))| crate::backup::Card { n: n.chars().take(40).collect::<String>().trim_end().to_owned(), k, a: a.unwrap_or_default() })
            .filter(crate::backup::valid_card).collect();
        cards.sort_by(|a, b| a.k.cmp(&b.k));
        Ok(cards)
    }

    fn cards_hash(cards: &[crate::backup::Card]) -> String {
        let text = serde_json::to_vec(cards).unwrap_or_default();
        hex(&Sha256::digest(&text))
    }

    /// The newest copy that opens, of those the relays returned.
    fn newest_copy(&self, copies: &[fly_paycore_board_pipe::BackupCopy]) -> Option<(crate::backup::Plain, u64)> {
        let keys = self.backup_keys.as_ref()?;
        copies.iter().filter_map(|copy| crate::backup::open(keys, &copy.content).map(|plain| (plain, copy.created_at)))
            .max_by_key(|(plain, created)| (plain.seq, *created))
    }

    fn backup_failed(&mut self) {
        self.backup.state = "failed";
        self.backup.tried = Some(self.clock.now());
    }

    fn backup_read(&mut self, purpose: BackupRead, copies: &[fly_paycore_board_pipe::BackupCopy]) {
        let newest = self.newest_copy(copies);
        if let Some((plain, _)) = &newest {
            self.backup.seen_seq = self.backup.seen_seq.max(plain.seq);
        }
        match purpose {
            BackupRead::Offer => {
                self.backup.looked = true;
                match newest {
                    Some((plain, _)) => {
                        self.backup.found_at = plain.at;
                        self.backup.found = plain.cards;
                        self.backup.state = "found";
                    }
                    None if copies.is_empty() => {
                        self.backup.found.clear();
                        self.backup.state = "none";
                    }
                    None => {
                        // a copy this build cannot open is never written over
                        self.backup.found.clear();
                        self.backup.unreadable = true;
                        self.backup.state = "unreadable";
                    }
                }
            }
            BackupRead::Merge { .. } if !self.saved.backup.wants_write(false) => {}
            BackupRead::Merge { cards, hash } => {
                // write only over what was read: a copy that does not open, a
                // missing copy where one was written or seen, or an older one
                // than seen this session are a relay's failure, not a copy
                let known = !self.saved.backup.written.is_empty() || self.backup.seen_seq > 0;
                let (remote_cards, remote_seq, remote_created) = match &newest {
                    Some((plain, created)) => (plain.cards.clone(), plain.seq, *created),
                    None => (Vec::new(), 0, 0),
                };
                if (!copies.is_empty() && newest.is_none()) || self.backup.unreadable {
                    self.backup.unreadable = true;
                    self.backup.state = "unreadable";
                    return;
                }
                if (newest.is_none() && known) || remote_seq < self.backup.seen_seq {
                    self.backup_failed();
                    return;
                }
                // a fresh book never takes away what the copy holds
                let (all, _) = crate::backup::merge(&cards, &remote_cards);
                let seq = self.saved.backup.seq.max(remote_seq).max(self.backup.seen_seq).saturating_add(1);
                let time = now();
                let created = time.max(self.saved.backup.created.saturating_add(1)).max(remote_created.saturating_add(1))
                    .min(time.saturating_add(600));
                let plain = crate::backup::Plain { v: 1, seq, at: time, cards: all };
                let Some(request) = self.backup_write_request(&plain, created, false) else {
                    self.backup.state = "too_many";
                    // read again no sooner than after a failure
                    self.backup.tried = Some(self.clock.now());
                    return;
                };
                self.backup.state = "writing";
                self.backup_queued = Some((Job::BackupWrite { seq, created, hash, forget: false }, request));
                self.backup.queued_at = Some(self.clock.now());
            }
        }
    }

    fn backup_written(&mut self, seq: u64, created: u64, hash: String, forget: bool, status: Delivery) {
        let current = self.saved.backup.wants_write(forget);
        if status != Delivery::Accepted {
            if current { self.backup_failed(); }
            return;
        }
        // An already submitted write may have reached the relay. Keep its
        // sequence and time, but never finish the opposite operation.
        let mut saved = self.saved.clone();
        saved.backup.seq = seq;
        saved.backup.created = created;
        if current && forget {
            saved.backup.forget = false;
            saved.backup.written = String::new();
        } else if current {
            saved.backup.written = hash;
            saved.backup.due = 0;
        }
        // after a deletion the relays rightly hold nothing: that is no loss to wait out
        self.backup.seen_seq = if forget { 0 } else { self.backup.seen_seq.max(seq) };
        if self.store(saved).is_err() {
            self.backup_failed();
        } else if current {
            self.backup.state = if forget { "off" } else { "saved" };
        }
    }

    fn backup_read_request(&self) -> Option<Request> {
        let keys = self.backup_keys.as_ref()?;
        Some(Request::BackupRead { key: Key(*keys.sign), d: keys.d.clone() })
    }

    fn backup_write_request(&self, plain: &crate::backup::Plain, created: u64, forget: bool) -> Option<Request> {
        let keys = self.backup_keys.as_ref()?;
        let content = crate::backup::seal(keys, plain)?;
        Some(Request::BackupWrite { key: Key(*keys.sign), d: keys.d.clone(), content, created_at: created, forget, direct_confirmed: false })
    }

    /// The next thing the copy needs, from what is saved and what
    /// the window last told of the book; run from `poll` and from the window.
    fn backup_step(&mut self) {
        if let Some(at) = self.backup.queued_at {
            if self.clock.since(at) > Duration::from_secs(600) {
                // a job that could not start in ten minutes is given up and tried again later
                self.backup_queued = None;
                self.backup.queued_at = None;
                self.backup_failed();
            }
        }
        if self.backup_queued.is_some() || self.backup_keys.is_none()
            || matches!(self.in_flight, Some(Job::BackupRead(_) | Job::RetiredBackupRead | Job::BackupWrite { .. })) {
            return;
        }
        if !self.saved.backup.enabled && !self.saved.backup.forget {
            return;
        }
        if !self.backup_ready() {
            if matches!(self.active_config.as_ref().map(|config| &config.route), Some(Route::Direct)) {
                self.backup.state = "tor";
            }
            return;
        }
        if self.backup.tried.is_some_and(|at| self.clock.since(at) < Duration::from_secs(600)) {
            return;
        }
        self.backup.tried = None;
        if self.saved.backup.forget {
            // an empty copy in place of the last one, then a request to delete it
            let seq = self.saved.backup.seq.max(self.backup.seen_seq).saturating_add(1);
            let time = now();
            let created = time.max(self.saved.backup.created.saturating_add(1)).min(time.saturating_add(600));
            let empty = crate::backup::Plain { v: 1, seq, at: time, cards: Vec::new() };
            if let Some(request) = self.backup_write_request(&empty, created, true) {
                self.backup.state = "erasing";
                self.backup_queued = Some((Job::BackupWrite { seq, created, hash: String::new(), forget: true }, request));
                self.backup.queued_at = Some(self.clock.now());
            }
            return;
        }
        if !self.backup.looked {
            // once a session, before anything is written: a look at the copy
            if let Some(read) = self.backup_read_request() {
                self.backup.state = "looking";
                self.backup_queued = Some((Job::BackupRead(BackupRead::Offer), read));
                self.backup.queued_at = Some(self.clock.now());
            }
            return;
        }
        let due = self.saved.backup.due;
        let Some((cards, hash)) = self.backup.cards.clone() else { return };
        if self.backup.unreadable || due == 0 || now() < due || hash == self.saved.backup.written {
            return;
        }
        if let Some(read) = self.backup_read_request() {
            self.backup.state = "writing";
            self.backup_queued = Some((Job::BackupRead(BackupRead::Merge { cards, hash }), read));
            self.backup.queued_at = Some(self.clock.now());
        }
    }

    fn set_backup_enabled(&mut self, enabled: bool) -> Result<(), HostFail> {
        let mut saved = self.saved.clone();
        if enabled && saved.backup.forget {
            // The empty replacement may already be on a relay, even without
            // a receipt. Schedule a fresh copy of an unchanged book too.
            saved.backup.written.clear();
            // and what was seen of it before is not missed when it is gone
            self.backup.seen_seq = 0;
        }
        saved.backup.enabled = enabled;
        saved.backup.forget = !enabled;
        if !enabled { saved.backup.due = 0; }
        self.store(saved)?;

        self.backup_queued = None;
        self.backup.queued_at = None;
        if matches!(self.in_flight, Some(Job::BackupRead(_))) {
            self.in_flight = Some(Job::RetiredBackupRead);
        }
        self.backup.looked = false;
        self.backup.tried = None;
        self.backup.state = if enabled { "looking" } else { "erasing" };
        Ok(())
    }

    /// The window's actions on the copy, and its state. The window
    /// also tells the cards of the book, which a later write takes.
    fn backup_call(&mut self, bridge: &mut HostBridge, params: &Value) -> Result<Value, HostFail> {
        let action = params.get("action").and_then(Value::as_str).unwrap_or("status");
        if self.backup_keys.is_none() { return Err(module_error("backup_unavailable")); }
        self.advance_connection();
        match action {
            "on" | "off" if flag(params, "confirmed") => self.set_backup_enabled(action == "on")?,
            "look" if self.backup_queued.is_none() => {
                if let Some(read) = self.backup_read_request() {
                    self.backup.state = "looking";
                    self.backup.tried = None;
                    self.backup_queued = Some((Job::BackupRead(BackupRead::Offer), read));
                    self.backup.queued_at = Some(self.clock.now());
                }
            }
            "restore" => {
                let book = Self::book_cards(bridge)?;
                let missing: Vec<_> = self.backup.found.iter().filter(|card| !book.iter().any(|known| known.k == card.k)).cloned().collect();
                let mut refused = Vec::new();
                for card in &missing {
                    let mut add = json!({"key":card.k, "name":card.n});
                    if let (false, Some(map)) = (card.a.is_empty(), add.as_object_mut()) { map.insert("address".into(), json!(card.a)); }
                    // One the book refuses does not keep the others from coming back.
                    if let Err(error) = through_bridge(bridge, "paycore.contacts.add", add) {
                        refused.push((card.clone(), error));
                    }
                }
                let none = !missing.is_empty() && refused.len() == missing.len();
                let (left, mut errors): (Vec<_>, Vec<_>) = refused.into_iter().unzip();
                // Those left out are still counted as found and not in the book.
                self.backup.found = left;
                if none { if let Some(error) = errors.pop() { return Err(error); } }
                if self.backup.found.is_empty() && self.backup.state == "found" { self.backup.state = ""; }
            }
            _ => {}
        }
        let cards = Self::book_cards(bridge)?;
        let hash = Self::cards_hash(&cards);
        if self.saved.backup.enabled && self.saved.backup.due == 0 && hash != self.saved.backup.written {
            // a changed book: written after a random wait, so that the time of
            // the copy does not follow the conversation that changed the book
            let mut spread = [0u8; 8];
            let _ = getrandom::getrandom(&mut spread);
            let wait = BACKUP_WAIT_MIN.saturating_add(u64::from_le_bytes(spread).checked_rem(BACKUP_WAIT_SPREAD).unwrap_or(0));
            let mut saved = self.saved.clone();
            saved.backup.due = now().saturating_add(wait);
            self.store(saved)?;
        }
        let found = self.backup.found.iter().filter(|card| !cards.iter().any(|known| known.k == card.k)).count();
        self.backup.cards = Some((cards, hash));
        self.backup_step();
        self.start_job();
        let state = match self.backup.state {
            "" if self.saved.backup.forget => "erasing",
            "" | "saved" if self.saved.backup.enabled && self.saved.backup.due > 0 => "waiting",
            "" if self.saved.backup.enabled => "idle",
            "" => "off",
            state => state,
        };
        Ok(json!({
            "enabled": self.saved.backup.enabled,
            "state": state,
            "saved_at": self.saved.backup.created,
            "found": found, "found_at": self.backup.found_at,
        }))
    }

    pub(super) fn poll(&mut self) -> Vec<String> {
        self.advance_connection();
        self.renew_contact();
        self.backup_step();
        let result = match (&mut self.process, &self.in_flight) {
            (Process::Ready(link), Some(_)) => link.poll(),
            _ => None,
        };
        if result.is_some() { self.diag.job_since = None; }
        let event = match result {
            Some(Ok(response)) => self.in_flight.take().and_then(|job| self.response(job,response)),
            Some(Err(_)) => {
                self.connection_lost();
                None
            }
            None => None,
        };
        self.start_job();
        event.into_iter().collect()
    }
}

mod direct_inbox;
mod feed;
mod people;
#[cfg(test)]
mod tests;
