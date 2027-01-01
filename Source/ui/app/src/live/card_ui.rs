use super::*;
use crate::contact_card;

pub(super) fn wire_owner(app: &App) {
    let weak = app.as_weak();
    app.on_contact_card_link(move |name, key, address| {
        let Some(app) = weak.upgrade() else { return SharedString::new() };
        let network = with(|f| f.testnet).or_else(|| (!app.get_live()).then(|| {
            fly_safe_display::address(&address).is_ok_and(|grin| grin.testnet)
        }));
        network.and_then(|testnet| contact_card::card_text(&name, &key, &address, testnet))
            .unwrap_or_default().into()
    });
    #[cfg(target_os = "android")]
    {
        let weak = app.as_weak();
        app.on_contact_card_share(move |link| {
            let Some(app) = weak.upgrade() else { return };
            if app.get_page() == 1 && matches!(app.get_sheet(), 23 | 27) && !crate::contact_card_android::share(&link) {
                sheet_error(&app, tr("Could not open Android sharing. You can copy the link.", "Не удалось открыть меню Android. Ссылку можно скопировать."));
            }
        });
    }
}

mod signed;
pub(super) use signed::{check_v2, clear_v2, introductions, open_introduction, Pending, Person, Routes};

pub(super) fn wire_import(app: &App) {
    signed::wire(app);
    let weak = app.as_weak();
    app.on_contact_paste_card(move |text| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() == 6 && !app.get_contact_editing() && !app.get_sheet_busy() && !app.get_contact_v2_open() && app.get_contact_v2_tool() == 0 {
            let Some(testnet) = with(|f| f.testnet) else {
                return sheet_error(&app, tr("Wallet network unavailable", "Сеть кошелька недоступна"));
            };
            if !signed::preview(&app, &text, testnet) {
                fill_editor(&app, contact_card::paste(&text, testnet));
            }
        }
    });
}

/// What was pasted in the window where people are added. A card opens its
/// preview, where one press adds the person; anything else is said right there.
pub(super) fn add_pasted(app: &App, text: &str) {
    let meet = app.global::<crate::ui::Meet>();
    if !meet.get_open() || meet.get_busy() || app.get_sheet_busy() { return; }
    let Some(testnet) = with(|f| f.testnet) else { return };
    let signed = text.contains("contact?v=2");
    let card = contact_card::paste(text, testnet);
    if !signed && card.is_err() {
        use crate::recognise::What;
        return meet.set_error(match (card, crate::recognise::what(text)) {
            (Err(contact_card::Error::OtherNetwork), _) => tr("An address of the other network", "Адрес из другой сети"),
            (_, What::Address) => tr("This is a wallet address, not a person. To pay it, press Send on the main screen.",
                "Это адрес кошелька, а не человек. Чтобы заплатить на него, нажмите «Отправить» на главном экране."),
            _ => tr("This is not a link to a person. Ask for the link from “Add a person” in their wallet.",
                "Это не ссылка на человека. Попросите ссылку из «Добавить человека» в его кошельке."),
        }.into());
    }
    meet.invoke_dismiss();
    reset(app);
    app.set_sheet_error(SharedString::new());
    app.set_sheet(6);
    if !signed::preview(app, text, testnet) { fill_editor(app, card); }
}

#[cfg(target_os = "android")]
pub(super) fn poll_android(app: &App) {
    if app.global::<crate::ui::ChatRequests>().get_open() || !matches!(app.get_page(), 1 | 4) || app.get_sheet() != 0 || app.get_sheet_busy() {
        return;
    }
    let Some(testnet) = with(|f| f.testnet) else { return };
    if let Some(link) = crate::contact_card_android::take() {
        reset(app);
        app.set_sheet(6);
        if !signed::preview(app, &link, testnet) {
            fill_editor(app, contact_card::app_link(&link, testnet));
        }
    }
}

