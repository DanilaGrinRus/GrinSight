//! Export one immutable snapshot, even if Android asks where to put its
//! public files separately. A partial export is never reported as a pair.
use super::*;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Headers,
    Kernels,
    History,
}

impl Format {
    fn kind(self) -> &'static str {
        match self {
            Self::Headers => "gspoint",
            Self::Kernels => "gspair",
            Self::History => "gspair51",
        }
    }

    fn companion(self) -> Option<&'static str> {
        match self {
            Self::Headers => None,
            Self::Kernels => Some("gskpoint"),
            Self::History => Some("gsk51"),
        }
    }
}

const HEADERS: i32 = 1;
const KERNELS: i32 = 2;
const RANGES: i32 = 4;

#[cfg(any(target_os = "android", test))]
fn partial(saved: usize, total: usize) -> String {
    fill(
        tr(
            "Only {} of {} files were saved.",
            "Сохранено файлов — {} из {}.",
        ),
        &[&saved.to_string(), &total.to_string()],
    )
}

#[derive(Clone, Copy)]
struct Selection {
    height: u64,
    testnet: bool,
    format: Format,
    files: i32,
}

impl Selection {
    fn separate_m5(self) -> bool {
        self.format == Format::History && self.files & KERNELS != 0
    }

    fn parts(self) -> impl Iterator<Item = (&'static str, bool)> {
        // Always obtain a single verified snapshot. Only hand the selected
        // public files out of staging, even for a kernel-only or range-only save.
        [
            Some(("gsz", self.files & HEADERS != 0)),
            self.format
                .companion()
                .map(|ext| (ext, self.files & KERNELS != 0)),
            self.separate_m5().then_some(("gskpoint", true)),
            (self.files & RANGES != 0).then_some(("gsrpoint", true)),
        ]
        .into_iter()
        .flatten()
    }

    fn stem(self) -> String {
        let network = if self.testnet { "Testnet" } else { "Mainnet" };
        format!("GrinSight-{network}-{}", self.height)
    }

    fn request(self, dir: &Path) -> Value {
        let stem = self.stem();
        let path = |extension: &str| json!(dir.join(format!("{stem}.{extension}")));
        let mut request = serde_json::Map::from_iter([
            ("file_path".into(), path("gsz")),
            ("expected_height".into(), json!(self.height)),
            ("expected_kind".into(), json!(self.format.kind())),
        ]);
        if let Some(extension) = self.format.companion() {
            request.insert("kernel_path".into(), path(extension));
        }
        if self.separate_m5() {
            request.insert("m5_path".into(), path("gskpoint"));
        }
        if self.files & RANGES != 0 {
            request.insert("range_path".into(), path("gsrpoint"));
        }
        Value::Object(request)
    }

    fn confirmed(self, reply: &Value) -> bool {
        reply.get("exported").and_then(Value::as_bool) == Some(true)
            && reply.get("kind").and_then(Value::as_str) == Some(self.format.kind())
            && (!self.separate_m5() || reply["m5_exported"].as_bool() == Some(true))
            && (self.files & RANGES == 0 || reply["range_exported"].as_bool() == Some(true))
            && reply.get("height").and_then(Value::as_u64) == Some(self.height)
    }

    fn saved(self, app: &App, location: &str) {
        let mut names = Vec::new();
        if self.files & HEADERS != 0 {
            names.push(tr("Block headers", "Заголовки блоков"));
        }
        if self.files & KERNELS != 0 {
            names.push(tr("Transaction kernels", "Ядра транзакций"));
            if self.separate_m5() {
                names.push(tr("Kernel history", "История ядер"));
            }
        }
        if self.files & RANGES != 0 {
            names.push(tr("Range proofs", "Доказательства диапазонов"));
        }
        let label = names.join(" · ");
        let note = fill(tr("Saved: {}", "Сохранено: {}"), &[location]);
        app.set_checkpoint_file_action(0);
        app.set_checkpoint_export_success(true);
        app.set_checkpoint_export_result(format!("{label} · {note}").into());
    }
}

