//! Update UI and process lifetime. The chain helper is the only network client.
use crate::{
    ui::{ReleaseNews, UpdatePhase},
    update_install::{self, InstallError, InstallOutcome, Target},
    App, Args, APP_VERSION,
};
use fly_update::{
    Asset, VerifiedAsset, MANIFEST_FILENAME, MAX_SIGNATURE_BYTES, MAX_SUMS_BYTES,
    SIGNATURE_FILENAME,
};
use slint::ComponentHandle;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::{Duration, Instant},
};

const CHECK_TIME: Duration = Duration::from_secs(200);
// Allow the helper to finish its two-hour transfer and persist an
// interrupted response, even after Tor startup and metadata requests.
const DOWNLOAD_TIME: Duration = Duration::from_secs(8_100);
const CANCEL_TIME: Duration = Duration::from_secs(20);
const MAX_LINE: u64 = 4096;

#[derive(Clone)]
struct Selection {
    version: String,
    direct: bool,
}

struct Context {
    dir: PathBuf,
    helper: PathBuf,
    bridges: PathBuf,
    target: Target,
    selection: Mutex<Option<Selection>>,
    active: Mutex<Option<Arc<AtomicBool>>>,
    #[cfg(target_os = "linux")]
    restart_pipe: Mutex<Option<std::process::ChildStdin>>,
}

pub(crate) struct Watch(Arc<Context>);
impl Drop for Watch {
    fn drop(&mut self) {
        cancel_active(&self.0);
        #[cfg(target_os = "linux")]
        if let Ok(mut pipe) = self.0.restart_pipe.lock() {
            // The Live wallet has already shut down when its update watch
            // drops. Only now can the replacement window open the profile.
            *pipe = None;
        }
    }
}

fn cancel_active(ctx: &Context) {
    if let Ok(active) = ctx.active.lock() {
        if let Some(cancel) = &*active {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

fn open_lock(dir: &Path) -> io::Result<File> {
    check_dir(dir)?;
    let path = dir.join("download.lock");
    if path.try_exists()? {
        check_file(&path)?;
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    lock.try_lock().map_err(io::Error::other)?;
    Ok(lock)
}

fn is_redirected(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn check_dir(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || is_redirected(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unexpected update directory",
        ));
    }
    Ok(())
}

fn check_file(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || is_redirected(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unexpected update file",
        ));
    }
    Ok(())
}

fn read_limited(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    check_file(path)?;
    let mut bytes = Vec::new();
    File::open(path)?
        .take(u64::try_from(limit.saturating_add(1)).map_err(io::Error::other)?)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "update metadata exceeds its limit",
        ));
    }
    Ok(bytes)
}

fn ready_directory(dir: &Path, version: &str, asset: Asset) -> PathBuf {
    dir.join(format!("verified-{version}-{}", asset.kind()))
}

fn remove_package(dir: &Path, filename: &str) {
    if check_dir(dir).is_ok() {
        for name in [filename, MANIFEST_FILENAME, SIGNATURE_FILENAME] {
            let path = dir.join(name);
            if check_file(&path).is_ok() {
                let _ = fs::remove_file(path);
            }
        }
        let _ = fs::remove_dir(dir);
    }
}

fn clean_finished(dir: &Path) -> bool {
    let Ok(_lock) = open_lock(dir) else {
        return false;
    };
    let (Ok(entries), Some(current)) = (fs::read_dir(dir), fly_update::version(APP_VERSION)) else {
        return false;
    };
    let mut complete = true;
    for entry in entries.take(128).flatten() {
        let name = entry.file_name();
        let Some((version, kind)) = name
            .to_str()
            .and_then(|name| name.strip_prefix("verified-"))
            .and_then(|name| name.split_once('-'))
        else {
            continue;
        };
        let (Some(v), Some(asset)) = (fly_update::version(version), Asset::parse_kind(kind)) else {
            continue;
        };
        if v <= current {
            if let Ok(filename) = asset.filename(version) {
                let path = entry.path();
                remove_package(&path, &filename);
                complete &= !path.exists();
            }
        }
    }
    complete
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Unavailable,
    Network,
    Storage,
    Integrity,
    Cancelled,
    Busy,
    Install,
    Lock,
    #[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
    Rollback,
    #[cfg(target_os = "android")]
    AndroidPermission,
}

