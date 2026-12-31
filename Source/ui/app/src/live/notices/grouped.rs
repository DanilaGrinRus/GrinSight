//! A bounded, in-memory index. Keys and payment IDs stay on the Rust side.
//! An action resolves its stable token again instead of trusting a stale list index.
use super::*;
use crate::ui::{NoticeFeed, NoticeGroup, NoticeItem, NoticeLine};
use std::collections::{BTreeSet, VecDeque};

#[derive(Clone, PartialEq, Eq, Debug)]
enum Destination {
    Chat(String),
    Accepted(String),
    Request(String),
    Group(String),
    Review { incoming: bool, id: String },
    Book,
    Board(String),
    Exchange,
    Network,
    /// A decision of the owner; there is nothing more to open.
    Past { accepted: bool },
}

impl Destination {
    /// The sign of its line in the bell.
    fn sign(&self) -> i32 {
        match self {
            Self::Book | Self::Accepted(_) | Self::Request(_) | Self::Group(_) => 0,
            Self::Chat(_) | Self::Review { .. } => 1,
            Self::Board(_) => 2,
            Self::Exchange => 3,
            Self::Network => 4,
            Self::Past { accepted: true } => 5,
            Self::Past { accepted: false } => 6,
        }
    }
}

#[derive(Clone)]
struct Entry {
    token: i32,
    at: u64,
    peer: String,
    label: String,
    text: String,
    dest: Destination,
    rank: u8,
    unread: bool,
    floating: bool,
    signature: bool,
    /// Told by the bell. A message is counted at "People", and what waits for
    /// a decision stands at the top of the page.
    listed: bool,
}

/// The most lines the bell shows.
const LINES: usize = 30;

#[derive(Default)]
struct Feed {
    serial: i32,
    drafts: VecDeque<(SharedString, SharedString)>,
    entries: VecDeque<Entry>,
    // Endpoint aliases are reconstructed on refresh, never inferred from a display name.
    aliases: BTreeMap<String, (String, String)>,
    reviews: BTreeSet<(bool, String)>,
    payments: Option<BTreeSet<String>>,
    requests: Option<BTreeSet<String>>,
    accepted: Option<BTreeSet<String>>,
    opening: BTreeMap<String, u64>,
    groups: BTreeMap<String, usize>,
    exchange_error: String,
    offline: Option<bool>,
}

thread_local! {
    static FEED: RefCell<Feed> = RefCell::new(Feed::default());
}

impl Feed {
    // A notification can switch an existing phone conversation. Keep unsent
    // text in this session only, and only for the exact destination key.
    fn switch_draft(&mut self, old: SharedString, draft: SharedString, new: SharedString) -> SharedString {
        self.drafts.retain(|(key, _)| key != &old);
        if !old.is_empty() && !draft.is_empty() && draft.len() <= 16_384 && self.aliases.contains_key(old.as_str()) {
            self.drafts.push_front((old, draft));
        }
        let restored = self.drafts.iter().position(|(key, _)| key == &new)
            .and_then(|i| self.drafts.remove(i)).map(|(_, words)| words).unwrap_or_default();
        self.drafts.truncate(MOST);
        restored
    }

