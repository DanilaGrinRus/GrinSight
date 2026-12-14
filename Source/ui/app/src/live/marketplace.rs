use super::{
    client, hex32, json, spawn, unix_now, App, CallError, Client, ComponentHandle, Value, QUICK,
};
use crate::ui::{
    BoardMessage, ExchangeLine, ExchangeQuote, Glaux, Listing, Marketplace, OpenOrderRow,
    OrderDraft, OwnTradeRow, Settings,
};
use crate::{fill, model, tr};
use fly_paycore_board_pipe::{listing_body_limit, location_tag, place_suggestions, valid_listing_tag};
use fly_safe_display::{amount, foreign_line, foreign_text, parse_amount};
use slint::{Model, SharedString};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use zeroize::Zeroizing;

mod view;

#[derive(Default)]
struct State {
    status_pending: bool,
    feed_pending: bool,
    people_pending: bool,
    people_again: bool,
    feed_loaded_at: u64,
    thread_pending: bool,
    thread_ids: Vec<String>,
    thread_before: Option<u64>,
    drafts: BTreeMap<(String, String), String>,
    sent_draft: Option<SentDraft>,
    seen: BTreeMap<(String, String), BTreeSet<String>>,
    publication_id: String,
    last_publish: Option<Value>,
    exchange_loaded_at: u64,
    exchange_snapshot_at: u64,
    markets: Vec<String>,
    market_details: BTreeMap<String, Value>,
    /// What no open order holds, by asset, as the exchange said last.
    free: BTreeMap<String, String>,
    // 0.5.2: a deposit or withdrawal asked for while the exchange could not take it
    pending_funding: Option<PendingFunding>,
    orders_asked_at: u64,
    balances_asked_at: u64,
    /// 0.5.2B: when the state of the copy of the book was last asked.
    backup_at: u64,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

struct SentDraft {
    owner: (String, String),
    text: String,
    ticket: String,
}

impl State {
    fn finish_draft(&mut self, ticket: &str, outcome: &str) -> bool {
        if !self.sent_draft.as_ref().is_some_and(|d| d.ticket == ticket)
            || !matches!(outcome, "accepted" | "unknown" | "refused" | "cancelled") {
            return false;
        }
        let Some(sent) = self.sent_draft.take() else { return false };
        if outcome == "accepted" && self.drafts.get(&sent.owner) == Some(&sent.text) {
            self.drafts.remove(&sent.owner);
            return true;
        }
        false
    }
}

fn show_reply(app: &App) {
    let m = app.global::<Marketplace>();
    let owner = (m.get_thread_listing().to_string(), m.get_thread_id().to_string());
    let text = STATE.with_borrow(|state| state.drafts.get(&owner).cloned().unwrap_or_default());
    m.set_thread_draft(text.into());
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool) == Some(true)
}

fn stable_id(id: &str) -> bool {
    hex32(id).is_some()
}

pub(super) fn reply_arrived(app: &App, event: &Value) {
    let listing = field(event, "listing");
    if stable_id(listing) && matches!(app.get_page(), 1 | 4 | 5) {
        app.global::<Marketplace>().set_reply_notice(listing.into());
    }
}

fn category(value: &str) -> Option<&'static str> {
    match value {
        "sell" | "selling" | "продаю" => Some("sell"),
        "buy" | "buying" | "покупаю" => Some("buy"),
        "trade" | "trading" | "swap" | "exchange" | "меняю" => Some("trade"),
        "service" | "services" | "услуги" => Some("services"),
        "job" | "jobs" | "work" | "работа" => Some("jobs"),
        "people" | "contacts" | "люди" | "контакты" => Some("people"),
        _ => None,
    }
}

fn listing(value: &Value) -> Option<Listing> {
    let id = field(value, "id");
    if !stable_id(id) {
        return None;
    }
    let title = foreign_line(field(value, "title"), 120).text;
    if title.is_empty() {
        return None;
    }
    let place = foreign_line(field(value, "location"), 120).text;
    let place_tag = location_tag(&place).unwrap_or_default();
    let description = foreign_text(field(value, "text"), 2000).text;
    let mut search = format!("{title} {description} {place}");
    let tags = value.get("tags").and_then(Value::as_array);
    for tag in tags.into_iter().flatten().take(8).filter_map(Value::as_str) {
        let tag = foreign_line(tag, 32).text;
        // 0.5.2B: found by "design" and by "#design" alike
        search.push_str(&format!(" {tag} #{tag}"));
    }
    let price = parse_amount(field(value, "price"))
        .ok()
        .map_or_else(String::new, amount);
    Some(Listing {
        id: id.into(),
        title: title.into(),
        description: description.into(),
        category: category(field(value, "category")).unwrap_or("").into(),
        price: price.into(),
        place: place.into(),
        place_tag: place_tag.into(),
        search: search.into(),
        own: flag(value, "own"),
        archived: flag(value, "archived"),
        sold: flag(value, "sold"),
        notifications: flag(value, "notifications"),
        external: flag(value, "others"),
        unseen: count(value, "unseen"),
    })
}

/// 0.5.0: a count the host gives, bounded for showing.
fn count(value: &Value, key: &str) -> i32 {
    value.get(key).and_then(Value::as_u64).map_or(0, |n| i32::try_from(n.min(9_999)).unwrap_or(0))
}

fn rows(value: &Value, key: &str, limit: usize) -> Vec<Listing> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(limit)
        .filter_map(listing)
        .collect()
}

fn status_code(error: &CallError) -> &'static str {
    match error {
        CallError::Rpc { code: -32601, .. } => "unsupported",
        CallError::Rpc { name, .. } if name == "rate_limited" => "rate_limited",
        CallError::Rpc { name, .. } if name == "session_expired" => "session_expired",
        CallError::Rpc { name, .. } if name == "outcome_unknown" => "outcome_unknown",
        CallError::Rpc { name, .. } if name == "board_private_reference" => {
            "board_private_reference"
        }
        CallError::Rpc { name, .. } if name == "board_listings_full" => "board_listings_full",
        CallError::Rpc { name, .. } if name == "board_favorites_full" => "board_favorites_full",
        CallError::Rpc { name, .. } if name == "board_busy" || name == "exchange_busy" => "busy",
        CallError::Rpc { name, .. } if name == "exchange_needs_tor" || name == "board_offline" => {
            "unavailable"
        }
        CallError::Rpc { name, .. } if name == "exchange_order_precision" => "order_precision",
        CallError::Rpc { name, .. } if name == "exchange_order_funds" => "order_funds",
        CallError::Rpc { name, .. } if name == "exchange_order_unavailable" => "order_unavailable",
        CallError::Rpc { .. } => "refused",
        _ => "unavailable",
    }
}

fn show_board_status(app: &App, result: Result<Value, CallError>) {
    let m = app.global::<Marketplace>();
    let reply = match result {
        Ok(reply) if reply.get("enabled").and_then(Value::as_bool).is_some() => reply,
        Err(CallError::Rpc { code: -32601, .. }) => {
            m.set_board_available(false);
            m.set_board_enabled(false);
            m.set_reply_notice("".into());
            return;
        }
        _ => {
            m.set_board_phase("unavailable".into());
            m.set_board_worker_busy(false);
            m.set_board_route("offline".into());
            m.set_pending_action("".into());
            m.set_pending_id("".into());
            return;
        }
    };
    let enabled = flag(&reply, "enabled");
    m.set_board_available(
        reply
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(true),
    );
    m.set_board_enabled(enabled);
    // Reading a status cannot grant consent to enable a service.
    let feed_state = if flag(&reply, "feed_others") == m.get_others() {
        match reply.get("feed_read").and_then(Value::as_bool) {
            Some(true) => "ready", Some(false) => "unavailable", None => "loading",
        }
    } else { "loading" };
    m.set_feed_state(feed_state.into());
    m.set_board_diag(if feed_state == "ready" { SharedString::new() } else { board_diag(reply.get("diag").unwrap_or(&Value::Null)).into() });
    m.set_unseen(if enabled { count(&reply, "unseen") } else { 0 });
    // 0.5.3B: new replies and an ended publication are notices
    super::notices::board_unseen(app, m.get_unseen());
    let route = match field(&reply, "route") {
        "tor" => "tor",
        "direct" => "direct",
        _ => "offline",
    };
    if m.get_board_route().as_str() != route {
        m.set_pending_action("".into());
        m.set_pending_id("".into());
    }
    m.set_board_route(route.into());
    m.set_direct_allowed(flag(&reply, "direct_allowed"));
    m.set_board_direct_only(flag(&reply, "direct_only"));
    m.set_board_reason(
        match field(&reply, "reason") {
            "board_direct_relays" => "board_direct_relays",
            "board_storage" => "board_storage",
            _ => "",
        }
        .into(),
    );
    m.set_board_phase(
        match field(&reply, "phase") {
            "ready"
                if enabled
                    && route != "offline"
                    && (route != "direct" || flag(&reply, "direct_allowed")) =>
            {
                "ready"
            }
            "consent" => "consent",
            "starting" => "starting",
            "off" => "off",
            _ => "unavailable",
        }
        .into(),
    );
    let activity = reply.get("activity").unwrap_or(&Value::Null);
    let state = activity_state(activity);
    if STATE.with_borrow_mut(|s| s.finish_draft(field(activity, "ticket"), state)) {
        show_reply(app);
    }
    m.set_board_worker_busy(state == "working");
    let publication_id = STATE.with_borrow(|state| state.publication_id.clone());
    if !state.is_empty()
        && m.get_publish_state() == "working"
        && !publication_id.is_empty()
        && field(activity, "id") == publication_id
    {
        m.set_publish_state(state.into());
    }
    super::notices::publication(app);
    if !enabled {
        m.set_reply_notice("".into());
        m.set_external_count(-1);
        m.set_feed_people(0);
        m.set_feed(model(Vec::new()));
        m.set_personal(model(Vec::new()));
        m.set_compose(false);
        m.invoke_close_thread();
    }
}

/// 0.5.2: what the board process has been through, in one line, while the
/// feed has not come: the owner can tell a feed that is on its way from one
/// that is never asked for or keeps being interrupted.
fn board_diag(diag: &Value) -> String {
    let number = |name: &str| diag.get(name).and_then(Value::as_u64);
    let mut parts: Vec<String> = Vec::new();
    if diag.get("wanted").and_then(Value::as_bool) == Some(false) {
        parts.push(tr("the feed has not been asked for yet", "ленту ещё не запрашивали").into());
    }
    if let (Some(job), Some(secs)) = (diag.get("job").and_then(Value::as_str), number("job_secs")) {
        let what = match job {
            "feed" => tr("the feed", "ленту"),
            "inbox" => tr("replies", "отклики"),
            "edit" => tr("a publication", "публикацию"),
            "reply" => tr("a reply", "ответ"),
            _ => tr("a request", "запрос"),
        };
        parts.push(fill(tr("waiting {} s for {}", "ждём {} с ответа на {}"), &[&secs.to_string(), what]));
    }
    if let (Some(feed), Some(secs)) = (diag.get("feed").and_then(Value::as_str), number("feed_secs")) {
        let ago = secs.to_string();
        parts.push(match feed.strip_prefix("ok ") {
            Some(count) => fill(tr("last read: {} listings, {} s ago", "последнее чтение: {} объявл., {} с назад"), &[count, &ago]),
            None if feed == "unavailable" => fill(tr("last read: no relay answered, {} s ago", "последнее чтение: ни одно реле не ответило, {} с назад"), &[&ago]),
            None => fill(tr("last read: the board process stopped, {} s ago", "последнее чтение: процесс доски остановился, {} с назад"), &[&ago]),
        });
    }
    let (restarts, pauses) = (number("restarts").unwrap_or(0), number("pauses").unwrap_or(0));
    if restarts > 1 || pauses > 0 {
        let why = match diag.get("last_pause").and_then(Value::as_str) {
            Some("network") => tr("the network was set up anew", "сеть настраивалась заново"),
            Some("settings") => tr("the settings changed", "изменились настройки"),
            _ => tr("other", "другое"),
        };
        parts.push(fill(tr("board process started {} times, stopped {} (last: {})", "процесс доски запускался {} раз, останавливался {} (последний раз: {})"),
            &[&restarts.to_string(), &pauses.to_string(), why]));
    }
    parts.join(" · ")
}