impl Failure {
    fn from_wire(code: &str) -> Self {
        match code {
            "cancelled" => Self::Cancelled,
            "network" | "interrupted" => Self::Network,
            "storage" => Self::Storage,
            "busy" => Self::Busy,
            "unavailable" | "refused" | "version" | "asset" | "signature" => Self::Unavailable,
            _ => Self::Integrity,
        }
    }

    fn display(self) -> i32 {
        match self {
            Self::Unavailable => 0,
            Self::Network => 1,
            Self::Storage => 2,
            Self::Integrity => 3,
            Self::Cancelled => 4,
            Self::Busy => 5,
            Self::Install => 6,
            Self::Lock => 7,
            #[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
            Self::Rollback => 8,
            #[cfg(target_os = "android")]
            Self::AndroidPermission => 9,
        }
    }
}

impl From<InstallError> for Failure {
    fn from(error: InstallError) -> Self {
        match error {
            InstallError::UnverifiedFile => Self::Integrity,
            #[cfg(target_os = "linux")]
            InstallError::BadArchive => Self::Integrity,
            InstallError::FileAccess => Self::Storage,
            #[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
            InstallError::AnotherUpdate => Self::Busy,
            #[cfg(not(target_os = "android"))]
            InstallError::StartFailed => Self::Install,
            #[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
            InstallError::RollbackFailed => Self::Rollback,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Ready,
    Downloaded,
    Progress { downloaded: u64, total: u64 },
    Failed(Failure),
}

fn event(bytes: &[u8]) -> Option<Event> {
    let data: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    Some(match data.get("state")?.as_str()? {
        "ready" => Event::Ready,
        "downloaded" => Event::Downloaded,
        "error" => Event::Failed(Failure::from_wire(data.get("code")?.as_str()?)),
        "progress" => {
            let downloaded = data.get("downloaded")?.as_u64()?;
            let total = data.get("total")?.as_u64()?;
            if downloaded > total || total == 0 || total > fly_update::MAX_ASSET_BYTES {
                return None;
            }
            Event::Progress { downloaded, total }
        }
        _ => return None,
    })
}

fn process(
    ctx: &Context,
    chosen: &Selection,
    download: bool,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> Result<(), Failure> {
    let mut cmd = Command::new(&ctx.helper);
    cmd.arg("release-update")
        .arg(if download { "download" } else { "check" })
        .arg(&ctx.dir)
        .arg(&ctx.bridges)
        .arg(if chosen.direct { "direct" } else { "tor" })
        .arg(&chosen.version)
        .arg(ctx.target.asset().kind())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd.spawn().map_err(|_| Failure::Storage)?;
    let Some(pipe) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Failure::Storage);
    };
    let (sender, receiver) = mpsc::sync_channel(8);
    let reader = std::thread::Builder::new()
        .name("update-progress".into())
        .spawn(move || {
            let mut reader = BufReader::new(pipe);
            loop {
                let mut bytes = Vec::new();
                match (&mut reader)
                    .take(MAX_LINE.saturating_add(1))
                    .read_until(b'\n', &mut bytes)
                {
                    Ok(0) => return,
                    Ok(n) if u64::try_from(n).is_ok_and(|n| n <= MAX_LINE) => {
                        if sender.send(event(&bytes)).is_err() {
                            return;
                        }
                    }
                    _ => {
                        let _ = sender.send(None);
                        return;
                    }
                }
            }
        });
    if reader.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Failure::Storage);
    }
    let expected = if download {
        Event::Downloaded
    } else {
        Event::Ready
    };
    let start = Instant::now();
    let mut cancelled_at = None;
    let mut terminal = None;
    let mut drained = false;
    let result = loop {
        if cancelled_at.is_none()
            && (cancel.load(Ordering::Relaxed) || (!chosen.direct && crate::tor_off()))
        {
            drop(child.stdin.take());
            cancelled_at = Some(Instant::now());
        }
        if cancelled_at.is_some_and(|at| at.elapsed() >= CANCEL_TIME) {
            break Err(Failure::Cancelled);
        }
        if cancelled_at.is_none()
            && start.elapsed() >= if download { DOWNLOAD_TIME } else { CHECK_TIME }
        {
            break Err(Failure::Network);
        }
        if drained {
            match child.try_wait() {
                Ok(Some(status)) => {
                    break if cancelled_at.is_some() {
                        Err(Failure::Cancelled)
                    } else if let Some(Event::Failed(why)) = terminal {
                        Err(why)
                    } else if status.success() && terminal == Some(expected) {
                        Ok(())
                    } else {
                        Err(Failure::Network)
                    }
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => break Err(Failure::Storage),
            }
            continue;
        }
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(Some(Event::Progress { downloaded, total })) if download && terminal.is_none() => {
                progress(downloaded, total);
            }
            Ok(Some(final_event))
                if terminal.is_none()
                    && matches!(
                        final_event,
                        Event::Ready | Event::Downloaded | Event::Failed(_)
                    ) =>
            {
                terminal = Some(final_event);
            }
            Ok(_) => break Err(Failure::Integrity),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => drained = true,
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn failed(app: &App, why: Failure, can_offer_direct: bool) {
    let news = app.global::<ReleaseNews>();
    news.set_update_error(why.display());
    news.set_update_offer_direct(can_offer_direct && why == Failure::Network);
    news.set_update_phase(UpdatePhase::Failed);
}

pub(crate) fn show_install_failure(app: &App) {
    failed(app, Failure::Install, false);
    app.global::<ReleaseNews>().set_menu_open(true);
}

fn reset_direct(ctx: &Context) {
    if let Ok(mut current) = ctx.selection.lock() {
        if let Some(chosen) = current.as_mut() {
            chosen.direct = false;
        }
    }
}

fn begin(app: &App, ctx: Arc<Context>, chosen: Selection, download: bool) {
    let news = app.global::<ReleaseNews>();
    if news.get_version().as_str() != chosen.version {
        return;
    }
    news.set_update_retry_download(download);
    news.set_update_direct_selected(chosen.direct);
    if !chosen.direct && crate::tor_off() {
        return failed(app, Failure::Network, true);
    }
    let flag = Arc::new(AtomicBool::new(false));
    let Ok(mut active) = ctx.active.lock() else {
        return failed(app, Failure::Storage, false);
    };
    if active.is_some() {
        return;
    }
    *active = Some(flag.clone());
    drop(active);
    news.set_update_offer_direct(false);
    news.set_update_cancelling(false);
    news.set_update_received("0".into());
    news.set_update_total("".into());
    news.set_update_percent(0);
    news.set_update_phase(if download {
        UpdatePhase::Downloading
    } else {
        UpdatePhase::Checking
    });
    let weak = app.as_weak();
    let released = ctx.clone();
    if std::thread::Builder::new()
        .name("release-update".into())
        .spawn(move || {
            let mut last_progress = None::<Instant>;
            let result = process(&ctx, &chosen, download, &flag, |done, total| {
                if done != total
                    && last_progress.is_some_and(|at| at.elapsed() < Duration::from_millis(120))
                {
                    return;
                }
                last_progress = Some(Instant::now());
                let _ = weak.upgrade_in_event_loop(move |app| {
                    let news = app.global::<ReleaseNews>();
                    news.set_update_received(mib(done).into());
                    news.set_update_total(mib(total).into());
                    let percent = done
                        .saturating_mul(100)
                        .checked_div(total)
                        .unwrap_or_default();
                    news.set_update_percent(i32::try_from(percent).unwrap_or_default());
                });
            });
            let _ = weak.upgrade_in_event_loop(move |app| {
                if let Ok(mut active) = ctx.active.lock() {
                    *active = None;
                }
                let news = app.global::<ReleaseNews>();
                news.set_update_cancelling(false);
                if news.get_version().as_str() != chosen.version {
                    if download && result.is_ok() {
                        discard_verified(&ctx, &chosen);
                    }
                    news.set_update_phase(UpdatePhase::Idle);
                    inspect(&app, &ctx);
                } else if flag.load(Ordering::Relaxed) {
                    if download && result.is_ok() {
                        discard_verified(&ctx, &chosen);
                    }
                    reset_direct(&ctx);
                    failed(&app, Failure::Cancelled, false);
                } else {
                    match result {
                        Ok(()) if download => {
                            reset_direct(&ctx);
                            news.set_update_pending_signing(
                                app.get_page() != 0 && crate::live::update_has_pending_signing(),
                            );
                            news.set_update_phase(UpdatePhase::Confirm);
                        }
                        Ok(()) => news.set_update_phase(UpdatePhase::Ready),
                        Err(why) => {
                            reset_direct(&ctx);
                            failed(&app, why, true);
                        }
                    }
                }
            });
        })
        .is_err()
    {
        if let Ok(mut active) = released.active.lock() {
            *active = None;
        }
        reset_direct(&released);
        failed(app, Failure::Storage, false);
    }
}

fn mib(bytes: u64) -> String {
    const MIB: u64 = 1_048_576;
    let tenths = bytes
        .saturating_mul(10)
        .checked_div(MIB)
        .unwrap_or_default();
    format!(
        "{}.{}",
        tenths.checked_div(10).unwrap_or_default(),
        tenths.checked_rem(10).unwrap_or_default()
    )
}

fn inspect(app: &App, ctx: &Arc<Context>) {
    let news = app.global::<ReleaseNews>();
    if matches!(
        news.get_update_phase(),
        UpdatePhase::Installing | UpdatePhase::SystemPending
    ) {
        return;
    }
    if news.get_update_phase() == UpdatePhase::Failed
        && news.get_update_error() == Failure::Install.display()
        && ctx.selection.lock().is_ok_and(|current| current.is_none())
    {
        return;
    }
    let version = news.get_version().to_string();
    let Ok(mut selection) = ctx.selection.lock() else {
        return failed(app, Failure::Storage, false);
    };
    if selection
        .as_ref()
        .is_some_and(|chosen| chosen.version == version)
        && news.get_update_phase() != UpdatePhase::Idle
    {
        return;
    }
    if ctx.active.lock().is_ok_and(|active| active.is_some()) {
        return;
    }
    if let Some(old) = selection.take() {
        if news.get_update_phase() == UpdatePhase::Confirm {
            discard_verified(ctx, &old);
        }
    }
    if !news.get_update_capable()
        || !matches!((fly_update::version(&version), fly_update::version(APP_VERSION)), (Some(next), Some(current)) if next > current)
    {
        news.set_update_phase(UpdatePhase::Unavailable);
        return;
    }
    let chosen = Selection {
        version,
        direct: false,
    };
    *selection = Some(chosen.clone());
    drop(selection);
    begin(app, ctx.clone(), chosen, false);
}

fn discard_verified(ctx: &Context, chosen: &Selection) {
    if let Ok(_lock) = open_lock(&ctx.dir) {
        let asset = ctx.target.asset();
        if let Ok(filename) = asset.filename(&chosen.version) {
            remove_package(
                &ready_directory(&ctx.dir, &chosen.version, asset),
                &filename,
            );
        }
    }
}

fn staged(ctx: &Context, chosen: &Selection) -> Result<(PathBuf, VerifiedAsset), Failure> {
    let asset = ctx.target.asset();
    let dir = ready_directory(&ctx.dir, &chosen.version, asset);
    check_dir(&dir).map_err(|_| Failure::Storage)?;
    let manifest = read_limited(&dir.join(MANIFEST_FILENAME), MAX_SUMS_BYTES)
        .map_err(|_| Failure::Integrity)?;
    let signature = read_limited(&dir.join(SIGNATURE_FILENAME), MAX_SIGNATURE_BYTES)
        .map_err(|_| Failure::Integrity)?;
    let verified =
        fly_update::verify_release(APP_VERSION, &chosen.version, asset, &manifest, &signature)
            .map_err(|_| Failure::Integrity)?;
    let package = dir.join(verified.filename());
    check_file(&package).map_err(|_| Failure::Storage)?;
    Ok((package, verified))
}

fn install_verified(app: &App, ctx: Arc<Context>) {
    let chosen = ctx
        .selection
        .lock()
        .ok()
        .and_then(|selected| selected.clone());
    let Some(chosen) = chosen else {
        return failed(app, Failure::Install, false);
    };
    let weak = app.as_weak();
    app.set_busy(true);
    if std::thread::Builder::new()
        .name("install-update".into())
        .spawn(move || {
            let result = (|| {
                let _lock = open_lock(&ctx.dir).map_err(|_| Failure::Busy)?;
                let (package, verified) = staged(&ctx, &chosen)?;
                let outcome = ctx
                    .target
                    .install(&verified, &package)
                    .map_err(Failure::from)?;
                if matches!(
                    ctx.target.asset(),
                    Asset::WindowsPortable | Asset::LinuxTarGz
                ) {
                    let dir = ready_directory(&ctx.dir, &chosen.version, ctx.target.asset());
                    remove_package(&dir, verified.filename());
                }
                Ok(outcome)
            })();
            #[cfg(target_os = "android")]
            if let Ok(InstallOutcome::Android { apk, sha256 }) = result {
                // The service copies the verified bytes into its private session.
                // Release our lock after it has accepted those bytes.
                let _ = weak.upgrade_in_event_loop(move |app| {
                    install_android(&app, ctx, chosen, apk, sha256);
                });
                return;
            }
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_busy(false);
                match result {
                    #[cfg(windows)]
                    Ok(InstallOutcome::Exit) => {
                        crate::live::apart::close_all();
                        let _ = slint::quit_event_loop();
                    }
                    #[cfg(target_os = "linux")]
                    Ok(InstallOutcome::Restart(pipe)) => {
                        if let Ok(mut restart) = ctx.restart_pipe.lock() {
                            *restart = Some(pipe);
                        }
                        crate::live::apart::close_all();
                        let _ = slint::quit_event_loop();
                    }
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    Ok(InstallOutcome::AwaitSystem) => {
                        app.global::<ReleaseNews>()
                            .set_update_phase(UpdatePhase::Done);
                    }
                    #[cfg(target_os = "android")]
                    Ok(InstallOutcome::Android { .. }) => {}
                    Err(why) => failed(&app, why, false),
                }
            });
        })
        .is_err()
    {
        app.set_busy(false);
        failed(app, Failure::Install, false);
    }
}

