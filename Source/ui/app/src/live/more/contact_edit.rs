//! A contact: its check, its details, paying, removing, and a list brought in.

use super::*;

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    // 0.5.0: comparing the check code opens the contact's window on the check itself: the six words are asked
    // for at once, the wallets' own comparison runs beside them, and what is missing is said there
    app.on_contact_compare(move |index| {
        let Some(app) = weak.upgrade() else { return };
        if !matches!(app.get_page(), 1 | 4 | 5) || app.get_sheet_busy() || app.get_busy() {
            return;
        }
        let glaux = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).map(|c| c.glaux)));
        app.invoke_contact_edit(index);
        if glaux != Some(false) || app.get_sheet() != 6 {
            return;
        }
        app.set_contact_comparing(true);
        contact_phrase::start(&app, index);
        app.invoke_contact_code_ask();
    });
    let weak = app.as_weak();
    app.on_dismiss_peer_check_hint(move |index| {
        if let Some(app) = weak.upgrade() { contact_phrase::dismiss_hint(&app, index); }
    });
    let weak = app.as_weak();
    app.on_contact_edit(move |index| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() { return; }
        let Some(c) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).cloned())) else { return };
        if c.glaux {
            glaux::open(&app, Some(&c));
            return;
        }
        card_ui::reset(&app);
        with(|f| {
            contact_routes::editor(&app, f, &c);
            f.edit_key = Some(c.key.clone());
            contact_phrase::show_editor(&app, Some(&c), &f.phrase_checks);
        });
        app.set_contact_editing(true);
        app.set_contact_comparing(false);
        // the name as it is shown: what was hidden in it does not come back
        app.set_contact_edit_name(c.shown.into());
        let saved_address = SharedString::from(c.address.unwrap_or_default());
        app.set_contact_edit_address(saved_address.clone());
        app.set_contact_stored_address(saved_address);
        app.set_contact_stored_key(c.npub.into());
        app.set_contact_checked(c.checked);
        app.set_contact_code(SharedString::new());
        app.set_sheet_error(SharedString::new());
        app.set_sheet(6);
    });
    // O65: the code and the owner's mark belong to the saved contact details.
    let weak = app.as_weak();
    app.on_contact_code_ask(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() || app.get_sheet() != 6 {
            return;
        }
        let Some(key) = contact_for_check(&app) else {
            let details = if !app.get_contact_stored_key().is_empty() && app.get_contact_stored_address().is_empty() {
                refused("the contact has no address to check")
            } else {
                tr("Save the contact’s Nostr key and Grin address first.", "Сначала сохраните ключ Nostr и адрес Grin контакта.")
            };
            return sheet_error(&app, details);
        };
        let Some(client) = client() else { return };
        app.set_sheet_error(SharedString::new());
        app.set_sheet_busy(true);
        let request_key = key.clone();
        let asker = Asker::now(&app);
        spawn(&app, move || client.call("paycore.contacts.code", json!({ "key": request_key }), QUICK), move |app, out| {
            asker.release(app);
            if contact_for_check(app).as_deref() != Some(key.as_str()) {
                return;
            }
            match out {
                Ok(v) => app.set_contact_code(code_line(&v).into()),
                Err(e) => sheet_error(app, say(&e)),
            }
        });
    });
    let weak = app.as_weak();
    app.on_contact_mismatch(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() || app.get_contact_code().is_empty() {
            return;
        }
        let Some(key) = contact_for_check(&app) else { return };
        let address = app.get_contact_stored_address().to_string();
        with(|f| f.contact_mismatches.insert(key, address));
        refresh(&app);
    });
    let weak = app.as_weak();
    app.on_contact_check(move |on| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() || app.get_sheet() != 6 {
            return;
        }
        let (Some(key), Some(client)) = (with(|f| f.edit_key.clone()), client()) else { return };
        // 0.5.2: after the automatic check matched (phase 2) the owner may
        // confirm without showing the six words; otherwise they are compared
        let matched = app.get_contact_edit_phrase() == 2;
        if on && (contact_for_check(&app).is_none() || (app.get_contact_code().is_empty() && !matched)) {
            return;
        }
        app.set_sheet_error(SharedString::new());
        app.set_sheet_busy(true);
        let request_key = key.clone();
        let asker = Asker::now(&app);
        spawn(&app, move || client.call("paycore.contacts.check", json!({ "key": request_key, "on": on }), QUICK), move |app, out| {
            asker.release(app);
            if app.get_sheet() != 6 || !with(|f| f.edit_key.as_deref() == Some(key.as_str())) {
                return;
            }
            match out {
                Ok(_) => {
                    app.set_contact_checked(on);
                    contact_phrase::owner_mark(app, &key, on);
                    if on {
                        with(|f| f.contact_mismatches.remove(&key));
                    }
                    refresh(app);
                }
                Err(e) => sheet_error(app, say(&e)),
            }
        });
    });
    // O63: the signs next to a contact on the main screen, and the list of all
    let weak = app.as_weak();
    app.on_contact_pay(move |index| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() == 1 || app.get_sheet_busy() { return; }
        let known = usize::try_from(index).ok().is_some_and(|i| with(|f| f.contacts.get(i).is_some()));
        app.set_send_to(if known { recipient_for(&app, index) } else { -1 });
        app.set_sheet_error(SharedString::new());
        app.set_sheet(1);
    });
    let weak = app.as_weak();
    app.on_contact_remove(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(key) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).map(|c| c.key.clone()))) else { return };
        remove_contacts(&app, vec![key]);
    });
    let weak = app.as_weak();
    app.on_contacts_remove_all(move || {
        let Some(app) = weak.upgrade() else { return };
        remove_contacts(&app, with(|f| f.contacts.iter().map(|c| c.key.clone()).collect()));
    });
    let weak = app.as_weak();
    app.on_contacts_add_list(move |keys, addresses| {
        let Some(app) = weak.upgrade() else { return };
        let Some(testnet) = with(|f| f.testnet) else { return sheet_error(&app, tr("Wallet network unavailable", "Сеть кошелька недоступна")) };
        let taken = with(|f| f.contacts.len());
        let list = match contact_list(&keys, &addresses, testnet) {
            Ok(list) => list,
            Err(why) => return sheet_error(&app, why),
        };
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        let name_format = tr("Contact {}", "Контакт {}");
        let asker = Asker::now(&app);
        spawn(
            &app,
            move || {
                // one after another; the first the wallet refuses stops the rest
                let mut added = 0usize;
                for (index, mut params) in list.into_iter().enumerate() {
                    let number = taken.saturating_add(added).saturating_add(1);
                    if let Some(fields) = params.as_object_mut() {
                        fields.insert("name".into(), json!(fill(name_format, &[&number.to_string()])));
                    }
                    let result = client.call("paycore.contacts.add", params, QUICK).map_err(|e| (index, added, e))?;
                    if result.get("added") == Some(&Value::Bool(true)) {
                        added = added.saturating_add(1);
                    }
                }
                Ok::<_, (usize, usize, CallError)>(added)
            },
            move |app, out| {
                let open = asker.is_open(app);
                asker.release(app);
                match out {
                    Ok(added) => app.set_contacts_note(fill(tr("Added: {}", "Добавлено: {}"), &[&added.to_string()]).into()),
                    Err((index, added, e)) => answer_error(app, open, fill(tr("Contact {} of the list: {} Added before it: {}", "Контакт {} из списка: {} Добавлено до него: {}"), &[&index.saturating_add(1).to_string(), &say(&e), &added.to_string()])),
                }
                refresh(app);
            },
        );
    });
}
