//! Times and dates, notices and plaques, read marks and the lines of a conversation.

use super::*;

/// Seconds of this computer's clock, for showing times only.
pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Audit 30 A4: a message the wallet was asked to send and did not answer
/// about in time. The request cannot be taken back: the wallet may still
/// send it. Sending the same words to the same contact again first reads
/// the conversation; the wallet answers in the order it was asked, so by
/// then the earlier request has been carried out or dropped.
pub(super) struct Unanswered {
    key: String,
    text: String,
    since: u64,
}

/// One press of «Send»: to whom, what, and since when the same words wait
/// for the wallet's answer.
pub(super) struct Asked {
    key: String,
    text: String,
    pressed: u64,
    waiting_since: Option<u64>,
}

impl Asked {
    pub(super) fn new(key: &str, text: &str) -> Self {
        let waiting_since = with(|f| f.unanswered_message.as_ref().filter(|u| u.key == key && u.text == text).map(|u| u.since));
        Self { key: key.to_owned(), text: text.to_owned(), pressed: unix_now(), waiting_since }
    }

    /// Off the window's thread. The message is not sent a second time when
    /// the conversation already holds it.
    pub(super) fn send(&self, client: &Client) -> Result<Value, CallError> {
        if let Some(since) = self.waiting_since {
            let list = client.call("paycore.messages.list", json!({ "key": self.key }), QUICK)?;
            if sent_since(&list, &self.text, since) {
                return Ok(list);
            }
        }
        client.call("paycore.messages.send", json!({ "key": self.key, "text": self.text }), QUICK)
    }

    /// On the window's thread, with the wallet's answer.
    pub(super) fn answered(&self, out: &Result<Value, CallError>) {
        let since = self.waiting_since.unwrap_or(self.pressed);
        with(|f| match out {
            Err(CallError::Timeout) => f.unanswered_message = Some(Unanswered { key: self.key.clone(), text: self.text.clone(), since }),
            // the wallet's process is gone: what it did with the request is not known
            Err(CallError::Gone) => {}
            _ => if f.unanswered_message.as_ref().is_some_and(|u| u.key == self.key && u.text == self.text) {
                f.unanswered_message = None;
            },
        });
    }
}

/// Whether the conversation holds these words as a message of this wallet
/// made at `since` or later.
fn sent_since(list: &Value, text: &str, since: u64) -> bool {
    list.get("messages").and_then(Value::as_array).is_some_and(|all| all.iter().any(|m| {
        m.get("dir").and_then(Value::as_str) == Some("out")
            && m.get("at").and_then(Value::as_u64).is_some_and(|at| at >= since)
            && m.get("text").and_then(Value::as_str).is_some_and(|sent| sent.trim() == text.trim())
    }))
}

/// When something happened, in words: minutes and hours while recent, the
/// date (UTC) after a day.
pub(crate) fn when(at: u64, now: u64) -> String {
    let ago = now.saturating_sub(at);
    if ago < 60 {
        tr("just now", "только что").to_string()
    } else if ago < 3600 {
        fill(tr("{} min ago", "{} мин назад"), &[&(ago / 60).to_string()])
    } else if ago < 86_400 {
        fill(tr("{} h ago", "{} ч назад"), &[&(ago / 3600).to_string()])
    } else {
        civil_date(at)
    }
}

/// 0.5.2: when a message or a payment of a conversation was, in the local
/// time of this computer: the date and the time, the year only when it is
/// not this one.
pub(crate) fn chat_time(at: u64, now: u64) -> String {
    use chrono::{Datelike, Local, TimeZone};
    let local = |t: u64| i64::try_from(t).ok().and_then(|t| Local.timestamp_opt(t, 0).single());
    match (local(at), local(now)) {
        (Some(at), Some(now)) if at.year() == now.year() => at.format("%d.%m %H:%M").to_string(),
        (Some(at), _) => at.format("%d.%m.%Y %H:%M").to_string(),
        _ => civil_date(at),
    }
}

/// The date of a moment, day.month.year (UTC).
pub(crate) fn civil_date(at: u64) -> String {
    let (y, m, d, ..) = crate::files::civil(at);
    format!("{d:02}.{m:02}.{y}")
}