fn activity_state(value: &Value) -> &'static str {
    match field(value, "state") {
        "working" => "working",
        "accepted" => "accepted",
        "unknown" => "unknown",
        "refused" => "refused",
        "cancelled" | "canceled" => "cancelled",
        _ => "",
    }
}

fn feed_pages(
    client: &Client,
    others: bool,
    view: &str,
    key: &str,
    limit: usize,
) -> Result<Vec<Listing>, CallError> {
    let mut offset = 0u64;
    let mut items = Vec::new();
    for _ in 0..32 {
        let reply = client.call(
            "host.board.feed",
            json!({
                "others": others, "view": view, "offset": offset,
            }),
            QUICK,
        )?;
        for row in rows(&reply, key, 16) {
            if !items.iter().any(|known: &Listing| known.id == row.id) {
                items.push(row);
            }
        }
        if items.len() >= limit {
            break;
        }
        let Some(next) = reply.get("next_offset").and_then(Value::as_u64) else {
            break;
        };
        if next <= offset || next > 500 {
            break;
        }
        offset = next;
    }
    items.truncate(limit);
    Ok(items)
}

/// 0.5.2: My details, "Publish my contact". The board is asked for the
/// listings of this wallet first; a contact that stands there already is
/// shown, not published a second time.
fn check_own_contact(app: &App) {
    let m = app.global::<Marketplace>();
    let Some(c) = client() else {
        m.set_own_contact("error".into());
        return;
    };
    if !m.get_board_enabled() || m.get_board_phase() != "ready" {
        m.set_own_contact("".into());
        return;
    }
    spawn(
        app,
        move || feed_pages(&c, false, "mine", "my_listings", 120),
        move |app, reply| {
            let m = app.global::<Marketplace>();
            if !m.get_board_enabled() {
                m.set_own_contact("".into());
                return;
            }
            match reply {
                Ok(items) => {
                    if published_contact(&items) {
                        m.set_own_contact("yes".into());
                        m.set_personal(model(items));
                    } else {
                        m.set_own_contact("no".into());
                        if m.get_board_phase() == "ready" && !m.get_board_busy() {
                            m.set_people(true);
                            m.set_publish_state("".into());
                            m.set_publication_token("".into());
                            m.set_compose_kind("people".into());
                            m.set_compose(true);
                        }
                    }
                }
                Err(_) => m.set_own_contact("error".into()),
            }
        },
    );
}

/// 0.5.3B: the address book reads the people of the board itself, whatever
/// tab of the board is open (the board's feed is read only while it is
/// shown): the relays asked again when `ask`, the people of the feed, and
/// this wallet's own contact, which the feed leaves out.
pub(super) fn book_people(app: &App, ask: bool) {
    let m = app.global::<Marketplace>();
    if !m.get_board_enabled() { return; }
    let Some(c) = client() else { return };
    if STATE.with_borrow_mut(|s| {
        if s.people_pending {
            s.people_again |= ask;
            return true;
        }
        s.people_pending = true;
        false
    }) { return; }
    spawn(
        app,
        move || -> Result<Vec<Listing>, CallError> {
            if ask {
                let _ = c.call("host.board.feed", json!({"others": false, "view": "people", "offset": 0, "refresh": true}), QUICK);
            }
            let mut people: Vec<Listing> = feed_pages(&c, false, "mine", "my_listings", 120)?
                .into_iter().filter(|row| row.category == "people").collect();
            people.extend(feed_pages(&c, false, "people", "listings", 500)?
                .into_iter().filter(|row| row.category == "people"));
            Ok(people)
        },
        |app, reply| {
            let again = STATE.with_borrow_mut(|s| {
                s.people_pending = false;
                std::mem::take(&mut s.people_again)
            });
            if app.global::<Marketplace>().get_board_enabled() {
                if let Ok(people) = reply { super::address_book::set_people(app, people); }
                if again { book_people(app, true); }
            }
        },
    );
}

fn published_contact(items: &[Listing]) -> bool {
    items.iter().any(|row| row.category == "people" && !row.archived && !row.sold)
}

fn load_feed(app: &App) {
    let Some(c) = client() else { return };
    let m = app.global::<Marketplace>();
    if !m.get_board_enabled() || m.get_tab() == 0 || STATE.with_borrow(|s| s.feed_pending) {
        return;
    }
    let others = m.get_others();
    let tab = m.get_tab();
    STATE.with_borrow_mut(|s| {
        s.feed_pending = true;
        s.feed_loaded_at = unix_now();
    });
    spawn(
        app,
        move || -> Result<Vec<Listing>, CallError> {
            if tab == 2 {
                let mut mine = feed_pages(&c, false, "mine", "my_listings", 120)?;
                mine.extend(feed_pages(&c, false, "favorites", "favorites", 100)?);
                Ok(mine)
            } else {
                feed_pages(&c, others, "public", "listings", 500)
            }
        },
        move |app, reply| {
            STATE.with_borrow_mut(|s| s.feed_pending = false);
            let m = app.global::<Marketplace>();
            if !m.get_board_enabled() {
                return;
            }
            if m.get_others() != others || m.get_tab() != tab {
                load_feed(app);
                return;
            }
            if let Ok(items) = reply {
                if tab == 2 {
                    m.set_personal(model(items));
                } else {
                    let feed: Vec<_> = items.into_iter().filter(|row| !row.archived).collect();
                    if others {
                        m.set_external_count(
                            i32::try_from(feed.iter().filter(|row| row.external).count())
                                .unwrap_or_default(),
                        );
                    }
                    let people = feed.iter().filter(|row| row.category == "people").count();
                    m.set_feed_people(i32::try_from(people).unwrap_or_default());
                    m.set_feed(model(feed));
                    // 0.5.3B: the people of the board are shown in the address book window too
                    super::address_book::refresh(app);
                }
                load_contact_updates(app);
            }
        },
    );
}

/// 0.5.2B: the new names of people the owner took as contacts from the
/// address book; asked after the feed, which holds the people as they are now.
fn load_contact_updates(app: &App) {
    let Some(c) = client() else { return };
    if !app.global::<Marketplace>().get_board_enabled() {
        return;
    }
    spawn(
        app,
        move || c.call("host.board.contact_updates", json!({}), QUICK),
        |app, reply| {
            let rows: Vec<crate::ui::ContactUpdate> = reply.ok().as_ref()
                .and_then(|value| value.get("updates")).and_then(Value::as_array).into_iter().flatten()
                .filter_map(|row| {
                    let key = field(row, "key");
                    (key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())).then(|| crate::ui::ContactUpdate {
                        key: key.into(),
                        name: foreign_line(field(row, "name"), 40).text.into(),
                        now: foreign_line(field(row, "now"), 120).text.into(),
                    })
                })
                .take(20)
                .collect();
            app.global::<Marketplace>().set_contact_updates(model(rows));
        },
    );
}

/// 0.5.2B: the state of the copy of the contact book, in the owner's words.
fn backup_note(state: &str, saved_at: u64, found_at: u64) -> String {
    let date = |at: u64| if at == 0 { String::new() } else { utc_time(at) };
    match state {
        "idle" | "saved" if saved_at > 0 => tr("The copy was last written {}.", "Копия последний раз записана {}.").replace("{}", &date(saved_at)),
        "idle" | "saved" => tr("No copy written yet.", "Копия ещё не записана.").to_owned(),
        "waiting" => tr("The book changed: the copy is written within a few hours.", "Книга изменилась: копия запишется в ближайшие часы.").to_owned(),
        "looking" => tr("Looking for a copy…", "Ищем копию…").to_owned(),
        "writing" => tr("Writing the copy…", "Записываем копию…").to_owned(),
        "erasing" => tr("Replacing the copy on the relays with an empty one…", "Заменяем копию на релеях пустой…").to_owned(),
        "off" => String::new(),
        "found" => tr("A copy written {} was found.", "Найдена копия, записанная {}.").replace("{}", &date(found_at)),
        "none" => tr("No copy was found on the relays.", "На релеях копии нет.").to_owned(),
        "unreadable" => tr("A copy was found, but it does not open with these words.", "Копия есть, но этими словами она не открывается.").to_owned(),
        "failed" => tr("The relays did not answer: the wallet tries again later.", "Релеи не ответили: кошелёк попробует позже.").to_owned(),
        "tor" => tr("The copy goes through Tor only: switch the connection back to Tor.", "Копия ходит только через Tor: верните подключение через Tor.").to_owned(),
        "too_many" => tr("Too many contacts for one copy.", "Слишком много контактов для одной копии.").to_owned(),
        _ => String::new(),
    }
}

fn show_backup(app: &App, value: &Value) {
    let m = app.global::<Marketplace>();
    m.set_backup_available(true);
    m.set_backup_on(flag(value, "enabled"));
    let at = |name: &str| value.get(name).and_then(Value::as_u64).unwrap_or(0);
    m.set_backup_note(backup_note(field(value, "state"), at("saved_at"), at("found_at")).into());
    m.set_backup_found(i32::try_from(at("found")).unwrap_or(0));
}

/// 0.5.2B: an action on the copy, or only its state.
fn backup_call(app: &App, action: &str, confirmed: bool) {
    let Some(c) = client() else { return };
    let params = json!({ "action": action, "confirmed": confirmed });
    let changes = action != "status";
    spawn(
        app,
        move || c.call("host.board.backup", params, QUICK),
        move |app, reply| match reply {
            Ok(value) => {
                show_backup(app, &value);
                if changes {
                    super::refresh(app);
                }
            }
            Err(_) => app.global::<Marketplace>().set_backup_available(false),
        },
    );
}

fn contact_update(app: &App, key: &str, accept: bool) {
    let Some(c) = client() else { return };
    let params = json!({ "key": key, "accept": accept });
    spawn(
        app,
        move || c.call("host.board.contact_update", params, QUICK),
        |app, _| {
            super::refresh(app);
            load_contact_updates(app);
        },
    );
}

fn display_message(entry: &Value, testnet: bool) -> Option<BoardMessage> {
    let id = field(entry, "id");
    if !stable_id(id) {
        return None;
    }
    let kind = field(entry, "kind");
    let raw = field(entry, "text");
    let incoming = flag(entry, "incoming");
    let (shown, reviewed) = match kind {
        "text" => (foreign_text(raw, 2000).text, false),
        "contact_card" => {
            let card = crate::contact_card::app_link(raw, testnet).ok()?;
            let name = foreign_line(card.name.as_deref().unwrap_or_default(), 80).text;
            let details = [card.address.as_deref().unwrap_or_default(), &card.key].join("\n");
            (format!("{name}\n{details}"), flag(entry, "reviewed"))
        }
        "glaux_offer" if super::glaux::signed_invite(raw) => (
            foreign_line(field(entry, "name"), 80).text,
            flag(entry, "reviewed"),
        ),
        _ => return None,
    };
    Some(BoardMessage {
        id: id.into(),
        delivery: match (incoming, field(entry, "delivery")) {
            (true, _) => "",
            (false, "accepted") => tr("Relay accepted the message", "Релей принял сообщение"),
            (false, "refused") => tr("Relay refused the reply", "Релей отклонил отклик"),
            (false, _) => tr("Relay acknowledgement is missing", "Подтверждение от релея не получено"),
        }.into(),
        text: shown.into(),
        incoming,
        unseen: incoming && flag(entry, "unseen"),
        kind: kind.into(),
        reviewed,
    })
}

