//! The contacts: the payments in their conversations, what was chosen for them, and their list.

use super::*;

/// Returns whether the history still catches up, and the payments of each conversation.
pub(super) fn chat_payments(app: &App, view: &View, coming: bool, now: u64) -> (bool, std::collections::BTreeMap<String, Vec<Plaque>>) {
    // The lines of payments follow the chain line of the instrument
    // panel. A block on its way in (`coming`: one or two blocks behind just
    // after the tip) is not "catching up", and a round whose history could not
    // be read keeps what the lines said before: otherwise every received
    // payment turned grey and back again with each block.
    let history_catching_up = with(|f| {
        if view.history_loaded {
            f.history_catching_up = !view.history_at_tip.unwrap_or(view.sync.state.as_deref() == Some("at_tip")) && !coming;
        }
        f.history_catching_up
    });
    let mut payments = plaques(&view.sends, view.history_tip, view.k_conf, now);
    // A payment to the address of a contact belongs to the conversation with them
    let by_address: Vec<SendRow> = with(|f| view.sends.iter().filter(|row| row.to.is_none()).filter_map(|row| {
        let address = f.op_to.get(&row.op)?.1.as_deref()?;
        let to = view.contacts.iter().find(|c| c.address.as_deref() == Some(address))?.key.clone();
        Some(SendRow { to: Some(to), ..row.clone() })
    }).collect());
    for (key, rows) in plaques(&by_address, view.history_tip, view.k_conf, now) { payments.entry(key).or_default().extend(rows); }
    received_plaques(&mut payments, &view.received, &view.incoming, view.history_tip, view.k_conf, history_catching_up, now);
    // While the chain is caught up with, only what was settled before answers an
    // ask. One reading that failed, as with a busy wallet at each block, does not.
    if history_catching_up {
        let settled: std::collections::BTreeSet<&str> = view.sends.iter().filter(|row| row.settled).map(|row| row.op.as_str()).collect();
        for row in payments.values_mut().flatten().filter(|row| !row.incoming) {
            row.confirmed &= settled.contains(row.id.as_str());
        }
    }
    with(|f| keep_chat_positions(&mut payments, &f.plaques));
    if let Some((key, lines)) = &view.chat {
        let open = with(|f| f.chat.as_deref() == Some(key.as_str()));
        if open {
            let glaux = view.contacts.iter().any(|c| c.key == *key && c.glaux);
            let mut pays = payments.get(key).cloned().unwrap_or_default();
            if let Some(other) = view.links.get(key) { pays.extend(payments.get(other).into_iter().flatten().cloned()); }
            let read = app.global::<crate::ui::ChatRead>();
            pending_read(&read, key, view.chat_received);
            let rows = match &view.chat_other {
                Some((other, more, received)) => {
                    pending_other(&read, other, *received);
                    chat_view(&both_ways(lines, glaux, more), &pays, now, false)
                }
                None => chat_view(lines, &pays, now, glaux),
            };
            publish(app.get_chat_lines(), rows, |rows| app.set_chat_lines(rows));
        }
    }
    (history_catching_up, payments)
}

pub(super) fn keep_choices(app: &App, f: &mut Flow, view: &View, full: String) {
    f.testnet = view.testnet;
    f.my_address = full;
    if let Ok(index) = usize::try_from(app.get_send_to()) {
        // A refresh must not silently change the proof address or
        // turn a reviewed contact payment into a manual payment.
        fn destination(c: &ContactRec) -> (&str, Option<&str>, bool, bool, bool, glaux::Route) {
            (&c.key, c.address.as_deref(), c.glaux, c.channel_active, c.needs_signed_invite, c.glaux_route)
        }
        let previous = f.contacts.get(index);
        let current = view.contacts.get(index);
        if app.get_sheet() == 1 && (previous.map(destination) != current.map(destination)
            || previous.and_then(|c| contact_routes::peer(&f.contacts, &f.links, c)).map(destination)
              != current.and_then(|c| contact_routes::peer(&view.contacts, &view.links, c)).map(destination))
        {
            app.set_send_to(-1);
            app.set_send_amount(SharedString::new());
            app.set_send_quote_ready(false);
            if !app.get_sheet_busy() {
                app.set_sheet_error(tr("Choose the original contact to send this payment again.", "Чтобы отправить платёж заново, выберите того же получателя.").into());
            }
        }
    }
    if view.contacts_known {
        // Confirmations carry a list index. Never transfer one to a
        // different contact after imports, removals or reordering.
        let replaced = |index: i32| usize::try_from(index).is_ok_and(|i| {
            f.contacts.get(i).is_none_or(|old| view.contacts.get(i).is_none_or(|new| new.key != old.key))
        });
        if replaced(app.get_menu_for()) { app.set_menu_for(-1); }
        if replaced(app.get_remove_asking()) { app.set_remove_asking(-1); }
        if replaced(app.get_clear_asking()) {
            app.set_clear_asking(-1);
            app.set_clear_notify(false);
        }
        f.phrase_checks.reconcile(&f.contacts, &view.contacts,
            app.get_nostr_on() && contact_phrase::has_self_details(app), crate::clock::now());
    }
    f.contacts = view.contacts.clone();
    f.links.clone_from(&view.links);
    f.moved.clone_from(&view.moved);
    f.reach.clone_from(&view.reach);
    f.levels.clone_from(&view.levels);
    f.automatic.clone_from(&view.automatic);
    f.claimed.clone_from(&view.claimed);
    if app.get_sheet() == 6 {
        let stored = app.get_contact_stored_address();
        let editing = f.contacts.iter().find(|c| f.edit_key.as_deref() == Some(c.key.as_str())
            && c.address.as_deref().unwrap_or_default() == stored.as_str());
        contact_phrase::show_editor(app, editing, &f.phrase_checks);
    }
    if let Some(c) = f.chat.as_ref().and_then(|key| f.contacts.iter().find(|c| &c.key == key)) {
        let ready = glaux::can_chat(app, c);
        app.set_chat_can_write(ready);
        app.set_chat_note(name_note(c, ready, app.get_nostr_on()).into());
    }
}