pub(super) fn text_notice(shown: &fly_safe_display::Shown) -> &'static str {
    match (shown.changed, shown.mixed_scripts) {
        (false, false) => "",
        (true, false) => tr("Text adjusted", "Текст изменён"),
        (false, true) => tr("Look-alike letters", "Похожие буквы"),
        (true, true) => tr("Text adjusted · look-alike letters", "Текст изменён · похожие буквы"),
    }
}

/// O75: a payment to a contact, shown in the conversation with it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Plaque {
    /// In-memory identity only. Not shown, copied or exported.
    pub(super) id: String,
    /// Position in the conversation, independent of confirmation status.
    pub(super) at: u64,
    /// Current chain evidence, not the colour or delivery status of a chat row.
    pub(super) confirmed: bool,
    pub(super) text: String,
    pub(super) state: String,
    pub(super) warn: bool,
    /// 0.5.0: a payment from the contact stands on the contact's side.
    pub(super) incoming: bool,
    /// 0.5.2B: the amount, to tell a request it answers.
    pub(super) value: u64,
}

/// The payments to contacts, per contact key (O75).
pub(super) fn plaques(sends: &[SendRow], tip: Option<u64>, k_conf: u64, now: u64) -> std::collections::BTreeMap<String, Vec<Plaque>> {
    let mut out: std::collections::BTreeMap<String, Vec<Plaque>> = std::collections::BTreeMap::new();
    for row in sends {
        let Some(key) = &row.to else { continue };
        if matches!(row.state.as_str(), "cancelled" | "expired") {
            continue;
        }
        // History exposes a creation height, not a wall clock for sends.
        // Prefer the creation height, including after a restart.
        let block = row.made.or_else(|| row.exact_kernel_height());
        let at = match (block, tip) {
            (Some(h), Some(tip)) => now.saturating_sub(tip.saturating_sub(h).saturating_mul(60)),
            _ => now,
        };
        let confirmed = row.state == "confirmed";
        let (state, _) = outgoing_caption(row, tip, k_conf);
        let text = fill(tr("You sent {} GRIN", "Вы отправили {} GRIN"), &[&amount(row.amount)]);
        out.entry(key.clone()).or_default().push(Plaque {
            id: row.op.clone(), at, text, state, warn: !confirmed, incoming: false, value: row.amount,
            confirmed: confirmed && confirmations(row.kernel_height, tip).is_some(),
        });
    }
    out
}

fn automatic_status(receipt: Receipt, tip: Option<u64>, k_conf: u64, catching_up: bool) -> (String, bool) {
    if !catching_up && k_conf > 0 && tip.is_some() {
        match receipt {
            Receipt::Waiting => return (tr("Reply sent. Money not received yet.", "Ответ отправлен. Деньги ещё не поступили.").into(), false),
            Receipt::Expired => return (tr("No payment received in seven days.", "За семь дней платёж не поступил.").into(), false),
            Receipt::Observed { height, by_search } => {
                if let Some(have) = confirmations(Some(height), tip) {
                    if by_search {
                        // Recovery provides an upper bound, not an exact block.
                        let row = FoundRow { height, by_search, ..Default::default() };
                        return (found_words(&row, tip, k_conf, false).0, have >= k_conf);
                    }
                    let state = if have >= k_conf {
                        fill(tr("received · in block {}", "получено · в блоке {}"), &[&crate::sync::spaced(height)])
                    } else {
                        fill(tr("in a block · confirmations: {} of {}", "в блоке · подтверждений: {} из {}"), &[&crate::sync::spaced(have), &crate::sync::spaced(k_conf)])
                    };
                    return (state, have >= k_conf);
                }
            }
            Receipt::Unknown | Receipt::Manual => {}
        }
    }
    (tr("Reply sent. Receipt could not be verified.", "Ответ отправлен. Поступление проверить не удалось.").into(), false)
}