fn load_thread(app: &App, before: Option<u64>) {
    let Some(c) = client() else { return };
    let m = app.global::<Marketplace>();
    let id = m.get_thread_listing();
    let thread = m.get_thread_id();
    if !stable_id(&id) || !m.get_board_enabled() || STATE.with_borrow(|s| s.thread_pending) {
        return;
    }
    let key = id.to_string();
    let selected = thread.to_string();
    let mut params = if selected.is_empty() {
        json!({ "id": key })
    } else {
        json!({ "id": key, "thread": selected })
    };
    if let (Some(cursor), Some(params)) = (before, params.as_object_mut()) {
        params.insert("before".into(), cursor.into());
    }
    let testnet = app.get_testnet();
    STATE.with_borrow_mut(|s| s.thread_pending = true);
    spawn(
        app,
        move || c.call("host.board.thread", params, QUICK),
        move |app, result| {
            STATE.with_borrow_mut(|s| s.thread_pending = false);
            let m = app.global::<Marketplace>();
            if !m.get_board_enabled() || m.get_thread_listing() != id || m.get_thread_id() != thread
            {
                if !m.get_thread_listing().is_empty() {
                    load_thread(app, None);
                }
                return;
            }
            let Ok(reply) = result else { return };
            let threads = reply
                .get("threads")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(64)
                .filter_map(|item| {
                    let id = field(item, "id");
                    stable_id(id).then_some((id, item))
                })
                .collect::<Vec<_>>();
            STATE.with_borrow_mut(|s| {
                s.thread_ids = threads.iter().map(|(id, _)| (*id).to_owned()).collect()
            });
            let choices = threads
                .iter()
                .enumerate()
                .map(|(index, (_, item))| {
                    let name = foreign_line(field(item, "name"), 80).text;
                    if name.is_empty() {
                        format!(
                            "{} {}",
                            tr("Conversation", "Переписка"),
                            index.saturating_add(1)
                        )
                        .into()
                    } else {
                        SharedString::from(name)
                    }
                })
                .collect();
            m.set_thread_choices(model(choices));
            let selection = reply
                .get("selected")
                .and_then(Value::as_str)
                .unwrap_or(thread.as_str());
            let chosen = match selection {
                "" => threads.first(),
                id => threads.iter().find(|(key, _)| *key == id),
            };
            if let Some((id, item)) = chosen {
                if m.get_thread_id() != *id {
                    m.set_pending_action("".into());
                    m.set_pending_id("".into());
                    m.set_thread_id((*id).into());
                    show_reply(app);
                }
                let page: Vec<BoardMessage> = item
                    .get("messages")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .take(200)
                    .filter_map(|entry| display_message(entry, testnet))
                    .collect();
                let mut messages = m.get_messages().iter().collect::<Vec<_>>();
                if before.is_some() {
                    let mut older = page;
                    older.retain(|entry| !messages.iter().any(|present| present.id == entry.id));
                    older.append(&mut messages);
                    messages = older;
                } else {
                    for entry in page {
                        if let Some(present) =
                            messages.iter_mut().find(|present| present.id == entry.id)
                        {
                            *present = entry;
                        } else {
                            messages.push(entry);
                        }
                    }
                }
                if before.is_some() || STATE.with_borrow(|s| s.thread_before.is_none()) {
                    STATE.with_borrow_mut(|s| {
                        s.thread_before = item.get("before").and_then(Value::as_u64)
                    });
                    m.set_thread_has_older(flag(item, "has_older"));
                }
                m.set_messages(model(messages));
            }
        },
    );
}

/// The open thread is on the screen: in the main window, or in the modules
/// window of its own when that one shows it.
fn thread_read_on_screen(app: &App) -> bool {
    (app.get_board_thread_visible() && crate::mobile_visibility::reading_window(app.window()))
        || super::modules_apart::thread_visible()
}

/// Acknowledge displayed rows together, including older pages the next refresh will not fetch.
fn row_shown(app: &App, listing: &str, thread: &str, id: &str) {
    let m = app.global::<Marketplace>();
    if !thread_read_on_screen(app)
        || m.get_thread_listing() != listing || m.get_thread_id() != thread || !stable_id(id) {
        return;
    }
    let first = STATE.with_borrow_mut(|s| {
        let first = s.seen.is_empty();
        s.seen.entry((listing.to_owned(), thread.to_owned())).or_default().insert(id.to_owned());
        first
    });
    if !first { return; }
    let weak = app.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(30), move || {
        let pages = STATE.with_borrow_mut(|s| std::mem::take(&mut s.seen));
        let Some(app) = weak.upgrade() else { return };
        for ((listing, thread), ids) in pages {
            let Some(c) = client() else { return };
            let params = json!({"id":listing,"thread":thread,"messages":ids});
            spawn(&app, move || c.call("host.board.seen", params, QUICK), move |app, result| {
                let m = app.global::<Marketplace>();
                if result.is_err() || m.get_thread_listing() != listing || m.get_thread_id() != thread {
                    return;
                }
                let rows = m.get_messages();
                for (index, mut row) in rows.iter().enumerate() {
                    if row.incoming && row.unseen && ids.contains(row.id.as_str()) {
                        row.unseen = false;
                        rows.set_row_data(index, row);
                    }
                }
            });
        }
    });
}

fn safe_decimal(value: &str) -> Option<&str> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if value.len() > 32
        || whole.is_empty()
        || (value.contains('.') && fraction.is_empty())
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some(value)
}

fn safe_asset(value: &str) -> Option<&str> {
    (!value.is_empty()
        && value.len() <= 12
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()))
    .then_some(value)
}

fn market_name(value: &str) -> Option<&str> {
    let (base, quote) = value.split_once('-')?;
    safe_asset(base)?;
    safe_asset(quote)?;
    (base == "GRIN" && quote != "GRIN").then_some(value)
}

fn utc_time(seconds: u64) -> String {
    let hours = seconds
        .checked_div(3600)
        .unwrap_or(0)
        .checked_rem(24)
        .unwrap_or(0);
    let minutes = seconds
        .checked_div(60)
        .unwrap_or(0)
        .checked_rem(60)
        .unwrap_or(0);
    format!("{hours:02}:{minutes:02} UTC")
}

fn quote(value: &Value, detail: Option<&Value>, now: u64) -> Option<ExchangeQuote> {
    let market = market_name(field(value, "name"))?;
    let base = safe_asset(field(value, "base"))?;
    let asset = safe_asset(field(value, "quote"))?;
    if base != "GRIN" || format!("{base}-{asset}") != market {
        return None;
    }
    let detail = detail.unwrap_or(&Value::Null);
    let traded_at = detail
        .get("traded_at")
        .and_then(Value::as_u64)
        .filter(|time| *time != 0 && *time <= now && now.saturating_sub(*time) <= 86_400);
    let checked_at = detail
        .get("checked_at")
        .and_then(Value::as_u64)
        .filter(|time| *time != 0 && *time <= now && now.saturating_sub(*time) <= 86_400);
    let (words, rate, at, stale) = match (field(detail, "status"), traded_at, checked_at) {
        ("recent", Some(time), Some(_)) => {
            let price = safe_decimal(field(detail, "price"))?;
            let clock = utc_time(time);
            (
                format!("≈ {price} {asset} · OrkoSwap · {clock}"),
                price,
                clock,
                now.saturating_sub(time) > 900,
            )
        }
        ("no_recent_trades", _, Some(time)) => {
            let clock = utc_time(time);
            let words = tr("No trades in the last 24 hours", "Сделок за сутки не было");
            (format!("{words} · OrkoSwap · {clock}"), "", clock, true)
        }
        _ => (
            tr("Exchange quote unavailable", "Котировка биржи недоступна").to_owned(),
            "",
            String::new(),
            true,
        ),
    };
    let shown = |key| view::price_text(field(value, key), asset).unwrap_or_default();
    Some(ExchangeQuote {
        market: market.into(),
        asset: asset.into(),
        message: words.into(),
        stale,
        rate: rate.into(),
        at: at.into(),
        last: shown("last_price").into(),
        bid: shown("best_bid").into(),
        ask: shown("best_ask").into(),
        checked: checked_at.map(utc_time).unwrap_or_default().into(),
    })
}

/// Fills the tables of the market the owner is looking at: the chosen one,
/// or the first listed while nothing is chosen.
fn show_market(app: &App) {
    let m = app.global::<Marketplace>();
    let wanted = m.get_market_name();
    let quotes = m.get_quotes();
    let chosen = quotes
        .iter()
        .find(|quote| quote.market == wanted)
        .or_else(|| quotes.iter().next());
    let Some(quote) = chosen else {
        m.set_chosen(ExchangeQuote::default());
        m.set_book_known(false);
        m.set_book_asks(model(Vec::new()));
        m.set_book_bids(model(Vec::new()));
        m.set_book_buy_share(0);
        m.set_tape(model(Vec::new()));
        m.set_tape_line("".into());
        m.set_funds_base("".into());
        m.set_funds_quote("".into());
        return;
    };
    if quote.market != wanted {
        m.set_market_name(quote.market.clone());
    }
    let now = unix_now();
    let (book, tape) = STATE.with_borrow(|state| {
        let detail = state.market_details.get(quote.market.as_str());
        (
            detail.and_then(|detail| view::book(detail, &quote.asset)),
            detail.map(|detail| view::tape(detail, &quote.asset, now)),
        )
    });
    m.set_book_known(book.is_some());
    let (asks, bids, share) = book.map_or((Vec::new(), Vec::new(), 0), |book| {
        (book.asks, book.bids, book.buy_share)
    });
    m.set_book_asks(model(asks));
    m.set_book_bids(model(bids));
    m.set_book_buy_share(share);
    let (rows, line) = tape.map_or((Vec::new(), String::new()), |tape| (tape.rows, tape.line));
    m.set_tape(model(rows));
    m.set_tape_line(line.into());
    // What an order may spend: the free part when the exchange names it,
    // otherwise the whole balance.
    let held = |asset: &str| {
        STATE
            .with_borrow(|state| state.free.get(asset).cloned())
            .map(SharedString::from)
            .or_else(|| {
                m.get_exchange_balances()
                    .iter()
                    .find(|line| line.asset == asset)
                    .map(|line| line.value)
            })
            .unwrap_or_default()
    };
    m.set_funds_base(held("GRIN"));
    m.set_funds_quote(held(&quote.asset));
    m.set_chosen(quote);
}

fn listing_quote(price: &str, quote: &ExchangeQuote) -> Option<String> {
    let rate = safe_decimal(&quote.rate)?;
    let (whole, fraction) = rate.split_once('.').unwrap_or((rate, ""));
    let coefficient = format!("{whole}{fraction}").parse::<u128>().ok()?;
    let listing = u128::from(parse_amount(&price.replace('\u{202f}', "")).ok()?);
    let product = listing.checked_mul(coefficient)?;
    let places = fraction.len().saturating_add(9);
    let digits = format!("{product:0width$}", width = places.saturating_add(1));
    let (whole, fraction) = digits.split_at_checked(digits.len().saturating_sub(places))?;
    let shown = fraction.get(..fraction.len().min(8))?.trim_end_matches('0');
    let sum = if shown.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{shown}")
    };
    Some(format!("≈ {sum} {} · OrkoSwap · {}", quote.asset, quote.at))
}

fn exchange_operation(value: &Value) -> &'static str {
    let step = field(value, "stage");
    let kind = field(value, "kind");
    if matches!(kind, "deposit" | "withdrawal") {
        return match (kind, step) {
            ("deposit", "review") => tr("Review deposit", "Проверьте ввод средств"),
            ("withdrawal", "review") => tr("Review withdrawal", "Проверьте вывод средств"),
            ("deposit", "starting") => tr("Deposit in progress", "Идёт ввод средств"),
            ("withdrawal", "starting") => tr("Withdrawal in progress", "Идёт вывод средств"),
            (_, "awaiting_chain") => {
                tr("Waiting for the verified chain", "Ожидаем проверенную цепь")
            }
            (_, "submitted") => tr(
                "Submitted, awaiting confirmation",
                "Передано, ожидаем подтверждения",
            ),
            (_, "unknown") => tr("Transfer outcome is unknown", "Исход перевода неизвестен"),
            (_, "confirmed") => tr("Transfer confirmed by the wallet", "Перевод подтверждён кошельком"),
            (_, "cancelled") => tr("Transfer cancelled", "Перевод отменён"),
            (_, "offered") => tr("Waiting for the unsigned offer to expire", "Ждём истечения предложения без подписи"),
            _ => "",
        };
    }
    match (step, field(value, "state")) {
        (_, "outcome_unknown") => tr("Order outcome is unknown", "Исход заявки неизвестен"),
        ("deposit", _) => tr("Deposit in progress", "Идёт ввод средств"),
        ("order", "partial") => tr("Partially filled order", "Заявка исполнена частично"),
        ("order", _) => tr("Order in progress", "Идёт исполнение заявки"),
        ("execution", _) => tr("Executing exchange", "Идёт обмен"),
        ("withdrawal", "manual") => tr(
            "Waiting for the exchange operator",
            "Ожидаем оператора биржи",
        ),
        ("withdrawal", _) => tr("Withdrawal in progress", "Идёт вывод средств"),
        _ => "",
    }
}