/// Returns the unread counts of the conversations, when the contacts are known.
pub(super) fn show_list(app: &App, f: &mut Flow, view: &mut View, payments: std::collections::BTreeMap<String, Vec<Plaque>>, now: u64) -> Option<Vec<(String, String, i32, String)>> {
    let mut fresh_unread: Option<Vec<(String, String, i32, String)>> = None;
    publish(app.get_glaux_contacts(), f.contacts.iter().map(|c| c.glaux).collect(), |rows| app.set_glaux_contacts(rows));
    let mail = app.global::<crate::ui::Glaux>();
    publish(mail.get_blocked(), f.contacts.iter().map(|c| c.glaux && !glaux::can_chat(app, c)).collect(), |rows| mail.set_blocked(rows));
    publish(app.get_needs_signed_invite(), f.contacts.iter().map(|c| c.needs_signed_invite).collect(), |rows| app.set_needs_signed_invite(rows));
    publish(app.get_contact_names(), f.contacts.iter().map(|c| SharedString::from(c.shown.as_str())).collect(), |rows| app.set_contact_names(rows));
    // Send offers first the contacts the owner paid last
    let keys: Vec<&str> = f.contacts.iter().map(|c| c.key.as_str()).collect();
    let by_mail: std::collections::BTreeSet<&str> = f.contacts.iter().filter(|c| c.glaux).map(|c| c.key.as_str()).collect();
    let recent = recent_payees(&view.sends, &keys, |key| {
        // the linked GlauxMail record of a person is shown as the person
        f.links.get(key).filter(|_| by_mail.contains(key)).map_or(key, String::as_str)
    });
    publish(app.get_send_recent(), recent, |rows| app.set_send_recent(rows));
    // O63: the contacts a payment to whom is in a block
    let paid: std::collections::BTreeSet<String> = view.sends.iter().filter(|row| row.state == "confirmed").filter_map(|row| row.to.clone()).collect();
    f.plaques = payments;
    if let Some(summaries) = view.summaries.take() {
        f.summaries = Some(summaries);
    }
    let (contacts, seen_map, open_chat, summaries) = (&f.contacts, &mut f.seen, &f.chat, f.summaries.as_deref());
    if view.contacts_known {
        seen_map.retain(|key, _| contacts.iter().any(|c| &c.key == key));
    }
    let mixed_routes = contacts.iter().any(|contact| contact.glaux);
    let mut said = std::collections::BTreeMap::new();
    for summary in summaries.into_iter().flatten() { said.entry(summary.key.as_str()).or_insert(summary); }
    let mut rows: Vec<_> = contacts.iter().map(|c| {
        let shown = foreign_line(&c.raw_name, NAME_CHARS);
        let summary = said.get(c.key.as_str()).copied();
        let received = summary.map_or_else(|| summaries.map(|_| 0), |s| s.received);
        let unread = received.map_or(0, |count| unread(seen_map, &c.key, count));
        let talk = summary.map(|s| fill(tr("{} messages", "сообщений: {}"), &[&s.count.to_string()]));
        let time = summary.map(|s| when(s.last_at, now)).unwrap_or_default();
        let last = if c.needs_signed_invite {
            glaux::renew_note().to_owned()
        } else if shown.changed {
            tr("name changed: it had hidden characters", "имя изменено: в нём были скрытые знаки").to_string()
        } else if shown.mixed_scripts {
            tr("look-alike letters in the name", "похожие буквы в имени").to_string()
        } else if c.glaux {
            match c.glaux_route {
                glaux::Route::I2p => "GlauxMail · I2P",
                glaux::Route::Auto => "GlauxMail · I2P + IP",
                glaux::Route::Direct => "GlauxMail · IP",
            }.to_owned()
        } else if let Some(t) = talk {
            if mixed_routes { format!("Nostr · {t}") } else { t }
        } else if c.address.is_none() {
            let note = tr("no address stored", "адрес не сохранён");
            if mixed_routes { format!("Nostr · {note}") } else { note.to_string() }
        } else if mixed_routes {
            "Nostr".to_string()
        } else {
            String::new()
        };
        Contact {
            initial: c.shown.chars().next().map(|ch| ch.to_string()).unwrap_or_default().into(),
            name: c.shown.clone().into(),
            last: last.into(),
            attention: shown.changed || shown.mixed_scripts || c.needs_signed_invite,
            traded: paid.contains(&c.key),
            checked: c.checked,
            mismatch: contact_phrase_mismatch(&f.contact_mismatches, c),
            phrase: contact_phrase::shown(app, c, &f.phrase_checks),
            peer_check_hint: f.phrase_checks.hint(c),
            time: time.into(),
            unread,
        }
    }).collect();
    app.set_unread_contacts(rows.iter().map(|c| c.unread).fold(0, i32::saturating_add));
    // A conversation with more unread than before is a notice
    if view.contacts_known {
        let seen: Vec<(String, String, i32, String)> = contacts.iter().zip(rows.iter())
            .map(|(c, row)| (c.key.clone(), row.name.to_string(), row.unread, row.last.to_string())).collect();
        fresh_unread = Some(seen);
    }
    contact_routes::show(app, f, &mut rows);
    publish(app.get_contacts(), rows, |rows| app.set_contacts(rows));
    super::super::copies::consider(app);
    // The keys go with the list: the window must not read the state again from here
    address_book::set_keys(contacts);
    let chat_index = open_chat.as_ref()
        .and_then(|key| contacts.iter().position(|contact| &contact.key == key))
        .and_then(|index| i32::try_from(index).ok())
        .unwrap_or(-1);
    app.set_chat_index(chat_index);
    fresh_unread
}