    fn identity<'a>(&'a self, entry: &'a Entry) -> (&'a str, &'a str) {
        self.aliases.get(&entry.peer).map_or((entry.peer.as_str(), entry.label.as_str()),
            |(key, name)| (key.as_str(), name.as_str()))
    }

    fn push(&mut self, peer: String, label: String, text: String, dest: Destination, rank: u8, pop: bool) {
        let signature = matches!(dest, Destination::Review { incoming: false, .. });
        let message = rank == 1 && matches!(dest, Destination::Chat(_) | Destination::Group(_));
        let listed = !message && !matches!(dest, Destination::Review { .. } | Destination::Request(_));
        self.serial = self.serial.checked_add(1).unwrap_or(1);
        self.entries.push_front(Entry {
            token: self.serial, at: unix_now(), peer, label, text, dest, rank,
            unread: pop || signature, floating: pop || signature, signature, listed,
        });
        // Retire ordinary history first. A burst cannot evict a waiting signature.
        if self.entries.len() > MOST * 3 {
            if let Some(i) = self.entries.iter().rposition(|e| !e.signature) {
                self.entries.remove(i);
            }
        }
    }

    fn settle(&mut self, token: i32, read: bool) {
        let Some(entry) = self.entries.iter().find(|e| e.token == token) else { return };
        let key = self.identity(entry).0.to_owned();
        let tokens: BTreeSet<_> = self.entries.iter()
            .filter(|e| self.identity(e).0 == key).map(|e| e.token).collect();
        for e in self.entries.iter_mut().filter(|e| tokens.contains(&e.token)) {
            e.floating = false;
            if read { e.unread = false; }
        }
    }

    /// The bell: one thing a line, the newest first. Of what the wallet itself
    /// tells (the board, the exchange, the connection) only the last word counts.
    fn lines(&self, now: u64) -> Vec<NoticeLine> {
        let mut told = BTreeSet::new();
        self.entries.iter().filter(|e| e.listed)
            .filter(|e| !e.peer.starts_with("source:") || told.insert(e.peer.as_str()))
            .take(LINES)
            .map(|e| NoticeLine {
                token: e.token, sign: e.dest.sign(), who: self.identity(e).1.into(), text: e.text.as_str().into(),
                when: chat_time(e.at, now).into(), leads: !matches!(e.dest, Destination::Past { .. }),
            }).collect()
    }

    fn regroup(&self, muted: bool) -> (Vec<NoticeGroup>, Vec<NoticeGroup>, i32) {
        let mut rows: BTreeMap<&str, Vec<&Entry>> = BTreeMap::new();
        for entry in &self.entries {
            rows.entry(self.identity(entry).0).or_default().push(entry);
        }
        let now = unix_now();
        let mut sorted: Vec<_> = rows.values().filter_map(|events| {
            let latest = events.first()?;
            let first = events.iter().copied().max_by_key(|e| (e.rank, e.token))?;
            let decisions = events.iter().filter(|e| matches!(e.dest, Destination::Review { .. })).count();
            let sticky = events.iter().any(|e| e.signature && e.floating);
            let show = sticky || (!muted && events.iter().any(|e| e.floating));
            let unread = !muted && events.iter().any(|e| e.unread && e.listed);
            let items = events.iter().map(|e| NoticeItem {
                token: e.token, text: e.text.as_str().into(), when: chat_time(e.at, now).into(),
            }).collect();
            Some((sticky, latest.token, show, unread, NoticeGroup {
                token: first.token, revision: latest.token, label: self.identity(first).1.into(),
                text: first.text.as_str().into(), decisions: i32::try_from(decisions).unwrap_or(i32::MAX),
                sticky, items: model(items),
            }))
        }).collect();
        sorted.sort_by_key(|(sticky, latest, ..)| std::cmp::Reverse((*sticky, *latest)));
        let count = sorted.iter().filter(|row| row.3).count();
        let floating = sorted.iter().filter(|row| row.2).take(3).map(|row| row.4.clone()).collect();
        (sorted.into_iter().map(|row| row.4).collect(), floating, i32::try_from(count).unwrap_or(i32::MAX))
    }
}

fn muted(app: &App) -> bool { app.global::<crate::ui::Settings>().get_notices_muted() }

fn render(app: &App) {
    let ui = app.global::<NoticeFeed>();
    let (_, floating, count) = FEED.with_borrow(|feed| feed.regroup(muted(app)));
    ui.set_count(count);
    ui.set_lines(model(FEED.with_borrow(|feed| feed.lines(unix_now()))));
    ui.set_floating(model(floating));
    apart::mirror_notices(app);
}

fn visible(app: &App, key: &str) -> bool {
    (app.get_chat_pane_visible() && app.get_chat_key() == key
        && crate::mobile_visibility::reading_window(app.window())) || apart::reading(key)
}

