use super::*;
use crate::checked::{Checked, TestResult};

fn initial() -> TestResult<Saved> {
    Ok(Saved {
        owner: [3; 32],
        mode: Mode::Card,
        epoch: random_id().ok().checked()?,
        ..Saved::default()
    })
}
fn read(v: &Value) -> TestResult<Permit> {
    Ok(serde_json::from_value(v["pair"].clone()).ok().checked()?)
}

#[test]
fn contact_v2_two_hundred_views_recover_an_interrupted_invitation_and_use_one_slot() -> TestResult {
    let temp = tempfile::tempdir().ok().checked()?;
    let start = || -> TestResult<Service> {
        let file = |name: &str| {
            ModuleFile::new(
                temp.path().join(name),
                &[4; 32],
                b"test presentation",
                1 << 20,
            )
            .ok()
            .checked()
        };
        Ok(Service {
            clock: fly_paycore_clock::LocalClock::system(),
            identity: Some([1; 32]),
            file: Some(file("inbox")?),
            invitation_guard: Some(file("guard")?),
            net: Network::Test,
            saved: None,
            last: None,
            active: false,
            cursor: 0,
            attempt: None, put_off: Vec::new(), left_at_relay: false, asked_again: None, failed: None, unwelcome: None, address_tried: None, unsaved: None,
        })
    };
    let args = json!({"operation":"de".repeat(32),"nostr":hex::encode([3;32]),"pair":null});
    let mut service = start()?;
    let reply = service.present(initial()?, &args).ok().checked()?;
    let code = read(&reply)?;
    // Crash after the service committed but before the profile stored the pair.
    drop(service);
    let mut service = start()?;
    service.load_guarded(1).ok().checked()?;
    let mut next = args.clone();
    for index in 0..200 {
        if index == 100 {
            service = start()?;
            service.load_guarded(1).ok().checked()?;
        }
        let state = service.state().ok().checked()?.clone();
        let view = service.present(state, &next).ok().checked()?;
        assert!(read(&view)? == code);
        next["pair"] = json!(code);
    }
    let state = service.state().ok().checked()?.clone();
    assert_eq!(state.separate.len(), 1);
    assert!(!state
        .status(Network::Test)
        .ok()
        .checked()?
        .to_string()
        .contains(&code.code));
    next["pair"]["code"] = json!("bc".repeat(16));
    assert!(service.present(state.clone(), &next).is_err());

    let mut rotate = args.clone();
    rotate["pair"] = json!(code);
    rotate["expected_handle"] = json!(code.handle);
    // Force a write failure before the inbox commit.
    service.invitation_guard = Some(
        ModuleFile::new(temp.path().join("guard"), &[4; 32], b"test presentation", 1)
            .ok()
            .checked()?,
    );
    assert!(service.present(state.clone(), &rotate).is_err());
    service = start()?;
    service.load_guarded(1).ok().checked()?;
    let old = service.state().ok().checked()?.clone();
    assert!(read(&service.present(old.clone(), &args).ok().checked()?)? == code);
    // Fail after the guard was saved. The existing inbox fits, but the
    // candidate has an additional blocked entry and cannot be written.
    let max = usize::try_from(
        std::fs::metadata(temp.path().join("inbox/state.bin"))
            .ok()
            .checked()?
            .len(),
    )
    .ok()
    .checked()?;
    service.file = Some(
        ModuleFile::new(
            temp.path().join("inbox"),
            &[4; 32],
            b"test presentation",
            max,
        )
        .ok()
        .checked()?,
    );
    let mut too_large = old.clone();
    too_large.blocked.insert([8; 32]);
    assert!(service.present(too_large, &rotate).is_err());
    service = start()?;
    service.load_guarded(1).ok().checked()?;
    let old = service.state().ok().checked()?.clone();
    assert!(read(&service.present(old.clone(), &args).ok().checked()?)? == code);
    let updated = service.present(old, &rotate).ok().checked()?;
    assert!(updated["previous_invalid"] == true && read(&updated)?.code != code.code);
    let after = service.state().ok().checked()?.clone();
    assert!(service.present(after.clone(), &rotate).is_err());
    let recovered = service.present(after, &args).ok().checked()?;
    assert!(read(&recovered)? == read(&updated)?);
    // Only the old inbox was restored. The separate guard still knows it changed.
    service
        .file
        .as_ref()
        .checked()?
        .save(&state)
        .ok()
        .checked()?;
    let mut restored = start()?;
    restored.load_guarded(2).ok().checked()?;
    let state = restored.state().ok().checked()?.clone();
    assert!(state.separate.is_empty());

    let replaced = restored.present(state, &args).ok().checked()?;
    assert_eq!(replaced["previous_invalid"], true);
    let replacement = read(&replaced)?;
    assert!(replacement.epoch != code.epoch && replacement.code != code.code);
    Ok(())
}