/// Add payments delivered by contacts to the conversation with each sender.
/// A payment that was let go without reaching a block is not shown.
pub(super) fn received_plaques(out: &mut std::collections::BTreeMap<String, Vec<Plaque>>, received: &[ReceivedRow], incoming: &[IncomingRow],
    tip: Option<u64>, k_conf: u64, catching_up: bool, now: u64) {
    for got in received {
        if got.from.is_empty() || got.value == 0 {
            continue;
        }
        if got.receipt != Receipt::Manual {
            let (state, confirmed) = automatic_status(got.receipt, tip, k_conf, catching_up);
            let title = if confirmed { tr("You received {} GRIN", "Вы получили {} GRIN") }
                else { tr("Automatic reply · {} GRIN", "Автоответ · {} GRIN") };
            out.entry(got.from.clone()).or_default().push(Plaque {
                id: got.slate_id.clone(), at: if got.at == 0 { now } else { got.at.min(now) },
                text: fill(title, &[&amount(got.value)]), state, warn: !confirmed,
                incoming: true, value: got.value, confirmed,
            });
            continue;
        }
        let row = incoming.iter().find(|row| row.slate_id == got.slate_id);
        if row.is_some_and(|row| row.abandoned && !row.in_chain()) {
            continue;
        }
        let (state, warn) = match row {
            Some(row) => (incoming_words(row, tip, k_conf, catching_up).0, !row.in_chain()),
            None => (String::new(), false),
        };
        // A later block records confirmation, not when this wallet answered.
        let at = if got.at != 0 {
            got.at.min(now)
        } else {
            match (row.and_then(|row| row.made.or(row.kernel_height).or(row.found_by)), tip) {
                (Some(h), Some(tip)) => now.saturating_sub(tip.saturating_sub(h).saturating_mul(60)),
                _ => now,
            }
        };
        let text = fill(tr("You received {} GRIN", "Вы получили {} GRIN"), &[&amount(got.value)]);
        out.entry(got.from.clone()).or_default().push(Plaque {
            id: got.slate_id.clone(), at, text, state, warn, incoming: true, value: got.value,
            confirmed: !catching_up && !got.slate_id.is_empty() && row.is_some_and(|r| {
                r.value == got.value && (r.status == "confirmed" && confirmations(r.kernel_height, tip).is_some()
                    || r.found_settled)
            }),
        });
    }
}

/// Both chat windows use the same session snapshot. Preserve the instant
/// of each payment even when the tip moves, a confirmation is reversed,
/// or another RPC supplies a different order. A lock drops the snapshot.
pub(super) fn keep_chat_positions(
    current: &mut std::collections::BTreeMap<String, Vec<Plaque>>,
    previous: &std::collections::BTreeMap<String, Vec<Plaque>>,
) {
    for (contact, rows) in current {
        if let Some(old) = previous.get(contact) {
            let positions: std::collections::BTreeMap<_, _> = old.iter()
                .filter(|p| !p.id.is_empty())
                .map(|p| ((p.incoming, p.id.as_str()), p.at)).collect();
            for p in rows.iter_mut() {
                if let Some(at) = positions.get(&(p.incoming, p.id.as_str())) {
                    p.at = *at;
                }
            }
        }
        rows.sort_by(|a, b| (a.at, a.incoming, &a.id).cmp(&(b.at, b.incoming, &b.id)));
    }
}

#[derive(Default)]
pub(super) struct ReadMark {
    pub(super) summary: u64,
    pub(super) displayed: u64,
}

impl ReadMark {
    pub(super) fn acknowledge(&mut self, count: u64) -> bool {
        if count <= self.displayed { return false; }
        self.displayed = count;
        true
    }
}

/// The summary and the displayed message list are separate RPC snapshots.
/// A list can be newer than the last summary, or older than the next one.
pub(super) fn unread(seen: &mut std::collections::BTreeMap<String, ReadMark>, key: &str, count: u64) -> i32 {
    let mark = seen.entry(key.to_string()).or_default();
    if count < mark.summary { mark.displayed = 0; }
    mark.summary = count;
    i32::try_from(count.saturating_sub(mark.displayed)).unwrap_or(i32::MAX)
}

pub(super) fn pending_read(viewport: &crate::ui::ChatRead<'_>, key: &str, received: Option<u64>) {
    let seen = with(|f| f.seen.get(key).map_or(0, |mark| mark.displayed));
    viewport.set_key(key.into());
    viewport.set_watermark(received.filter(|&count| count > seen).map(|count| count.to_string()).unwrap_or_default().into());
}