#[cfg(target_os = "android")]
fn install_android(app: &App, ctx: Arc<Context>, chosen: Selection, apk: PathBuf, sha256: String) {
    let Some(client) = crate::live::update_service_client() else {
        app.set_busy(false);
        return failed(app, Failure::Install, false);
    };
    let weak = app.as_weak();
    if std::thread::Builder::new()
        .name("android-update".into())
        .spawn(move || {
            use serde_json::{json, Value};
            let session = (|| {
                let _lock = open_lock(&ctx.dir).map_err(|_| Failure::Busy)?;
                let result = client
                    .call(
                        "service.install_update",
                        json!({ "apk": apk, "sha256": sha256 }),
                        Duration::from_secs(120),
                    )
                    .map_err(|error| match error {
                        fly_host_link::CallError::Rpc { name, message, .. }
                            if name == "update_install" && message == "permission" =>
                        {
                            Failure::AndroidPermission
                        }
                        _ => Failure::Install,
                    })?;
                result
                    .get("session")
                    .and_then(Value::as_u64)
                    .ok_or(Failure::Install)
            })();
            let status = session.and_then(|session| {
                discard_verified(&ctx, &chosen);
                let _ = weak.upgrade_in_event_loop(|app| {
                    app.global::<ReleaseNews>()
                        .set_update_phase(UpdatePhase::SystemPending);
                });
                let started = Instant::now();
                while started.elapsed() < Duration::from_secs(300) {
                    std::thread::sleep(Duration::from_secs(1));
                    let report = client
                        .call(
                            "service.install_update_status",
                            json!({ "session": session }),
                            Duration::from_secs(10),
                        )
                        .map_err(|_| Failure::Install)?;
                    match report.get("status").and_then(Value::as_str) {
                        Some("success") => return Ok(()),
                        Some("cancelled") => return Err(Failure::Cancelled),
                        Some("pending") => {}
                        _ => return Err(Failure::Install),
                    }
                }
                Err(Failure::Install)
            });
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_busy(false);
                match status {
                    Ok(()) => app
                        .global::<ReleaseNews>()
                        .set_update_phase(UpdatePhase::Done),
                    Err(why) => failed(&app, why, false),
                }
            });
        })
        .is_err()
    {
        app.set_busy(false);
        failed(app, Failure::Install, false);
    }
}