fn exchange_review(value: &Value) -> Option<Vec<ExchangeLine>> {
    if field(value, "stage") != "review" {
        return None;
    }
    let amount = safe_decimal(field(value, "amount"))?;
    let fee = safe_decimal(field(value, "fee"))?;
    let row = |label: &str, number: &str| ExchangeLine {
        asset: label.into(),
        value: format!("{number} GRIN").into(),
        stale: false,
    };
    let mut rows = vec![
        row(tr("Amount", "Сумма"), amount),
        row(tr("Fee", "Комиссия"), fee),
    ];
    match field(value, "kind") {
        "deposit" => {
            let debit = safe_decimal(field(value, "debit"))?;
            rows.push(row(tr("Total debit", "Всего к списанию"), debit));
        }
        "withdrawal" => {
            let receive = safe_decimal(field(value, "receive"))?;
            let expires = value.get("expires_at").and_then(Value::as_u64)?;
            if expires <= unix_now() {
                return None;
            }
            rows.push(row(tr("You get", "Получаете"), receive));
            rows.push(ExchangeLine {
                asset: tr("Expires", "Истекает").into(),
                value: utc_time(expires).into(),
                stale: false,
            });
        }
        _ => return None,
    }
    Some(rows)
}

fn show_exchange(app: &App, value: &Value) {
    let m = app.global::<Marketplace>();
    let available = flag(value, "available");
    let enabled = available && flag(value, "enabled");
    let ready = enabled && field(value, "phase") == "ready";
    let signed_in = ready && flag(value, "signed_in");
    m.set_exchange_available(available);
    m.set_exchange_enabled(enabled);
    m.set_exchange_ready(ready);
    m.set_exchange_worker_busy(enabled && flag(value, "busy"));
    m.set_exchange_phase(
        match field(value, "phase") {
            "ready" if ready => "ready",
            "starting" if enabled => "starting",
            "unavailable" if enabled => "unavailable",
            _ => "off",
        }
        .into(),
    );
    m.set_exchange_reason(
        match field(value, "reason") {
            "exchange_storage" => "exchange_storage",
            "exchange_transport" => "exchange_transport",
            "exchange_direct_consent" if enabled => "exchange_direct_consent",
            _ => "",
        }
        .into(),
    );
    m.set_exchange_route(
        match field(value, "route") {
            "tor" if enabled => "tor",
            "direct" if enabled => "direct",
            _ => "offline",
        }
        .into(),
    );
    m.set_signed_in(signed_in);
    m.set_exchange_direct_only(enabled && flag(value, "direct_only"));
    m.set_remembered_exchange_login(enabled && flag(value, "remembered"));
    m.set_exchange_logout_status(
        match field(value, "logout") {
            phase @ ("pending" | "confirmed" | "unconfirmed" | "forgotten") if enabled => phase,
            _ => "",
        }.into(),
    );
    let actions = value.get("actions").unwrap_or(&Value::Null);
    let operation = value.get("operation").unwrap_or(&Value::Null);
    let review = if enabled && signed_in {
        exchange_review(operation)
    } else {
        None
    };
    let reviewed = review.is_some();
    m.set_can_snapshot(ready && flag(actions, "snapshot"));
    m.set_can_market(ready && flag(actions, "market"));
    m.set_can_login(ready && flag(actions, "login"));
    m.set_can_deposit(signed_in && flag(actions, "deposit"));
    m.set_can_confirm_deposit(
        reviewed && field(operation, "kind") == "deposit" && flag(actions, "confirm_deposit"),
    );
    m.set_can_cancel_deposit(signed_in && flag(actions, "cancel_deposit"));
    m.set_can_withdraw(signed_in && flag(actions, "withdraw"));
    // 0.5.2: the buttons that open a deposit or a withdrawal stay on the
    // screen; they follow what does not change from one second to the next
    let funding = value.get("funding").unwrap_or(&Value::Null);
    m.set_deposit_open(signed_in && flag(funding, "deposit"));
    m.set_withdraw_open(signed_in && flag(funding, "withdraw"));
    m.set_funding_reason(
        match field(funding, "reason") {
            reason @ ("operation" | "offline" | "test_network" | "no_snapshot" | "closed" | "deposit_closed"
            | "withdrawal_closed") if signed_in => reason,
            _ => "",
        }
        .into(),
    );
    m.set_can_order(signed_in && flag(actions, "order"));
    m.set_can_orders(signed_in && flag(actions, "orders"));
    m.set_can_trade(signed_in && flag(actions, "trade"));
    show_trading(app, value, signed_in);
    m.set_can_confirm_order(signed_in && flag(actions, "confirm_order"));
    m.set_can_confirm_withdraw(
        reviewed && field(operation, "kind") == "withdrawal" && flag(actions, "confirm_withdraw"),
    );
    m.set_can_cancel_withdraw(signed_in && flag(actions, "cancel_withdraw"));
    m.set_minimum_deposit(
        safe_decimal(field(value, "minimum_deposit"))
            .unwrap_or_default()
            .into(),
    );
    m.set_withdraw_fee(
        safe_decimal(field(value, "withdraw_fee"))
            .unwrap_or_default()
            .into(),
    );
    let fee_change = value.get("withdraw_fee_change").filter(|_| enabled);
    let expected = fee_change.and_then(|change| safe_decimal(field(change, "expected")));
    let offered = fee_change.and_then(|change| safe_decimal(field(change, "offered")));
    m.set_withdraw_fee_expected(expected.unwrap_or_default().into());
    m.set_withdraw_fee_offered(offered.unwrap_or_default().into());
    m.set_withdraw_fee_cancelled(fee_change.is_some_and(|change| flag(change, "cancelled")));
    m.set_order_review(
        safe_decimal(field(value, "receive_minimum"))
            .unwrap_or_default()
            .into(),
    );
    m.set_exchange_review(model(review.unwrap_or_default()));
    m.set_can_recheck_funding(enabled && matches!(field(operation, "stage"), "unknown" | "offered"));
    m.set_exchange_operation(
        if enabled {
            exchange_operation(operation)
        } else {
            ""
        }
        .into(),
    );
    let direction = match field(operation, "kind") {
        "deposit" if enabled => "deposit",
        "withdrawal" if enabled => "withdrawal",
        _ => "",
    };
    let stage = field(operation, "stage");
    let order_active = enabled && matches!(stage, "order" | "execution");
    m.set_exchange_direction(direction.into());
    m.set_exchange_amount(
        if direction.is_empty() { "" } else { safe_decimal(field(operation, "amount")).unwrap_or_default() }.into(),
    );
    m.set_exchange_progress(match direction {
        "deposit" => 1,
        "withdrawal" => 3,
        _ if order_active => 2,
        _ => 0,
    });
    m.set_exchange_deposit_confirmed(order_active);
    m.set_exchange_funds_held(order_active || (direction == "withdrawal" && reviewed));
    let retry = value
        .get("retry_after_secs")
        .and_then(Value::as_u64)
        .filter(|seconds| *seconds > 0);
    m.set_exchange_retry(retry.map(super::span_words).unwrap_or_default().into());
    if let Some(message) = value
        .get("problem")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
    {
        m.set_exchange_error(safe_exchange_error(message).into());
    }
    if !enabled {
        m.set_exchange_open(false);
        STATE.with_borrow_mut(|state| {
            state.market_details.clear();
            state.markets.clear();
            state.exchange_snapshot_at = 0;
        });
    }
    STATE.with_borrow_mut(|state| {
        // the funds no order holds; the key read above says only whether the exchange can be used
        state.free = value
            .get("free")
            .and_then(Value::as_object)
            .filter(|_| signed_in)
            .into_iter()
            .flatten()
            .take(30)
            .filter_map(|(asset, amount)| {
                Some((
                    safe_asset(asset)?.to_owned(),
                    safe_decimal(amount.as_str()?)?.to_owned(),
                ))
            })
            .collect();
    });
    let snapshot = value.get("snapshot").unwrap_or(value);
    let checked_at = snapshot
        .get("checked_at")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let now = unix_now();
    let quotes = STATE.with_borrow_mut(|state| {
        if !enabled {
            return Vec::new();
        }
        if let Some(detail) = value.get("market") {
            if let Some(name) = market_name(field(detail, "market")) {
                if state.market_details.len() < 30 || state.market_details.contains_key(name) {
                    state.market_details.insert(name.to_owned(), detail.clone());
                }
            }
        }
        let quotes = snapshot
            .get("markets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(30)
            .filter_map(|row| quote(row, state.market_details.get(field(row, "name")), now))
            .collect::<Vec<_>>();
        state.exchange_snapshot_at = checked_at;
        state.markets = quotes
            .iter()
            .map(|quote| quote.market.to_string())
            .collect();
        quotes
    });
    let statuses = snapshot
        .get("assets")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .take(30)
        .filter_map(|(key, data)| exchange_asset_status(key, data))
        .collect::<Vec<_>>();
    let balances = value
        .get("balances")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .take(30)
        .filter_map(|(key, data)| {
            Some(ExchangeLine {
                asset: safe_asset(key)?.into(),
                value: safe_decimal(data.as_str()?)?.into(),
                stale: false,
            })
        })
        .collect::<Vec<_>>();
    // 0.5.1: the tile on the main page: the last price, in USDT where the exchange has it
    let tile = quotes.iter().filter(|quote| !quote.last.is_empty())
        .min_by_key(|quote| u8::from(quote.asset.as_str() != "USDT"))
        .map(|quote| format!("{} {}", quote.last, quote.asset))
        .unwrap_or_default();
    m.set_price_line(if enabled { tile.into() } else { SharedString::new() });
    m.set_quotes(model(if enabled { quotes } else { Vec::new() }));
    m.set_exchange_status(model(if enabled { statuses } else { Vec::new() }));
    let held: Vec<ExchangeLine> = balances
        .iter()
        .filter(|line| line.value.chars().any(|c| c.is_ascii_digit() && c != '0'))
        .cloned()
        .collect();
    m.set_exchange_held(model(if signed_in { held } else { Vec::new() }));
    m.set_exchange_balances(model(if signed_in { balances } else { Vec::new() }));
    show_market(app);
    // 0.5.2: a request that waited for the exchange goes now, if it can
    send_pending_funding(app);
}

fn pair(value: &str) -> Option<(&str, &str)> {
    let (base, quote) = value.split_once('-')?;
    Some((safe_asset(base)?, safe_asset(quote)?))
}

fn buying(value: &Value) -> Option<bool> {
    match field(value, "side") {
        "buy" => Some(true),
        "sell" => Some(false),
        _ => None,
    }
}

/// The owner's order under review, how the last one ended, the open orders
/// and the latest trades, as the host passed them.
fn show_trading(app: &App, value: &Value, signed_in: bool) {
    let m = app.global::<Marketplace>();
    let draft = value.get("order").filter(|_| signed_in).and_then(|order| {
        let (_, quote) = pair(field(order, "market"))?;
        let needs = order.get("needs")?;
        Some(OrderDraft {
            market: field(order, "market").replace('-', " / ").into(),
            buy: buying(order)?,
            price: safe_decimal(field(order, "price"))?.into(),
            qty: safe_decimal(field(order, "qty"))?.into(),
            total: safe_decimal(field(order, "total"))?.into(),
            asset: quote.into(),
            needs: format!(
                "{} {}",
                safe_decimal(field(needs, "amount"))?,
                safe_asset(field(needs, "asset"))?
            )
            .into(),
        })
    });
    m.set_has_draft(draft.is_some());
    m.set_order_draft_id(value.pointer("/order/draft_id").and_then(Value::as_str).unwrap_or_default().into());
    m.set_draft(draft.unwrap_or_default());
    let placed = value.get("placed").filter(|_| signed_in);
    let text = |key| {
        placed
            .and_then(|placed| safe_decimal(field(placed, key)))
            .unwrap_or_default()
    };
    m.set_placed_state(
        match placed.map(|placed| field(placed, "state")) {
            Some("placed") => "placed",
            Some("unknown") => "unknown",
            Some("absent") => "absent",
            Some("rejected") => "rejected",
            Some("failed") => "failed",
            _ => "",
        }
        .into(),
    );
    m.set_placed_filled(text("filled").into());
    m.set_placed_resting(text("resting").into());
    let listed = value
        .get("orders")
        .filter(|_| signed_in)
        .and_then(|orders| orders.get("list"))
        .and_then(Value::as_array);
    m.set_orders_known(listed.is_some());
    let orders = listed
        .into_iter()
        .flatten()
        .take(200)
        .filter_map(|order| {
            let id = field(order, "id");
            let market = field(order, "market");
            let (_, quote) = pair(market)?;
            if id.is_empty() || id.len() > 64 || !id.bytes().all(|byte| byte.is_ascii_alphanumeric())
            {
                return None;
            }
            Some(OpenOrderRow {
                id: id.into(),
                market: market.replace('-', " / ").into(),
                buy: buying(order)?,
                price: view::price_text(field(order, "price"), quote)?.into(),
                left: safe_decimal(field(order, "qty_remaining"))?.into(),
            })
        })
        .collect::<Vec<_>>();
    m.set_orders(model(orders));
    let trades = value
        .get("own_trades")
        .filter(|_| signed_in)
        .and_then(Value::as_array);
    m.set_own_trades_known(trades.is_some());
    let now = unix_now();
    let rows = trades
        .into_iter()
        .flatten()
        .take(200)
        .filter_map(|trade| {
            let market = field(trade, "market");
            let (_, quote) = pair(market)?;
            Some(OwnTradeRow {
                time: view::when(trade.get("time").and_then(Value::as_u64)?, now).into(),
                market: market.replace('-', " / ").into(),
                buy: buying(trade)?,
                price: view::price_text(field(trade, "price"), quote)?.into(),
                qty: safe_decimal(field(trade, "qty"))?.into(),
            })
        })
        .collect::<Vec<_>>();
    m.set_own_trades(model(rows));
}

fn exchange_asset_status(asset: &str, value: &Value) -> Option<ExchangeLine> {
    let asset = safe_asset(asset)?;
    let deposit = match field(value, "deposit") {
        "open" | "ok" => tr("Deposits open", "Ввод открыт"),
        "closed" | "disabled" => tr("Deposits closed", "Ввод закрыт"),
        _ => tr("Deposit status unknown", "Статус ввода неизвестен"),
    };
    let withdrawal = match field(value, "withdrawal") {
        "open" | "ok" => tr("Withdrawals open", "Вывод открыт"),
        "closed" | "disabled" => tr("Withdrawals closed", "Вывод закрыт"),
        _ => tr("Withdrawal status unknown", "Статус вывода неизвестен"),
    };
    let reserves = match field(value, "reserves") {
        "covered" => tr(
            "Reserves covered, according to OrkoSwap",
            "Резервы покрыты, по данным OrkoSwap",
        ),
        "shortfall" | "not_covered" => tr(
            "Reserves short, according to OrkoSwap",
            "Резервов недостаточно, по данным OrkoSwap",
        ),
        _ => tr("Reserve status unknown", "Состояние резервов неизвестно"),
    };
    Some(ExchangeLine {
        asset: asset.into(),
        value: format!("{deposit} · {withdrawal} · {reserves}").into(),
        stale: false,
    })
}

pub(super) fn tick(app: &App) {
    let Some(c) = client() else { return };
    if !matches!(app.get_page(), 1 | 4 | 5) || STATE.with_borrow(|state| state.status_pending) {
        return;
    }
    STATE.with_borrow_mut(|state| state.status_pending = true);
    spawn(
        app,
        move || {
            let board = c.call("host.board.status", json!({}), QUICK);
            let exchange = c.call("host.exchange.status", json!({}), QUICK);
            (board, exchange)
        },
        |app, (board, exchange)| {
            STATE.with_borrow_mut(|state| state.status_pending = false);
            show_board_status(app, board);
            // 0.5.2B: the copy of the book, once a minute: its state, and its turn to be written
            let now = unix_now();
            if now.saturating_sub(STATE.with_borrow(|state| state.backup_at)) >= 60 {
                STATE.with_borrow_mut(|state| state.backup_at = now);
                backup_call(app, "status", false);
            }
            let m = app.global::<Marketplace>();
            match exchange {
                Ok(exchange) => show_exchange(app, &exchange),
                Err(CallError::Rpc { code: -32601, .. }) => show_exchange(app, &Value::Null),
                Err(_) => {
                    m.set_exchange_ready(false);
                    m.set_exchange_worker_busy(false);
                    m.set_signed_in(false);
                }
            }
            let g = app.global::<Glaux>();
            m.set_glaux_available(g.get_available());
            m.set_glaux_ready(g.get_enabled() && !g.get_advertise().is_empty());
            let feed_age =
                unix_now().saturating_sub(STATE.with_borrow(|state| state.feed_loaded_at));
            // A detached board stays visible while the main window changes pages.
            if m.get_board_enabled() && m.get_tab() != 0
                && (app.get_page() == 1 || m.get_apart_open()) && feed_age >= 5
            {
                load_feed(app);
            }
            if thread_read_on_screen(app) {
                load_thread(app, None);
            }
            let last = STATE.with_borrow(|state| state.exchange_loaded_at);
            let foreground = m.get_exchange_open();
            // 0.5.1: the price tile of the main page wants the snapshot too, once a minute
            if m.get_exchange_ready()
                && (foreground || exchange_shown(&m) || app.get_page() == 1)
                && unix_now().saturating_sub(last) >= if foreground { 6 } else { 10 }
            {
                refresh_exchange(app, false);
            }
        },
    );
}

pub(super) fn clear(app: &App) {
    STATE.with_borrow_mut(|state| *state = State::default());
    let m = app.global::<Marketplace>();
    m.set_board_available(false);
    m.set_board_enabled(false);
    m.set_own_contact("".into());
    m.set_reply_notice("".into());
    m.set_board_route("offline".into());
    m.set_board_phase("off".into());
    m.set_direct_allowed(false);
    m.set_board_direct_only(false);
    m.set_board_requesting(false);
    m.set_board_worker_busy(false);
    m.set_board_reason("".into());
    m.set_board_error("".into());
    m.set_publish_state("".into());
    m.set_publish_kind("".into());
    m.set_retry_text("".into());
    m.set_publication_token("".into());
    m.set_tab(0);
    m.set_others(false);
    m.set_feed_people(0);
    m.set_external_count(-1);
    m.set_category("".into());
    m.set_feed(model(Vec::new()));
    m.set_personal(model(Vec::new()));
    m.set_compose(false);
    m.set_pending_id("".into());
    m.set_pending_action("".into());
    m.invoke_close_thread();
    m.set_glaux_ready(false);
    m.set_glaux_available(false);
    m.set_exchange_error("".into());
    m.set_exchange_requesting(false);
    m.set_login_open(false);
    show_exchange(app, &Value::Null);
}

fn board_call(app: &App, method: &'static str, params: Value, publication: bool) {
    let Some(c) = client() else { return };
    let m = app.global::<Marketplace>();
    let cancel = method == "host.board.cancel";
    if m.get_board_requesting()
        || (!cancel && (m.get_board_busy() || m.get_publish_state() == "working"))
    {
        return;
    }
    m.set_board_requesting(true);
    m.set_board_error("".into());
    if publication {
        let fresh = method == "host.board.publish";
        STATE.with_borrow_mut(|state| {
            state.publication_id.clear();
            state.last_publish = fresh.then(|| params.clone());
        });
        if fresh {
            m.set_publish_kind(field(&params, "category").into());
            m.set_retry_text(format!("{}\n{}", field(&params, "title"), field(&params, "text")).into());
        } else {
            m.set_publish_kind(if method == "host.board.extend" { "extend" } else { "withdraw" }.into());
            m.set_retry_text("".into());
        }
        m.set_publish_state("working".into());
        super::notices::publication(app);
    }
    let draft = (method == "host.board.reply").then(|| (
        (field(&params, "id").to_owned(), field(&params, "thread").to_owned()),
        m.get_thread_draft().to_string(),
    )).filter(|(_, text)| text.trim() == field(&params, "text"));
    spawn(
        app,
        move || c.call(method, params, QUICK),
        move |app, reply| {
            let m = app.global::<Marketplace>();
            m.set_board_requesting(false);
            match reply {
                Ok(reply) => {
                    let activity = reply.get("activity").unwrap_or(&reply);
                    let state = activity_state(activity);
                    if let Some((owner, text)) = draft {
                        let ticket = field(activity, "ticket");
                        if !ticket.is_empty() {
                            let cleared = STATE.with_borrow_mut(|s| {
                                s.sent_draft = Some(SentDraft { owner, text, ticket: ticket.to_owned() });
                                s.finish_draft(ticket, state)
                            });
                            if cleared { show_reply(app); }
                        }
                    }
                    if state == "working" {
                        m.set_board_worker_busy(true);
                    }
                    if publication || cancel {
                        if !state.is_empty() {
                            m.set_publish_state(state.into());
                        }
                        let id = field(activity, "id");
                        if !id.is_empty() {
                            STATE.with_borrow_mut(|state| state.publication_id = id.to_owned());
                        } else if publication && state.is_empty() {
                            m.set_publish_state("unknown".into());
                        }
                    }
                    if let Some(reply) = reply.get("status") {
                        show_board_status(app, Ok(reply.clone()));
                    } else if reply.get("enabled").and_then(Value::as_bool).is_some() {
                        show_board_status(app, Ok(reply));
                    }
                }
                Err(error) => {
                    m.set_board_error(status_code(&error).into());
                    if publication {
                        let state = match &error {
                            CallError::Rpc { name, .. } if name != "outcome_unknown" => "refused",
                            _ => "unknown",
                        };
                        m.set_publish_state(state.into());
                    }
                }
            }
            super::notices::publication(app);
            tick(app);
            load_feed(app);
            load_thread(app, None);
        },
    );
}

// Only the button explicitly labelled Direct grants access in the same write.
// A stale detached window cannot grant Direct after the profile has changed.
fn module_enable(enabled: bool, direct_button: bool, wants_direct: bool) -> Value {
    let mut params = json!({ "enabled": enabled, "confirmed": enabled });
    if enabled && direct_button && wants_direct {
        params["direct_allowed"] = json!(true);
    }
    params
}

fn configure(app: &App, which: &str, enabled: bool) {
    let m = app.global::<Marketplace>();
    match which {
        "board" | "board-enable-direct" if m.get_board_available() => {
            board_call(
                app,
                "host.board.configure",
                module_enable(enabled, which == "board-enable-direct", m.get_board_enable_direct()),
                false,
            );
        }
        "board-direct-only" if m.get_board_enabled() => {
            board_call(app, "host.board.configure",
                json!({"direct_only":enabled, "confirmed":enabled}), false);
        }
        "direct" if m.get_board_enabled() && m.get_board_route() == "direct" => {
            board_call(
                app,
                "host.board.configure",
                json!({ "direct_allowed": enabled, "confirmed": enabled }),
                false,
            );
        }
        "exchange" | "exchange-enable-direct" if m.get_exchange_available() => {
            exchange_call(
                app,
                "host.exchange.configure",
                module_enable(enabled, which == "exchange-enable-direct", m.get_exchange_enable_direct()),
                !enabled,
            );
        }
        // Reaching the exchange without Tor is allowed and taken back
        // apart from switching the exchange on.
        // 0.5.2: only the exchange directly, whatever way the wallet goes
        "exchange-direct-only" if m.get_exchange_enabled() => {
            exchange_call(
                app,
                "host.exchange.configure",
                if enabled { json!({ "enabled": true, "confirmed": true, "direct_only": true }) }
                else { json!({ "enabled": true, "confirmed": true, "direct_allowed": false, "direct_only": false }) },
                false,
            );
        }
        "exchange-direct" if m.get_exchange_enabled() => {
            exchange_call(
                app,
                "host.exchange.configure",
                if enabled { json!({ "enabled": true, "confirmed": true, "direct_allowed": true }) }
                else { json!({ "enabled": true, "confirmed": true, "direct_allowed": false, "direct_only": false }) },
                false,
            );
        }
        _ => {}
    }
}

fn board_action(app: &App, action: &str, id: &str, confirmed: bool) {
    let m = app.global::<Marketplace>();
    if !m.get_board_enabled() {
        return;
    }
    if action == "cancel" {
        if m.get_publish_state() == "working" {
            let id = STATE.with_borrow(|state| state.publication_id.clone());
            if !id.is_empty() {
                board_call(app, "host.board.cancel", json!({ "id": id }), false);
            }
        }
        return;
    }
    if !stable_id(id) {
        return;
    }
    let (method, params, publication) = match action {
        "hide" => ("host.board.hide", json!({ "id": id }), false),
        "forget" if confirmed => ("host.board.forget", json!({"id":id, "confirmed":true}), false),
        "notifications" => (
            "host.board.notifications",
            json!({ "id": id, "enabled": confirmed }),
            false,
        ),
        "extend" | "withdraw"
            if m.get_board_phase() == "ready" && direct_confirmation(&m, confirmed) =>
        {
            let method = if action == "extend" {
                "host.board.extend"
            } else {
                "host.board.withdraw"
            };
            (
                method,
                json!({ "id": id, "direct_confirmed": confirmed }),
                true,
            )
        }
        _ => return,
    };
    board_call(app, method, params, publication);
}

fn direct_confirmation(m: &Marketplace<'_>, confirmed: bool) -> bool {
    match m.get_board_route().as_str() {
        "tor" => !confirmed,
        "direct" => confirmed && m.get_direct_allowed(),
        _ => false,
    }
}

struct Draft<'a> {
    title: &'a str,
    text: &'a str,
    category: &'a str,
    price: &'a str,
    place: &'a str,
    tags: &'a str,
    notifications: bool,
}

