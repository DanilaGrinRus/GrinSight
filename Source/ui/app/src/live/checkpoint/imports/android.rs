//! The document picker pauses the Activity, which deliberately locks the
//! wallet. Carry only the temporary public file and originating profile path
//! over that pause, never a live client. Back in the same unlocked wallet the
//! chosen file goes to the chain worker like on any other system.
use super::*;

struct Pending {
    profile: PathBuf,
    directory: tempfile::TempDir,
    result: Option<Result<(), Failure>>,
}

thread_local! {
    static PICKER: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

pub(super) fn ask() -> bool {
    let Some(profile) = with(|flow| flow.profile.clone()) else {
        return false;
    };
    if PICKER.with_borrow(Option::is_some) {
        return false;
    }
    let Some(root) = crate::export_android::private_files() else {
        return false;
    };
    crate::live::sweep_copies(&root, "gsz-");
    let Ok(directory) = tempfile::Builder::new()
        .prefix("gsz-")
        .rand_bytes(12)
        .tempdir_in(root)
    else {
        return false;
    };
    let Some(name) = directory.path().file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if !crate::export_android::request_bytes(name, "application/x-grinsight-point", b"pick") {
        return false;
    }
    PICKER.with_borrow_mut(|slot| {
        *slot = Some(Pending {
            profile,
            directory,
            result: None,
        });
    });
    true
}

pub(in crate::live) fn picked(word: &str) -> bool {
    PICKER.with_borrow_mut(|slot| {
        let Some(request) = slot.as_mut().filter(|req| req.result.is_none()) else {
            return false;
        };
        request.result = Some(match word {
            "selected" => Ok(()),
            "cancelled" => Err(Failure::Cancelled),
            _ => Err(Failure::Invalid),
        });
        true
    })
}

pub(in crate::live) fn resume(app: &App) {
    if app.get_page() != 1 || app.get_busy() || with(|f| f.testnet.is_none()) {
        return;
    }
    let Some(request) = PICKER.with_borrow_mut(|slot| {
        if slot.as_ref()?.result.is_some() {
            slot.take()
        } else {
            None
        }
    }) else {
        return;
    };
    if app.get_testnet()
        || !with(|f| f.testnet == Some(false) && f.profile.as_ref() == Some(&request.profile))
    {
        return;
    }
    if app.get_sheet() == 0 {
        app.set_sheet(15);
        app.invoke_load_previous_chain();
    }
    if let Some(Err(error)) = request.result {
        return finish(app, Err(error));
    }
    let directory = request.directory;
    app.set_checkpoint_file_action(Action::Import as i32);
    spawn(
        app,
        move || {
            let mut point = Candidate::read(directory.path().join("point.gszkr"))?;
            point._folder = Some(directory);
            Ok(point)
        },
        selected,
    );
}
