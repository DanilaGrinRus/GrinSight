//! An optional notice about published releases. Only the chain helper touches Tor.
use crate::{ui::ReleaseNews, App, Args, APP_VERSION};
use slint::ComponentHandle;
use std::{
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant, SystemTime},
};

const PERIOD: Duration = Duration::from_secs(24 * 60 * 60);
const DEADLINE: Duration = Duration::from_secs(110);
const RELEASE_PAGE: &str = "https://github.com/DanilaGrinRus/GrinSight/releases/tag/v";
const TELEGRAM: &str = "https://t.me/grinsightwallet";
const SITE: &str = "https://danilagrinrus.github.io/GrinSight/";
const SITE_EN: &str = "https://danilagrinrus.github.io/GrinSight/en/";

#[derive(Ord, PartialOrd, Eq, PartialEq)]
struct Version(u32, u32, u32, u8);

fn version(input: &str) -> Option<Version> {
    if input.is_empty() || input.len() > 32 || !input.is_ascii() {
        return None;
    }
    let (digits, suffix) = match input.as_bytes().last().copied()? {
        s @ b'A'..=b'Z' => (input.get(..input.len().checked_sub(1)?)?, s),
        _ => (input, 0),
    };
    let mut parts = digits.split('.');
    let part = |p: &str| {
        if p.is_empty()
            || (p.len() > 1 && p.starts_with('0'))
            || !p.bytes().all(|b| b.is_ascii_digit())
        {
            None
        } else {
            p.parse::<u32>().ok()
        }
    };
    let result = Version(
        part(parts.next()?)?,
        part(parts.next()?)?,
        part(parts.next()?)?,
        suffix,
    );
    parts.next().is_none().then_some(result)
}

fn visible(dir: &Path, latest: &str, current: &str) -> bool {
    matches!((version(latest), version(current)), (Some(a), Some(b)) if a > b)
        && matches!(
            dir.join(format!("dismissed-{latest}")).try_exists(),
            Ok(false)
        )
}

fn read_latest(dir: &Path) -> Option<String> {
    let mut stored = String::new();
    fs::File::open(dir.join("latest"))
        .ok()?
        .take(33)
        .read_to_string(&mut stored)
        .ok()?;
    version(&stored)?;
    Some(stored)
}

/// 0.4.9A: the check for new versions at startup is off in this version: it
/// asks nothing and its switch cannot be turned on. New versions are found
/// by the «Updates» button.
const STARTUP_CHECK: bool = false;

fn allowed(dir: &Path) -> bool {
    match fs::File::open(dir.join("preference")) {
        Ok(file) => {
            let mut choice = String::new();
            file.take(5).read_to_string(&mut choice).is_ok() && choice == "on\n"
        }
        // Older versions removed their opt-out marker when enabled. A prior
        // poll alone does not show that someone opted in.
        Err(_) => false,
    }
}

fn save_choice(dir: &Path, enabled: bool) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let dir = crate::replace_settings(&dir.join("preference"), if enabled { "on\n" } else { "off\n" })?;
    crate::sync_settings_directory(&dir)
}

fn due(dir: &Path, now: SystemTime) -> bool {
    match fs::metadata(dir.join("last-attempt")).and_then(|m| m.modified()) {
        Ok(time) => now.duration_since(time).map_or(true, |age| age >= PERIOD),
        Err(error) => error.kind() == ErrorKind::NotFound,
    }
}

fn release_link(latest: &str, current: &str) -> Option<String> {
    let current_version = version(current)?;
    let selected = if version(latest).is_some_and(|v| v > current_version) { latest } else { current };
    Some(format!("{RELEASE_PAGE}{selected}"))
}

fn link(destination: i32, latest: &str, language: &str) -> Option<String> {
    match destination {
        0 => Some(TELEGRAM.into()),
        1 => release_link(latest, APP_VERSION),
        2 => Some(if language == "en" { SITE_EN } else { SITE }.into()),
        _ => None,
    }
}

fn show(app: &App, dir: &Path) {
    let news = app.global::<ReleaseNews>();
    let shown = read_latest(dir)
        .filter(|v| news.get_enabled() && visible(dir, v, APP_VERSION))
        .unwrap_or_default();
    news.set_github_url(release_link(&shown, APP_VERSION).unwrap_or_default().into());
    news.set_version(shown.into());
    if news.get_menu_open() {
        news.invoke_update_inspect();
    }
}

#[cfg(windows)]
fn open_browser(url: &str) -> bool {
    use windows::{core::HSTRING, Foundation::Uri, System::Launcher};
    Uri::CreateUri(&HSTRING::from(url))
        .and_then(|uri| Launcher::LaunchUriAsync(&uri))
        .and_then(|operation| operation.join())
        .unwrap_or(false)
}

