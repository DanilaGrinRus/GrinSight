use super::*;

#[test]
fn updates_keep_one_person_private_address_and_identity_but_not_changed_grants() -> Result<()> {
    let mut book = Book::new(&identity(6)?);
    let c = card(7)?;
    let id = c.id();
    let legacy = [
        Legacy {
            reference: [11; 32],
            nostr: Some(c.channels().nostr),
            glaux: None,
            destination: None,
        },
        Legacy {
            reference: [12; 32],
            nostr: None,
            glaux: Some((c.channels().signing, c.channels().encryption)),
            destination: c.channels().i2p,
        },
    ];
    assert!(book.accept(&c, Evidence::MutualQr, &legacy, false).is_err());
    assert!(book.lookup(id)?.is_none());
    book.accept(&c, Evidence::MutualQr, &legacy, true)?;
    let row = book.lookup(id)?.ok_or("missing contact")?;
    assert_eq!(row.references, &[[11; 32], [12; 32]]);
    assert!(!row.checked && !row.auto_nostr && !row.auto_glaux);
    book.compared(id, true)?;
    let words = book.words(id)?;
    let mut theirs = Book::new(&identity(7)?);
    theirs.accept(&card(6)?, Evidence::MutualQr, &[], false)?;
    assert_eq!(words, theirs.words(identity(6)?.id())?);
    assert_eq!(words.len(), 6);
    let public = identity(7)?.issue(channels()?, Audience::Public, 2, 0, |_| Ok(()))?;
    book.accept(&public, Evidence::Public, &legacy, false)?;
    let row = book.lookup(id)?.ok_or("missing contact")?;
    assert_eq!(row.destination, c.channels().i2p);
    assert!(row.checked && row.auto_glaux && row.auto_nostr);
    assert!(book.accept(&c, Evidence::MutualQr, &legacy, true).is_err());
    let mut changed = channels()?;
    changed.signing = identity(20)?.id();
    let conflict = identity(7)?.issue(changed.clone(), Audience::Public, 2, 0, |_| Ok(()))?;
    assert!(book
        .accept(&conflict, Evidence::Public, &legacy, false)
        .is_err());
    let update = identity(7)?.issue(changed, Audience::Public, 3, 0, |_| Ok(()))?;
    book.accept(&update, Evidence::Public, &legacy, false)?;
    let row = book.lookup(id)?.ok_or("missing contact")?;
    assert_eq!(row.destination, None);
    assert!(row.checked && !row.auto_glaux && row.auto_nostr);
    assert_eq!(book.words(id)?, words);
    assert!(book
        .accept(&card(17)?, Evidence::MutualQr, &legacy, true)
        .is_err());
    Ok(())
}

fn movement(a: u8, b: u8) -> Result<Move> {
    identity(b)?.countersign(&identity(a)?.propose(identity(b)?.id(), 10)?)
}

#[test]
fn retired_channel_cannot_be_reassigned_to_another_person() -> Result<()> {
    let mut book = Book::new(&identity(6)?);
    let first = card(7)?;
    book.accept(&first, Evidence::MutualQr, &[], false)?;
    book.reserve_glaux(first.id(), first.serial())?;
    let old = first.channels().signing;
    let mut fresh = channels()?;
    fresh.signing = identity(21)?.id();
    let update = identity(7)?.issue(fresh, Audience::Personal, 2, 0, |_| Ok(()))?;
    book.accept(&update, Evidence::MutualQr, &[], false)?;
    assert!(!book.routes()?.get(&old).ok_or("missing history")?.active);
    let mut other = channels()?;
    other.nostr = hex::decode("c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5")
        .map_err(|_| "fixture")?
        .try_into()
        .map_err(|_| "fixture")?;
    other.encryption = [11; 32];
    other.grin = None;
    other.i2p = None;
    let conflict = identity(8)?.issue(other.clone(), Audience::Personal, 2, 0, |_| Ok(()))?;
    assert!(book
        .accept(&conflict, Evidence::MutualQr, &[], false)
        .is_err());
    other.signing = identity(22)?.id();
    let separate = identity(8)?.issue(other, Audience::Personal, 2, 0, |_| Ok(()))?;
    book.accept(&separate, Evidence::MutualQr, &[], false)?;
    book.validate()?;
    Ok(())
}

#[test]
fn move_requires_unbroken_chain_and_keeps_history_without_old_permissions() -> Result<()> {
    let mut book = Book::new(&identity(6)?);
    let a = card(7)?;
    let b = card(8)?;
    let c = card(9)?;
    let old = [Legacy {
        reference: [11; 32],
        nostr: Some(a.channels().nostr),
        glaux: None,
        destination: None,
    }];
    book.accept(&a, Evidence::MutualQr, &old, false)?;
    book.compared(a.id(), true)?;
    assert!(book.relocate(&movement(8, 9)?, &c, &old).is_err());
    assert!(book.relocate(&movement(7, 8)?, &c, &old).is_err());
    assert!(book.relocate(&movement(7, 6)?, &card(6)?, &old).is_err());
    assert!(book.lookup(a.id())?.ok_or("contact")?.checked);
    book.reserve_nostr(a.id(), a.serial())?;
    assert!(book.routes()?.get(&a.channels().nostr).ok_or("missing route")?.active);
    book.relocate(&movement(7, 8)?, &b, &old)?;
    book.relocate(&movement(7, 8)?, &b, &old)?;
    // the old channel stays in the history and is closed; those of the new
    // identity are not proven by it
    assert!(!book.routes()?.get(&a.channels().nostr).ok_or("missing history")?.active);
    assert!(book.routes()?.get(&b.channels().nostr).is_none_or(|route| !route.active));
    assert!(book.accept(&a, Evidence::MutualQr, &old, true).is_err());
    assert!(book.relocate(&movement(7, 9)?, &c, &old).is_err());
    book.relocate(&movement(8, 9)?, &c, &old)?;
    assert!(book.relocate(&movement(9, 7)?, &a, &old).is_err());
    for id in [a.id(), b.id(), c.id()] {
        let view = book.lookup(id)?.ok_or("missing history")?;
        assert_eq!(view.card, c);
        assert!(view.moved && !view.checked && !view.auto_glaux && !view.auto_nostr);
        assert_eq!(view.references, &[[11; 32], a.channels().nostr]);
    }
    Ok(())
}