fn canonical_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let tag = trimmed.strip_prefix('#').unwrap_or(trimmed).to_lowercase();
    (valid_listing_tag(&tag) && tag != "grin" && tag != "grinsight" && category(&tag).is_none()).then_some(tag)
}

fn tag_values(tags: &str) -> impl Iterator<Item = &str> {
    tags.split(',').map(str::trim).filter(|tag| !tag.is_empty())
}

pub(crate) fn wire_composer_helpers(app: &App) {
    let m = app.global::<Marketplace>();
    m.on_canonical_location(|place| location_tag(&place).unwrap_or_default().into());
    // 0.5.2: the listed places, in the language of the window, as one types
    m.on_place_suggestions(|language, typed| {
        model(place_suggestions(&language, &typed, 6).into_iter().map(SharedString::from).collect())
    });
    m.on_canonical_tag(|tag| canonical_tag(&tag).unwrap_or_default().into());
    m.on_tag_chips(|tags| model(tag_values(&tags).map(SharedString::from).collect()));
    m.on_add_tag(|tags, entry| {
        let Some(entry) = canonical_tag(&entry) else { return tags };
        let mut items: Vec<_> = tag_values(&tags).collect();
        if items.len() < 5 && !items.contains(&entry.as_str()) {
            items.push(&entry);
        }
        items.join(",").into()
    });
    m.on_remove_tag(|tags, entry| {
        tag_values(&tags).filter(|tag| *tag != entry.as_str()).collect::<Vec<_>>().join(",").into()
    });
    m.on_char_count(|text| i32::try_from(text.chars().count()).unwrap_or(i32::MAX));
    m.on_body_limit(|locale| i32::try_from(listing_body_limit(&locale)).unwrap_or_default());
}

