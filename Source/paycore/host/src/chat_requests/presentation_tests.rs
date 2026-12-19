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
            identity: Some([1; 32]),
            file: Some(file("inbox")?),
            invitation_guard: Some(file("guard")?),
            net: Network::Test,
            saved: None,
            last: None,
            active: false,
            cursor: 0,
            attempt: None,
        })
    };
    let args =
        json!({"operation":"de".repeat(32),"nostr":hex::encode([3;32]),"renew":false,"pair":null});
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
        .status()
        .ok()
        .checked()?
        .to_string()
        .contains(&code.code));
    next["pair"]["code"] = json!("bc".repeat(16));
    assert!(service.present(state.clone(), &next).is_err());
    let mut spent = state.clone();
    spent.separate.first_mut().checked()?.used = 1;
    service.save(spent).ok().checked()?;
    let after = service.state().ok().checked()?.clone();
    let updated = service.present(after, &args).ok().checked()?;
    assert!(read(&updated)?.code != code.code);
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
    let replacement = read(&restored.present(state, &args).ok().checked()?)?;
    assert!(replacement.epoch != code.epoch && replacement.code != code.code);
    Ok(())
}

#[test]
fn contact_v2_consumption_individual_and_mass_revocation_modes_and_capacity() -> TestResult {
    let mut state = initial()?;
    let op = "ae".repeat(32);
    let (first, changed) = state.presentation(&op, None, false).ok().checked()?;
    assert!(changed);
    let first = read(&first)?;
    state.separate.first_mut().checked()?.used = 1;
    let (second, changed) = state
        .presentation(&op, Some(&first), false)
        .ok()
        .checked()?;
    let second = read(&second)?;
    assert!(changed && first.code != second.code);
    state.revoke(&second.handle).ok().checked()?;
    let third = read(
        &state
            .presentation(&op, Some(&second), false)
            .ok()
            .checked()?
            .0,
    )?;
    assert!(second.code != third.code);
    state.change_mode(Mode::Card, 10).ok().checked()?;
    for _ in 0..2 {
        let (held, changed) = state
            .presentation(&op, Some(&third), false)
            .ok()
            .checked()?;
        assert!(!changed && held["state"] == "revoked" && state.separate.is_empty());
    }
    let fourth = read(&state.presentation(&op, None, true).ok().checked()?.0)?;
    assert!(fourth.epoch != third.epoch && fourth.code != third.code);
    for mode in [Mode::Any, Mode::Off, Mode::Any] {
        state.change_mode(mode, 12).ok().checked()?;
        let (view, changed) = state.presentation(&op, None, false).ok().checked()?;
        assert!(!changed && view.get("pair").is_none() && state.separate.is_empty());
    }
    state.change_mode(Mode::Card, 13).ok().checked()?;
    let next = read(&state.presentation(&op, None, false).ok().checked()?.0)?;
    assert!(next.code != fourth.code && next.epoch != fourth.epoch);
    while state.separate.len() < MAX_SEPARATE {
        state.issue(&json!({"epoch":state.epoch})).ok().checked()?;
    }
    let before = state.witness().ok().checked()?;
    let (full, changed) = state
        .presentation(&"ff".repeat(32), None, false)
        .ok()
        .checked()?;
    assert!(!changed && full["state"] == "full" && full.get("pair").is_none());
    assert_eq!(before, state.witness().ok().checked()?);
    Ok(())
}
