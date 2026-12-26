//! A v2 link must never be reinterpreted as editable v1 contact data.
use super::*;

mod mail;
mod issue;
mod actions;
mod update;
pub(crate) use actions::{Pending, Person, Routes};
pub(crate) use mail::{check_v2, introductions, open_introduction};

const PREFIX: &str = "grinsight:contact?v=2&d=";

fn active(app: &App) -> bool {
    app.get_live() && matches!(app.get_page(), 1 | 4 | 5)
        && app.get_sheet() == 6 && !app.get_contact_editing()
}

fn reset_review(app: &App) {
    // An update can have the very same identity but different signed channels.
    app.set_contact_v2_revision(app.get_contact_v2_revision().checked_add(1).unwrap_or(0));
    with(|f| {
        f.card_v2 = None;
        f.card_v2_review = None;
        f.card_v2_selected = None;
        f.card_v2_own = None;
        f.card_v2_merge = None;
    });
    app.set_contact_v2_incoming(0);
    app.set_contact_v2_invite(false);
    app.set_contact_v2_count(0);
    app.set_contact_v2_grin(SharedString::new());
    app.set_contact_v2_i2p(false);
    app.set_contact_v2_own(SharedString::new());
    app.set_contact_v2_own_state(SharedString::new());
    app.set_contact_v2_same(false);
    app.set_contact_v2_result(SharedString::new());
    app.set_contact_v2_open(false);
    app.set_contact_v2_legacy(SharedString::new());
    app.set_contact_v2_saved(false);
    app.set_contact_v2_upgrade(false);
    app.set_contact_v2_id(SharedString::new());
    app.set_contact_v2_name(SharedString::new());
    app.set_contact_v2_details(SharedString::new());
    app.set_contact_v2_update(SharedString::new());
    app.set_contact_v2_refused(false);
}

pub(crate) fn clear_v2(app: &App) {
    reset_review(app);
    issue::clear(app);
    actions::clear(app);
    with(|f| f.card_v2_mail.clear());
    app.set_contact_v2_available(false);
    app.set_contact_v2_inbox(model(Vec::new()));
}

fn current(app: &App, link: &Arc<Zeroizing<String>>) -> bool {
    active(app) && with(|f| f.card_v2.as_ref().is_some_and(|stored| Arc::ptr_eq(stored, link)))
}

struct Preview {
    id: String,
    name: String,
    details: String,
    /// What the card would change in a saved contact, and whether the wallet would refuse it.
    update: String,
    refused: bool,
    count: i32,
    grin: String,
    i2p: bool,
    invited: bool,
    upgrade: bool,
    legacy: String,
    /// The only saved record is this person's own Nostr contact.
    same: bool,
    merge: Option<Zeroizing<String>>,
}