pub(super) fn note(app: &App, kind: usize, text: &str, target: &str) {
    let (peer, name, dest, pop) = match kind {
        CONTACTS => (target.to_owned(), tr("Contact", "Контакт"), Destination::Chat(target.into()), !visible(app, target)),
        BOOK => ("source:book".into(), tr("Address book", "Адресная книга"), Destination::Book, true),
        _ => ("source:board".into(), tr("Listings", "Объявления"), Destination::Board(String::new()), true),
    };
    FEED.with_borrow_mut(|feed| feed.push(peer, name.into(), text.into(), dest, 1, pop && !muted(app)));
    render(app);
}

/// What the owner accepted or declined, as a line of the bell.
pub(super) fn decided(app: &App, accepted: bool, who: &str, what: &str) {
    let said = if accepted { tr("Accepted", "Принято") } else { tr("Declined", "Отклонено") };
    let text = if what.is_empty() { said.to_owned() } else { format!("{said} · {what}") };
    FEED.with_borrow_mut(|feed| {
        let peer = format!("past:{}", feed.serial);
        feed.push(peer, who.to_owned(), text, Destination::Past { accepted }, 0, false);
    });
    render(app);
}

pub(super) fn read_chat(app: &App, key: &str, clear: bool) {
    let changed = FEED.with_borrow_mut(|feed| {
        let mut changed = false;
        if clear { feed.drafts.retain(|(owner, _)| owner.as_str() != key); }
        feed.entries.retain_mut(|e| {
            if let Destination::Chat(peer) = &e.dest {
                if peer == key {
                    changed |= clear || e.unread || e.floating;
                    e.floating = false;
                    e.unread = false;
                    return !clear;
                }
            }
            true
        });
        changed
    });
    if changed { render(app); }
}

fn review_id(w: &Wait) -> Option<(bool, &str)> {
    match w {
        Wait::Incoming(inc) => Some((true, &inc.id)),
        Wait::Sign(op) => Some((false, op)),
        _ => None,
    }
}

fn hint(peer: &str) -> String {
    if peer.is_empty() { return tr("Payment", "Платёж").into(); }
    format!("{}…{}", peer.chars().take(10).collect::<String>(),
        peer.chars().rev().take(5).collect::<String>().chars().rev().collect::<String>())
}

