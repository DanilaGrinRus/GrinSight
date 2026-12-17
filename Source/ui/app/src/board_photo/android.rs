//! Android's system picker locks the wallet. Retain only the in-memory
//! draft callback and a one-use app-private directory. No host is held
//! across the lock, no system path or grant is ever stored in a profile.
use super::{as_preview, background, codec, Error, Selected};
use std::cell::RefCell;
use std::rc::Rc;

type Profile = (std::path::PathBuf, bool, slint::SharedString);

struct Pending {
    profile: Profile,
    folder: Option<tempfile::TempDir>,
    done: Box<dyn FnOnce(Selected)>,
    result: Option<Selected>,
    token: Rc<()>,
}

thread_local! {
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

#[cfg(target_os = "android")]
pub(super) fn ask(camera: bool, done: impl FnOnce(Selected) + 'static) {
    if PENDING.with_borrow(Option::is_some) {
        return done(Err(Error::Busy));
    }
    let Some(profile) = crate::live::photo_profile() else {
        return done(Err(Error::Read));
    };
    let Some(root) = crate::export_android::private_files() else {
        return done(Err(Error::Read));
    };
    let Ok(dir) = tempfile::Builder::new()
        .prefix("adimg-")
        .rand_bytes(16)
        .tempdir_in(root)
    else {
        return done(Err(Error::Read));
    };
    let Some(name) = dir.path().file_name().and_then(|n| n.to_str()) else {
        return done(Err(Error::Read));
    };
    let mime = if camera {
        "application/x-grinsight-camera"
    } else {
        "application/x-grinsight-image"
    };
    if !crate::export_android::request_bytes(name, mime, b"pick") {
        return done(Err(Error::Busy));
    }
    PENDING.with_borrow_mut(|slot| {
        *slot = Some(Pending {
            profile,
            folder: Some(dir),
            done: Box::new(done),
            result: None,
            token: Rc::new(()),
        });
    });
}

/// Called for the single shared document picker on the UI thread.
pub(crate) fn picked(word: &str) -> bool {
    let Some((dir, token)) = PENDING.with_borrow_mut(|slot| {
        let req = slot.as_mut()?;
        Some((req.folder.take()?, req.token.clone()))
    }) else {
        return false;
    };
    let ready = move |out| complete(&token, as_preview(out));
    match word {
        "photo" => background(move || codec::prepare(&dir.path().join("image")), ready),
        "cancelled" => ready(Ok(None)),
        "too-large" => ready(Err(Error::TooLarge)),
        _ => ready(Err(Error::Read)),
    }
    true
}

fn complete(token: &Rc<()>, result: Selected) {
    PENDING.with_borrow_mut(|slot| {
        if let Some(req) = slot.as_mut().filter(|req| Rc::ptr_eq(&req.token, token)) {
            req.result = Some(result);
        }
    });
}

#[cfg(target_os = "android")]
pub(crate) fn resume() {
    if !PENDING.with_borrow(Option::is_some) {
        return;
    }
    let Some(profile) = crate::live::photo_profile() else {
        return;
    };
    deliver(profile);
}

fn deliver(profile: Profile) {
    let ready = PENDING.with_borrow_mut(|slot| {
        let pending = slot.as_mut()?;
        if pending.profile != profile {
            *slot = None;
            return None;
        }
        let out = pending.result.take()?;
        Some((slot.take()?.done, out))
    });
    if let Some((done, out)) = ready {
        done(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn owner() -> Profile {
        ("profile".into(), true, "first".into())
    }

    fn request(called: &Rc<Cell<bool>>) -> std::io::Result<Rc<()>> {
        let called = called.clone();
        let folder = tempfile::tempdir()?;
        let token = Rc::new(());
        PENDING.with_borrow_mut(|slot| {
            *slot = Some(Pending {
                profile: owner(),
                folder: Some(folder),
                done: Box::new(move |result| called.set(matches!(result, Ok(None)))),
                result: None,
                token: token.clone(),
            })
        });
        Ok(token)
    }

    #[test]
    fn selection_is_single_use_and_bound_to_wallet_network_and_address() -> std::io::Result<()> {
        let called = Rc::new(Cell::new(false));
        for other in [
            ("different".into(), true, "first".into()),
            ("profile".into(), false, "first".into()),
            ("profile".into(), true, "second".into()),
        ] {
            let stale = request(&called)?;
            assert!(picked("cancelled"));
            assert!(!picked("selected"));
            deliver(other);
            deliver(owner());
            assert!(!called.get());
            request(&called)?;
            complete(&stale, Ok(None));
            deliver(owner());
            assert!(!called.get());
            assert!(picked("cancelled"));
            deliver(owner());
            assert!(called.replace(false));
            assert!(!picked("cancelled"));
            deliver(owner());
            assert!(!called.get());
        }
        Ok(())
    }
}