fn read(value: &Value, testnet: bool) -> Option<Preview> {
    let network = if testnet { "test" } else { "main" };
    if value.get("version")?.as_u64()? != 2 || value.get("network")?.as_str()? != network
        || !value.get("signature_valid")?.as_bool()? || value.get("verified")?.as_bool()?
        || value.get("move").is_some()
    {
        return None;
    }
    let key = |k| value.get(k)?.as_str().filter(|s| {
        s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    });
    let id = key("id")?.to_owned();
    let glaux = key("glaux")?;
    let label = foreign_line(value.get("name")?.as_str()?, 64);
    if label.changed || label.cut || label.text.is_empty() { return None; }
    let serial = value.get("serial")?.as_str()?.parse::<u64>().ok()?;
    let npub = value.get("npub")?.as_str()?;
    contact_card::nostr_public_key(npub)?;
    let relays = value.get("relays")?.as_array()?;
    if !(1..=3).contains(&relays.len()) { return None; }
    let i2p = if value.get("i2p")?.as_bool()? { " · I2P" } else { "" };
    let mut details = format!("{network} · #{serial}\nNostr · {npub}\nGlauxMail{i2p} · {glaux}");
    for relay in relays {
        let url = relay.as_str()?;
        if !url.starts_with("wss://") || !url.bytes().all(|b| b.is_ascii_graphic()) { return None; }
        details.push('\n');
        details.push_str(url);
    }
    if let Some(grin) = value.get("address")?.as_str() {
        if address(grin).ok()?.testnet != testnet { return None; }
        details.push_str("\nGRIN · ");
        details.push_str(grin);
    } else if !value.get("address")?.is_null() { return None; }
    if label.mixed_scripts {
        details.push('\n');
        details.push_str(tr("The name mixes alphabets. Check the identity carefully.", "В имени смешаны алфавиты. Внимательно сверьте личность."));
    }
    // 0.5.8: a card of a saved contact says first what it would change
    let update = update::words(value.get("saved"), serial)?;
    let refused = value.pointer("/saved/order").and_then(Value::as_str).is_some_and(|order| matches!(order, "older" | "conflict"));
    let mut legacy = Vec::new();
    let mut nostr_only = true;
    if let Some(rows) = value.get("legacy") {
        for row in rows.as_array()? {
            let name = foreign_line(row["name"].as_str()?, 64);
            if name.cut || name.changed || name.text.is_empty() { return None; }
            let channel = match row["transport"].as_str()? {
                "nostr" => "Nostr",
                "glaux" => "GlauxMail",
                _ => return None,
            };
            nostr_only &= channel == "Nostr";
            legacy.push(format!("{channel} · {}", name.text));
        }
    }
    let merge = match (legacy.is_empty(), value.get("merge_token")) {
        (true, None) => None,
        (false, Some(_)) => Some(Zeroizing::new(key("merge_token")?.to_owned())),
        _ => return None,
    };
    Some(Preview { id, name: label.text, details, update, refused,
        count: i32::try_from(relays.len()).ok()?,
        grin: value["address"].as_str().unwrap_or_default().to_owned(),
        i2p: value["i2p"].as_bool()?,
        invited: value.get("has_invitation").map_or(Some(false), Value::as_bool)?,
        upgrade: value.get("upgrade_required")?.as_bool()?,
        same: nostr_only && legacy.len() == 1,
        legacy: legacy.join("\n"), merge })
}

fn merge_token(confirmed: bool) -> Option<Zeroizing<String>> {
    with(|f| match (&f.card_v2_merge, confirmed) {
        (Some(token), true) => Some(token.clone()),
        (None, false) => Some(Zeroizing::new(String::new())),
        _ => None,
    })
}

/// True means consumed, including malformed or unsupported v2 links.
pub(super) fn preview(app: &App, text: &str, testnet: bool) -> bool {
    let text = text.trim();
    if let Some(data) = text.strip_prefix("grinsight://contact?v=2&d=") {
        let canonical = Zeroizing::new(format!("{PREFIX}{data}"));
        begin(app, &canonical, testnet, None);
    } else if text.contains("grinsight:contact?v=2") || text.contains("grinsight://contact?v=2") {
        begin(app, text, testnet, None);
    } else {
        return false;
    }
    true
}

fn begin(app: &App, text: &str, testnet: bool, source: Option<(String, bool)>) {
    reset_review(app);
    if !active(app) || !text.starts_with(PREFIX) || text.len() > contact_card::LINK_MAX
        || !text.bytes().all(|b| b.is_ascii_graphic())
    {
        invalid(app);
        return;
    }
    let Some(client) = client() else {
        invalid(app);
        return;
    };
    let link = Arc::new(Zeroizing::new(text.to_owned()));
    with(|f| {
        f.card_v2_selected = source.clone();
        f.card_v2 = Some(link.clone());
        f.card_v2_review = None;
    });
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
    let request = link.clone();
    spawn(app, move || client.call_secret("host.contact_v2.preview", json!({}), "link", request.as_str(), QUICK),
        move |app, response| {
            if !current(app, &link) { return; }
            app.set_sheet_busy(false);
            let Some(card) = response.as_ref().ok().and_then(|v| read(v, testnet)) else {
                let available = app.get_contact_v2_available();
                clear_v2(app);
                app.set_contact_v2_available(available);
                let msg = match response {
                    Err(CallError::Rpc { code: -32601, .. }) => tr("This build cannot open signed v2 cards.", "Эта сборка не поддерживает подписанные визитки v2."),
                    _ => tr("Could not verify this card. Check the full link and the wallet network.", "Не удалось проверить визитку. Проверьте ссылку целиком и сеть кошелька."),
                };
                return sheet_error(app, msg);
            };
            chat_requests::forget_card(app);
            with(|f| {
                f.card_v2_review = Some((card.id.clone(), card.upgrade));
                f.card_v2_merge = card.merge;
            });
            app.set_contact_v2_same(card.same);
            app.set_contact_v2_legacy(card.legacy.into());
            app.set_contact_v2_name(card.name.into());
            app.set_contact_v2_id(card.id.into());
            app.set_contact_v2_details(card.details.into());
            app.set_contact_v2_update(card.update.into());
            app.set_contact_v2_refused(card.refused);
            app.set_contact_v2_count(card.count);
            app.set_contact_v2_i2p(card.i2p);
            app.set_contact_v2_grin(card.grin.into());
            app.set_contact_v2_invite(card.invited);
            app.set_contact_v2_upgrade(card.upgrade);
            let incoming = source.map_or(0, |(_, reply)| if reply { 2 } else { 1 });
            app.set_contact_v2_incoming(incoming);
            app.set_contact_v2_open(true);
            if incoming != 2 { mail::own_card(app); }
        },
    );
}

