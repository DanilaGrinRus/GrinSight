//! 0.5.8: a card of a contact already saved is an update of that record, and
//! the owner is told so before accepting it: which issue replaces which, and
//! what differs. The host says this; the window only puts it in words.
use super::*;

/// The lines about the saved contact for a card under review. An empty text
/// where the card is new to the wallet; `None` where the answer is not one
/// this window knows, so that nothing unknown is shown as reviewed.
pub(super) fn words(saved: Option<&Value>, serial: u64) -> Option<String> {
    let Some(saved) = saved else { return Some(String::new()) };
    let old = saved.get("serial")?.as_str()?.parse::<u64>().ok()?;
    let checked = saved.get("checked")?.as_bool()?;
    let mut parts = Vec::new();
    let mut rekeyed = false;
    for item in saved.get("changed")?.as_array()? {
        parts.push(match item.as_str()? {
            "name" => tr("the name", "имя"),
            "nostr" => { rekeyed = true; tr("the Nostr key", "ключ Nostr") }
            "relays" => tr("the delivery servers", "серверы доставки"),
            "glaux" => { rekeyed = true; tr("the GlauxMail keys", "ключи GlauxMail") }
            "i2p" => tr("the I2P address", "адрес I2P"),
            "i2p_absent" => tr("no I2P address in this card", "в этой визитке нет адреса I2P"),
            "grin" => tr("the Grin address", "адрес Grin"),
            "grin_absent" => tr("no Grin address in this card", "в этой визитке нет адреса Grin"),
            _ => return None,
        });
    }
    let (old_issue, new_issue) = (old.to_string(), serial.to_string());
    let mut lines = Vec::new();
    match saved.get("order")?.as_str()? {
        "newer" if old < serial => {
            lines.push(fill(tr("An update of a saved contact: issue #{} replaces #{}.", "Обновление сохранённого контакта: выпуск №{} заменит №{}."), &[&new_issue, &old_issue]));
            lines.push(tr("It is signed by the same identity as the saved card.", "Подписано той же личностью, что и сохранённая визитка.").to_string());
            lines.push(if parts.is_empty() {
                tr("The details are the same.", "Реквизиты те же.").to_string()
            } else {
                fill(tr("What differs: {}.", "Что отличается: {}."), &[&parts.join(", ")])
            });
            if rekeyed {
                lines.push(tr("A channel whose key changed is confirmed anew before it is used by itself.", "Канал, у которого сменился ключ, подтверждается заново, прежде чем работать сам.").to_string());
            }
            lines.push(if checked {
                tr("The six-word check of this contact stays.", "Сверка шести слов с этим контактом сохраняется.")
            } else {
                tr("The identity of this contact is not compared yet.", "Личность этого контакта ещё не сверена.")
            }.to_string());
        }
        "same" if old == serial && parts.is_empty() => {
            lines.push(tr("This card is already saved.", "Эта визитка уже сохранена.").to_string());
        }
        "older" if old > serial => {
            lines.push(fill(tr("This card is older than the saved one: issue #{} against #{}. The wallet will not accept it.", "Эта визитка старее сохранённой: выпуск №{} против №{}. Кошелёк её не примет."), &[&new_issue, &old_issue]));
        }
        "conflict" if old == serial => {
            lines.push(tr("A card with the same issue number and other contents is already saved. The wallet will not accept this one.", "Уже сохранена визитка с тем же номером выпуска и другим содержимым. Эту кошелёк не примет.").to_string());
        }
        _ => return None,
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_is_told_in_words_and_an_unknown_answer_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(words(None, 5).as_deref(), Some(""), "a card new to the wallet says nothing");
        let saved = |order: &str, serial: &str, checked: bool, changed: Value| json!({"serial":serial,"order":order,"checked":checked,"changed":changed});
        let text = words(Some(&saved("newer", "4", true, json!(["name", "nostr", "grin_absent"]))), 5).ok_or("newer")?;
        assert!(text.starts_with("An update of a saved contact: issue #5 replaces #4."));
        assert!(text.contains("What differs: the name, the Nostr key, no Grin address in this card."));
        assert!(text.contains("confirmed anew") && text.ends_with("The six-word check of this contact stays."));
        let text = words(Some(&saved("newer", "4", false, json!([]))), 5).ok_or("plain")?;
        assert!(text.contains("The details are the same.") && !text.contains("confirmed anew") && text.ends_with("not compared yet."));
        assert_eq!(words(Some(&saved("same", "5", true, json!([]))), 5).as_deref(), Some("This card is already saved."));
        assert!(words(Some(&saved("older", "9", true, json!(["relays"]))), 5).ok_or("older")?.contains("issue #5 against #9"));
        assert!(words(Some(&saved("conflict", "5", true, json!(["name"]))), 5).ok_or("conflict")?.contains("will not accept this one"));
        // what does not agree with itself, or is not known here, is not shown as reviewed
        for bad in [
            saved("newer", "5", true, json!([])), saved("newer", "6", true, json!([])), saved("same", "4", true, json!([])),
            saved("same", "5", true, json!(["name"])), saved("older", "5", true, json!([])), saved("conflict", "4", true, json!([])),
            saved("moved", "4", true, json!([])), saved("newer", "4", true, json!(["avatar"])), saved("newer", "x", true, json!([])),
            json!({"serial":"4","order":"newer","changed":[]}), json!({"serial":"4","order":"newer","checked":true}),
        ] {
            assert!(words(Some(&bad), 5).is_none(), "{bad}");
        }
        Ok(())
    }
}