#[cfg(not(target_os = "android"))]
type Publication = PathBuf;
#[cfg(target_os = "android")]
type Publication = std::collections::VecDeque<(&'static str, Vec<u8>)>;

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
    // An old worker silently exporting only M3 will fail the reply check and
    // the folder is discarded.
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
    #[cfg(not(target_os = "android"))]
    {
        for (ext, selected) in selection.parts() {
            let file = dir.path().join(format!("{}.{ext}", selection.stem()));
            if !file.symlink_metadata().is_ok_and(|m| {
                m.is_file()
                    && super::imports::max_bytes(ext)
                        .is_some_and(|max| (1..=max).contains(&m.len()))
            }) {
                return Err(ExportOutcome::Refused);
            }
            if !selected {
                std::fs::remove_file(file).map_err(|_| ExportOutcome::Refused)?;
            }
        }
        Ok(dir.keep())
    }
    #[cfg(target_os = "android")]
    {
        let read = |ext: &str| {
            use std::io::Read;
            let path = dir.path().join(format!("{}.{ext}", selection.stem()));
            let mut bytes = Vec::new();
            let max = super::imports::max_bytes(ext).ok_or(ExportOutcome::Refused)?;
            let count = std::fs::File::open(path)
                .and_then(|file| file.take(max.saturating_add(1)).read_to_end(&mut bytes))
                .map_err(|_| ExportOutcome::Refused)?;
            if count == 0 || bytes.len() as u64 > max {
                return Err(ExportOutcome::Refused);
            }
            Ok(bytes)
        };
        selection
            .parts()
            .filter(|(_, selected)| *selected)
            .map(|(ext, _)| read(ext).map(|bytes| (ext, bytes)))
            .collect()
    }
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_export_zerorisk(move |choice| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() != 15
            || !matches!(app.get_page(), 1 | 4 | 5)
            || app.get_previous_chain_busy()
            || app.get_checkpoint_file_action() != 0
        {
            return;
        }
        if !(1..=7).contains(&choice) || (choice & RANGES != 0 && !app.get_zerorisk_range()) {
            return;
        }
        let (format, raw) = if choice == HEADERS {
            (Format::Headers, app.get_zerorisk_height())
        } else if !app.get_testnet() && !app.get_zerorisk_history().is_empty() {
            (Format::History, app.get_zerorisk_history())
        } else if app.get_zerorisk_pair() {
            (Format::Kernels, app.get_zerorisk_height())
        } else {
            return;
        };
        let Ok(height) = raw.as_str().parse::<u64>() else {
            return;
        };
        let Some(testnet) = with(|f| f.testnet) else {
            return finish_export(&app, ExportOutcome::NoCheckpoint);
        };
        if height == 0 || (testnet && format == Format::History) {
            return finish_export(&app, ExportOutcome::NoCheckpoint);
        }
        let Some(host) = client() else {
            return finish_export(&app, ExportOutcome::HostUnavailable);
        };
        let selection = Selection {
            height,
            testnet,
            format,
            files: choice,
        };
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
                Ok(mut next) => {
                    let total = next.len();
                    if next
                        .pop_front()
                        .is_some_and(|(ext, bytes)| ask(selection, ext, &bytes))
                    {
                        let session = SESSION.with(|slot| slot.borrow().clone());
                        PENDING.with(|slot| {
                            *slot.borrow_mut() = Some(Pending {
                                selection,
                                next,
                                total,
                                session,
                            })
                        });
                    } else {
                        finish_export(app, ExportOutcome::Refused);
                    }
                }
            },
        );
    });
}

// On Android 8/9 the system picker pauses and locks the wallet. Public
// receipts were authorized and read in the same call before that transition.
// Carry only public bytes across it, never a host or an unlocked profile.
#[cfg(target_os = "android")]
struct Pending {
    selection: Selection,
    next: Publication,
    total: usize,
    session: Arc<()>,
}