pub(in crate::live) fn refresh(app: &App, view: &View) {
    let pop = !muted(app);
    let mut changed = false;
    let mut accepted = Vec::new();
    with(|f| FEED.with_borrow_mut(|feed| {
        let mut aliases = BTreeMap::new();
        for c in &f.contacts {
            let primary = if c.glaux { contact_routes::peer(&f.contacts, &f.links, c).unwrap_or(c) } else { c };
            let identity = (primary.key.clone(), primary.shown.clone());
            for key in [Some(&c.key), Some(&c.npub), c.address.as_ref()].into_iter().flatten().filter(|s| !s.is_empty()) {
                aliases.insert(key.clone(), identity.clone());
            }
        }
        if aliases != feed.aliases {
            feed.drafts.retain(|(key, _)| aliases.contains_key(key.as_str()));
            feed.aliases = aliases;
            changed = true;
        }
        feed.opening.retain(|key, since| {
            if let Some(i) = f.contacts.iter().position(|c| c.key == *key || c.npub == *key) {
                if let Ok(index) = i32::try_from(i) { accepted.push((key.clone(), index)); }
                return false;
            }
            unix_now().saturating_sub(*since) < 90
        });
        let mut active = BTreeSet::new();
        for (i, wait) in f.waits.iter().enumerate() {
            let Some((incoming, id)) = review_id(wait) else { continue };
            let current = (incoming, id.to_owned());
            active.insert(current.clone());
            if feed.reviews.contains(&current) { continue; }
            let Some(row) = app.get_waiting().row_data(i) else { continue };
            let from = match wait {
                Wait::Incoming(inc) => inc.from.as_str(),
                _ => view.sends.iter().find(|s| s.op == id).and_then(|s| s.to.as_deref()).unwrap_or(""),
            };
            let peer = if from.is_empty() { "source:payment".to_owned() } else { from.to_owned() };
            feed.push(peer, hint(from), row.what.to_string(), Destination::Review { incoming, id: id.into() }, 3, pop);
            changed = true;
        }
        if active != feed.reviews {
            for e in &mut feed.entries {
                if let Destination::Review { incoming, id } = &e.dest {
                    if !active.contains(&(*incoming, id.clone())) {
                        e.dest = Destination::Chat(e.peer.clone());
                        e.unread = false;
                        e.signature = false;
                        e.floating = false;
                        e.rank = 2;
                        e.text = tr("Payment no longer pending", "Платёж больше не ждёт решения").into();
                    }
                }
            }
            feed.reviews = active;
            changed = true;
        }
        if view.history_loaded {
            let mut payments = BTreeSet::new();
            for (key, rows) in &f.plaques {
                for row in rows.iter().filter(|row| row.incoming) {
                    if feed.payments.as_ref().is_some_and(|known| !known.contains(&row.id)) {
                        feed.push(key.clone(), hint(key), row.text.clone(), Destination::Chat(key.clone()), 2, pop);
                        changed = true;
                    }
                    payments.insert(row.id.clone());
                }
            }
            feed.payments = Some(payments);
        }
        if let Some(peers) = &view.sync.peer_discovery {
            let offline = peers.connected == 0;
            if feed.offline.replace(offline) == Some(!offline) {
                let text = if offline { tr("Peer connection lost", "Связь с пирами потеряна") }
                    else { tr("Peer connection restored", "Связь с пирами восстановлена") };
                feed.push("source:network".into(), tr("Connection", "Связь").into(),
                    text.into(), Destination::Network, 1, pop);
                changed = true;
            }
        }
        let error = app.global::<Marketplace>().get_exchange_error().to_string();
        if error != feed.exchange_error {
            feed.exchange_error = error;
            // what the owner typed, and money lying where it lay, are no news of the exchange
            if !matches!(feed.exchange_error.as_str(), "" | "invalid" | "funds_kept" | "deposit_minimum" | "tor_minimum" | "order_precision") {
                feed.push("source:exchange".into(), tr("Exchange", "Биржа").into(),
                    tr("Check the exchange status", "Проверьте состояние биржи").into(), Destination::Exchange, 1, pop);
                changed = true;
            }
        }
    }));
    for (key, index) in accepted {
        let opened = open_accepted(app, index);
        FEED.with_borrow_mut(|feed| feed.push(key.clone(), hint(&key), tr("You are now contacts", "Теперь вы в контактах").into(),
            Destination::Accepted(key), 1, pop && !opened));
        changed = true;
    }
    if changed { render(app); }
}

pub(in crate::live) fn requests(app: &App, arrivals: &[crate::ui::ChatRequestRow], sent: &[crate::ui::ChatRequestRow]) {
    let changed = FEED.with_borrow_mut(|feed| {
        let incoming: BTreeSet<_> = arrivals.iter().map(|r| r.token.to_string()).collect();
        let new = feed.requests.replace(incoming);
        let mut changed = false;
        for row in arrivals.iter().filter(|r| new.as_ref().is_none_or(|old| !old.contains(r.token.as_str()))) {
            let label = if row.name.is_empty() { row.key.to_string() } else {
                fill(tr("{} (unverified)", "{} (не проверено)"), &[row.name.as_str()])
            };
            feed.push(row.npub.to_string(), label, tr("Chat request", "Запрос на общение").into(),
                Destination::Request(row.token.to_string()), 3, !muted(app));
            changed = true;
        }
        let current = sent.iter().filter(|r| r.status == "accepted").map(|r| r.npub.to_string()).collect::<BTreeSet<_>>();
        if let Some(before) = &feed.accepted {
            for peer in current.difference(before) { feed.opening.insert(peer.clone(), unix_now()); }
        }
        feed.accepted = Some(current);
        for e in &mut feed.entries {
            if let Destination::Request(token) = &e.dest {
                if !feed.requests.as_ref().is_some_and(|keys| keys.contains(token)) {
                    e.dest = Destination::Book;
                    e.floating = false;
                    e.unread = false;
                    e.rank = 1;
                    changed = true;
                }
            }
        }
        changed
    });
    if changed { render(app); }
}