fn draft_params(draft: &Draft<'_>, locale: &str, confirmed: bool) -> Option<Value> {
    let title = draft.title.trim();
    let text = draft.text.trim();
    let place = draft.place.trim();
    if title.is_empty()
        || title.chars().count() > 120
        || text.is_empty()
        || text.chars().count() > listing_body_limit(locale)
        || place.chars().count() > 120
        || draft.tags.len() > 800
    {
        return None;
    }
    let tags: Vec<_> = tag_values(draft.tags).collect();
    if tags.len() > 5
        || tags
            .iter()
            .any(|tag| tag.chars().count() > 32 || tag.chars().any(char::is_whitespace))
    {
        return None;
    }
    let price = if draft.price.trim().is_empty() {
        None
    } else {
        let number = parse_amount(draft.price.trim()).ok()?;
        if number == 0 {
            return None;
        }
        Some(amount(number).replace('\u{202f}', ""))
    };
    let wire_category = match category(draft.category)? {
        "trade" => "swap",
        "jobs" => "work",
        kind => kind,
    };
    Some(json!({
        "title": title, "text": text, "category": wire_category,
        "price": price, "location": (!place.is_empty()).then_some(place), "tags": tags,
        "locale": locale, "direct_confirmed": confirmed, "notifications": draft.notifications,
    }))
}

fn thread_action(app: &App, action: &str, value: &str, confirmed: bool) {
    let m = app.global::<Marketplace>();
    let id = m.get_thread_listing();
    let thread = m.get_thread_id();
    if !m.get_board_enabled() || !stable_id(&id) || (!thread.is_empty() && !stable_id(&thread)) {
        return;
    }
    let mut params = serde_json::Map::new();
    params.insert("id".into(), id.as_str().into());
    if !thread.is_empty() {
        params.insert("thread".into(), thread.as_str().into());
    }
    if matches!(action, "reply" | "contact_card" | "glaux_offer") {
        if !direct_confirmation(&m, confirmed) {
            return;
        }
        params.insert("direct_confirmed".into(), confirmed.into());
    }
    let method = match action {
        "reply"
            if m.get_board_phase() == "ready"
                && !thread.is_empty()
                && !value.trim().is_empty()
                && value.chars().count() <= 2000 =>
        {
            params.insert("text".into(), value.trim().into());
            "host.board.reply"
        }
        "contact_card" if m.get_board_phase() == "ready" && !thread.is_empty() => {
            params.insert("name".into(), crate::card_name(&app).as_str().into());
            "host.board.contact_card"
        }
        "glaux_offer"
            if m.get_board_phase() == "ready"
                && !thread.is_empty()
                && m.get_glaux_confirm()
                && m.get_glaux_ready() =>
        {
            params.insert("ip_confirmed".into(), true.into());
            "host.board.glaux_offer"
        }
        "accept_card" | "accept_glaux" | "decline" if !thread.is_empty() && stable_id(value) => {
            params.insert("message_id".into(), value.into());
            match action {
                "accept_card" => "host.board.accept_card",
                "accept_glaux" => "host.board.accept_glaux",
                _ => "host.board.done",
            }
        }
        _ => return,
    };
    board_call(app, method, Value::Object(params), false);
}

fn refresh_exchange(app: &App, manual: bool) {
    let m = app.global::<Marketplace>();
    let foreground = m.get_exchange_open();
    if !m.get_exchange_enabled() || !m.get_exchange_ready() || m.get_exchange_busy() {
        return;
    }
    let now = unix_now();
    // 0.5.1: with no exchange on screen only the price tile is fed: the
    // snapshot, once a minute, and nothing else
    if !foreground && !exchange_shown(&m) {
        let due = STATE.with_borrow(|state| now.saturating_sub(state.exchange_snapshot_at) >= 60 || state.markets.is_empty());
        if due && m.get_can_snapshot() {
            STATE.with_borrow_mut(|state| state.exchange_loaded_at = now);
            exchange_call(app, "host.exchange.snapshot", json!({ "foreground": false }), false);
        }
        return;
    }
    let next = STATE.with_borrow(|state| {
        if manual
            || now.saturating_sub(state.exchange_snapshot_at) >= 60
            || state.markets.is_empty()
        {
            return m.get_can_snapshot().then_some((
                "host.exchange.snapshot",
                json!({ "foreground": foreground }),
            ));
        }
        if !m.get_can_market() {
            return None;
        }
        // The market on screen is refreshed before the others.
        let chosen = m.get_market_name();
        let first = state.markets.iter().filter(|name| name.as_str() == chosen.as_str());
        let candidate = first.chain(state.markets.iter()).find(|name| {
            let checked_at = state
                .market_details
                .get(*name)
                .and_then(|row| row.get("checked_at"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            now.saturating_sub(checked_at) >= 60
        });
        candidate.map(|market| {
            (
                "host.exchange.market",
                json!({ "market": market, "foreground": foreground }),
            )
        })
    });
    // With the terminal open and the owner signed in, the open orders and
    // the funds are read again between the public reads.
    let account = (foreground && m.get_can_orders())
        .then(|| {
            STATE.with_borrow_mut(|state| {
                if now.saturating_sub(state.orders_asked_at) >= 30 {
                    state.orders_asked_at = now;
                    Some("host.exchange.orders")
                } else if now.saturating_sub(state.balances_asked_at) >= 60 {
                    state.balances_asked_at = now;
                    Some("host.exchange.balances")
                } else {
                    None
                }
            })
        })
        .flatten();
    let next = account.map(|method| (method, json!({}))).or(next);
    if let Some((method, params)) = next {
        STATE.with_borrow_mut(|state| state.exchange_loaded_at = now);
        exchange_call(app, method, params, false);
    }
}

/// 0.5.1: the exchange is on screen: in the right block or the modules window.
fn exchange_shown(m: &Marketplace) -> bool {
    m.get_right() == 2 || (m.get_modules_shown() == 2 && m.get_modules_open())
        || (m.get_apart_open() && m.get_apart_exchange())
}

fn exchange_call(app: &App, method: &'static str, params: Value, switched_off: bool) {
    exchange_work(app, move |c| c.call(method, params, QUICK), switched_off);
}

fn exchange_work(
    app: &App,
    call: impl FnOnce(&Client) -> Result<Value, CallError> + Send + 'static,
    switched_off: bool,
) {
    let Some(c) = client() else { return };
    let m = app.global::<Marketplace>();
    if m.get_exchange_busy() {
        return;
    }
    m.set_exchange_requesting(true);
    m.set_exchange_error("".into());
    spawn(
        app,
        move || call(&c),
        move |app, result| {
            let m = app.global::<Marketplace>();
            m.set_exchange_requesting(false);
            match result {
                Ok(reply) => {
                    let view = reply.get("status").unwrap_or(&reply);
                    if view.get("available").and_then(Value::as_bool).is_some() {
                        show_exchange(app, view);
                    }
                    if let Some(code) = reply.get("error").and_then(Value::as_str) {
                        m.set_exchange_error(safe_exchange_error(code).into());
                    } else if switched_off {
                        m.set_exchange_error("funds_kept".into());
                    }
                }
                Err(error) => m.set_exchange_error(status_code(&error).into()),
            }
            tick(app);
        },
    );
}

fn safe_exchange_error(code: &str) -> &'static str {
    match code {
        "rate_limited" => "rate_limited",
        "session_expired" => "session_expired",
        "unavailable" => "unavailable",
        "unsupported" => "unsupported",
        "outcome_unknown" => "outcome_unknown",
        "busy" => "busy",
        "rejected" => "rejected",
        _ => "refused",
    }
}

fn exchange_login(
    app: &App,
    username: SharedString,
    password: SharedString,
    code: SharedString,
    remember: bool,
) {
    let m = app.global::<Marketplace>();
    if !m.get_exchange_enabled() || !m.get_exchange_ready() || !m.get_can_login() {
        return;
    }
    let password = Zeroizing::new(password.to_string());
    let code = Zeroizing::new(code.to_string());
    let username = Zeroizing::new(username.to_string());
    if username.is_empty()
        || username.len() > 128
        || password.is_empty()
        || password.len() > 512
        || code.len() != 6
        || !code.bytes().all(|b| b.is_ascii_digit())
    {
        m.set_exchange_error("invalid".into());
        return;
    }
    exchange_work(
        app,
        move |c| {
            c.call_secrets(
                "host.exchange.login",
                json!({ "remember": remember }),
                &[
                    ("username", username.as_str()),
                    ("password", password.as_str()),
                    ("totp", code.as_str()),
                ],
                QUICK,
            )
        },
        false,
    );
}

/// 0.5.2: a deposit or a withdrawal the exchange could not take when it was
/// asked for. It goes at the first status that lets it; a withdrawal's 2FA
/// code is good for a short while only, so an older one is dropped.
enum PendingFunding {
    Deposit { amount: String, all: bool },
    Withdrawal { amount: String, code: Zeroizing<String>, at: std::time::Instant },
}

const PENDING_CODE_SECS: u64 = 25;

fn pending_name(pending: Option<&PendingFunding>) -> &'static str {
    match pending {
        Some(PendingFunding::Deposit { .. }) => "deposit",
        Some(PendingFunding::Withdrawal { .. }) => "withdrawal",
        None => "",
    }
}