fn fill_editor(app: &App, card: Result<contact_card::Card, contact_card::Error>) {
    chat_requests::forget_card(app);
    let card = match card {
        Ok(card) => card,
        Err(contact_card::Error::OtherNetwork) => return sheet_error(app, tr("An address of the other network", "Адрес из другой сети")),
        Err(contact_card::Error::Invalid) => return invalid(app),
    };
    if app.get_phrase().as_str() == card.key.as_str() {
        return sheet_error(app, tr("This is your own contact card", "Это ваша собственная визитка"));
    }
    let Some(key) = card.public_key().map(|key| hex(&key)) else { return invalid(app) };
    let previous = with(|f| f.contacts.iter().find(|c| c.key == key).cloned());
    let update = previous.as_ref().is_some_and(|c| card.address.is_some() && card.address != c.address);
    let name = previous.as_ref().map(|c| c.shown.clone()).or(card.name);
    app.set_contact_card_name_shortened(false);
    if let Some(mut name) = name {
        if previous.is_none() {
            // The existing wallet journal limits contact aliases to 64
            // bytes. Keep its format and offer an editable UTF-8 alias.
            const STORED_NAME_BYTES: usize = 64;
            if let Some((end, _)) = name.char_indices().find(|(start, ch)| start.saturating_add(ch.len_utf8()) > STORED_NAME_BYTES) {
                name.truncate(end);
                app.set_contact_card_name_shortened(true);
            }
        }
        app.set_contact_edit_name(name.into());
    }
    chat_requests::remember_card(app, &card.key, card.invite);
    app.set_contact_edit_npub(card.key.into());
    app.set_contact_edit_address(card.address.unwrap_or_default().into());
    app.set_contact_card_filled(true);
    app.set_contact_card_can_update(update);
    app.set_contact_card_duplicate(previous.as_ref().map(|c| {
        fill(tr("Already in contacts: {}", "Уже в контактах: {}"), &[&c.shown])
    }).unwrap_or_default().into());
    app.set_contact_card_previous_address(previous.and_then(|c| c.address).unwrap_or_default().into());
    app.set_sheet_error(SharedString::new());
}

fn invalid(app: &App) {
    sheet_error(app, tr("This is not a GrinSight contact card", "Это не визитка GrinSight"));
}

pub(super) fn reset(app: &App) {
    clear_v2(app);
    chat_requests::forget_card(app);
    with(|f| f.edit_key = None);
    app.set_contact_editing(false);
    app.set_contact_comparing(false);
    app.set_contact_edit_name(SharedString::new());
    app.set_contact_edit_npub(SharedString::new());
    app.set_contact_edit_address(SharedString::new());
    app.set_contact_stored_address(SharedString::new());
    app.set_contact_stored_key(SharedString::new());
    app.set_contact_code(SharedString::new());
    app.set_contact_checked(false);
    app.set_contact_peer_check_hint(false);
    app.set_contact_edit_phrase(0);
    app.set_contact_card_filled(false);
    app.set_contact_card_name_shortened(false);
    app.set_contact_card_duplicate(SharedString::new());
    app.set_contact_card_previous_address(SharedString::new());
    app.set_contact_card_can_update(false);
}

pub(super) enum Save {
    Ordinary,
    Replace(ContactRec),
}

/// Re-check the latest contact list before an explicit save from a card.
/// When replacing the address, keep the current saved name.
pub(super) fn review_save(app: &App, npub: &str, new_address: &str) -> Option<Save> {
    if app.get_contact_v2_open() || app.get_contact_v2_tool() != 0 { return None; }
    if !app.get_contact_card_filled() || app.get_contact_editing() {
        return Some(Save::Ordinary);
    }
    let Some((npub, key)) = contact_card::nostr_public_key(npub) else {
        invalid(app);
        return None;
    };
    if npub.as_str() == app.get_phrase().as_str() {
        sheet_error(app, tr("This is your own contact card", "Это ваша собственная визитка"));
        return None;
    }
    let key = hex(&key);
    let saved = with(|f| f.contacts.iter().find(|c| c.key == key).cloned());
    match saved {
        None if app.get_contact_card_duplicate().is_empty() => return Some(Save::Ordinary),
        Some(contact) if app.get_contact_card_can_update()
            && npub.as_str() == app.get_contact_edit_npub().as_str()
            && new_address == app.get_contact_edit_address().as_str()
            && contact.address.as_deref().unwrap_or_default() == app.get_contact_card_previous_address().as_str() => {
                return Some(Save::Replace(contact));
            }
        _ => {}
    }
    sheet_error(app, tr("The contact changed. Paste the card again to review it.", "Контакт изменился. Вставьте визитку заново, чтобы проверить данные."));
    None
}
