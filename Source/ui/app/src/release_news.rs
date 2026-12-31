//! A notice about published releases, asked for once the wallet is synced.
//! It is a message and a link: nothing is downloaded here, and a package only
//! when the owner asks for it (`update_download`). Only the chain helper
//! touches the network, on the route chosen for the wallet: through Tor, or
//! directly when the owner chose a direct connection. A wallet set to Tor
//! never asks GitHub directly, whatever happens to Tor.
use crate::{ui::ReleaseNews, App, Args, APP_VERSION};
use fly_update::version;
use slint::ComponentHandle;
use std::{
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};

const PERIOD: Duration = Duration::from_secs(24 * 60 * 60);
const DEADLINE: Duration = Duration::from_secs(110);
/// How soon the disk is asked again whether a check is due, when it was not.
const RECHECK: Duration = Duration::from_secs(10 * 60);
const RELEASE_PAGE: &str = "https://github.com/DanilaGrinRus/GrinSight/releases/tag/v";
const TELEGRAM: &str = "https://t.me/grinsightwallet";
const SITE: &str = "https://danilagrinrus.github.io/GrinSight/";
const SITE_EN: &str = "https://danilagrinrus.github.io/GrinSight/en/";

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

/// What a version read from disk or from the helper may show: itself, when it
/// is well formed, newer than this program and not hidden by the owner.
fn notice(dir: &Path, enabled: bool, current: &str) -> String {
    read_latest(dir)
        .filter(|latest| enabled && visible(dir, latest, current))
        .unwrap_or_default()
}

/// The helper's answer is untrusted. Only a well-formed version is kept, and
/// nothing else of the answer is.
fn accept(dir: &Path, reply: &str) -> bool {
    version(reply).is_some() && fs::write(dir.join("latest"), reply).is_ok()
}

/// The check is on unless it was switched off. A saved choice other
/// than «on» is off, and so is the switched-off mark of an older version.
fn allowed(dir: &Path) -> bool {
    allowed_by_default(dir, true)
}