/// Keeps a request the exchange cannot take now; true when kept.
fn keep_funding(app: &App, action: &str, a: &str, b: &str, c: &str) -> bool {
    let m = app.global::<Marketplace>();
    if !m.get_exchange_enabled() || !m.get_signed_in() || m.get_funding_reason() == "test_network" {
        return false;
    }
    let pending = match action {
        "deposit_prepare" if !(m.get_exchange_ready() && m.get_can_deposit()) => {
            PendingFunding::Deposit { amount: a.to_owned(), all: b == "all" }
        }
        "withdraw_prepare" if !(m.get_exchange_ready() && m.get_can_withdraw()) => PendingFunding::Withdrawal {
            amount: a.to_owned(),
            code: Zeroizing::new(c.to_owned()),
            at: std::time::Instant::now(),
        },
        _ => return false,
    };
    m.set_funding_pending(pending_name(Some(&pending)).into());
    m.set_exchange_error(SharedString::new());
    STATE.with_borrow_mut(|state| state.pending_funding = Some(pending));
    true
}

/// Sends the waiting request once the exchange can take it.
fn send_pending_funding(app: &App) {
    let m = app.global::<Marketplace>();
    if !m.get_signed_in() {
        STATE.with_borrow_mut(|state| state.pending_funding = None);
        if !m.get_funding_pending().is_empty() { m.set_funding_pending(SharedString::new()); }
        return;
    }
    let free = m.get_exchange_ready();
    let pending = STATE.with_borrow_mut(|state| match &state.pending_funding {
        Some(PendingFunding::Withdrawal { at, .. }) if at.elapsed().as_secs() > PENDING_CODE_SECS => {
            state.pending_funding = None;
            Err(())
        }
        Some(PendingFunding::Deposit { .. }) if free && m.get_can_deposit() => Ok(state.pending_funding.take()),
        Some(PendingFunding::Withdrawal { .. }) if free && m.get_can_withdraw() => Ok(state.pending_funding.take()),
        _ => Ok(None),
    });
    match pending {
        Err(()) => m.set_funding_pending("expired".into()),
        Ok(Some(PendingFunding::Deposit { amount, all })) => {
            m.set_funding_pending(SharedString::new());
            exchange_action(app, "deposit_prepare", &amount, if all { "all" } else { "" }, "");
        }
        Ok(Some(PendingFunding::Withdrawal { amount, code, .. })) => {
            m.set_funding_pending(SharedString::new());
            exchange_action(app, "withdraw_prepare", &amount, "", code.as_str());
        }
        Ok(None) => {}
    }
}

/// 0.5.2: the amount for a share of what can be moved: the wallet's
/// spendable GRIN for a deposit, the exchange's free GRIN for a withdrawal.
fn funding_share(app: &App, kind: i32, typed: &str) -> SharedString {
    const FULL: u64 = 100 * fly_safe_display::NANO;
    let share = match parse_amount(typed) {
        Ok(share) => share,
        Err(fly_safe_display::AmountError::Zero) => 0,
        Err(_) => return SharedString::new(),
    };
    if share > FULL {
        return SharedString::new();
    }
    let available = if kind == 1 {
        parse_amount(&app.get_balance()).unwrap_or_default()
    } else {
        STATE.with_borrow(|state| state.free.get("GRIN").and_then(|v| parse_amount(v).ok())).unwrap_or_default()
    };
    let value = u128::from(available)
        .checked_mul(u128::from(share))
        .and_then(|p| p.checked_div(u128::from(FULL)))
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or_default();
    if value == 0 { "0".into() } else { amount(value).into() }
}

fn exchange_action(app: &App, action: &str, a: &str, b: &str, c: &str) {
    let m = app.global::<Marketplace>();
    if action == "funding_pending_cancel" {
        STATE.with_borrow_mut(|state| state.pending_funding = None);
        m.set_funding_pending(SharedString::new());
        return;
    }
    if keep_funding(app, action, a, b, c) {
        return;
    }
    if matches!(action, "deposit_prepare" | "withdraw_prepare") && !m.get_funding_pending().is_empty() {
        m.set_funding_pending(SharedString::new());
    }
    if !m.get_exchange_enabled() || !m.get_exchange_ready() || !m.get_signed_in() {
        return;
    }
    let (method, params) = match action {
        "deposit_prepare" if m.get_can_deposit() => {
            let Ok(parsed) = parse_amount(a) else {
                m.set_exchange_error("invalid".into());
                return;
            };
            if parsed == 0 {
                m.set_exchange_error("invalid".into());
                return;
            }
            (
                "host.exchange.deposit_prepare",
                json!({ "amount": amount(parsed).replace('\u{202f}', ""), "all": b == "all" }),
            )
        }
        "deposit_confirm" if m.get_can_confirm_deposit() => {
            ("host.exchange.deposit_confirm", json!({}))
        }
        "deposit_cancel" if m.get_can_cancel_deposit() => {
            ("host.exchange.deposit_cancel", json!({}))
        }
        "withdraw_prepare" if m.get_can_withdraw() => {
            let Ok(parsed) = parse_amount(a) else {
                m.set_exchange_error("invalid".into());
                return;
            };
            let code = Zeroizing::new(c.to_owned());
            if parsed == 0 || code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
                m.set_exchange_error("invalid".into());
                return;
            }
            let params =
                json!({ "asset": "GRIN", "amount": amount(parsed).replace('\u{202f}', "") });
            exchange_work(
                app,
                move |c| {
                    c.call_secret(
                        "host.exchange.withdraw_prepare",
                        params,
                        "totp",
                        code.as_str(),
                        QUICK,
                    )
                },
                false,
            );
            return;
        }
        "order_prepare" if m.get_can_trade() => {
            let Some((market, side)) = a.split_once(':') else {
                return;
            };
            let Some((base, quote)) = market.split_once('-') else {
                return;
            };
            if safe_asset(base).is_none()
                || safe_asset(quote).is_none()
                || !matches!(side, "sell" | "buy")
                || safe_decimal(b).is_none()
                || safe_decimal(c).is_none()
            {
                m.set_exchange_error("invalid".into());
                return;
            }
            (
                "host.exchange.order_prepare",
                json!({ "market": market, "side": side, "price": b, "quantity": c }),
            )
        }
        "order_confirm" if m.get_can_confirm_order() => ("host.exchange.order_confirm", json!({"draft_id":a})),
        "order_discard" => ("host.exchange.order_discard", json!({"draft_id":a})),
        "order_reconcile" if m.get_can_orders() => ("host.exchange.order_reconcile", json!({})),
        "funding_reconcile" if m.get_can_recheck_funding() => ("host.exchange.funding_reconcile", json!({})),
        "order_cancel"
            if (1..=64).contains(&a.len()) && a.bytes().all(|byte| byte.is_ascii_alphanumeric()) =>
        {
            ("host.exchange.order_cancel", json!({ "id": a }))
        }
        "orders" if m.get_can_orders() => {
            STATE.with_borrow_mut(|state| state.orders_asked_at = unix_now());
            ("host.exchange.orders", json!({}))
        }
        "own_trades" if m.get_can_orders() => ("host.exchange.own_trades", json!({})),
        "withdraw_confirm" if m.get_can_confirm_withdraw() => {
            ("host.exchange.withdraw_confirm", json!({}))
        }
        "withdraw_cancel" if m.get_can_cancel_withdraw() => {
            ("host.exchange.withdraw_cancel", json!({}))
        }
        _ => {
            m.set_exchange_error("invalid".into());
            return;
        }
    };
    if action.starts_with("order_") {
        order_call(app, method, params);
    } else {
        exchange_call(app, method, params, false);
    }
}

/// A step of an order. What goes wrong with it is kept apart from the
/// exchange's general trouble line, which every background read clears.
fn order_call(app: &App, method: &'static str, params: Value) {
    let Some(c) = client() else { return };
    let m = app.global::<Marketplace>();
    if m.get_exchange_busy() {
        m.set_order_error("busy".into());
        return;
    }
    m.set_exchange_requesting(true);
    m.set_order_error("".into());
    spawn(
        app,
        move || c.call(method, params, QUICK),
        move |app, result| {
            let m = app.global::<Marketplace>();
            m.set_exchange_requesting(false);
            match result {
                Ok(reply) => {
                    let view = reply.get("status").unwrap_or(&reply);
                    if view.get("available").and_then(Value::as_bool).is_some() {
                        show_exchange(app, view);
                    }
                }
                Err(error) => m.set_order_error(status_code(&error).into()),
            }
            tick(app);
        },
    );
}

