//! An empty per-profile reminder tracks a change whose reply may have been lost.
//! Only a normal password check or an unambiguous reply resolves it.
use super::*;
use std::{fs, io, path::PathBuf};

const FILE: &str = "password-change-pending";

fn marker(dir: &Path) -> io::Result<PathBuf> {
    if !fs::symlink_metadata(dir)?.is_dir() || !fs::symlink_metadata(dir.join("profile.json"))?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(dir.join(FILE))
}

fn begin(dir: &Path) -> io::Result<()> {
    let dest = marker(dir)?;
    let file = tempfile::NamedTempFile::new_in(dir)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(dest).map_err(|e| e.error)?;
    crate::sync_settings_directory(dir)
}

fn pending(dir: &Path) -> bool {
    marker(dir).and_then(fs::symlink_metadata).is_ok_and(|m| m.is_file() && m.len() == 0)
}

fn clear(dir: &Path) {
    if pending(dir) {
        let _ = fs::remove_file(dir.join(FILE));
    }
}

fn uncertain() -> &'static str {
    tr("Password change unconfirmed. Try the new password first, then the previous one.", "Смена пароля не подтверждена. Сначала попробуйте новый пароль, затем прежний.")
}

pub(super) fn remind(app: &App) {
    if with(|f| f.profile.as_deref().is_some_and(pending)) {
        crate::forget_note();
        app.set_login_note(uncertain().into());
    }
}

pub(super) fn unlocked() {
    if let Some(dir) = with(|f| f.profile.clone()) { clear(&dir); }
}

// The server may already have committed. Never repeat a write after a
// timeout. A fresh read on the same connection can confirm the new value.
fn confirm(result: Result<Value, CallError>, check: impl FnOnce() -> Result<Value, CallError>) -> Result<Value, CallError> {
    match result {
        Err(CallError::Timeout) => check().map_err(|_| CallError::Timeout),
        other => other,
    }
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_change_password(move |old, first, second| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() { return; }
        app.set_security_note(SharedString::new());
        if let Some(problem) = password_problem(first.as_str(), second.as_str(), false) {
            return app.set_sheet_error(problem.into());
        }
        let Some(client) = client() else { return app.set_sheet_error(say(&CallError::Gone).into()) };
        let Some(dir) = with(|f| f.profile.clone()) else {
            return app.set_sheet_error(tr("No profile folder", "Нет папки профиля").into());
        };
        if pending(&dir) {
            return app.set_sheet_error(uncertain().into());
        }
        if begin(&dir).is_err() {
            return app.set_sheet_error(tr("Could not save the change request. The password is unchanged.", "Не удалось записать запрос. Пароль остался прежним.").into());
        }
        let old = Zeroizing::new(old.to_string());
        let first = Zeroizing::new(first.to_string());
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        let asker = Asker::now(&app);
        spawn(&app, move || {
            let done = client.call_secrets("host.profile.change_password", json!({}),
                &[("password", old.as_str()), ("new_password", first.as_str())], SLOW);
            drop(old);
            confirm(done, || client.call_secret("host.profile.verify_password", json!({}), "password", first.as_str(), SLOW))
        }, move |app, result| {
            let open = asker.is_open(app);
            asker.release(app);
            match result {
                Err(CallError::Timeout | CallError::Gone) => answer_error(app, open, uncertain()),
                response => {
                    match response {
                        Ok(_) => {
                            let done = tr("The password is changed.", "Пароль изменён.");
                            app.set_security_note(done.into());
                            if !open { app.set_wait_note(done.into()); }
                        }
                        Err(e) => answer_error(app, open, say(&e)),
                    }
                    clear(&dir);
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_change_leaves_only_a_profile_local_reminder() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let other = dir.join("other");
        fs::create_dir(&other)?;
        for p in [dir, &other] { fs::write(p.join("profile.json"), b"fixture")?; }
        begin(dir)?;
        assert!(pending(dir));
        assert!(!pending(&other));
        assert!(begin(dir).is_err());
        assert_eq!(fs::read(dir.join(FILE))?, b"");
        assert_eq!(fs::read(dir.join("profile.json"))?, b"fixture");
        clear(dir);
        assert!(!pending(dir));
        Ok(())
    }

    #[test]
    fn a_timeout_only_reports_success_after_confirmation() {
        let refused = CallError::Rpc { name: "wrong_password".into(), code: -32043, message: String::new() };
        assert!(confirm(Err(CallError::Timeout), || Ok(json!({}))).is_ok());
        assert_eq!(confirm(Err(CallError::Timeout), || Err(refused.clone())), Err(CallError::Timeout));
        assert_eq!(confirm(Err(refused.clone()), || Ok(json!({}))), Err(refused));
        assert_eq!(confirm(Err(CallError::Gone), || Ok(json!({}))), Err(CallError::Gone));
    }
}
