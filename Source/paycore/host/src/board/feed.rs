//! The public feed of the board as the owner sees it: joined from what the relays
//! gave so far, and kept on the disk so that it is there before they answer.
//! See docs/adr/ADR-087-board-feed-kept.ru.md.
use fly_paycore_clock::LocalClock;
use super::{now, Service};
use crate::{board_identity, module_file::ModuleFile};
use fly_paycore_board_pipe::{Category, FeedState, Gone, Listing, LISTING_SECS, MAX_FEED};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

const DOMAIN: &[u8] = b"GrinSight board feed v1";
const MAX_FILE: usize = 8 * 1024 * 1024;
/// The newest listings of each part of the board that go on the disk.
const KEPT: usize = 200;
/// Open listings of one author, as the board process counts them.
const AUTHOR_LISTINGS: usize = 5;
/// While some relay is silent, what it gave before stays for this long.
const UNSEEN_SECS: u64 = 3 * 24 * 3600;
/// Withdrawals remembered, so that a relay which missed one does not bring it back.
const MARKS: usize = 2_000;
const WRITE_CHANGED: Duration = Duration::from_secs(60);
const WRITE_SAME: Duration = Duration::from_secs(300);

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Part {
    /// When a relay last answered, in unix seconds.
    read_at: u64,
    /// The listings, each with the time it was last given by a relay.
    rows: Vec<(u64, Listing)>,
    /// Listings their authors took off, and when.
    gone: Vec<(String, u64)>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OnDisk {
    board: String,
    parts: [Part; 2],
}

/// What stands behind one part of the feed.
#[derive(Default)]
struct Scope {
    read_at: u64,
    seen: BTreeMap<String, u64>,
    /// The pages of the answer being taken.
    pages: Vec<Listing>,
    gone: BTreeMap<String, u64>,
    /// Given by a relay since the wallet was opened.
    given: BTreeSet<String>,
}

impl Scope {
    fn mark(&mut self, gone: impl Iterator<Item = (String, u64)>, time: u64) {
        for (id, at) in gone {
            let known = self.gone.entry(id).or_default();
            *known = at.max(*known);
        }
        // Whatever was open then has expired by itself.
        self.gone.retain(|_, at| at.saturating_add(LISTING_SECS).saturating_add(3600) > time);
        if self.gone.len() > MARKS {
            let mut marks: Vec<_> = std::mem::take(&mut self.gone).into_iter().collect();
            marks.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            self.gone = marks.into_iter().take(MARKS).collect();
        }
    }
}

pub(super) struct Feeds {
    file: Option<ModuleFile>,
    scopes: [Scope; 2],
    written: Option<Instant>,
    clock: LocalClock,
    changed: bool,
    /// Something may lie in memory or on the disk.
    any: bool,
}

/// The board these listings belong to.
fn board_name() -> Option<String> {
    let board = board_identity::identity()?;
    Some(format!("{}:{}", board.public_key, board.identifier))
}

/// Of two versions of a listing the later one is shown.
fn later(a: &Listing, b: &Listing) -> bool {
    (a.created_at, std::cmp::Reverse(&a.event_id)) > (b.created_at, std::cmp::Reverse(&b.event_id))
}

fn joined<'a>(rows: impl Iterator<Item = &'a Listing>, gone: &BTreeMap<String, u64>, time: u64) -> Vec<Listing> {
    let mut newest = BTreeMap::<&str, &Listing>::new();
    for row in rows {
        if row.expires_at <= time || gone.get(&row.id).is_some_and(|at| *at >= row.created_at) { continue; }
        if newest.get(row.id.as_str()).is_none_or(|known| later(row, known)) { newest.insert(&row.id, row); }
    }
    let mut rows: Vec<_> = newest.into_values().collect();
    rows.sort_unstable_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.event_id.cmp(&b.event_id)));
    let mut authors = BTreeMap::<(&str, bool), usize>::new();
    rows.retain(|row| {
        // one person, one contact: the newest
        let person = row.category == Some(Category::People);
        let count = authors.entry((row.author.as_str(), person)).or_default();
        *count = count.saturating_add(1);
        *count <= if person { 1 } else { AUTHOR_LISTINGS }
    });
    rows.into_iter().take(MAX_FEED).cloned().collect()
}

impl Feeds {
    pub(super) fn new(board: Option<&ModuleFile>, root: &[u8; 32], clock: LocalClock) -> Self {
        let file = board.and_then(|file| ModuleFile::new(file.directory().join("feed"), root, DOMAIN, MAX_FILE).ok());
        Self { file, scopes: Default::default(), written: None, clock, changed: false, any: true }
    }

    /// The feed of the last time. A cache: a file that does not read, or is of
    /// another board, leaves the feed empty and is written over.
    pub(super) fn load(&mut self) -> [Vec<Listing>; 2] {
        let mut feed = [Vec::new(), Vec::new()];
        let saved = self.file.as_ref().and_then(|file| file.load::<OnDisk>().ok());
        let Some(saved) = saved.filter(|saved| board_name().is_some_and(|name| name == saved.board)) else { return feed };
        let time = now();
        for (index, ((part, scope), rows)) in saved.parts.into_iter().zip(&mut self.scopes).zip(&mut feed).enumerate() {
            let known: Vec<_> = part.rows.into_iter()
                .filter(|(_, row)| !row.sold && row.others == (index == 1)).collect();
            scope.read_at = part.read_at.min(time);
            scope.seen = known.iter().map(|(at, row)| (row.id.clone(), (*at).min(time))).collect();
            scope.mark(part.gone.into_iter(), time);
            *rows = joined(known.iter().map(|(_, row)| row), &scope.gone, time);
        }
        feed
    }

