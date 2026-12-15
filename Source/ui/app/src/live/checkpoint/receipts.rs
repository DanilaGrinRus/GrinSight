//! Export one immutable snapshot, even if Android asks where to put its
//! two public files separately. A partial export is never reported as a pair.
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

    #[cfg(any(target_os = "android", test))]
    fn partial(self) -> String {
        match self {
            Self::History => tr(
                "Only M3 was saved. M5.1 was not saved.",
                "Сохранена только M3. M5.1 сохранить не удалось.",
            ),
            _ => tr(
                "Only M3 was saved. M5 was not saved.",
                "Сохранена только M3. M5 сохранить не удалось.",
            ),
        }
        .into()
    }
}

#[derive(Clone, Copy)]
struct Selection {
    height: u64,
    testnet: bool,
    format: Format,
}

impl Selection {
    fn stem(self) -> String {
        let network = if self.testnet { "Testnet" } else { "Mainnet" };
        format!("GrinSight-{network}-{}", self.height)
    }

    fn request(self, dir: &Path) -> Value {
        let stem = self.stem();
        let mut request = json!({
            "file_path":dir.join(format!("{stem}.gsz")),
            "expected_height":self.height,
            "expected_kind":self.format.kind(),
        });
        if let Some(extension) = self.format.companion() {
            request["kernel_path"] = json!(dir.join(format!("{stem}.{extension}")));
        }
        request
    }

    fn confirmed(self, reply: &Value) -> bool {
        reply.get("exported").and_then(Value::as_bool) == Some(true)
            && reply.get("kind").and_then(Value::as_str) == Some(self.format.kind())
            && reply.get("height").and_then(Value::as_u64) == Some(self.height)
    }

    fn saved(self, app: &App, location: &str) {
        let label = match self.format {
            Format::History => "M3 + M5.1",
            Format::Kernels => "M3 + M5",
            Format::Headers => tr("M3 only · headers", "Только M3 · заголовки"),
        };
        let note = fill(tr("Saved: {}", "Сохранено: {}"), &[location]);
        app.set_checkpoint_file_action(0);
        app.set_checkpoint_export_success(true);
        app.set_checkpoint_export_result(format!("{label} · {note}").into());
    }
}

#[cfg(not(target_os = "android"))]
type Publication = PathBuf;
#[cfg(target_os = "android")]
type Publication = (Vec<u8>, Option<Vec<u8>>);

fn publish(
    host: &Client,
    selection: Selection,
    root: Option<PathBuf>,
) -> Result<Publication, ExportOutcome> {
    // A new, non-overwriting folder for each request. An old worker silently
    // exporting only M3 will fail the reply check and the folder is discarded.
    #[cfg(not(target_os = "android"))]
    let root = root.or_else(crate::export::downloads);
    let dir = tempfile::Builder::new()
        .prefix(&format!("{}-", selection.stem()))
        .tempdir_in(root.ok_or(ExportOutcome::FolderUnavailable)?)
        .map_err(|_| ExportOutcome::FolderUnavailable)?;
    if dir.path().to_str().is_none() {
        return Err(ExportOutcome::FolderUnavailable);
    }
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
    return Ok(dir.keep());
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
        Ok((
            read("gsz")?,
            selection.format.companion().map(read).transpose()?,
        ))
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
        let (format, raw) = match choice {
            0 => (Format::Headers, app.get_zerorisk_height()),
            1 if app.get_zerorisk_pair() => (Format::Kernels, app.get_zerorisk_height()),
            2 if !app.get_testnet() => (Format::History, app.get_zerorisk_history()),
            _ => return,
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
                Ok((m3, next)) => {
                    if ask(selection, "gsz", &m3) {
                        let session = SESSION.with(|slot| slot.borrow().clone());
                        PENDING.with(|slot| {
                            *slot.borrow_mut() = Some(Pending {
                                selection,
                                next,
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

// On Android 8/9 the system picker pauses and locks the wallet. Both public
// receipts were authorized and read in the same call before that transition.
// Carry only public bytes across it, never a host or an unlocked profile.
#[cfg(target_os = "android")]
struct Pending {
    selection: Selection,
    next: Option<Vec<u8>>,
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
    if matches!(word, "saved" | "downloaded") {
        if let Some(m5) = pending.next.take() {
            if selection
                .format
                .companion()
                .is_some_and(|ext| ask(selection, ext, &m5))
            {
                PENDING.with(|slot| *slot.borrow_mut() = Some(pending));
                return true;
            }
        } else {
            if current {
                let location = if word == "downloaded" {
                    format!("Download/GrinSight · {}", selection.stem())
                } else {
                    selection.stem()
                };
                selection.saved(app, &location);
            }
            return true;
        }
    } else if selection.format == Format::Headers || pending.next.is_some() {
        if current {
            finish_export(
                app,
                if word == "cancelled" {
                    ExportOutcome::Cancelled
                } else {
                    ExportOutcome::Refused
                },
            );
        }
        return true;
    }
    if current {
        app.set_checkpoint_file_action(0);
        app.set_checkpoint_export_success(false);
        app.set_checkpoint_export_result(selection.format.partial().into());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pair_is_one_request_and_a_single_reply_cannot_complete_it() {
        let pair = Selection {
            height: 4149868,
            testnet: false,
            format: Format::Kernels,
        };
        let single = Selection {
            format: Format::Headers,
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
        for kind in ["gspoint", "gspair", "gspair51"] {
            let reply = json!({"exported":true,"height":4149868,"kind":kind});
            assert_eq!(pair.confirmed(&reply), kind == "gspair51");
        }
        assert!(!pair.confirmed(&json!({"exported":true,"height":4149869,"kind":"gspair51"})));
        assert!(pair.format.partial().contains("M5.1"));
    }
}