/// How many contacts Send offers before the owner types a name.
const RECENT_PAYEES: usize = 5;

/// The places in the contact list of those the owner paid last, newest
/// first. A payment counts from its preparation, whatever became of it: the
/// owner meant to pay this contact. Payees that are no contacts are left out.
fn recent_payees<'a>(sends: &'a [SendRow], keys: &[&str], person: impl Fn(&'a str) -> &'a str) -> Vec<i32> {
    let mut places = std::collections::BTreeMap::new();
    for (place, key) in keys.iter().enumerate() { places.entry(*key).or_insert(place); }
    let mut paid: Vec<(u64, usize)> = Vec::new();
    for row in sends {
        let Some(place) = row.to.as_deref().map(&person)
            .and_then(|key| places.get(key).copied()) else { continue };
        let at = row.made.unwrap_or_default();
        match paid.iter_mut().find(|(_, known)| *known == place) {
            Some((latest, _)) => *latest = (*latest).max(at),
            None => paid.push((at, place)),
        }
    }
    paid.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    paid.into_iter().take(RECENT_PAYEES).filter_map(|(_, place)| i32::try_from(place).ok()).collect()
}

#[cfg(test)]
mod recent_tests {
    use super::*;

    #[test]
    fn send_offers_the_contacts_paid_last_newest_first() {
        let pay = |to: Option<&str>, made: Option<u64>| SendRow { to: to.map(str::to_string), made, ..SendRow::default() };
        let keys = ["anna", "paul", "shop", "mira", "nina", "max", "ilya"];
        assert!(recent_payees(&[], &keys, |key| key).is_empty(), "nobody was paid: the list keeps its own order");
        let sends = [
            pay(Some("shop"), Some(100)), pay(Some("anna"), Some(300)), pay(Some("shop"), Some(250)),
            pay(None, Some(400)), pay(Some("gone"), Some(500)), pay(Some("paul"), None),
        ];
        assert_eq!(recent_payees(&sends, &keys, |key| key), [0, 2, 1], "the latest payment to each, no payment by hand, no stranger");
        let many: Vec<SendRow> = keys.iter().zip(1_u64..).map(|(key, at)| pay(Some(key), Some(at))).collect();
        fn linked(key: &str) -> &str { if key == "shop" { "anna" } else { key } }
        assert_eq!(recent_payees(&sends, &keys, linked), [0, 1], "a person paid by both ways is named once, by the first record");
        assert_eq!(recent_payees(&many, &keys, |key| key), [6, 5, 4, 3, 2]);
    }
}
