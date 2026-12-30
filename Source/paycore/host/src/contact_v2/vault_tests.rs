use super::*;
use crate::profile;
use std::{fs, path::Path};

#[path = "host_gate_tests.rs"]
mod host_gate_tests;

#[test]
#[ignore = "isolated portable Testnet copy only; repeat on the same copy to verify persistence"]
fn persist_contact_on_legacy_testnet_copy() -> Result<()> {
    let dir = std::path::PathBuf::from(
        std::env::var_os("GS_TEST_PROFILE_V2").ok_or("test profile missing")?,
    );
    let pass =
        Zeroizing::new(std::env::var("GS_TEST_PASSWORD_V2").map_err(|_| "test password missing")?);
    if !dir.is_absolute()
        || !dir.ends_with("data/profile")
        || profile::network(&dir) != Ok(Network::Test)
    {
        return Err("expected an absolute portable Testnet profile path");
    }
    let open = || {
        profile::open_profile(&dir, pass.as_bytes(), 10).map_err(|_| "test profile authentication")
    };
    let before = open()?;
    if before.secrets.network != Network::Test {
        return Err("Testnet only");
    }
    let peer = card(7)?;
    let expected = (Network::Test, before.secrets.instance);
    if std::env::var_os("GS_TEST_DECLINE_UPGRADE").is_some() {
        assert!(before.contact_generation().is_none());
        let result = transaction(&dir, pass.as_bytes(), 10, expected, false, |_, draft| {
            draft.book().accept(&peer, Evidence::MutualQr, &[], false)
        });
        assert_eq!(result.err(), Some("profile upgrade consent required"));
        assert!(open()?.contact_generation().is_none());
        return Ok(());
    }
    if before.contact_generation().is_none() {
        transaction(&dir, pass.as_bytes(), 10, expected, true, |_, draft| {
            draft.book().accept(&peer, Evidence::MutualQr, &[], false)
        })?;
    }
    let published = open()?;
    let generation = published
        .contact_generation()
        .ok_or("missing contact generation")?;
    if let Some(original) = before.contact_generation() {
        assert_eq!(original, generation);
    }
    assert!(dir.join(ACTIVE).is_file());
    transaction(&dir, pass.as_bytes(), 10, expected, false, |_, draft| {
        assert_eq!(draft.book().rows.len(), 1);
        let row = draft
            .book()
            .lookup(peer.id())?
            .ok_or("missing test contact")?;
        assert_eq!(row.card, peer);
        assert_eq!(row.destination, peer.channels().i2p);
        assert!(!row.checked && !row.auto_nostr && !row.auto_glaux);
        Ok(())
    })?;
    assert_eq!(open()?.contact_generation(), Some(generation));
    Ok(())
}
fn install(dir: &Path, n: u8) -> Result<()> {
    let text = profile::seal(&profile(n), b"test", 10).map_err(|_| "fixture password")?;
    profile::write_new(dir, &text).map_err(|_| "fixture profile")
}
fn apply<T>(
    dir: &Path,
    activate: bool,
    action: impl FnOnce(&Identity, &mut Draft) -> Result<T>,
) -> Result<T> {
    transaction(
        dir,
        b"test",
        10,
        (Network::Test, [33; 16]),
        activate,
        action,
    )
}

/// The profile gets its book at the door. Cut off after the book was written
/// and before the profile names it, the next unlock does all of it again.
#[test]
fn a_book_is_prepared_once_over_whatever_was_left_and_holds_nothing_to_show() -> Result<()> {
    let tmp = tempfile::tempdir().map_err(|_| "temporary profile")?;
    let dir = tmp.path();
    install(dir, 7)?;
    fs::write(dir.join(ACTIVE), b"left by an unlock that was cut off").map_err(|_| "orphan")?;
    let lease = profile::Lease::acquire(dir).map_err(|_| "lease")?;
    let open = || profile::open_profile(dir, b"test", 10).map_err(|_| "open");
    let before = open()?;
    let session = (before.secrets.network, before.secrets.instance);
    assert!(check_active(&lease, &before)?.1.is_none());
    prepare(&lease, b"test", 10, session)?;
    let after = open()?;
    assert!(after.contact_generation().is_some());
    assert_eq!(*after.secrets.seed, *before.secrets.seed);
    let (routes, display) = check_active(&lease, &after)?;
    assert!(routes == Default::default());
    let display = display.ok_or("no book")?;
    let mut draft = display.read(&lease)?;
    assert!(draft.book.rows.is_empty() && !draft.cards.empty());
    for personal in [true, false] {
        assert!(draft.cards.get(personal, session.0, draft.book.owner, draft.last_issue)?.is_none());
    }
    // the first real card is newer than the one that held the place
    let owner = Identity::from_profile(&after.secrets)?;
    let real = draft.issue(&owner, channels()?, Audience::Public, 1_700_000_000_000)?;
    assert!(real.serial() == 1_700_000_000_000);
    draft.cards.put(&real, Audience::Public);
    display.persist(&lease, draft)?;
    // a second time changes nothing that is there
    let stored = display.read(&lease)?;
    prepare(&lease, b"test", 10, session)?;
    let again = check_active(&lease, &open()?)?.1.ok_or("no book")?.read(&lease)?;
    assert_eq!(again.last_issue, stored.last_issue);
    assert!(again.cards.get(false, session.0, owner.id(), again.last_issue)?.as_ref() == Some(&real));
    Ok(())
}

