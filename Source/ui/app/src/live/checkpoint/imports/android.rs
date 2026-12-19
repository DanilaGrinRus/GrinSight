//! The document picker pauses the Activity, which deliberately locks the
//! wallet. Carry only the temporary public files and originating profile path
//! over that pause. Never retain a live client or automatically apply a pair.
use super::*;

struct Pending {
    profile: PathBuf,
    directory: tempfile::TempDir,
    bundle: bool,
    result: Option<Result<(), Failure>>,
}

thread_local! {
    static PICKER: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

pub(super) fn ask(bundle: bool) -> bool {
    let Some(profile) = with(|flow| flow.profile.clone()) else {
        return false;
    };
    if PICKER.with_borrow(Option::is_some) {
        return false;
    }
    let Some(root) = crate::export_android::private_files() else {
        return false;
    };
    let Ok(directory) = tempfile::Builder::new()
        .prefix(if bundle { "gs46-" } else { "m51-" })
        .rand_bytes(12)
        .tempdir_in(root)
    else {
        return false;
    };
    let Some(name) = directory.path().file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if !crate::export_android::request_bytes(name, "application/x-grinsight-m51", b"pick") {
        return false;
    }
    PICKER.with_borrow_mut(|slot| {
        *slot = Some(Pending {
            profile,
            directory,
            bundle,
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
            _ if request.bundle => Err(Failure::Incomplete),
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
    let bundle = request.bundle;
    app.set_checkpoint_file_action(Action::Import as i32);
    spawn(
        app,
        move || {
            let mut files = vec![
                directory.path().join("point.gsz"),
                directory.path().join("point.gsk51"),
            ];
            let mut pair = if bundle {
                files.push(directory.path().join("point.gskpoint"));
                files.push(directory.path().join("point.gsrpoint"));
                Candidate::bundle(files)?
            } else {
                Candidate::read(files)?
            };
            pair._folder = Some(directory);
            Ok(pair)
        },
        selected,
    );
}