fn receive(state: &mut Saved, code: &str, from: Key) -> TestResult<bool> {
    let mut packet = Packet {
        network: Network::Test.name().into(),
        id: random_id().ok().checked()?,
        at: 100,
        accept: false,
        name: "Alice".into(),
        text: "hello".into(),
        address: String::new(),
        tag: String::new(),
        work: 0,
    };
    packet
        .prepare(Network::Test, code, from, state.owner)
        .ok()
        .checked()?;
    Ok(state
        .receive(Network::Test, (from, packet.encode().ok().checked()?), 100)
        .is_some())
}

#[test]
fn contact_v2_permanent_code_is_independent_of_legacy_limits_and_other_requests() -> TestResult {
    let mut state = initial()?;
    let op = "ae".repeat(32);
    let legacy = state
        .issue(&json!({"epoch":state.epoch,"limit":1}))
        .ok()
        .checked()?;
    let (first, changed) = state.presentation(&op, None, None).ok().checked()?;
    assert!(changed && first["previous_invalid"] == false);
    let first = read(&first)?;
    assert!(receive(&mut state, &first.code, [4; 32])?);
    assert!(receive(&mut state, &first.code, [5; 32])?);
    assert!(!receive(&mut state, &"bd".repeat(16), [6; 32])?);
    assert_eq!(state.items.len(), 2);
    let active = state
        .separate
        .iter()
        .find(|c| c.handle == first.handle)
        .checked()?;
    assert!(active.used == 0 && active.limit.remaining(active.used).is_none());
    let (view, changed) = state.presentation(&op, Some(&first), None).ok().checked()?;
    assert!(!changed && read(&view)? == first);
    let (rotated, changed) = state
        .presentation(&op, Some(&first), Some(&first.handle))
        .ok()
        .checked()?;
    assert!(changed && rotated["previous_invalid"] == true);
    let second = read(&rotated)?;
    assert!(first.epoch == second.epoch && first.code != second.code);
    assert!(!receive(&mut state, &first.code, [7; 32])?);
    assert!(receive(&mut state, &second.code, [7; 32])?);
    assert!(receive(&mut state, field(&legacy, "code"), [8; 32])?);
    assert!(!receive(&mut state, field(&legacy, "code"), [9; 32])?);
    assert_eq!(state.items.len(), 4);
    state.revoke(&second.handle).ok().checked()?;
    let third = state
        .presentation(&op, Some(&second), None)
        .ok()
        .checked()?
        .0;
    assert_eq!(third["previous_invalid"], true);
    let third = read(&third)?;
    assert!(second.code != third.code);
    state.change_mode(Mode::Card, 10).ok().checked()?;
    assert!(state.separate.is_empty() && state.items.iter().all(|i| i.phase == Phase::Incoming));
    let fourth = state
        .presentation(&op, Some(&third), None)
        .ok()
        .checked()?
        .0;
    assert_eq!(fourth["previous_invalid"], true);
    let fourth = read(&fourth)?;
    assert!(fourth.epoch != third.epoch && fourth.code != third.code);
    assert!(!receive(&mut state, &third.code, [9; 32])?);
    for mode in [Mode::Any, Mode::Off, Mode::Any] {
        state.change_mode(mode, 12).ok().checked()?;
        let (view, changed) = state.presentation(&op, None, None).ok().checked()?;
        assert!(!changed && view.get("pair").is_none() && state.separate.is_empty());
        assert!(state
            .presentation(&op, Some(&fourth), Some(&fourth.handle))
            .is_err());
    }
    state.change_mode(Mode::Card, 13).ok().checked()?;
    let next = state.presentation(&op, None, None).ok().checked()?.0;
    assert!(next["previous_invalid"] == true && read(&next)?.code != fourth.code);
    Ok(())
}

#[test]
fn contact_v2_full_list_replaces_only_own_slot() -> TestResult {
    let mut state = initial()?;
    let op = "cd".repeat(32);
    for _ in 0..MAX_SEPARATE {
        state.issue(&json!({"epoch":state.epoch})).ok().checked()?;
    }
    let before = state.witness().ok().checked()?;
    let (full, changed) = state.presentation(&op, None, None).ok().checked()?;
    assert!(!changed && full["state"] == "full" && full.get("pair").is_none());
    assert_eq!(before, state.witness().ok().checked()?);
    state.separate.pop().checked()?;
    let legacy: Vec<_> = state.separate.iter().map(|c| c.handle.clone()).collect();
    let first = read(&state.presentation(&op, None, None).ok().checked()?.0)?;
    let second = read(
        &state
            .presentation(&op, Some(&first), Some(&first.handle))
            .ok()
            .checked()?
            .0,
    )?;
    assert!(first.code != second.code && state.separate.len() == MAX_SEPARATE);
    assert!(legacy
        .iter()
        .all(|id| state.separate.iter().any(|c| &c.handle == id)));
    Ok(())
}