#[test]
fn two_saved_cards_share_one_counter_and_reopen_without_a_private_identity() -> Result<()> {
    let tmp = tempfile::tempdir().map_err(|_| "temporary profile")?;
    let dir = tmp.path();
    install(dir, 7)?;
    let issue = |activate: bool, audience: Audience| {
        apply(dir, activate, |id, draft| {
            let card = draft.issue(id, channels()?, audience, 91)?;
            draft.cards.put(&card, audience);
            Ok(card)
        })
    };
    assert!(issue(false, Audience::Personal).is_err());
    assert!(!dir.join(ACTIVE).exists());
    let personal = issue(true, Audience::Personal)?;
    let public = issue(false, Audience::Public)?;
    assert_eq!(public.serial(), 92);
    assert!(public.channels().i2p.is_none());
    let stored = fs::read(dir.join(ACTIVE)).map_err(|_| "stored cards")?;
    let lease = profile::Lease::acquire(dir).map_err(|_| "lease")?;
    let opened = profile::open_profile(dir, b"test", 10).map_err(|_| "open")?;
    let (_, session) = check_active(&lease, &opened)?;
    let mut foreign = opened;
    foreign.secrets.account ^= 1;
    assert!(check_active(&lease, &foreign).is_err());
    drop(foreign);
    let display = session.ok_or("session")?;
    for _ in 0..200 {
        let draft = display.read(&lease)?;
        assert_eq!(draft.last_issue, 92);
        assert!(
            draft
                .cards
                .get(true, Network::Test, personal.id(), 92)?
                .as_ref()
                == Some(&personal)
        );
        assert!(
            draft
                .cards
                .get(false, Network::Test, public.id(), 92)?
                .as_ref()
                == Some(&public)
        );
    }
    let draft = display.read(&lease)?;
    assert!(draft
        .cards
        .get(true, Network::Main, personal.id(), 92)
        .is_err());
    assert!(draft
        .cards
        .get(true, Network::Test, identity(9)?.id(), 92)
        .is_err());
    assert!(draft
        .cards
        .get(true, Network::Test, personal.id(), 1)
        .is_err());
    assert!(fs::read(dir.join(ACTIVE)).map_err(|_| "read after")? == stored);
    Ok(())
}