#[cfg(target_os = "android")]
thread_local! {
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

#[cfg(target_os = "android")]
fn ask(selection: Selection, ext: &str, bytes: &[u8]) -> bool {
    let name = format!("{}.{ext}", selection.stem());
    crate::export_android::request_bytes(&name, "application/octet-stream", bytes)
}

#[cfg(target_os = "android")]
pub(in crate::live) fn picked(app: &App, word: &str) -> bool {
    let Some(mut pending) = PENDING.with(|slot| slot.borrow_mut().take()) else {
        return false;
    };
    let current = SESSION.with(|slot| Arc::ptr_eq(&pending.session, &slot.borrow()));
    let selection = pending.selection;
    let mut saved = pending.total - pending.next.len() - 1;
    if matches!(word, "saved" | "downloaded") {
        saved += 1;
        if let Some((ext, bytes)) = pending.next.pop_front() {
            if ask(selection, ext, &bytes) {
                PENDING.with(|slot| *slot.borrow_mut() = Some(pending));
                return true;
            }
        }
    }
    if current {
        if saved == pending.total {
            let location = if word == "downloaded" {
                format!("Download/GrinSight · {}", selection.stem())
            } else {
                selection.stem()
            };
            selection.saved(app, &location);
        } else if saved != 0 {
            app.set_checkpoint_file_action(0);
            app.set_checkpoint_export_success(false);
            app.set_checkpoint_export_result(partial(saved, pending.total).into());
        } else {
            finish_export(
                app,
                if word == "cancelled" {
                    ExportOutcome::Cancelled
                } else {
                    ExportOutcome::Refused
                },
            );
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
        let save = Selection { height: 4149868, testnet: false, format: Format::Headers, files: HEADERS };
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
    fn a_pair_is_one_request_and_a_single_reply_cannot_complete_it() {
        let pair = Selection {
            height: 4149868,
            testnet: false,
            format: Format::Kernels,
            files: HEADERS | KERNELS,
        };
        let single = Selection {
            format: Format::Headers,
            files: HEADERS,
            ..pair
        };
        let dir = Path::new("transfer");
        let request = pair.request(dir);
        assert_eq!(request["expected_height"], 4149868);
        assert_eq!(
            request["file_path"],
            json!(dir.join("GrinSight-Mainnet-4149868.gsz"))
        );
        assert_eq!(
            request["kernel_path"],
            json!(dir.join("GrinSight-Mainnet-4149868.gskpoint"))
        );
        assert!(single.request(dir).get("kernel_path").is_none());
        let mut reply = json!({"exported":true,"kind":"gspoint","height":4149868});
        assert!(single.confirmed(&reply));
        assert!(!pair.confirmed(&reply));
        reply["kind"] = json!("gspair");
        assert!(pair.confirmed(&reply));
        assert!(!single.confirmed(&reply));
        reply["height"] = json!(4134220);
        assert!(!pair.confirmed(&reply));
    }

    #[test]
    fn m51_requires_both_files_in_one_snapshot_and_the_exact_reply_kind() {
        let pair = Selection {
            height: 4149868,
            testnet: false,
            format: Format::History,
            files: HEADERS | KERNELS,
        };
        let dir = Path::new("transfer");
        let request = pair.request(dir);
        assert_eq!(request["expected_kind"], "gspair51");
        assert_eq!(request["expected_height"], 4149868);
        assert_eq!(
            request["file_path"],
            json!(dir.join("GrinSight-Mainnet-4149868.gsz"))
        );
        assert_eq!(
            request["kernel_path"],
            json!(dir.join("GrinSight-Mainnet-4149868.gsk51"))
        );
        assert_eq!(
            request["m5_path"],
            json!(dir.join("GrinSight-Mainnet-4149868.gskpoint"))
        );
        for kind in ["gspoint", "gspair", "gspair51"] {
            let reply = json!({"exported":true,"height":4149868,"kind":kind,"m5_exported":true});
            assert_eq!(pair.confirmed(&reply), kind == "gspair51");
        }
        assert!(!pair.confirmed(&json!({"exported":true,"height":4149869,"kind":"gspair51"})));
        assert!(partial(1, 2).contains('2'));
        for files in 1..=7 {
            let chosen = Selection { files, ..pair };
            let request = chosen.request(dir);
            assert_eq!(request.get("m5_path").is_some(), files & KERNELS != 0);
            assert_eq!(request.get("range_path").is_some(), files & RANGES != 0);
            let saved: Vec<_> = chosen.parts().filter(|x| x.1).map(|x| x.0).collect();
            assert_eq!(saved.contains(&"gsz"), files & HEADERS != 0);
            assert_eq!(saved.contains(&"gsk51"), files & KERNELS != 0);
            assert_eq!(saved.contains(&"gskpoint"), files & KERNELS != 0);
            assert_eq!(saved.contains(&"gsrpoint"), files & RANGES != 0);
            let mut reply = json!({"exported":true,"height":4149868,"kind":"gspair51"});
            assert_eq!(chosen.confirmed(&reply), files & (RANGES | KERNELS) == 0);
            reply["m5_exported"] = json!(true);
            assert_eq!(chosen.confirmed(&reply), files & RANGES == 0);
            reply["range_exported"] = json!(true);
            assert!(chosen.confirmed(&reply));
        }
    }
}