pub(in crate::live) fn accepted(key: &str) {
    FEED.with_borrow_mut(|feed| { feed.opening.insert(key.to_owned(), unix_now()); });
}

pub(in crate::live) fn group(app: &App, id: &str, name: &str, unread: usize, displayed: bool) {
    let changed = FEED.with_borrow_mut(|feed| {
        let old = feed.groups.insert(id.to_owned(), unread);
        if displayed || unread == 0 {
            let mut changed = false;
            for e in &mut feed.entries {
                if matches!(&e.dest, Destination::Group(key) if key == id) {
                    changed |= e.unread || e.floating;
                    e.unread = false;
                    e.floating = false;
                }
            }
            changed
        } else if old.is_some_and(|n| n < unread) || old.is_none() {
            feed.push(format!("group:{id}"), name.into(), tr("New group message", "Новое сообщение в группе").into(),
                Destination::Group(id.into()), 1, !muted(app));
            true
        } else { false }
    });
    if changed { render(app); }
}

pub(in crate::live) fn reply(app: &App, listing: &str, peer: &str) {
    let board = app.global::<Marketplace>();
    let title = board.get_personal().iter().chain(board.get_feed().iter())
        .find(|row| row.id == listing).map(|r| r.title.to_string()).unwrap_or_else(|| hint(listing));
    let (key, label) = if peer.is_empty() { ("source:board".into(), tr("Listings", "Объявления").into()) }
        else { (peer.to_owned(), hint(peer)) };
    FEED.with_borrow_mut(|feed| {
        feed.push(key, label, fill(tr("Reply to {}", "Отклик на {}"), &[&title]),
            Destination::Board(listing.to_owned()), 1, !muted(app));
    });
    render(app);
}

fn available(app: &App) -> bool {
    matches!(app.get_page(), 1 | 4) && !app.get_secret_on_screen() && !app.get_private_screen()
        && !app.get_sheet_busy() && !matches!(app.get_sheet(), 3 | 5 | 10 | 11)
}

fn open_accepted(app: &App, index: i32) -> bool {
    if !available(app) || app.get_sheet() != 0 { return false; }
    if app.global::<crate::ui::Device>().get_phone() {
        if app.get_page() != 1 { return false; }
        app.global::<crate::ui::ChatRequests>().invoke_dismiss();
        app.invoke_open_chat(index);
        app.set_page(4);
        app.global::<NoticeFeed>().set_new_contact(app.get_chat_key());
        true
    } else {
        apart::welcome(app, index)
    }
}

fn open(app: &App, token: i32) {
    if !available(app) { return; }
    let Some(e) = FEED.with_borrow(|feed| feed.entries.iter().find(|e| e.token == token).cloned()) else { return };
    if matches!(e.dest, Destination::Past { .. }) { return; }
    let activity = app.global::<Activity>();
    let wait = if let Destination::Review { incoming, id } = &e.dest {
        with(|f| f.waits.iter().position(|w| review_id(w) == Some((*incoming, id.as_str()))))
            .and_then(|i| i32::try_from(i).ok())
    } else { None };
    // Do not replace an active form or discard its local edits.
    if app.get_sheet() != 0 && !matches!(e.dest, Destination::Request(_)) {
        activity.set_open(4);
        return;
    }
    FEED.with_borrow_mut(|feed| feed.settle(token, true));
    activity.set_open(-1);
    render(app);
    match e.dest {
        Destination::Review { .. } => {
            // Only Sign and Incoming can reach this callback. Each opens a review.
            if let Some(i) = wait { app.invoke_act(i, true); }
        }
        Destination::Chat(key) | Destination::Accepted(key) => {
            let at = with(|f| f.contacts.iter().position(|c| c.key == key || c.npub == key || c.address.as_ref() == Some(&key)));
            if let Some(i) = at.and_then(|i| i32::try_from(i).ok()) {
                if !app.global::<crate::ui::Device>().get_phone() && app.get_chat_key() != key.as_str()
                    && matches!(apart::open(app, i), apart::Opened::New | apart::Opened::Already) { return; }
                app.invoke_open_chat(i);
            } else {
                app.invoke_address_book();
            }
        }
        Destination::Request(_) => app.global::<crate::ui::ChatRequests>().invoke_show(false),
        Destination::Book => app.invoke_address_book(),
        Destination::Group(key) => groups::open_notice(app, &key),
        Destination::Board(id) => {
            let m = app.global::<Marketplace>();
            m.set_people(false);
            m.set_modules_view(1);
            m.set_modules_open(true);
            if id.is_empty() { m.invoke_pick(4); }
            else { m.set_detail_id(id.into()); }
        }
        Destination::Exchange => app.global::<Marketplace>().invoke_open_service(2),
        Destination::Past { .. } => {}
        Destination::Network => app.global::<crate::ui::ConnectionCheck>().set_center_open(true),
    }
}