fn approved(upgrade: bool, mutual: bool, consent: bool, password: &str) -> bool {
    mutual && (!upgrade || consent) && (1..=1024).contains(&password.len())
}

/// Whether the six words of the saved contact are compared; `None` where the
/// answer does not confirm the saving. An updated card keeps the comparison.
/// Said when the working contact still has another address than the card.
fn address_behind() -> &'static str {
    tr("The card is saved, but your address book still has another Grin address for this contact. Do not pay yet: open the contact, save the new address there and compare the six words with the person in a call or face to face.",
        "Визитка сохранена, но в адресной книге у этого контакта другой адрес Grin. Пока не платите: откройте контакт, сохраните там новый адрес и сверьте с человеком шесть слов по телефону или при встрече.")
}

fn accepted(response: &Value, id: &str) -> Option<bool> {
    let saved = response.get("accepted").and_then(Value::as_bool) == Some(true)
        && response.get("id").and_then(Value::as_str) == Some(id);
    response.get("checked").and_then(Value::as_bool).filter(|_| saved)
}

pub(super) fn wire(app: &App) {
    mail::wire(app);
    issue::wire(app);
    actions::wire(app);
    let weak = app.as_weak();
    app.on_contact_v2_accept(move |password, mutual, consent, merge| {
        let Some(app) = weak.upgrade() else { return };
        if !active(&app) || app.get_sheet_busy() || !app.get_contact_v2_open()
            || app.get_contact_v2_saved() || app.get_secret_covered() || with(|f| f.card_v2_selected.is_some()) { return; }
        let Some((link, (id, upgrade))) = with(|f| f.card_v2.clone().zip(f.card_v2_review.clone())) else { return };
        if app.get_contact_v2_id().as_str() != id || app.get_contact_v2_upgrade() != upgrade
            || !approved(upgrade, mutual, consent, &password) { return; }
        let Some(client) = client() else { return };
        let Some(token) = merge_token(merge) else { return };
        let password = Zeroizing::new(password.to_string());
        let request = link.clone();
        app.set_sheet_error(SharedString::new());
        app.set_sheet_busy(true);
        spawn(&app, move || client.call_secrets(
            "host.contact_v2.accept_qr", json!({"confirm_mutual":mutual,"confirm_upgrade":upgrade && consent}),
            &[("link", request.as_str()), ("password", password.as_str()), ("merge_token", token.as_str())], SLOW,
        ), move |app, result| {
            if !current(app, &link) { return; }
            app.set_sheet_busy(false);
            if let Some(compared) = result.as_ref().ok().and_then(|v| accepted(v, &id)) {
                if result.as_ref().is_ok_and(|v| v.get("address_behind").and_then(Value::as_bool) == Some(true)) {
                    app.set_contact_v2_result(address_behind().into());
                } else if !compared && result.as_ref().is_ok_and(mail::connected) {
                    app.set_contact_v2_result(mail::ready_words().into());
                } else if compared {
                    app.set_contact_v2_result(tr("The contact is updated. The six-word check of this contact stays.",
                        "Контакт обновлён. Сверка шести слов с этим контактом сохраняется.").into());
                }
                with(|f| { f.card_v2 = None; f.card_v2_review = None; f.card_v2_merge = None; f.card_v2_own = None; });
                app.set_contact_v2_saved(true);
                refresh(app);
                return;
            }
            let reason = match result {
                Err(CallError::Rpc { name, .. }) if name == "wrong_password" => tr("Wrong password", "Неверный пароль"),
                _ => tr("Saving was not confirmed. Check the address book before retrying.", "Сохранение не подтверждено. Перед повтором проверьте адресную книгу."),
            };
            sheet_error(app, reason);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_review_even_for_the_same_id_discards_the_previous_acceptance() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        let id = "ab".repeat(32);
        for serial in ["1", "2"] {
            app.set_contact_v2_id(id.as_str().into());
            app.set_contact_v2_open(true);
            app.set_contact_v2_saved(true);
            app.set_contact_v2_own("previous".into());
            with(|f| {
                f.card_v2_review = Some((id.clone(),true));
                f.card_v2_own = Some(Zeroizing::new(serial.to_owned()));
                f.card_v2_merge = Some(Zeroizing::new("previous".into()));
            });
            let revision = app.get_contact_v2_revision();
            begin(&app, PREFIX, false, None);
            assert_ne!(app.get_contact_v2_revision(), revision);
            assert!(!app.get_contact_v2_open() && !app.get_contact_v2_saved());
            assert!(app.get_contact_v2_own().is_empty() && app.get_contact_v2_id().is_empty());
            assert!(with(|f| f.card_v2_review.is_none() && f.card_v2_own.is_none() && f.card_v2_merge.is_none()));
        }
        Ok(())
    }

    #[test]
    fn preview_is_bound_to_network_signature_and_compatibility_state() {
        let valid = json!({
            "version":2, "network":"main", "id":"12".repeat(32), "name":"Ana",
            "serial":"18446744073709551615", "glaux":"ab".repeat(32), "i2p":false,
            "npub":"npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d",
            "relays":["wss://relay.test"], "address":null, "signature_valid":true,
            "verified":false, "upgrade_required":true,
        });
        assert!(read(&valid, false).is_some_and(|p| p.upgrade && p.name == "Ana"));
        let mut update = valid.clone();
        update["saved"] = json!({"serial":"7","order":"newer","checked":true,"changed":["relays"]});
        assert!(read(&update, false).is_some_and(|p| p.update.starts_with("An update of a saved contact") && !p.refused && !p.details.contains("saved contact")));
        for order in ["older", "conflict"] {
            update["saved"] = json!({"serial":"18446744073709551615","order":order,"checked":true,"changed":["relays"]});
            let shown = read(&update, false);
            // the highest issue has no newer one: "older" contradicts itself here
            assert_eq!(shown.is_some_and(|p| p.refused && !p.update.is_empty()), order == "conflict");
        }
        update["saved"]["order"] = json!("sideways");
        assert!(read(&update, false).is_none(), "an answer about the saved contact that is not known is not shown");
        assert!(read(&valid, true).is_none());
        let mut matching = valid.clone();
        matching["legacy"] = json!([{"name":"Ana","transport":"glaux"}]);
        assert!(read(&matching, false).is_none());
        matching["merge_token"] = json!("11".repeat(32));
        assert!(read(&matching, false).is_some_and(|p| p.merge.is_some() && p.legacy == "GlauxMail · Ana"));
        for (key, item) in [
            ("version", json!(1)), ("signature_valid", json!(false)), ("verified", json!(true)),
            ("upgrade_required", Value::Null), ("move", json!({})), ("id", json!("wrong")),
            ("relays", json!(["https://relay.test"])),
        ] {
            let mut changed = valid.clone();
            changed[key] = item;
            assert!(read(&changed, false).is_none(), "{key}");
        }
    }

    #[test]
    fn mutual_qr_and_irreversible_transition_have_distinct_consent() {
        assert!(!approved(true, true, false, "test"));
        assert!(!approved(true, false, true, "test"));
        assert!(!approved(true, true, true, ""));
        assert!(approved(true, true, true, "test"));
        assert!(approved(false, true, false, "test"));
    }

    #[test]
    fn only_a_receipt_for_the_reviewed_identity_counts() {
        let mut result = json!({"id":"a","accepted":true,"checked":false});
        assert_eq!((accepted(&result, "a"), accepted(&result, "b")), (Some(false), None));
        result["checked"] = json!(true);
        assert_eq!(accepted(&result, "a"), Some(true), "an update of a compared contact is saved too");
        result["checked"] = Value::Null;
        assert_eq!(accepted(&result, "a"), None);
    }
}