    fn save(&mut self, feed: &[Vec<Listing>; 2]) {
        let (Some(file), Some(board)) = (&self.file, board_name()) else { return };
        let wait = if self.changed { WRITE_CHANGED } else { WRITE_SAME };
        if self.written.is_some_and(|at| self.clock.since(at) < wait) { return; }
        let mut parts = [Part::default(), Part::default()];
        for ((part, scope), rows) in parts.iter_mut().zip(&self.scopes).zip(feed) {
            part.read_at = scope.read_at;
            part.gone = scope.gone.iter().map(|(id, at)| (id.clone(), *at)).collect();
            part.rows = rows.iter().take(KEPT)
                .map(|row| (scope.seen.get(&row.id).copied().unwrap_or(scope.read_at), row.clone())).collect();
        }
        // A cache that could not be written is no trouble of the owner's.
        let _ = file.save(&OnDisk { board, parts });
        self.written = Some(self.clock.now());
        self.changed = false;
    }

    pub(super) fn any(&self) -> bool { self.any }

    /// The board is off: nothing of others' listings stays behind.
    pub(super) fn clear(&mut self) {
        if !std::mem::take(&mut self.any) { return; }
        self.scopes = Default::default();
        self.written = None;
        self.changed = false;
        let Some(file) = &self.file else { return };
        let path = file.directory().join("state.bin");
        if std::fs::symlink_metadata(&path).is_ok() && std::fs::remove_file(&path).is_err() {
            let _ = file.save(&OnDisk::default());
        }
    }

    /// A relay gave this listing of the wallet's own board since the wallet was opened.
    pub(super) fn confirmed(&self, id: &str) -> bool {
        self.scopes.first().is_some_and(|scope| scope.given.contains(id))
    }

    /// When a relay last answered, if ever.
    pub(super) fn read_at(&self, others: bool) -> Option<u64> {
        self.scopes.get(usize::from(others)).map(|scope| scope.read_at).filter(|at| *at > 0)
    }
}

pub(super) struct FeedPage {
    pub others: bool,
    pub first: bool,
    pub listings: Vec<Listing>,
    pub next: Option<usize>,
    pub state: FeedState,
    pub gone: Vec<Gone>,
}

impl Service {
    #[cfg(test)]
    pub(super) fn feeds_path(&self) -> Option<std::path::PathBuf> {
        self.feeds.file.as_ref().map(|file| file.directory().join("state.bin"))
    }

    /// Takes one page of the feed. What was there stays until every relay answered.
    /// True when the relays have shown something, or all there is.
    pub(super) fn take_page(&mut self, page: FeedPage) -> bool {
        let FeedPage { others, first, listings, next, state, gone } = page;
        let index = usize::from(others);
        let time = now();
        let (Some(scope), Some(feed)) = (self.feeds.scopes.get_mut(index), self.feed.get_mut(index)) else { return false };
        self.feeds.any = true;
        if first {
            scope.pages.clear();
            scope.mark(gone.into_iter().map(|mark| (mark.id, mark.at)), time);
        }
        let room = MAX_FEED.saturating_sub(scope.pages.len());
        for row in listings.into_iter().filter(|row| row.others == others && !row.sold).take(room) {
            scope.seen.insert(row.id.clone(), time);
            scope.given.insert(row.id.clone());
            scope.pages.push(row);
        }
        let told = state != FeedState::Reading || !scope.pages.is_empty();
        if told { scope.read_at = time; }
        let more = next.filter(|offset| *offset == scope.pages.len() && *offset < MAX_FEED);
        self.page = more.map(|offset| (others, offset));
        let over = more.is_none() && state != FeedState::Reading;
        let whole = over && state == FeedState::Whole;
        let seen = &scope.seen;
        let before = feed.iter().filter(|row| !whole && (!over
            || seen.get(&row.id).is_some_and(|at| time.saturating_sub(*at) < UNSEEN_SECS)));
        let rows = joined(scope.pages.iter().chain(before), &scope.gone, time);
        if *feed != rows {
            *feed = rows;
            self.feeds.changed = true;
        }
        if !over { return told; }
        scope.pages = Vec::new();
        let shown: BTreeSet<&str> = feed.iter().map(|row| row.id.as_str()).collect();
        scope.seen.retain(|id, _| shown.contains(id.as_str()));
        scope.given.retain(|id| shown.contains(id.as_str()));
        self.feeds.save(&self.feed);
        told
    }
}

#[test]
fn many_marks_of_one_second_do_not_push_each_other_out() {
    let mut scope = Scope::default();
    scope.mark((0..MARKS + 500).map(|n| (format!("{n:064x}"), 1_000)), 1_000);
    assert_eq!(scope.gone.len(), MARKS);
    scope.mark(std::iter::once(("new".to_owned(), 1_001)), 1_001);
    assert_eq!((scope.gone.len(), scope.gone.get("new")), (MARKS, Some(&1_001)));
}
