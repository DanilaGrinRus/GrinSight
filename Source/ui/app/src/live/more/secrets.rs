//! What is asked for with the password: deleting the wallet, the words, the message key.

use super::*;

pub(super) fn wire(app: &App) {
    // Deleting the wallet (0.5.3): the password, and the owner's word that
    // the 24 words are written down - the window lets the button be pressed
    // only once that is marked; the host asks for the password either way.
    let weak = app.as_weak();
    app.on_delete_wallet(move |password| {
        let Some(app) = weak.upgrade() else { return };
        let mut password = password.to_string();
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        spawn(
            &app,
            move || {
                let done = client.call_secret("host.profile.delete", json!({ "words_kept": true }), "password", &password, SLOW);
                password.zeroize();
                done
            },
            |app, out| {
                app.set_sheet_busy(false);
                match out {
                    Ok(_) => {
                        let current = app.global::<crate::ui::Wallets>().get_current();
                        app.invoke_leave();
                        app.set_has_profile(false);
                        if let (Some(first), Ok(number)) = (crate::wallets::first(), u32::try_from(current)) {
                            if crate::wallets::names(&first).contains_key(&number) {
                                let _ = crate::wallets::rename(&first, number, "");
                            }
                        }
                        wallet_open::show_wallets(app);
                    }
                    Err(e) => app.set_sheet_error(say(&e).into()),
                }
            },
        );
    });
    let weak = app.as_weak();
    app.on_show_words(move |password| {
        let Some(app) = weak.upgrade() else { return };
        let mut password = password.to_string();
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        let asker = Asker::now(&app);
        spawn(
            &app,
            move || {
                let got = client.call_secret("host.profile.mnemonic", json!({}), "password", &password, SLOW);
                password.zeroize();
                got.map(|mut answer| match answer.get_mut("mnemonic").map(Value::take) {
                    Some(Value::String(words)) => Zeroizing::new(words),
                    _ => Zeroizing::new(String::new()),
                })
            },
            move |app, out| {
                // the window was closed: the words are dropped, not shown over what is open now
                if !asker.is_open(app) { return; }
                app.set_sheet_busy(false);
                match out {
                    Ok(words) if !words.is_empty() => {
                        app.set_words(model(words.split_whitespace().map(SharedString::from).collect()));
                        // O74: one line of the words, single-spaced, for "Copy the words"
                        app.set_words_line(words.split_whitespace().collect::<Vec<_>>().join(" ").into());
                        app.set_sheet(8);
                    }
                    Ok(_) => app.set_sheet_error(tr("The wallet sent no words", "Кошелёк не прислал слова").into()),
                    Err(e) => app.set_sheet_error(say(&e).into()),
                }
            },
        );
    });
    // 0.5.0: the message key for the password, shown like the words (sheet 25)
    let weak = app.as_weak();
    app.on_show_key(move |password| {
        let Some(app) = weak.upgrade() else { return };
        let mut password = password.to_string();
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        let asker = Asker::now(&app);
        spawn(
            &app,
            move || {
                let got = client.call_secret("host.identity.export", json!({}), "password", &password, SLOW);
                password.zeroize();
                got.map(|mut answer| match answer.get_mut("nsec").map(Value::take) {
                    Some(Value::String(nsec)) => Zeroizing::new(nsec),
                    _ => Zeroizing::new(String::new()),
                })
            },
            move |app, out| {
                if !asker.is_open(app) { return; }
                app.set_sheet_busy(false);
                match out {
                    Ok(nsec) if nsec.starts_with("nsec1") => {
                        app.set_words(model(Vec::new()));
                        app.set_words_line(nsec.as_str().into());
                        app.set_sheet(25);
                    }
                    Ok(_) => app.set_sheet_error(tr("The wallet sent no key", "Кошелёк не прислал ключ").into()),
                    Err(e) => app.set_sheet_error(key_words(&e).into()),
                }
            },
        );
    });
    // 0.5.0: a message key brought from another wallet takes the place of this one's
    let weak = app.as_weak();
    app.on_import_key(move |password, nsec| {
        let Some(app) = weak.upgrade() else { return };
        let mut password = password.to_string();
        let mut nsec = nsec.to_string();
        let Some(client) = client() else { return };
        let previous = app.get_phrase().to_string();
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        spawn(
            &app,
            move || {
                let done = client.call_secrets("host.identity.import", json!({}), &[("password", &password), ("nsec", &nsec)], SLOW);
                password.zeroize();
                nsec.zeroize();
                done
            },
            move |app, out| {
                app.set_sheet_busy(false);
                match out {
                    // An authenticated retry succeeds without replacing the key.
                    // Only the host decides whether the secret matches.
                    Ok(result) if previous.starts_with("npub1")
                        && result.get("npub").and_then(Value::as_str) == Some(previous.as_str()) => {
                        app.set_security_note(tr(
                            "This wallet already uses this key",
                            "Этот кошелёк уже пользуется этим ключом",
                        ).into());
                        refresh(app);
                    }
                    Ok(_) => {
                        app.set_security_note(tr(
                            "The key is in this wallet. Compare the check code with each contact again, and do not keep using the key in the other wallet.",
                            "Ключ теперь в этом кошельке. Сверьте код проверки с каждым контактом заново и не пользуйтесь этим ключом в другом кошельке.",
                        ).into());
                        refresh(app);
                    }
                    Err(e) => app.set_sheet_error(key_words(&e).into()),
                }
            },
        );
    });
    let weak = app.as_weak();
    app.on_words_closed(move || {
        if let Some(app) = weak.upgrade() {
            // O74: what was copied from the sheet leaves the clipboard with it
            app.invoke_clear_copied_words();
            app.set_words(model(Vec::new()));
            app.set_words_line(SharedString::new());
        }
    });
}