// A payment-only Tor route must not silently poll GitHub, or fall back
// to clearnet. An explicit choice in the release menu still wins.
fn allowed_by_default(dir: &Path, default_on: bool) -> bool {
    match fs::File::open(dir.join("preference")) {
        Ok(file) => {
            let mut choice = String::new();
            file.take(5).read_to_string(&mut choice).is_ok() && choice == "on\n"
        }
        Err(error) => {
            default_on && error.kind() == ErrorKind::NotFound
                && matches!(dir.join("disabled").try_exists(), Ok(false))
        }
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
    let shown = notice(dir, news.get_enabled(), APP_VERSION);
    news.set_github_url(release_link(&shown, APP_VERSION).unwrap_or_default().into());
    another(&news, &shown);
}

/// What was downloaded, or is on its way, belongs to the version named: with
/// another one, or with none, it is let go.
fn another(news: &ReleaseNews<'_>, version: &str) {
    if news.get_version() == version { return; }
    news.invoke_cancel_download();
    news.set_version(version.into());
    if news.get_stage() != crate::ui::DownloadStage::Running {
        news.set_stage(crate::ui::DownloadStage::Idle);
        news.set_untrusted(false);
        news.set_download_note("".into());
        news.set_file("".into());
    }
}

#[cfg(windows)]
pub(crate) fn open_browser(url: &str) -> bool {
    use windows::{core::HSTRING, Foundation::Uri, System::Launcher};
    Uri::CreateUri(&HSTRING::from(url))
        .and_then(|uri| Launcher::LaunchUriAsync(&uri))
        .and_then(|operation| operation.join())
        .unwrap_or(false)
}

#[cfg(target_os = "android")]
pub(crate) fn open_browser(url: &str) -> bool {
    webbrowser::open(url).is_ok()
}

#[cfg(not(any(windows, target_os = "android")))]
pub(crate) fn open_browser(url: &str) -> bool {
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

type ReleaseQuery = dyn Fn(&Context, u64, bool) -> Option<String> + Send + Sync;

struct Context {
    dir: PathBuf,
    /// Tor's state, shared with the updater
    tor: PathBuf,
    helper: PathBuf,
    generation: AtomicU64,
    /// Asks for the newest version: the chain helper, or a stand-in in tests.
    /// The flag is the route the question was started for: true is direct.
    ask: Box<ReleaseQuery>,
    /// Until then the disk is not asked again whether a check is due.
    wait_until: Mutex<Option<Instant>>,
}

/// Whether the wallet's route is still the one a question was started for.
fn same_route(recipe: Option<&(bool, Arc<str>)>, direct: bool) -> bool {
    recipe.is_some_and(|recipe| recipe.0 == direct)
}

/// What the chain helper is told. Without the last word it asks through Tor
/// and has no other way; `direct` is added only for a wallet set to a direct
/// connection.
fn helper_order(state: &Path, bridges: &Path, direct: bool) -> Vec<std::ffi::OsString> {
    let mut order = vec!["latest-stable-release".into(), state.into(), bridges.into()];
    if direct {
        order.push("direct".into());
    }
    order
}

fn query(ctx: &Context, ticket: u64, direct: bool) -> Option<String> {
    let recipe = crate::live::release_recipe().filter(|recipe| same_route(Some(recipe), direct))?;
    let bridges = tempfile::NamedTempFile::new_in(&ctx.dir).ok()?;
    fs::write(bridges.path(), recipe.1.as_bytes()).ok()?;
    // a route changed meanwhile ends the question
    let active = || ctx.generation.load(Ordering::SeqCst) == ticket
        && crate::live::release_recipe().as_ref() == Some(&recipe);
    fs::create_dir_all(&ctx.tor).ok()?;
    query_helper(&ctx.helper, &ctx.tor, bridges.path(), direct, DEADLINE, active)
}

/// Fetches the public release version through the isolated chain helper. A
/// reply proves access to GitHub, and carries no node or Nostr evidence.
fn query_helper(
    helper: &Path,
    state: &Path,
    bridges: &Path,
    direct: bool,
    deadline: Duration,
    active: impl Fn() -> bool,
) -> Option<String> {
    if !active() {
        return None;
    }
    let mut cmd = Command::new(helper);
    cmd.args(helper_order(state, bridges, direct))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd.spawn().ok()?;
    let start = crate::clock::now();
    loop {
        if !active() || crate::clock::since(start) >= deadline {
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
            Ok(None) => crate::clock::sleep(Duration::from_millis(200)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

// Two windows sharing the settings must not both poll for the same period.
fn claim_check(dir: &Path) -> std::io::Result<bool> {
    fs::create_dir_all(dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("poll-lock"))?;
    if lock.try_lock().is_err() || !allowed(dir) || !due(dir, crate::clock::wall()) {
        return Ok(false);
    }
    // an empty file written over an empty one keeps its time on Windows
    fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("last-attempt"))?.set_modified(crate::clock::wall())?;
    Ok(true)
}

/// Starts one question, off the calling thread, when every condition holds:
/// the wallet has caught up with the chain, its route is chosen, the switch
/// is on and the period since the last question has passed.
///
/// `route` is `Some(false)` for an unlocked wallet whose chosen route is Tor
/// and `Some(true)` for one set to a direct connection; the question goes
/// that way and no other. `None` is a locked wallet or a route not chosen
/// yet: nothing is asked.
fn start(
    ctx: &Arc<Context>,
    synced: bool,
    route: Option<bool>,
    done: impl FnOnce(String, u64) + Send + 'static,
) -> Option<std::thread::JoinHandle<()>> {
    let direct = route.filter(|_| synced)?;
    let now = crate::clock::now();
    {
        let mut wait = ctx.wait_until.lock().ok()?;
        if wait.is_some_and(|until| now < until) {
            return None;
        }
        let claimed = matches!(claim_check(&ctx.dir), Ok(true));
        *wait = now.checked_add(if claimed { PERIOD } else { RECHECK });
        if !claimed {
            return None;
        }
    }
    let ticket = ctx.generation.load(Ordering::SeqCst);
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("release-notice".into())
        .spawn(move || {
            if let Some(tag) = (ctx.ask)(&ctx, ticket, direct).filter(|tag| version(tag).is_some()) {
                done(tag, ticket);
            }
        })
        .ok()
}

/// The wallet asks once it is synced: `verified-good` is what the
/// window shows as «synced». The answer becomes a notice with a link.
fn begin(app: &App, ctx: &Arc<Context>) {
    let weak = app.as_weak();
    let shared = ctx.clone();
    let _ = start(ctx, app.get_verified_good(), crate::live::selected_release_route(), move |tag, ticket| {
        let _ = slint::invoke_from_event_loop(move || {
            let Some(app) = weak.upgrade() else { return };
            if shared.generation.load(Ordering::SeqCst) != ticket
                || !app.global::<ReleaseNews>().get_enabled()
            {
                return;
            }
            if accept(&shared.dir, &tag) {
                show(&app, &shared.dir);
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

fn default_on(app: &App) -> bool {
    app.global::<crate::ui::ConnectionCheck>().get_route_profile() != 2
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
        ask: Box::new(query),
        wait_until: Mutex::new(None),
    });
    let news = app.global::<ReleaseNews>();
    news.set_available(true);
    let mut default_enabled = default_on(app);
    news.set_enabled(allowed_by_default(&ctx.dir, default_enabled));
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
        news.set_enabled(allowed_by_default(&c.dir, default_on(&app)));
        show(&app, &c.dir);
        // a new choice is looked up on disk at once
        if let Ok(mut wait) = c.wait_until.lock() {
            *wait = None;
        }
        if news.get_enabled() {
            begin(&app, &c);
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
            another(&news, "");
            news.set_github_url(release_link("", APP_VERSION).unwrap_or_default().into());
        }
    });
    let timer = slint::Timer::default();
    let weak = app.as_weak();
    let c = ctx.clone();
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(3), move || {
        if let Some(app) = weak.upgrade() {
            let route = crate::live::selected_release_route();
            app.global::<ReleaseNews>().set_direct(route == Some(true));
            app.global::<ReleaseNews>().set_route_known(route.is_some());
            if default_enabled != default_on(&app) {
                default_enabled = default_on(&app);
                c.generation.fetch_add(1, Ordering::SeqCst);
                app.global::<ReleaseNews>().set_enabled(allowed_by_default(&c.dir, default_enabled));
                show(&app, &c.dir);
            }
            if app.global::<ReleaseNews>().get_enabled() {
                begin(&app, &c);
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
        crate::updates::clean_legacy(&args);
        let news = app.global::<ReleaseNews>();
        // On with no saved choice; what an earlier check found is shown
        assert!(news.get_available() && news.get_enabled());
        assert_eq!(news.get_version().as_str(), "999.1.0");
        news.invoke_enable(false);
        assert!(!news.get_enabled() && news.get_version().is_empty());
        // synced, and still nothing is asked: no wallet is open, so no route is known
        app.set_verified_good(true);
        news.invoke_enable(true);
        assert!(news.get_enabled());
        assert_eq!(news.get_version().as_str(), "999.1.0");
        assert!(!dir.join("last-attempt").exists());
        {
            news.set_menu_open(true);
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

    /// A settings directory of its own and a stand-in for the helper that
    /// counts how often it is asked. No test here touches the network.
    struct Stand {
        dir: PathBuf,
        asked: Arc<AtomicU64>,
        /// the route of each question: true is direct
        routes: Arc<Mutex<Vec<bool>>>,
        reply: Option<&'static str>,
    }

    impl Stand {
        fn new(name: &str, reply: Option<&'static str>) -> std::io::Result<Self> {
            let dir = std::env::temp_dir().join(format!("grinsight-release-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir(&dir)?;
            Ok(Self { dir, asked: Arc::new(AtomicU64::new(0)), routes: Arc::default(), reply })
        }

        /// The state a newly started program has over the same settings.
        fn session(&self) -> Arc<Context> {
            let (asked, routes, reply) = (self.asked.clone(), self.routes.clone(), self.reply);
            Arc::new(Context {
                dir: self.dir.clone(),
                tor: self.dir.join("tor"),
                helper: "no-helper".into(),
                generation: AtomicU64::new(0),
                ask: Box::new(move |_, _, direct| {
                    asked.fetch_add(1, Ordering::SeqCst);
                    if let Ok(mut routes) = routes.lock() {
                        routes.push(direct);
                    }
                    reply.map(str::to_owned)
                }),
                wait_until: Mutex::new(None),
            })
        }

        /// One tick of the window: true when a question went out. What the
        /// helper said is taken the way the window takes it.
        fn tick(&self, ctx: &Arc<Context>, synced: bool, route: Option<bool>) -> bool {
            let dir = self.dir.clone();
            let Some(asking) = start(ctx, synced, route, move |tag, _| { accept(&dir, &tag); }) else { return false };
            asking.join().is_ok()
        }

        fn asked(&self) -> u64 { self.asked.load(Ordering::SeqCst) }

        fn routes(&self) -> Vec<bool> { self.routes.lock().map(|routes| routes.clone()).unwrap_or_default() }
    }

    impl Drop for Stand {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    const TOR: Option<bool> = Some(false);

    #[test]
    fn nothing_is_asked_before_the_wallet_is_synced_and_once_after() -> std::io::Result<()> {
        let stand = Stand::new("sync", Some("999.0.0"))?;
        let ctx = stand.session();
        for _ in 0..3 {
            assert!(!stand.tick(&ctx, false, TOR));
        }
        assert_eq!(stand.asked(), 0);
        assert!(!stand.dir.join("last-attempt").exists() && !stand.dir.join("latest").exists());
        assert!(stand.tick(&ctx, true, TOR));
        for _ in 0..3 {
            assert!(!stand.tick(&ctx, true, TOR));
        }
        assert_eq!(stand.asked(), 1);
        assert_eq!(notice(&stand.dir, true, "0.5.4A"), "999.0.0");
        Ok(())
    }

    #[test]
    fn a_switched_off_check_asks_nothing() -> std::io::Result<()> {
        let stand = Stand::new("off", Some("999.0.0"))?;
        save_choice(&stand.dir, false)?;
        let ctx = stand.session();
        assert!(!stand.tick(&ctx, true, TOR));
        assert_eq!(stand.asked(), 0);
        assert!(!stand.dir.join("last-attempt").exists());
        // what an earlier check found is not shown either
        fs::write(stand.dir.join("latest"), "999.0.0")?;
        assert_eq!(notice(&stand.dir, allowed(&stand.dir), "0.5.4A"), "");
        // switched on again, in a new session: asked
        save_choice(&stand.dir, true)?;
        assert!(stand.tick(&stand.session(), true, TOR));
        assert_eq!(stand.asked(), 1);
        Ok(())
    }

    #[test]
    fn the_period_holds_within_a_session_and_across_restarts() -> std::io::Result<()> {
        let stand = Stand::new("period", Some("999.0.0"))?;
        let ctx = stand.session();
        assert!(stand.tick(&ctx, true, TOR));
        // a restart a moment later
        assert!(!stand.tick(&stand.session(), true, TOR));
        assert_eq!(stand.asked(), 1);
        let attempt = fs::File::options().write(true).open(stand.dir.join("last-attempt"))?;
        let almost = Duration::from_secs(60);
        attempt.set_modified(SystemTime::now() - (PERIOD - almost))?;
        assert!(!stand.tick(&stand.session(), true, TOR));
        assert_eq!(stand.asked(), 1);
        attempt.set_modified(SystemTime::now() - PERIOD)?;
        // the session that asked keeps its own count of the period
        assert!(!stand.tick(&ctx, true, TOR));
        assert_eq!(stand.asked(), 1);
        assert!(stand.tick(&stand.session(), true, TOR));
        assert_eq!(stand.asked(), 2);
        // the second question starts a period of its own
        assert!(!stand.tick(&stand.session(), true, TOR));
        assert_eq!(stand.asked(), 2);
        Ok(())
    }

    const DIRECT: Option<bool> = Some(true);

    #[test]
    fn the_question_goes_the_way_the_wallet_is_set_and_no_way_when_unset() -> std::io::Result<()> {
        let stand = Stand::new("route", Some("999.0.0"))?;
        let ctx = stand.session();
        // locked, or the route is not chosen yet
        assert!(!stand.tick(&ctx, true, None));
        assert_eq!(stand.asked(), 0);
        // nothing was spent: the same session asks as soon as the route is known
        assert!(!stand.dir.join("last-attempt").exists());
        assert!(stand.tick(&ctx, true, TOR));
        assert_eq!(stand.routes(), [false]);
        assert_eq!(notice(&stand.dir, true, "0.5.4A"), "999.0.0");

        let stand = Stand::new("route-direct", Some("999.0.0"))?;
        let ctx = stand.session();
        assert!(!stand.tick(&ctx, false, DIRECT));
        assert!(stand.tick(&ctx, true, DIRECT));
        assert!(!stand.tick(&ctx, true, DIRECT));
        assert_eq!(stand.routes(), [true]);
        assert_eq!(notice(&stand.dir, true, "0.5.4A"), "999.0.0");
        Ok(())
    }

    /// A wallet set to Tor is asked through Tor alone: the helper gets the
    /// order that has no direct form, and a route that changed since the
    /// question was started is not followed.
    #[test]
    fn the_helper_is_told_direct_only_for_a_direct_route() {
        let words = |direct| {
            helper_order(Path::new("state"), Path::new("bridges"), direct)
                .iter()
                .map(|word| word.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(words(false), ["latest-stable-release", "state", "bridges"]);
        assert_eq!(words(true), ["latest-stable-release", "state", "bridges", "direct"]);
        let tor: Arc<str> = Arc::from("");
        assert!(same_route(Some(&(false, tor.clone())), false));
        assert!(same_route(Some(&(true, tor.clone())), true));
        assert!(!same_route(Some(&(true, tor.clone())), false), "started for Tor, asked directly");
        assert!(!same_route(Some(&(false, tor)), true));
        assert!(!same_route(None, false) && !same_route(None, true));
    }

    #[test]
    fn only_a_newer_version_is_announced() -> std::io::Result<()> {
        for (reply, current, shown) in [
            ("0.5.5", "0.5.4A", "0.5.5"),
            ("0.5.4B", "0.5.4A", "0.5.4B"),
            ("0.5.4A", "0.5.4A", ""),
            ("0.5.4", "0.5.4A", ""),
            ("0.4.9Z", "0.5.4A", ""),
        ] {
            let stand = Stand::new("newer", Some(reply))?;
            assert!(stand.tick(&stand.session(), true, TOR));
            assert_eq!(stand.asked(), 1);
            assert_eq!(notice(&stand.dir, true, current), shown, "{reply} over {current}");
            let link = release_link(&notice(&stand.dir, true, current), current);
            let page = if shown.is_empty() { current } else { shown };
            assert_eq!(link, Some(format!("{RELEASE_PAGE}{page}")));
        }
        Ok(())
    }

    #[test]
    fn a_malformed_answer_is_neither_kept_nor_shown() -> std::io::Result<()> {
        for reply in [
            "",
            "v9.9.9",
            "9.9.9\n",
            "9.9.9 ",
            "9.9.9-beta",
            "9.9.9/../../evil",
            "9.9.9?next=https://example.org",
            "<html>9.9.9</html>",
            "99999999999.0.0",
            "9.9.9AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "９.９.９",
        ] {
            let stand = Stand::new("malformed", Some(reply))?;
            assert!(stand.tick(&stand.session(), true, TOR));
            assert_eq!(stand.asked(), 1);
            assert!(!stand.dir.join("latest").exists(), "{reply:?} was kept");
            assert!(!accept(&stand.dir, reply));
            assert_eq!(notice(&stand.dir, true, "0.5.4A"), "", "{reply:?} was shown");
            // the same text put into the file by other means is not shown either
            fs::write(stand.dir.join("latest"), reply)?;
            assert_eq!(notice(&stand.dir, true, "0.5.4A"), "", "{reply:?} was shown from disk");
        }
        // no answer at all
        let stand = Stand::new("silent", None)?;
        assert!(stand.tick(&stand.session(), true, TOR));
        assert!(!stand.dir.join("latest").exists());
        Ok(())
    }

    #[test]
    fn restart_keeps_dismissal_of_only_that_release_and_poll_interval() -> std::io::Result<()> {
        let dir =
            std::env::temp_dir().join(format!("grinsight-version-check-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let result = (|| -> std::io::Result<()> {
            // With no saved choice the check is on
            assert!(allowed(&dir) && due(&dir, SystemTime::now()));
            assert!(!allowed_by_default(&dir, false));
            save_choice(&dir, false)?;
            assert!(!allowed(&dir) && !claim_check(&dir)?);
            assert!(!dir.join("last-attempt").exists());
            assert!(!visible(&dir, "0.4.7A", "0.4.7A"));
            fs::write(dir.join("dismissed-0.4.8"), [])?;
            assert!(!visible(&dir, "0.4.8", "0.4.7A"));
            assert!(visible(&dir, "0.4.9", "0.4.7A"));
            save_choice(&dir, true)?;
            assert!(allowed_by_default(&dir, false));
            assert!(claim_check(&dir)?);
            assert!(!claim_check(&dir)?);
            let modified = fs::metadata(dir.join("last-attempt"))?.modified()?;
            assert!(!due(&dir, modified));
            assert!(due(&dir, modified + PERIOD));
            fs::remove_file(dir.join("preference"))?;
            assert!(allowed(&dir));
            assert!(!allowed_by_default(&dir, false));
            // the switched-off mark of an older version keeps the check off
            fs::write(dir.join("disabled"), [])?;
            assert!(!allowed(&dir));
            fs::write(dir.join("preference"), "maybe")?;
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
