//! Save the point in force: one public file, the same that was verified.
use super::*;
use std::path::PathBuf;

#[derive(Clone, Copy)]
struct Selection {
    height: u64,
}

impl Selection {
    fn stem(self) -> String {
        format!("GrinSight-Mainnet-{}", self.height)
    }

    fn name(self) -> String {
        format!("{}.gszkr", self.stem())
    }

    fn request(self, dir: &Path) -> Value {
        json!({"file_path": dir.join(self.name()), "expected_height": self.height})
    }

    fn confirmed(self, reply: &Value) -> bool {
        reply.get("exported").and_then(Value::as_bool) == Some(true)
            && reply.get("kind").and_then(Value::as_str) == Some("gszkr")
            && reply.get("height").and_then(Value::as_u64) == Some(self.height)
    }

    fn saved(self, app: &App, location: &str) {
        app.set_checkpoint_file_action(0);
        app.set_checkpoint_export_success(true);
        app.set_checkpoint_export_result(fill(tr("Saved: {}", "Сохранено: {}"), &[location]).into());
    }
}

#[cfg(not(target_os = "android"))]
type Publication = PathBuf;
#[cfg(target_os = "android")]
type Publication = Vec<u8>;

/// A new, non-overwriting folder for one save.
fn staging(root: Option<PathBuf>, selection: Selection) -> Option<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(&format!("{}-", selection.stem()))
        .tempdir_in(root?)
        .ok()
        .filter(|dir| dir.path().to_str().is_some())
}

/// The folder for one save: in Downloads, else where the owner says.
#[cfg(not(target_os = "android"))]
fn place(
    root: Option<PathBuf>,
    selection: Selection,
    choose: impl FnOnce() -> crate::export::Choice,
) -> Result<tempfile::TempDir, ExportOutcome> {
    use crate::export::Choice;
    if let Some(dir) = staging(root, selection) {
        return Ok(dir);
    }
    match choose() {
        Choice::Path(chosen) => staging(Some(chosen), selection).ok_or(ExportOutcome::FolderUnavailable),
        Choice::Cancelled => Err(ExportOutcome::Cancelled),
        Choice::Unavailable => Err(ExportOutcome::FolderUnavailable),
    }
}

fn publish(
    host: &Client,
    selection: Selection,
    root: Option<PathBuf>,
) -> Result<Publication, ExportOutcome> {
    #[cfg(not(target_os = "android"))]
    let dir = place(root.or_else(crate::export::downloads), selection, crate::export::choose_folder)?;
    #[cfg(target_os = "android")]
    let dir = staging(root, selection).ok_or(ExportOutcome::FolderUnavailable)?;
    let reply = host
        .call(
            "host.export_checkpoint",
            selection.request(dir.path()),
            SLOW,
        )
        .map_err(|error| match error {
            CallError::Rpc { name, .. } if name == "checkpoint_export_unavailable" => {
                ExportOutcome::NoCheckpoint
            }
            CallError::Rpc { name, .. } if name == "checkpoint_export_refused" => {
                ExportOutcome::Refused
            }
            _ => ExportOutcome::Unknown,
        })?;
    if !selection.confirmed(&reply) {
        return Err(ExportOutcome::Unknown);
    }
    let file = dir.path().join(selection.name());
    if !file.symlink_metadata().is_ok_and(|m| m.is_file() && (1..=super::imports::MAX_POINT).contains(&m.len())) {
        return Err(ExportOutcome::Refused);
    }
    #[cfg(not(target_os = "android"))]
    return Ok(dir.keep());
    #[cfg(target_os = "android")]
    return std::fs::read(file).map_err(|_| ExportOutcome::Refused);
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_export_point(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() != 15
            || !matches!(app.get_page(), 1 | 4 | 5)
            || app.get_previous_chain_busy()
            || app.get_checkpoint_file_action() != 0
        {
            return;
        }
        let height = app.get_point_height().as_str().parse::<u64>().ok().filter(|height| *height > 0);
        let Some(height) = height.filter(|_| with(|f| f.testnet) == Some(false)) else {
            return finish_export(&app, ExportOutcome::NoCheckpoint);
        };
        let Some(host) = client() else {
            return finish_export(&app, ExportOutcome::HostUnavailable);
        };
        let selection = Selection { height };
        #[cfg(target_os = "android")]
        let root = crate::export_android::private_files();
        #[cfg(not(target_os = "android"))]
        let root = crate::export::fixed_folder();
        app.set_checkpoint_file_action(Action::Export as i32);
        clear_export_result(&app);
        spawn(
            &app,
            move || publish(&host, selection, root),
            move |app, result| match result {
                Err(error) => finish_export(app, error),
                #[cfg(not(target_os = "android"))]
                Ok(folder) => selection.saved(app, &folder.to_string_lossy()),
                #[cfg(target_os = "android")]
                Ok(bytes) => {
                    if crate::export_android::request_bytes(&selection.name(), "application/octet-stream", &bytes) {
                        let session = SESSION.with(|slot| slot.borrow().clone());
                        PENDING.with(|slot| *slot.borrow_mut() = Some(Pending { selection, session }));
                    } else {
                        finish_export(app, ExportOutcome::Refused);
                    }
                }
            },
        );
    });
}