pub(super) fn wire(app: &App) {
    let ui = app.global::<NoticeFeed>();
    let weak = app.as_weak();
    ui.on_switch_draft(|old, words, new| FEED.with_borrow_mut(|feed| feed.switch_draft(old, words, new)));
    ui.on_pause(move |pause| {
        if let Some(app) = weak.upgrade() {
            app.global::<NoticeFeed>().set_paused(pause);
            apart::mirror_notices(&app);
        }
    });
    let weak = app.as_weak();
    ui.on_navigate(move |token| {
        if let Some(app) = weak.upgrade() { open(&app, token); }
    });
    let weak = app.as_weak();
    ui.on_dismiss(move |token, read| {
        let Some(app) = weak.upgrade() else { return };
        FEED.with_borrow_mut(|feed| feed.settle(token, read));
        render(&app);
    });
    let weak = app.as_weak();
    ui.on_history(move |token| {
        let Some(app) = weak.upgrade() else { return };
        if !available(&app) { return; }
        FEED.with_borrow_mut(|feed| {
            for e in &mut feed.entries { e.unread = false; }
            if token > 0 { feed.settle(token, true); }
        });
        app.global::<Activity>().set_open(4);
        render(&app);
    });
    let weak = app.as_weak();
    ui.on_mute_changed(move || {
        if let Some(app) = weak.upgrade() {
            if muted(&app) {
                FEED.with_borrow_mut(|feed| {
                    for e in &mut feed.entries {
                        if !e.signature { e.floating = false; e.unread = false; }
                    }
                });
            }
            render(&app);
        }
    });
}