pub(crate) fn wire(app: &App, args: &Args) -> Option<Watch> {
    let news = app.global::<ReleaseNews>();
    news.set_update_phase(UpdatePhase::Unavailable);
    args.host.as_ref()?;
    let settings = crate::settings_path(args)?;
    let root = settings.parent()?;
    let helper = args.host_args.windows(2).find_map(|pair| match pair {
        [name, path] if name == "--chain" => Some(PathBuf::from(path)),
        _ => None,
    })?;
    let dir = root.join("updates");
    let target = update_install::target(args)?;
    // Cleanup is useful for a successful update even if the next build removes its key.
    if dir.is_dir() && !clean_finished(&dir) {
        // Setup may still be closing its executable when it starts the new
        // window. Try removing the now-obsolete payload after it has exited.
        let cleanup = dir.clone();
        let _ = std::thread::Builder::new()
            .name("clean-updates".into())
            .spawn(move || {
                for _ in 0..30 {
                    std::thread::sleep(Duration::from_millis(500));
                    if clean_finished(&cleanup) {
                        break;
                    }
                }
            });
    }
    if !fly_update::public_key_configured() {
        return None;
    }
    news.set_update_capable(true);
    news.set_update_phase(UpdatePhase::Idle);
    let ctx = Arc::new(Context {
        dir,
        helper,
        bridges: root.join(crate::tor::FILE),
        target,
        selection: Mutex::new(None),
        active: Mutex::new(None),
        #[cfg(target_os = "linux")]
        restart_pipe: Mutex::new(None),
    });
    let weak = app.as_weak();
    let c = ctx.clone();
    news.on_update_inspect(move || {
        if let Some(app) = weak.upgrade() {
            inspect(&app, &c);
        }
    });
    let weak = app.as_weak();
    let c = ctx.clone();
    news.on_update_direct(move || {
        let Some(app) = weak.upgrade() else { return };
        let news = app.global::<ReleaseNews>();
        if news.get_update_phase() != UpdatePhase::Failed || !news.get_update_offer_direct() {
            return;
        }
        let chosen = c.selection.lock().ok().and_then(|mut selection| {
            let current = selection.as_mut()?;
            current.direct = true;
            Some(current.clone())
        });
        if let Some(chosen) = chosen {
            let resuming = news.get_update_retry_download();
            begin(&app, c.clone(), chosen, resuming);
        }
    });
    let weak = app.as_weak();
    let c = ctx.clone();
    news.on_update_download(move || {
        let Some(app) = weak.upgrade() else { return };
        let news = app.global::<ReleaseNews>();
        if news.get_update_phase() != UpdatePhase::Ready {
            return;
        }
        let chosen = c
            .selection
            .lock()
            .ok()
            .and_then(|selected| selected.clone());
        if let Some(chosen) = chosen.filter(|s| s.version == news.get_version().as_str()) {
            begin(&app, c.clone(), chosen, true);
        }
    });
    let weak = app.as_weak();
    let c = ctx.clone();
    news.on_update_retry(move || {
        let Some(app) = weak.upgrade() else { return };
        let news = app.global::<ReleaseNews>();
        if news.get_update_phase() != UpdatePhase::Failed {
            return;
        }
        let chosen = c
            .selection
            .lock()
            .ok()
            .and_then(|selected| selected.clone());
        if let Some(chosen) = chosen {
            let resuming = news.get_update_retry_download();
            begin(&app, c.clone(), chosen, resuming);
        } else {
            news.set_update_phase(UpdatePhase::Idle);
            inspect(&app, &c);
        }
    });
    let weak = app.as_weak();
    let c = ctx.clone();
    news.on_update_cancel(move || {
        let Some(app) = weak.upgrade() else { return };
        let news = app.global::<ReleaseNews>();
        match news.get_update_phase() {
            UpdatePhase::Checking | UpdatePhase::Downloading => {
                news.set_update_cancelling(true);
                cancel_active(&c);
            }
            UpdatePhase::Confirm => {
                let Ok(_lock) = open_lock(&c.dir) else {
                    return failed(&app, Failure::Busy, false);
                };
                let chosen = c
                    .selection
                    .lock()
                    .ok()
                    .and_then(|selected| selected.clone());
                if let Some(chosen) = chosen {
                    let asset = c.target.asset();
                    if let Ok(filename) = asset.filename(&chosen.version) {
                        remove_package(&ready_directory(&c.dir, &chosen.version, asset), &filename);
                    }
                }
                reset_direct(&c);
                failed(&app, Failure::Cancelled, false);
            }
            _ => {}
        }
    });
    let weak = app.as_weak();
    let c = ctx.clone();
    news.on_update_install(move || {
        let Some(app) = weak.upgrade() else { return };
        let news = app.global::<ReleaseNews>();
        let selected = c.selection.lock().is_ok_and(|chosen| {
            chosen
                .as_ref()
                .is_some_and(|chosen| chosen.version == news.get_version().as_str())
        });
        if news.get_update_phase() != UpdatePhase::Confirm {
            return;
        }
        let pending = app.get_page() != 0 && crate::live::update_has_pending_signing();
        if pending && !news.get_update_pending_signing() {
            news.set_update_pending_signing(true);
            return;
        }
        if selected && !app.get_busy() && !app.get_sheet_busy() && news.get_update_host_ready() {
            news.set_update_phase(UpdatePhase::Installing);
            app.invoke_leave();
        }
    });
    let weak = app.as_weak();
    let c = ctx.clone();
    news.on_update_lock_result(move |locked| {
        let Some(app) = weak.upgrade() else { return };
        if app.global::<ReleaseNews>().get_update_phase() != UpdatePhase::Installing {
            return;
        }
        if locked {
            install_verified(&app, c.clone());
        } else {
            failed(&app, Failure::Lock, false);
        }
    });
    Some(Watch(ctx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_progress_has_a_strict_size_and_known_event_types() {
        assert_eq!(
            event(br#"{"state":"progress","downloaded":1,"total":2}"#),
            Some(Event::Progress {
                downloaded: 1,
                total: 2
            })
        );
        for input in [
            br#"{"state":"progress","downloaded":9,"total":8}"#.as_slice(),
            br#"{"state":"progress","downloaded":0,"total":0}"#.as_slice(),
            br#"{"state":"progress","downloaded":1,"total":4294967296}"#.as_slice(),
            br#"{"state":"unknown"}"#.as_slice(),
        ] {
            assert_eq!(event(input), None);
        }
    }
}