#[cfg(target_os = "android")]
fn open_browser(url: &str) -> bool {
    webbrowser::open(url).is_ok()
}

#[cfg(not(any(windows, target_os = "android")))]
fn open_browser(url: &str) -> bool {
    let program = if cfg!(target_os = "macos") { "/usr/bin/open" } else { "xdg-open" };
    Command::new(program).arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .status().is_ok_and(|status| status.success())
}

fn wire_links(app: &App) {
    let news = app.global::<ReleaseNews>();
    news.set_telegram_url(TELEGRAM.into());
    news.set_site_url(SITE.into());
    news.set_site_en_url(SITE_EN.into());
    let weak = app.as_weak();
    news.on_open_link(move |destination| {
        let Some(app) = weak.upgrade() else { return };
        let news = app.global::<ReleaseNews>();
        if !news.get_menu_open() || news.get_opening_link() || crate::live::selected_release_route().is_none() {
            return;
        }
        let language = app.global::<crate::ui::Settings>().get_language();
        let Some(url) = link(destination, news.get_version().as_str(), language.as_str()) else { return };
        news.set_link_error(false);
        news.set_opening_link(true);
        let weak = app.as_weak();
        if std::thread::Builder::new().name("release-link".into()).spawn(move || {
            let opened = open_browser(&url);
            let _ = weak.upgrade_in_event_loop(move |app| {
                let news = app.global::<ReleaseNews>();
                news.set_opening_link(false);
                news.set_link_error(!opened);
            });
        }).is_err() {
            news.set_opening_link(false);
            news.set_link_error(true);
        }
    });
}

struct Context {
    dir: PathBuf,
    /// 0.5.3 (T4): Tor's state, shared with the updater
    tor: PathBuf,
    helper: PathBuf,
    generation: AtomicU64,
}

fn query(ctx: &Context, ticket: u64) -> Option<String> {
    let recipe = crate::live::release_recipe()?;
    if recipe.0 { return None; }
    let bridges = tempfile::NamedTempFile::new_in(&ctx.dir).ok()?;
    fs::write(bridges.path(), recipe.1.as_bytes()).ok()?;
    let active = || ctx.generation.load(Ordering::SeqCst) == ticket
        && crate::live::release_recipe().as_ref() == Some(&recipe);
    fs::create_dir_all(&ctx.tor).ok()?;
    query_through_tor(&ctx.helper, &ctx.tor, bridges.path(), DEADLINE, active)
}

