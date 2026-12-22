//! What a card shown for review would change in a contact already saved.
//! Read-only: the answer is for the owner's eyes and decides nothing; the
//! book checks the card again when it is accepted.
use super::*;

/// The saved card of the same identity against the one under review: how the
/// two issues stand to each other and which signed fields differ. A card that
/// leaves an address out is told apart from one that changes it.
pub(super) fn compare(saved: &Card, shown: &Card) -> (&'static str, Vec<&'static str>) {
    let order = match shown.serial().cmp(&saved.serial()) {
        std::cmp::Ordering::Less => "older",
        std::cmp::Ordering::Greater => "newer",
        std::cmp::Ordering::Equal if shown == saved => "same",
        std::cmp::Ordering::Equal => "conflict",
    };
    let (old, new) = (saved.channels(), shown.channels());
    let mut changed = Vec::new();
    if old.name != new.name {
        changed.push("name");
    }
    if old.nostr != new.nostr {
        changed.push("nostr");
    }
    if old.relays != new.relays {
        changed.push("relays");
    }
    if (old.signing, old.encryption) != (new.signing, new.encryption) {
        changed.push("glaux");
    }
    match (old.i2p, new.i2p) {
        (Some(_), None) => changed.push("i2p_absent"),
        (a, b) if a != b => changed.push("i2p"),
        _ => (),
    }
    match (old.grin, new.grin) {
        (Some(_), None) => changed.push("grin_absent"),
        (a, b) if a != b => changed.push("grin"),
        _ => (),
    }
    (order, changed)
}

/// Adds `saved` to the preview when the book holds this very identity. A
/// former identity of a moved contact is not an update and is left out, and
/// so is everything before the profile has a book of its own.
pub(super) fn preview(wallet: &OpenWallet, card: &Card, response: &mut Value) -> Result<()> {
    let locked = wallet
        .contact_display
        .lock()
        .map_err(|_| "display unavailable")?;
    let Some(display) = locked.as_ref() else {
        return Ok(());
    };
    let draft = display.read(&wallet.lease)?;
    let Some(person) = draft.book.lookup(card.id())? else {
        return Ok(());
    };
    if person.card.id() != card.id() {
        return Ok(());
    }
    let (order, changed) = compare(&person.card, card);
    response.as_object_mut().ok_or("preview")?.insert(
        "saved".into(),
        json!({
            "serial": person.card.serial().to_string(),
            "order": order,
            "checked": person.checked,
            "changed": changed,
        }),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contact_v2::tests::{card, channels};

    #[test]
    fn an_update_names_what_differs_and_how_the_issues_stand() -> Result<()> {
        let saved = card(7)?;
        assert_eq!(compare(&saved, &saved), ("same", vec![]));
        let owner = Identity::from_profile(&crate::contact_v2::tests::profile(7))?;
        let mut next = channels()?;
        next.name = "Robert".into();
        next.relays = vec!["wss://other.test".into()];
        next.grin = None;
        next.i2p = Some([2; 32]);
        let newer = owner.issue(next, Audience::Personal, 1, saved.serial(), |_| Ok(()))?;
        assert!(newer.serial() > saved.serial());
        assert_eq!(
            compare(&saved, &newer),
            ("newer", vec!["name", "relays", "i2p", "grin_absent"])
        );
        // the same cards the other way round: an older issue that would add an address
        assert_eq!(
            compare(&newer, &saved),
            ("older", vec!["name", "relays", "i2p", "grin"])
        );
        let mut keys = channels()?;
        // twice the generator: another valid x-only key
        keys.nostr = hex::decode("c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5")
            .map_err(|_| "fixture")?
            .try_into()
            .map_err(|_| "fixture")?;
        keys.encryption = [4; 32];
        keys.i2p = None;
        let rekeyed = owner.issue(keys, Audience::Personal, 1, saved.serial(), |_| Ok(()))?;
        assert_eq!(
            compare(&saved, &rekeyed),
            ("newer", vec!["nostr", "glaux", "i2p_absent"])
        );
        Ok(())
    }
}