pub(super) fn forget(app: &App) {
    FEED.with_borrow_mut(|feed| *feed = Feed::default());
    let ui = app.global::<NoticeFeed>();
    ui.set_new_contact(SharedString::new());
    render(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(feed: &mut Feed, key: &str) {
        feed.push(key.into(), "Same".into(), "text".into(), Destination::Chat(key.into()), 2, true);
    }

    #[test]
    fn the_bell_tells_each_thing_once_and_leaves_messages_and_decisions_to_their_places() {
        let mut feed = Feed::default();
        let mut put = |peer: &str, text: &str, dest: Destination, rank: u8| feed.push(peer.into(), "Who".into(), text.into(), dest, rank, true);
        put("source:board", "one", Destination::Board(String::new()), 1);
        put("a", "a message", Destination::Chat("a".into()), 1);
        put("group:g", "a message", Destination::Group("g".into()), 1);
        put("a", "a payment to look at", Destination::Review { incoming: true, id: "x".into() }, 3);
        put("b", "wants to write", Destination::Request("r".into()), 3);
        put("a", "2 GRIN", Destination::Chat("a".into()), 2);
        put("past:1", "Accepted", Destination::Past { accepted: true }, 0);
        put("past:2", "Declined", Destination::Past { accepted: false }, 0);
        put("source:board", "two", Destination::Board(String::new()), 1);
        let lines = feed.lines(unix_now());
        assert_eq!(lines.iter().map(|l| (l.text.as_str(), l.sign, l.leads)).collect::<Vec<_>>(),
            [("two", 2, true), ("Declined", 6, false), ("Accepted", 5, false), ("2 GRIN", 1, true)]);
        // the number on the bell is of the same things; what waits is counted by the page
        let mut quiet = Feed::default();
        quiet.push("a".into(), "Who".into(), "a message".into(), Destination::Chat("a".into()), 1, true);
        quiet.push("b".into(), "Who".into(), "sign".into(), Destination::Review { incoming: false, id: "s".into() }, 3, true);
        assert_eq!(quiet.regroup(false).2, 0);
        for i in 0..50 { quiet.push(i.to_string(), "Who".into(), "paid".into(), Destination::Chat(i.to_string()), 2, false); }
        assert_eq!(quiet.lines(unix_now()).len(), LINES);
    }

    #[test]
    fn phone_drafts_follow_exact_keys_even_for_linked_channels() {
        let mut feed = Feed::default();
        for key in ["a", "b"] { feed.aliases.insert(key.into(), ("same".into(), "same".into())); }
        assert!(feed.switch_draft("a".into(), "mine".into(), "b".into()).is_empty());
        assert_eq!(feed.switch_draft("b".into(), "".into(), "a".into()), "mine");
        assert!(feed.drafts.is_empty());
        assert!(Feed::default().switch_draft("a".into(), "gone".into(), "b".into()).is_empty());
    }

    #[test]
    fn same_names_are_distinct_and_linked_keys_merge_even_after_arrival() {
        let mut feed = Feed::default();
        for _ in 0..10 { line(&mut feed, "a"); }
        line(&mut feed, "b");
        let (rows, popup, count) = feed.regroup(false);
        assert_eq!((rows.len(), popup.len(), count), (2, 2, 2));
        assert_eq!(rows.iter().map(|row| row.items.row_count()).max(), Some(10));
        for key in ["a", "b", "address"] {
            feed.aliases.insert(key.into(), ("merged".into(), "Contact name".into()));
        }
        line(&mut feed, "address");
        let (rows, popup, count) = feed.regroup(false);
        assert_eq!((rows.len(), popup.len(), count), (1, 1, 1));
        assert!(rows.iter().all(|r| r.label == "Contact name" && r.items.row_count() == 12));
    }

    #[test]
    fn dismissed_decisions_stay_in_the_journal_and_never_invoke_actions() {
        let mut feed = Feed::default();
        for i in 0..10 { line(&mut feed, &i.to_string()); }
        for i in 0..2 {
            feed.push("a".into(), "Name".into(), "review".into(),
                Destination::Review { incoming: false, id: i.to_string() }, 3, false);
        }
        let signature = feed.serial;
        line(&mut feed, "a");
        assert_eq!(feed.regroup(false).1.len(), 3);
        let (_, visible, count) = feed.regroup(true);
        assert_eq!((visible.len(), count), (1, 0), "a signature is shown even with the notices off; the page counts it");
        assert!(visible.iter().all(|g| g.decisions == 2 && g.sticky && g.token == signature));
        feed.settle(signature, true);
        let (journal, visible, count) = feed.regroup(true);
        assert!(visible.is_empty());
        assert_eq!(count, 0);
        assert!(journal.iter().any(|g| g.decisions == 2 && g.items.row_count() == 3));
    }

    #[test]
    fn timeout_keeps_unread_and_reordering_cannot_cancel_an_operation() {
        let mut feed = Feed::default();
        line(&mut feed, "a");
        let first = feed.serial;
        line(&mut feed, "b");
        feed.settle(first, false);
        let (_, visible, count) = feed.regroup(false);
        assert_eq!((visible.len(), count), (1, 2));
        assert!(visible.iter().all(|g| g.token != first));
        assert!(review_id(&Wait::Sent("cancel".into())).is_none());
        assert!(review_id(&Wait::Point(1)).is_none());
        assert_eq!(review_id(&Wait::Sign("review".into())), Some((false, "review")));
    }
}