/// Fetches the public release version through an isolated Tor helper. A
/// reply proves access to GitHub, and carries no node or Nostr evidence.
pub(crate) fn query_through_tor(
    helper: &Path,
    state: &Path,
    bridges: &Path,
    deadline: Duration,
    active: impl Fn() -> bool,
) -> Option<String> {
    if !active() {
        return None;
    }
    let mut cmd = Command::new(helper);
    cmd.arg("latest-stable-release")
        .arg(state)
        .arg(bridges)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd.spawn().ok()?;
    let start = Instant::now();
    loop {
        if !active() || start.elapsed() >= deadline {
            break;
        }
        match child.try_wait() {
            Ok(Some(exit)) if exit.success() => {
                let mut raw = String::new();
                child
                    .stdout
                    .take()?
                    .take(34)
                    .read_to_string(&mut raw)
                    .ok()?;
                let tag = raw.strip_suffix('\n')?.trim_end_matches('\r');
                version(tag)?;
                return Some(tag.to_owned());
            }
            Ok(Some(_)) => return None,
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

// Two windows sharing the settings must not both poll on the same startup.
fn claim_check(dir: &Path) -> std::io::Result<bool> {
    fs::create_dir_all(dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("poll-lock"))?;
    if lock.try_lock().is_err() || !allowed(dir) || !due(dir, SystemTime::now()) {
        return Ok(false);
    }
    fs::write(dir.join("last-attempt"), [])?;
    Ok(true)
}

fn begin(app: &App, ctx: Arc<Context>) {
    if !STARTUP_CHECK || crate::live::selected_release_route() != Some(false) || !matches!(claim_check(&ctx.dir), Ok(true)) {
        return;
    }
    let ticket = ctx.generation.load(Ordering::SeqCst);
    let weak = app.as_weak();
    let _ = std::thread::Builder::new()
        .name("release-notice".into())
        .spawn(move || {
            let Some(tag) = query(&ctx, ticket) else {
                return;
            };
            let _ = slint::invoke_from_event_loop(move || {
                let Some(app) = weak.upgrade() else { return };
                if ctx.generation.load(Ordering::SeqCst) != ticket
                    || !app.global::<ReleaseNews>().get_enabled()
                {
                    return;
                }
                if fs::write(ctx.dir.join("latest"), &tag).is_ok() {
                    show(&app, &ctx.dir);
                }
            });
        });
}

pub(crate) struct Watch { context: Arc<Context>, _timer: slint::Timer }
impl Drop for Watch {
    fn drop(&mut self) {
        self.context.generation.fetch_add(1, Ordering::SeqCst);
    }
}

pub(crate) fn install(app: &App, args: &Args) -> Option<Watch> {
    args.host.as_ref()?;
    let settings = crate::settings_path(args)?;
    let root = settings.parent()?;
    let helper = args
        .host_args
        .windows(2)
        .find(|pair| pair.first().is_some_and(|s| s == "--chain"))?
        .get(1)?;
    let ctx = Arc::new(Context {
        dir: root.join("release-check"),
        tor: crate::updates::shared_tor(root),
        helper: helper.into(),
        generation: AtomicU64::new(0),
    });
    let news = app.global::<ReleaseNews>();
    news.set_available(true);
    news.set_enabled(STARTUP_CHECK && allowed(&ctx.dir));
    wire_links(app);
    show(app, &ctx.dir);
    let weak = app.as_weak();
    let c = ctx.clone();
    news.on_enable(move |enabled| {
        let Some(app) = weak.upgrade() else { return };
        let news = app.global::<ReleaseNews>();
        c.generation.fetch_add(1, Ordering::SeqCst);
        let saved = save_choice(&c.dir, enabled);
        news.set_save_error(saved.is_err());
        news.set_enabled(allowed(&c.dir));
        show(&app, &c.dir);
        if news.get_enabled() {
            begin(&app, c.clone());
        }
    });
    let weak = app.as_weak();
    let c = ctx.clone();
    news.on_dismiss(move || {
        let Some(app) = weak.upgrade() else { return };
        let news = app.global::<ReleaseNews>();
        let shown = news.get_version();
        if version(shown.as_str()).is_some() {
            let saved = fs::write(c.dir.join(format!("dismissed-{shown}")), []);
            news.set_save_error(saved.is_err());
            news.set_version("".into());
            news.set_github_url(release_link("", APP_VERSION).unwrap_or_default().into());
            news.invoke_update_inspect();
        }
    });
    let timer = slint::Timer::default();
    let weak = app.as_weak();
    let c = ctx.clone();
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(3), move || {
        if let Some(app) = weak.upgrade() {
            if app.global::<ReleaseNews>().get_enabled() {
                begin(&app, c.clone());
            }
        }
    });
    Some(Watch { context: ctx, _timer: timer })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menu_opens_only_fixed_https_destinations_with_validated_tags() {
        assert_eq!(link(0, "", "ru").as_deref(), Some(TELEGRAM));
        assert_eq!(link(2, "", "en").as_deref(), Some(SITE_EN));
        assert_eq!(link(2, "", "ja").as_deref(), Some(SITE));
        assert_eq!(link(3, "", "en"), None);
        for tag in ["", "0.4.7A", "0.04.9", "0.4.9/../bad", "0.4.9?next=elsewhere", "1.2.3\n--flag"] {
            assert_eq!(release_link(tag, "0.4.8").as_deref(), Some("https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.4.8"));
        }
        assert_eq!(release_link("0.4.9B", "0.4.8").as_deref(), Some("https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.4.9B"));
        assert_eq!(release_link("0.4.9B", "invalid"), None);
    }

    #[test]
    fn official_stable_tags_compare_numerically_including_letter_releases() {
        for (older, newer) in [
            ("0.4.7", "0.4.7A"),
            ("0.4.7A", "0.4.7B"),
            ("0.4.7A", "0.4.10"),
            ("0.10.0Z", "1.0.0"),
        ] {
            assert!(version(older) < version(newer));
        }
        for bad in [
            "1.0",
            "1.0.0-beta",
            "0.04.7",
            "1.0.7A/foo",
            "1.0.7a",
            "1.0.7.A",
            "1.0.7AA",
            "+1.0.0",
        ] {
            assert!(version(bad).is_none());
        }
    }
    #[test]
    fn opening_the_window_shows_cached_release_and_honours_privacy(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const CHILD: &str = "GRINSIGHT_RELEASE_NOTICE_TEST";
        if std::env::var_os(CHILD).is_none() {
            let result = Command::new(std::env::current_exe()?)
                .args(["--exact", "release_news::tests::opening_the_window_shows_cached_release_and_honours_privacy", "--nocapture"])
                .env(CHILD, "1").output()?;
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "{} {}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return Ok(());
        }
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer,
        );
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
        let root = std::env::temp_dir().join(format!("grinsight-notice-ui-{}", std::process::id()));
        fs::create_dir(&root)?;
        let dir = root.join("release-check");
        fs::create_dir(&dir)?;
        fs::write(dir.join("latest"), "999.1.0")?;
        let args = Args {
            host: Some("test-host".into()),
            host_args: vec![
                "--profile".into(),
                root.join("profile").to_string_lossy().into_owned(),
                "--chain".into(),
                "unused-helper".into(),
            ],
            ..Args::default()
        };
        crate::set_tor_off(true);
        let app = App::new()?;
        app.set_app_version(format!("v{APP_VERSION}").into());
        assert!(!app.get_options_open(), "startup options should be collapsed");
        app.show()?;
        window.set_size(slint::PhysicalSize::new(
            crate::snapshot::WIDTH,
            crate::snapshot::HEIGHT,
        ));
        let pictures = std::env::var_os("GRINSIGHT_RELEASE_NOTICE_TEST_PICTURES")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.clone());
        let picture = |name: &str| {
            slint::platform::update_timers_and_animations();
            crate::snapshot::draw(&window, &pictures.join(name))
        };
        let watch = install(&app, &args);
        let update_watch = crate::updates::wire(&app, &args);
        let news = app.global::<ReleaseNews>();
        assert!(news.get_available() && !news.get_enabled());
        assert!(news.get_version().is_empty());
        news.invoke_enable(true);
        assert!(news.get_enabled());
        assert_eq!(news.get_version().as_str(), "999.1.0");
        assert!(!dir.join("last-attempt").exists());
        if !fly_update::public_key_configured() {
            assert!(update_watch.is_none());
            news.set_menu_open(true);
            news.invoke_update_download();
            assert!(!news.get_update_capable());
            assert_eq!(news.get_update_phase(), crate::ui::UpdatePhase::Unavailable);
            assert!(!root.join("updates").exists());
            crate::set_language(&app, "ru");
            picture("no-key-update-menu.bmp")?;
            crate::set_language(&app, "en");
            news.set_menu_open(false);
        }
        picture("login-new-release.bmp")?;
        app.set_page(1);
        picture("dashboard-new-release.bmp")?;
        news.invoke_dismiss();
        picture("dashboard-dismissed.bmp")?;
        app.set_page(0);
        picture("login-dismissed.bmp")?;
        for page in ["dashboard", "login"] {
            assert!(
                fs::read(pictures.join(format!("{page}-new-release.bmp")))?
                    != fs::read(pictures.join(format!("{page}-dismissed.bmp")))?,
                "{page} did not change when the release notice was dismissed"
            );
        }
        app.hide()?;

        assert!(news.get_version().is_empty());
        news.invoke_enable(false);
        assert!(!news.get_enabled() && !news.get_save_error());
        drop(watch);
        let reopened = App::new()?;
        let _watch = install(&reopened, &args);
        let news = reopened.global::<ReleaseNews>();
        assert!(news.get_version().is_empty() && !news.get_enabled());
        fs::write(dir.join("latest"), "999.1.1")?;
        news.invoke_enable(true);
        assert_eq!(news.get_version().as_str(), "999.1.1");
        assert!(!dir.join("last-attempt").exists());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn restart_keeps_dismissal_of_only_that_release_and_poll_interval() -> std::io::Result<()> {
        let dir =
            std::env::temp_dir().join(format!("grinsight-version-check-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let result = (|| -> std::io::Result<()> {
            assert!(!allowed(&dir) && due(&dir, SystemTime::now()));
            assert!(!claim_check(&dir)?);
            assert!(!visible(&dir, "0.4.7A", "0.4.7A"));
            fs::write(dir.join("dismissed-0.4.8"), [])?;
            assert!(!visible(&dir, "0.4.8", "0.4.7A"));
            assert!(visible(&dir, "0.4.9", "0.4.7A"));
            save_choice(&dir, true)?;
            assert!(claim_check(&dir)?);
            assert!(!claim_check(&dir)?);
            let modified = fs::metadata(dir.join("last-attempt"))?.modified()?;
            assert!(!due(&dir, modified));
            assert!(due(&dir, modified + PERIOD));
            fs::remove_file(dir.join("preference"))?;
            assert!(!allowed(&dir));
            fs::write(dir.join("disabled"), [])?;
            assert!(!allowed(&dir));
            save_choice(&dir, true)?;
            assert!(allowed(&dir));
            save_choice(&dir, false)?;
            assert!(!allowed(&dir));
            fs::write(dir.join("latest"), "0.4.9")?;
            assert_eq!(read_latest(&dir).as_deref(), Some("0.4.9"));
            Ok(())
        })();
        fs::remove_dir_all(dir)?;
        result
    }
}