pub(super) fn wire(app: &App) {
    let m = app.global::<Marketplace>();
    clear(app);
    wire_composer_helpers(app);
    let weak = app.as_weak();
    m.on_configure(move |name, on| {
        if let Some(app) = weak.upgrade() {
            configure(&app, &name, on);
        }
    });
    let weak = app.as_weak();
    m.on_check_own_contact(move || {
        if let Some(app) = weak.upgrade() {
            check_own_contact(&app);
        }
    });
    let weak = app.as_weak();
    m.on_reload_board(move || {
        if let Some(app) = weak.upgrade() {
            load_feed(&app);
        }
    });
    // 0.5.3: the owner asks the relays now, not at the next read; the host
    // takes the read in turn and the window shows the feed as it comes
    let weak = app.as_weak();
    m.on_ask_relays(move || {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        if !m.get_board_enabled() || m.get_relays_asked() { return; }
        let Some(c) = client() else { return };
        let others = m.get_others();
        m.set_relays_asked(true);
        spawn(
            &app,
            move || c.call("host.board.feed", json!({"others": others, "view": "public", "offset": 0, "refresh": true}), QUICK).is_ok(),
            |app, _asked| {
                load_feed(app);
                // the button comes back after a few seconds, not at once
                let weak = app.as_weak();
                slint::Timer::single_shot(std::time::Duration::from_secs(5), move || {
                    if let Some(app) = weak.upgrade() { app.global::<Marketplace>().set_relays_asked(false); }
                });
            },
        );
    });
    // 0.5.2B-ref: asked from the list of contacts, whatever tab of the board is
    // open: the listings are read anew, then the names are compared again
    let weak = app.as_weak();
    m.on_refresh_names(move || {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        if !m.get_board_enabled() || m.get_names_busy() { return; }
        let Some(c) = client() else { return };
        m.set_names_busy(true);
        spawn(
            &app,
            move || feed_pages(&c, false, "people", "listings", 500).is_ok(),
            |app, _read| {
                let m = app.global::<Marketplace>();
                m.set_names_busy(false);
                m.set_names_asked(true);
                load_contact_updates(app);
                load_feed(app);
            },
        );
    });
    let weak = app.as_weak();
    m.on_publish(move |title, text, kind, price, place, tags, notifications, confirmed| {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        if !m.get_board_enabled()
            || m.get_board_phase() != "ready"
            || !m.get_compose()
            || !direct_confirmation(&m, confirmed)
        {
            return;
        }
        // the answer of the board decides again at the next "Publish my contact"
        if kind == "people" {
            m.set_own_contact("".into());
        }
        let draft = Draft {
            title: &title,
            text: &text,
            category: &kind,
            price: &price,
            place: &place,
            tags: &tags,
            notifications,
        };
        let locale = app.global::<Settings>().get_language();
        if let Some(mut params) = draft_params(&draft, &locale, confirmed) {
            // A local request identifier is kept for retries of this form and never sent to a relay.
            static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            if m.get_publication_token().is_empty() {
                let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                m.set_publication_token(format!("{:x}-{:x}-{serial:x}", time.as_nanos(), std::process::id()).into());
            }
            let Some(object) = params.as_object_mut() else { return m.set_board_error("invalid_listing".into()) };
            object.insert("publication_token".into(), Value::String(m.get_publication_token().to_string()));
            board_call(&app, "host.board.publish", params, true);
        } else {
            m.set_board_error("invalid_listing".into());
        }
    });
    let weak = app.as_weak();
    m.on_publish_again(move || {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        if !m.get_board_enabled() || m.get_board_phase() != "ready" || !matches!(m.get_publish_state().as_str(), "refused" | "unknown") {
            return;
        }
        if let Some(params) = STATE.with_borrow(|s| s.last_publish.clone()) {
            // Never turn a retry of a Tor publication into permission to use direct transport.
            if !direct_confirmation(&m, flag(&params, "direct_confirmed")) {
                m.set_board_error("direct_consent".into());
                return;
            }
            board_call(&app, "host.board.publish", params, true);
        }
    });
    let weak = app.as_weak();
    m.on_backup(move |action, confirmed| {
        if let Some(app) = weak.upgrade() {
            backup_call(&app, &action, confirmed);
        }
    });
    let weak = app.as_weak();
    m.on_contact_update(move |key, accept| {
        if let Some(app) = weak.upgrade() {
            contact_update(&app, &key, accept);
        }
    });
    let weak = app.as_weak();
    m.on_board_action(move |action, id, confirmed| {
        if let Some(app) = weak.upgrade() {
            board_action(&app, &action, &id, confirmed);
        }
    });
    let weak = app.as_weak();
    m.on_thread_open(move |id, title| {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        if !m.get_board_enabled() || !stable_id(&id) {
            return;
        }
        if m.get_reply_notice() == id {
            m.set_reply_notice("".into());
        }
        m.invoke_close_thread();
        m.set_thread_listing(id);
        m.set_thread_title(title);
        m.set_board_error("".into());
        STATE.with_borrow_mut(|state| state.thread_before = None);
        load_thread(&app, None);
    });
    let weak = app.as_weak();
    m.on_thread_choose(move |index| {
        let (Some(app), Ok(index)) = (weak.upgrade(), usize::try_from(index)) else {
            return;
        };
        if let Some(id) = STATE.with_borrow(|state| state.thread_ids.get(index).cloned()) {
            let m = app.global::<Marketplace>();
            m.set_pending_action("".into());
            m.set_pending_id("".into());
            m.set_glaux_confirm(false);
            m.set_thread_id(id.into());
            show_reply(&app);
            m.set_messages(model(Vec::new()));
            m.set_thread_has_older(false);
            STATE.with_borrow_mut(|state| state.thread_before = None);
            load_thread(&app, None);
        }
    });
    let weak = app.as_weak();
    m.on_edit_reply(move |value| {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        let owner = (m.get_thread_listing().to_string(), m.get_thread_id().to_string());
        if !stable_id(&owner.0) || !stable_id(&owner.1) { return; }
        STATE.with_borrow_mut(|s| {
            if value.is_empty() { s.drafts.remove(&owner); }
            else { s.drafts.insert(owner, value.to_string()); }
        });
    });
    let weak = app.as_weak();
    m.on_row_shown(move |listing, thread, id| {
        if let Some(app) = weak.upgrade() { row_shown(&app, &listing, &thread, &id); }
    });
    let weak = app.as_weak();
    m.on_thread_older(move || {
        let Some(app) = weak.upgrade() else { return };
        let before = STATE.with_borrow(|state| state.thread_before);
        if let Some(before) = before {
            load_thread(&app, Some(before));
        }
    });
    let weak = app.as_weak();
    m.on_thread_action(move |action, value, confirmed| {
        if let Some(app) = weak.upgrade() {
            thread_action(&app, &action, &value, confirmed);
        }
    });
    let weak = app.as_weak();
    m.on_glaux_settings(move || {
        let Some(app) = weak.upgrade() else { return };
        super::glaux::open(&app, None);
        app.global::<Glaux>().set_feedback(
            tr(
                "Enable the listener and enter an invitation address first.",
                "Сначала включите приёмник и укажите адрес приглашений.",
            )
            .into(),
        );
    });
    let weak_share = app.as_weak();
    m.on_funding_share(move |kind, typed| {
        weak_share.upgrade().map(|app| funding_share(&app, kind, &typed)).unwrap_or_default()
    });
    let weak = app.as_weak();
    m.on_exchange_refresh(move || {
        if let Some(app) = weak.upgrade() {
            refresh_exchange(&app, true);
        }
    });
    let weak = app.as_weak();
    m.on_exchange_market(move |market| {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        if !m.get_exchange_open()
            || !m.get_exchange_ready()
            || !m.get_can_market()
            || market_name(&market).is_none()
        {
            return;
        }
        STATE.with_borrow_mut(|state| state.exchange_loaded_at = unix_now());
        exchange_call(
            &app,
            "host.exchange.market",
            json!({ "market": market.as_str(), "foreground": true }),
            false,
        );
    });
    m.on_listing_quote(|price, quote| listing_quote(&price, &quote).unwrap_or_default().into());
    m.on_order_total(|price, quantity, asset| {
        view::order_total(&price, &quantity, &asset).into()
    });
    m.on_order_part(|funds, percent, price, buy| {
        view::order_part(&funds, percent, &price, buy).into()
    });
    let weak = app.as_weak();
    m.on_exchange_pick(move |market| {
        let Some(app) = weak.upgrade() else { return };
        if market_name(&market).is_none() {
            return;
        }
        app.global::<Marketplace>().set_market_name(market);
        show_market(&app);
        refresh_exchange(&app, false);
    });
    let weak = app.as_weak();
    m.on_exchange_login(move |user, password, code, remember| {
        if let Some(app) = weak.upgrade() {
            exchange_login(&app, user, password, code, remember);
        }
    });
    let weak = app.as_weak();
    m.on_exchange_auth(move |action| {
        let Some(app) = weak.upgrade() else { return };
        if !app.global::<Marketplace>().get_exchange_enabled() {
            return;
        }
        match action.as_str() {
            "logout" => exchange_call(&app, "host.exchange.logout", json!({}), false),
            "forget" => exchange_call(&app, "host.exchange.forget", json!({}), false),
            _ => {}
        }
    });
    let weak = app.as_weak();
    m.on_exchange_action(move |action, a, b, c| {
        if let Some(app) = weak.upgrade() {
            exchange_action(&app, &action, &a, &b, &c);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    #[test]
    fn direct_grant_requires_both_the_explicit_button_and_the_current_route() {
        let ordinary = json!({"enabled":true, "confirmed":true});
        assert_eq!(module_enable(true, false, false), ordinary);
        assert_eq!(module_enable(true, true, false), ordinary);
        assert_eq!(module_enable(true, false, true), ordinary);
        assert_eq!(module_enable(true, true, true),
                   json!({"enabled":true, "confirmed":true, "direct_allowed":true}));
        assert_eq!(module_enable(false, true, true), json!({"enabled":false, "confirmed":false}));
    }

    #[test]
    fn reply_receipt_is_specific_to_the_submitted_draft_and_conversation() {
        let a = ("listing".to_owned(), "alice".to_owned());
        let b = ("listing".to_owned(), "bob".to_owned());
        let mut s = State::default();
        s.drafts.insert(a.clone(), "first".into());
        s.drafts.insert(b.clone(), "other".into());
        let sending = || SentDraft { owner:a.clone(), text:"first".into(), ticket:"receipt".into() };
        s.sent_draft = Some(sending());
        assert!(!s.finish_draft("stale", "accepted"));
        assert!(!s.finish_draft("receipt", "refused"));
        assert_eq!(s.drafts.len(), 2);
        s.sent_draft = Some(sending());
        s.drafts.insert(a.clone(), "edited".into());
        assert!(!s.finish_draft("receipt", "accepted"));
        s.drafts.insert(a.clone(), "first".into());
        s.sent_draft = Some(sending());
        assert!(s.finish_draft("receipt", "accepted"));
        assert!(!s.drafts.contains_key(&a));
        assert_eq!(s.drafts.get(&b).map(String::as_str), Some("other"));
    }

    /// The exchange is offered when the wallet process says it can be used:
    /// a yes or a no. The funds no order holds come under a key of their own.
    #[test]
    fn whether_the_exchange_can_be_used_is_not_read_from_its_funds() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let m = app.global::<Marketplace>();
        show_exchange(&app, &json!({"available":true,"enabled":true,"phase":"ready","signed_in":true,"free":{"GRIN":"4"}}));
        assert!(m.get_exchange_available() && m.get_signed_in());
        assert_eq!(STATE.with_borrow(|s| s.free.get("GRIN").cloned()).as_deref(), Some("4"));
        show_exchange(&app, &json!({"available":true}));
        assert!(m.get_exchange_available() && !m.get_signed_in());
        assert!(STATE.with_borrow(|s| s.free.is_empty()));
        show_exchange(&app, &json!({"available":{"GRIN":"4"},"enabled":true}));
        assert!(!m.get_exchange_available() && !m.get_exchange_enabled());
        Ok(())
    }

    #[test]
    fn drafts_are_bounded_and_use_the_canonical_category_and_amount() -> TestResult {
        let draft = Draft {
            title: " Test listing ",
            text: "Description",
            category: "trade",
            price: "12345.67",
            place: "Town",
            tags: "camera, optics",
            notifications: false,
        };
        let params = draft_params(&draft, "en", true).checked()?;
        assert_eq!(field(&params, "title"), "Test listing");
        assert_eq!(field(&params, "category"), "swap");
        assert_eq!(field(&params, "price"), "12345.67");
        assert!(flag(&params, "direct_confirmed"));
        assert_eq!(params.get("notifications").and_then(Value::as_bool), Some(false));
        let draft = Draft {
            tags: "1,2,3,4,5,6",
            ..draft
        };
        assert!(draft_params(&draft, "en", true).is_none());
        Ok(())
    }

    #[test]
    fn a_contact_for_the_address_book_is_a_listing_without_a_price() -> TestResult {
        let draft = Draft {
            title: "Anna",
            text: "Sells honey, answers in the evening",
            category: "people",
            price: "",
            place: "",
            tags: "",
            notifications: true,
        };
        let params = draft_params(&draft, "en", false).checked()?;
        assert_eq!(field(&params, "category"), "people");
        assert!(params.get("price").is_some_and(Value::is_null));
        Ok(())
    }

    #[test]
    fn board_delivery_is_shown_only_when_confirmed_by_the_relay() -> TestResult {
        let id = "ab".repeat(32);
        for (incoming, state, label) in [
            (false, "accepted", "Relay accepted the message"),
            (false, "unknown", "Relay acknowledgement is missing"),
            (false, "", "Relay acknowledgement is missing"),
            (false, "refused", "Relay refused the reply"),
            (true, "accepted", ""),
        ] {
            let row = display_message(&json!({"id":id,"kind":"text","text":"test","incoming":incoming,"delivery":state}), true).checked()?;
            assert_eq!(row.delivery, label);
        }
        Ok(())
    }

    #[test]
    fn ordinary_text_never_becomes_a_private_accept_action() -> TestResult {
        let id = "ab".repeat(32);
        let link = "grinsight:contact?not-a-valid-card";
        let ordinary = display_message(
            &json!({"id": id, "kind":"text", "text":link, "incoming":true}),
            true,
        )
        .checked()?;
        assert_eq!(ordinary.kind, "text");
        assert!(display_message(
            &json!({"id": id, "kind":"contact_card", "text":link, "incoming":true}),
            true
        )
        .is_none());
        assert!(display_message(
            &json!({"id": id, "kind":"glaux_offer", "text":link, "incoming":true}),
            true
        )
        .is_none());
        Ok(())
    }

    #[test]
    fn recent_trade_requires_time_and_does_not_change_the_listing_amount() -> TestResult {
        let summary =
            json!({"name":"GRIN-USDT", "base":"GRIN", "quote":"USDT", "last_price":"100"});
        let now = 100_000;
        let missing = quote(&summary, None, now).checked()?;
        assert!(missing.rate.is_empty());
        assert!(missing.stale);
        let detail = json!({"market":"GRIN-USDT", "checked_at": now, "traded_at": 99_099, "status":"recent", "price":"0.0025"});
        let recent = quote(&summary, Some(&detail), now).checked()?;
        assert!(recent.stale);
        assert!(listing_quote("2.00", &recent)
            .checked()?
            .starts_with("≈ 0.005 USDT · OrkoSwap"));
        let absent = json!({"market":"GRIN-USDT", "checked_at": now, "status":"no_recent_trades"});
        let absent = quote(&summary, Some(&absent), now).checked()?;
        assert!(absent.rate.is_empty());
        assert!(listing_quote("2.00", &absent).is_none());
        Ok(())
    }
}