pub(super) fn acknowledge_display(app: &App, viewport: &crate::ui::ChatRead<'_>, key: &str, watermark: &str) {
    use slint::Model;
    if app.get_private_screen() { return; }
    if viewport.get_key().as_str() != key || viewport.get_watermark().as_str() != watermark { return; }
    let Ok(count) = watermark.parse::<u64>() else { return };
    viewport.set_watermark(SharedString::new());
    let update = with(|f| {
        let index = f.contacts.iter().position(|c| c.key == key)?;
        let mark = f.seen.entry(key.to_owned()).or_default();
        if !mark.acknowledge(count) { return None; }
        Some((index, i32::try_from(mark.summary.saturating_sub(mark.displayed)).unwrap_or(i32::MAX)))
    });
    if let Some((index, unread)) = update {
        notices::displayed(app, key, count, unread);
        let rows = app.get_contacts();
        if let Some(mut row) = rows.row_data(index) {
            row.unread = unread;
            rows.set_row_data(index, row);
            app.set_unread_contacts(rows.iter().map(|c| c.unread).fold(0i32, i32::saturating_add));
        }
    }
}

pub(super) fn wire_chat_reader(app: &App) {
    let weak = app.as_weak();
    app.global::<crate::ui::ChatRead>().on_displayed(move |key, watermark| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_chat_pane_visible() && crate::mobile_visibility::reading_window(app.window())
            && with(|f| f.chat.as_deref() == Some(key.as_str())) {
            acknowledge_display(&app, &app.global::<crate::ui::ChatRead>(), key.as_str(), watermark.as_str());
        }
    });
}

/// A moment as the clock on the wall shows it, for telling days apart.
fn on_the_wall(at: u64) -> u64 {
    use chrono::{Local, TimeZone};
    let shift = i64::try_from(at).ok().and_then(|t| Local.timestamp_opt(t, 0).single())
        .map_or(0, |t| i64::from(t.offset().local_minus_utc()));
    at.saturating_add_signed(shift)
}

/// The day of a moment, for the line over a day's messages (O75).
pub(super) fn day_words(at: u64, now: u64) -> String {
    let (day, today) = (at / 86_400, now / 86_400);
    if day == today {
        tr("Today", "Сегодня").to_string()
    } else if today.checked_sub(1) == Some(day) {
        tr("Yesterday", "Вчера").to_string()
    } else {
        civil_date(at)
    }
}