#[test]
fn two_wallet_introduction_and_reply_survive_independent_restarts() -> Result<()> {
    let a = tempfile::tempdir().map_err(|_| "temp")?;
    let b = tempfile::tempdir().map_err(|_| "temp")?;
    let (a, b) = (a.path(), b.path());
    install(a, 7)?;
    install(b, 8)?;
    let vault_a = fs::read(a.join(profile::FILE)).map_err(|_| "profile")?;
    let vault_b = fs::read(b.join(profile::FILE)).map_err(|_| "profile")?;
    let (request, alice) = apply(a, false, |me, d| {
        let own = d.issue(me, channels()?, Audience::Personal, 15)?;
        let id = d.request(own.clone(), &card(8)?)?;
        Ok((id, own))
    })?;
    let sent = apply(a, false, |_, d| d.outgoing()?.pop().ok_or("no request"))?;
    // An unanswered request gives way to a card with other fields: what leaves is what was
    // approved now, once, under a new number. The error at the end discards the trial.
    let trial = apply(a, false, |me, d| {
        let same = d.issue(me, channels()?, Audience::Personal, 16)?;
        assert_eq!(d.request(same, &card(8)?)?, request, "the same fields: the same request again");
        let public = d.issue(me, channels()?, Audience::Public, 17)?;
        let other = d.request(public.clone(), &card(8)?)?;
        assert_ne!(other, request);
        let mut leaving = d.outgoing()?;
        let only = leaving.pop().ok_or("no request")?;
        assert!(leaving.is_empty() && only.id == other);
        let said = Introduction::envelope(&only.bytes, public.network, public.channels().nostr)?;
        assert!(said.sender().channels() == public.channels());
        Err::<(), _>("a trial")
    });
    assert_eq!(trial.err(), Some("a trial"));
    assert_eq!(sent.id, request);
    assert_eq!(
        fs::read(a.join(profile::FILE)).map_err(|_| "profile")?,
        vault_a
    );
    assert!(apply(b, false, |me, d| d.receive(
        me,
        &sent.bytes,
        alice.channels().nostr,
        &[]
    ))?);
    assert!(!apply(b, false, |me, d| d.receive(
        me,
        &sent.bytes,
        alice.channels().nostr,
        &[]
    ))?);
    let answer = |me: &Identity, d: &mut Draft| {
        let req = d.pending(me)?.pop().ok_or("request")?;
        let reply = d.issue(me, channels()?, Audience::Personal, 18)?;
        d.decide(me, req.sender().id(), request, Some(reply), &[], false)
    };
    assert!(apply(b, false, answer).is_err());
    assert!(apply(b, true, |me, d| {
        answer(me, d)?;
        Err::<(), _>("interrupted")
    })
    .is_err());
    assert_eq!(
        fs::read(b.join(profile::FILE)).map_err(|_| "profile")?,
        vault_b
    );
    apply(b, true, answer)?;
    assert!(apply(b, false, |me, d| {
        let public = d.issue(me, channels()?, Audience::Public, 19)?;
        d.decide(me, alice.id(), request, Some(public), &[], false)
    })
    .is_err());
    let reply = apply(b, false, |me, d| {
        assert!(d.pending(me)?.is_empty());
        assert!(d.book().lookup(alice.id())?.is_some());
        d.outgoing()?.pop().ok_or("no acceptance")
    })?;
    assert_eq!(reply.id, request);
    assert!(!apply(a, true, |me, d| d.receive(
        me,
        &reply.bytes,
        channels()?.nostr,
        &[]
    ))?);
    assert!(!apply(a, false, |me, d| d.receive(
        me,
        &reply.bytes,
        channels()?.nostr,
        &[]
    ))?);
    assert!(apply(a, false, |_, d| Ok(d.outgoing()?.is_empty()))?);
    assert_eq!(
        apply(a, false, |me, d| Ok(d
            .issue(me, channels()?, Audience::Public, 12)?
            .serial()))?,
        16
    );
    let body = fs::read(a.join(ACTIVE)).map_err(|_| "book")?;
    assert!(!body.windows(16).any(|w| w == b"wss://relay.test"));
    // the second copy of its own would take the place of a stranger's file
    for dir in [a, b] { fs::remove_file(dir.join(crate::contact_v2::SECOND)).map_err(|_| "second")?; }
    fs::write(b.join(ACTIVE), &body).map_err(|_| "copy")?;
    assert!(apply(b, false, |_, _| Ok(())).is_err());
    fs::write(a.join(ACTIVE), b"broken").map_err(|_| "damage")?;
    assert!(apply(a, false, |_, _| Ok(())).is_err());
    assert_eq!(fs::read(a.join(ACTIVE)).map_err(|_| "read")?, b"broken");
    Ok(())
}

#[test]
fn move_commit_and_failure_preserve_a_single_generation() -> Result<()> {
    let tmp = tempfile::tempdir().map_err(|_| "temp")?;
    let dir = tmp.path();
    install(dir, 6)?;
    let old = card(7)?;
    let new = card(8)?;
    let m = identity(8)?.countersign(&identity(7)?.propose(new.id(), 10)?)?;
    apply(dir, true, |_, d| {
        d.book().accept(&old, Evidence::MutualQr, &[], false)?;
        d.book().compared(old.id(), true)
    })?;
    let before = fs::read(dir.join(ACTIVE)).map_err(|_| "active")?;
    let result = apply(dir, false, |_, d| {
        d.book().relocate(&m, &new, &[])?;
        Err::<(), _>("interrupt")
    });
    assert!(result.is_err());
    assert_eq!(fs::read(dir.join(ACTIVE)).map_err(|_| "active")?, before);
    apply(dir, false, |_, d| {
        assert!(d.book().lookup(old.id())?.ok_or("prior")?.checked);
        d.book().relocate(&m, &new, &[])
    })?;
    apply(dir, false, |_, d| {
        assert!(!d.book().lookup(new.id())?.ok_or("reopened")?.checked);
        d.book().validate()?;
        let mut damaged = d.book().clone();
        damaged.rows.first_mut().ok_or("missing")?.card = card(9)?.link();
        assert!(damaged.validate().is_err());
        Ok(())
    })
}