// On Android 8/9 the system picker pauses and locks the wallet. Nothing but
// the name of the public file is carried across it.
#[cfg(target_os = "android")]
struct Pending {
    selection: Selection,
    session: Arc<()>,
}

#[cfg(target_os = "android")]
thread_local! {
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

#[cfg(target_os = "android")]
pub(in crate::live) fn picked(app: &App, word: &str) -> bool {
    let Some(Pending { selection, session }) = PENDING.with(|slot| slot.borrow_mut().take()) else {
        return false;
    };
    if SESSION.with(|slot| Arc::ptr_eq(&session, &slot.borrow())) {
        match word {
            "downloaded" => selection.saved(app, &format!("Download/GrinSight · {}", selection.name())),
            "saved" => selection.saved(app, &selection.name()),
            "cancelled" => finish_export(app, ExportOutcome::Cancelled),
            _ => finish_export(app, ExportOutcome::Refused),
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_downloads_the_owner_chooses_the_folder() -> crate::checked::TestResult {
        use crate::checked::Checked;
        use crate::export::Choice;
        let save = Selection { height: 4169700 };
        let home = tempfile::tempdir().checked()?;
        let gone = || Some(home.path().join("no such folder"));
        // a writable folder needs no question: the answer here would refuse the save
        assert!(place(Some(home.path().into()), save, || Choice::Unavailable).is_ok());
        for missing in [None, gone()] {
            let dir = place(missing, save, || Choice::Path(home.path().into()));
            assert!(dir.is_ok_and(|dir| dir.path().parent() == Some(home.path())));
        }
        let refused = |choice: Choice| place(gone(), save, || choice).err();
        assert_eq!(refused(Choice::Cancelled), Some(ExportOutcome::Cancelled));
        assert_eq!(refused(Choice::Unavailable), Some(ExportOutcome::FolderUnavailable));
        assert_eq!(refused(Choice::Path(home.path().join("neither"))), Some(ExportOutcome::FolderUnavailable));
        Ok(())
    }

    #[test]
    fn a_save_is_one_named_file_and_only_its_own_reply_confirms_it() {
        let save = Selection { height: 4169700 };
        let dir = Path::new("transfer");
        assert_eq!(save.request(dir), json!({"file_path":dir.join("GrinSight-Mainnet-4169700.gszkr"),"expected_height":4169700}));
        let good = json!({"exported":true,"kind":"gszkr","height":4169700});
        assert!(save.confirmed(&good));
        for (field, value) in [("exported", json!(false)), ("kind", json!("gspoint")), ("height", json!(4169699))] {
            let mut changed = good.clone();
            changed[field] = value;
            assert!(!save.confirmed(&changed), "{field}");
        }
    }
}