/// The whole conversation for the screen (O75): the messages, the payments
/// to the contact among them by time, and a line for each day.
pub(crate) fn chat_view(lines: &[Said], pays: &[Plaque], now: u64, glaux: bool) -> Vec<ChatLine> {
    // 0.5.2B: the answers to requests are not lines of their own: the card
    // of the request says them. Only the payer declines, only the asker cancels.
    let answers: Vec<(bool, String, &str)> = lines.iter()
        .filter_map(|(out, _, words, _)| payment_request::read_answer(words).map(|(id, said)| (*out, id, said))).collect();
    // A request brought back from a contact book may have been paid long ago by
    // a wallet this one knows nothing of. One such copy, wherever it stands,
    // takes the Pay button off every request with its number.
    let archived: std::collections::BTreeSet<(bool, String)> = lines.iter()
        .filter(|(_, _, _, state)| state == "archived")
        .filter_map(|(out, _, words, _)| payment_request::read_ask(words).map(|ask| (*out, ask.id))).collect();
    let mut requests = std::collections::BTreeMap::new();
    let mut matches = std::collections::BTreeMap::new();
    let mut review = std::collections::BTreeSet::new();
    let mut events: Vec<(u64, ChatLine)> = Vec::with_capacity(lines.len());
    for (out, at, words, state) in lines {
        if payment_request::read_answer(words).is_some() { continue; }
        // 0.5.3 (N3): a group's message is shown in the group, not here
        if super::groups::is_group(words) { continue; }
        let Some(ask) = payment_request::read_ask(words) else {
            events.push((*at, chat_line(*out, *at, words, state, now, glaux)));
            continue;
        };
        // A replay must not add another Pay button for the same request.
        match requests.entry((*out, ask.id.clone())) {
            std::collections::btree_map::Entry::Vacant(slot) => { slot.insert((ask.value, events.len())); }
            std::collections::btree_map::Entry::Occupied(slot) => {
                let &(value, index) = slot.get();
                if value != ask.value { review.insert(index); }
                continue;
            }
        }
        let answered = |said: &str| answers.iter().any(|(by, id, s)| *id == ask.id && *s == said && (*by == *out) == (said == "cancelled"));
        // Chat requests have no transaction ID. A matching transfer is a
        // reason to check history, never a receipt for a specific request.
        let mut possible = pays.iter().filter(|p| {
            p.value == ask.value && p.incoming == *out && p.at.saturating_add(600) >= *at
        });
        let (kind, said, warn) = if answered("cancelled") {
            (5, tr("cancelled", "отменён"), false)
        } else if answered("declined") {
            (5, tr("declined", "отклонён"), false)
        } else if let Some(payment) = possible.next() {
            let previous = matches.insert((*out, ask.value), events.len());
            if let Some(index) = previous { review.insert(index); }
            if previous.is_none() && possible.next().is_none() && payment.confirmed && payment.at >= *at {
                (5, tr("Matching transfer confirmed", "Перевод на эту сумму подтверждён"), false)
            } else {
                (5, tr("Review payment", "Проверить платёж"), true)
            }
        } else if archived.contains(&(*out, ask.id.clone())) {
            (5, tr("from the archive", "из архива"), false)
        } else {
            (4, if *out { tr("waiting for payment", "ждёт оплаты") } else { "" }, false)
        };
        let text = if *out { fill(tr("You asked for {} GRIN", "Вы попросили {} GRIN"), &[&amount(ask.value)]) }
            else { fill(tr("Asks you for {} GRIN", "Просит у вас {} GRIN"), &[&amount(ask.value)]) };
        events.push((*at, ChatLine { mine: *out, text: text.into(), when: chat_time(*at, now).into(), state: said.into(), warn, kind, link: words.trim().into() }));
    }
    // A later request can make an earlier match ambiguous in either delivery order.
    for index in review {
        if let Some((_, row)) = events.get_mut(index) {
            row.kind = 5;
            row.state = tr("Review payment", "Проверить платёж").into();
            row.warn = true;
        }
    }
    for p in pays {
        events.push((p.at, ChatLine { mine: !p.incoming, text: p.text.clone().into(), when: chat_time(p.at, now).into(), state: p.state.clone().into(), warn: p.warn, kind: 1, link: Default::default() }));
    }
    // stable: messages of one moment keep their order
    events.sort_by_key(|(at, _)| *at);
    let mut out = Vec::with_capacity(events.len().saturating_add(4));
    let mut last_day: Option<u64> = None;
    let now = on_the_wall(now);
    for (at, line) in events {
        let at = on_the_wall(at);
        if last_day != Some(at / 86_400) {
            last_day = Some(at / 86_400);
            out.push(ChatLine { mine: false, text: day_words(at, now).into(), when: SharedString::new(), state: SharedString::new(), warn: false, kind: 2, link: Default::default() });
        }
        out.push(line);
    }
    out
}

/// One line of a conversation for the screen (О9): the words through
/// `foreign_text` (О1–О5), the state honest (О10).
pub(super) fn chat_line(out: bool, at: u64, words: &str, state: &str, now: u64, glaux: bool) -> ChatLine {
    let (state, warn) = match (out, state) {
        // 0.5.2: brought back from the owner's contact book
        (_, "archived") => (tr("from the archive", "из архива"), false),
        (false, _) => ("", false),
        (true, "relay_accepted") if glaux => (tr("Contact’s wallet accepted the message", "Кошелёк контакта принял сообщение"), false),
        (true, "relay_accepted") => (tr("Relay accepted the message", "Релей принял сообщение"), false),
        (true, "expired") => (tr("not sent: the delivery window closed", "не отправлено: окно доставки закрылось"), true),
        (true, _) => (tr("waiting to be delivered", "ждёт доставки"), false),
    };
    // 0.5.2: an invitation to a direct channel is a card of the conversation, not a line of letters
    if glaux::signed_invite(words.trim()) {
        return ChatLine { mine: out, text: words.trim().into(), when: chat_time(at, now).into(), state: state.into(), warn, kind: 3, link: Default::default() };
    }
    let shown = foreign_text(words, MESSAGE_CHARS);
    let notice = text_notice(&shown);
    let label = match (state, notice) {
        ("", text) | (text, "") => text.into(),
        _ => format!("{state} · {notice}").into(),
    };
    ChatLine { mine: out, text: shown.text.into(), when: chat_time(at, now).into(), state: label, warn: warn || !notice.is_empty(), kind: 0, link: Default::default() }
}

// ----- windows
