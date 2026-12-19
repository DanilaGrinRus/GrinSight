use super::*;
use crate::profile;
use std::{fs, path::Path};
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
        assert!(d
            .book()
            .incoming(old.id(), old.channels().nostr, false)
            .is_err());
        Ok(())
    })
}
