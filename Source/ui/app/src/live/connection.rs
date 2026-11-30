//! The connection check uses its own Tor state, with no wallet profile,
//! transaction, contact, or relay key passed to the helper.
use super::{tor_file, with};
use crate::tor::{self, Mode};
use crate::ui::{App, ConnectionCheck, ConnectionStage};
use crate::{fill, release_news, tr};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Attempt {
    mode: Mode,
    seconds: u64,
}

fn plan(saved: Option<Mode>, blocked: bool, bridges_available: bool) -> VecDeque<Attempt> {
    let attempt = |mode, seconds| Attempt { mode, seconds };
    if saved == Some(Mode::Own) {
        return [attempt(Mode::Own, 90)].into();
    }
    let mut ways = VecDeque::new();
    if let Some(mode) = saved.filter(|m| *m != Mode::Direct || !blocked) {
        if mode == Mode::Direct || bridges_available {
            ways.push_back(attempt(mode, 90));
        }
    }
    for way in [
        attempt(Mode::Direct, 60),
        attempt(Mode::Obfs4, 90),
        attempt(Mode::Snowflake, 180),
    ] {
        if ways.iter().any(|saved| saved.mode == way.mode) {
            continue;
        }
        if (way.mode == Mode::Direct && !blocked) || (way.mode != Mode::Direct && bridges_available) {
            ways.push_back(way);
        }
    }
    ways
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Direct => tr("Tor without bridges", "Tor без мостов"),
        Mode::Obfs4 => tr("obfs4 bridges", "мосты obfs4"),
        Mode::Snowflake => "Snowflake",
        Mode::Own => tr("your bridges", "ваши мосты"),
    }
}

struct Probe {
    attempt: Attempt,
    began: Instant,
    cancelled: Arc<AtomicBool>,
    reply: mpsc::Receiver<bool>,
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct Check {
    helper: PathBuf,
    scratch: PathBuf,
    own: String,
    remaining: VecDeque<Attempt>,
    probing: Option<Probe>,
    stopped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Waiting,
    ReachedGitHub(Mode),
    NoReply,
    SetupError,
}

#[derive(Default)]
struct State {
    check: Option<Check>,
    outcome: Option<Outcome>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn preference_path() -> Option<PathBuf> {
    with(|f| f.network_settings.path.clone())
}

fn blocked(path: &Path) -> io::Result<Option<bool>> {
    Ok(crate::read_ui_preferences(path)?
        .get("tor_blocked")
        .and_then(|value| match value.as_str() {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        }))
}

fn remember_blocked(path: &Path, value: bool) -> io::Result<()> {
    let _lock = crate::lock_ui_preferences(path)?;
    let mut saved = crate::read_ui_preferences(path)?;
    saved.insert("tor_blocked", if value { "on" } else { "off" }.into());
    let directory = crate::replace_ui_preferences(path, saved)?;
    crate::sync_settings_directory(&directory)
}

fn helper() -> Option<PathBuf> {
    let path = with(|f| {
        f.base_args.windows(2)
            .find_map(|pair| match pair {
                [flag, path] if flag == "--chain" => Some(PathBuf::from(path)),
                _ => None,
            })
    })?;
    (path.is_absolute() && path.is_file()).then_some(path)
}

fn bridge_choice() -> Option<(Mode, String)> {
    tor_file().filter(|path| path.is_file()).map(|path| tor::load(&path))
}

pub(super) fn available() -> bool {
    helper().is_some() && preference_path().is_some()
}

fn start_probe(helper: PathBuf, scratch: &Path, attempt: Attempt, own: &str) -> io::Result<Probe> {
    // The process environment has no writable system temp on some Android
    // devices. Use a unique folder beside the settings, outside the profile.
    let state = tempfile::Builder::new().prefix("grinsight-connect-").tempdir_in(scratch)?;
    let bridges = state.path().join(tor::FILE);
    tor::save(&bridges, attempt.mode, own)?
        .map_err(|_| io::Error::other("invalid Tor bridge settings"))?;
    let (send, reply) = mpsc::sync_channel(1);
    let began = Instant::now();
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker = cancelled.clone();
    std::thread::Builder::new().name("connection-check".into()).spawn(move || {
        let reply = release_news::query_through_tor(
            &helper,
            state.path(),
            &bridges,
            Duration::from_secs(attempt.seconds),
            || !worker.load(Ordering::Acquire),
        );
        let _ = send.send(reply.is_some());
    })?;
    Ok(Probe { attempt, began, cancelled, reply })
}

fn start_next(state: &mut State) {
    let Some(check) = &mut state.check else { return };
    while let Some(attempt) = check.remaining.pop_front() {
        match start_probe(check.helper.clone(), &check.scratch, attempt, &check.own) {
            Ok(probe) => {
                check.probing = Some(probe);
                state.outcome = None;
                return;
            }
            Err(_) => state.outcome = Some(Outcome::SetupError),
        }
    }
    state.check = None;
    state.outcome.get_or_insert(Outcome::NoReply);
}

pub(super) fn begin(app: &App) {
    if !available() {
        return;
    }
    let running = STATE.with(|state| state.borrow().check.is_some());
    if running {
        return;
    }
    let check = app.global::<ConnectionCheck>();
    check.set_open(true);
    check.set_error("".into());
    match preference_path().as_deref().map(blocked) {
        Some(Ok(Some(value))) => run(app, value),
        Some(Ok(None)) => {
            STATE.with(|state| state.borrow_mut().outcome = Some(Outcome::Waiting));
            show(app);
        }
        _ => {
            STATE.with(|state| state.borrow_mut().outcome = Some(Outcome::Waiting));
            show_error(app);
            show(app);
        }
    }
}

fn choose(app: &App, value: bool, start: bool) {
    let saved = preference_path().is_some_and(|path| remember_blocked(&path, value).is_ok());
    if !saved {
        show_error(app);
        return;
    }
    let check = app.global::<ConnectionCheck>();
    check.set_error("".into());
    check.set_blocked(value);
    if start {
        run(app, value);
    }
}

fn show_error(app: &App) {
    app.global::<ConnectionCheck>().set_error(tr(
        "The connection preference could not be saved.",
        "Не удалось сохранить настройку подключения.",
    ).into());
}

fn run(app: &App, blocked: bool) {
    let (Some(helper), Some(preferences)) = (helper(), preference_path()) else { return };
    let scratch = crate::settings_directory(&preferences).to_path_buf();
    let choice = bridge_choice();
    let remaining = plan(choice.as_ref().map(|(mode, _)| *mode), blocked, with(|f| f.tor_program));
    let own = choice.map(|(_, lines)| lines).unwrap_or_default();
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.outcome = remaining.is_empty().then_some(Outcome::SetupError);
        state.check = Some(Check { helper, scratch, own, remaining, probing: None, stopped: false });
        start_next(&mut state);
    });
    show(app);
}

fn skip(app: &App) {
    STATE.with(|state| {
        let state = state.borrow();
        if let Some(probe) = state.check.as_ref().and_then(|check| check.probing.as_ref()) {
            probe.cancelled.store(true, Ordering::Release);
        }
    });
    show(app);
}

pub(super) fn stop(app: &App) {
    leave();
    app.global::<ConnectionCheck>().set_open(false);
    show(app);
}

pub(super) fn leave() {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if let Some(check) = &mut state.check {
            check.remaining.clear();
            check.stopped = true;
            if let Some(probe) = &check.probing {
                probe.cancelled.store(true, Ordering::Release);
            }
        }
        state.outcome = None;
    });
}

pub(super) fn tick(app: &App) {
    let changed = STATE.with(|state| advance(&mut state.borrow_mut()));
    if changed {
        show(app);
    }
}

fn advance(state: &mut State) -> bool {
    let Some(check) = &mut state.check else { return false };
    let Some(probe) = &check.probing else { return false };
    let reached = match probe.reply.try_recv() {
        Ok(reached) => reached && !probe.cancelled.load(Ordering::Acquire),
        Err(mpsc::TryRecvError::Empty) => return true,
        Err(mpsc::TryRecvError::Disconnected) => false,
    };
    if check.stopped {
        state.check = None;
    } else if reached {
        state.outcome = Some(Outcome::ReachedGitHub(probe.attempt.mode));
        state.check = None;
    } else {
        check.probing = None;
        start_next(state);
    }
    true
}

pub(super) fn show(app: &App) {
    let global = app.global::<ConnectionCheck>();
    STATE.with(|state| {
        let state = state.borrow();
        if let Some(probe) = state.check.as_ref().and_then(|check| check.probing.as_ref()) {
            let elapsed = probe.began.elapsed().min(Duration::from_secs(probe.attempt.seconds));
            global.set_stage(ConnectionStage::Running);
            global.set_progress(elapsed.div_duration_f32(Duration::from_secs(probe.attempt.seconds)));
            global.set_attempt(fill(tr("Trying: {}", "Пробуем: {}"), &[mode_name(probe.attempt.mode)]).into());
            global.set_elapsed(fill(tr("{} s of {} s", "{} с из {} с"), &[&elapsed.as_secs().to_string(), &probe.attempt.seconds.to_string()]).into());
            global.set_skipping(probe.cancelled.load(Ordering::Acquire));
        } else {
            global.set_stage(match state.outcome {
                Some(Outcome::Waiting) => ConnectionStage::Question,
                Some(Outcome::ReachedGitHub(mode)) => {
                    global.set_result(fill(
                        tr("GitHub replied through {}. Grin nodes and Nostr relays are still unverified.",
                           "GitHub ответил через {}. Узлы Grin и релеи Nostr ещё не проверены."),
                        &[mode_name(mode)],
                    ).into());
                    ConnectionStage::Result
                }
                Some(Outcome::NoReply) => {
                    global.set_result(tr(
                        "No attempt received a reply from GitHub through Tor.",
                        "Ни при одной попытке GitHub не ответил через Tor.",
                    ).into());
                    ConnectionStage::Result
                }
                Some(Outcome::SetupError) => {
                    global.set_result(tr("The connection check could not start.", "Не удалось запустить проверку подключения.").into());
                    ConnectionStage::Result
                }
                None => ConnectionStage::Idle,
            });
        }
    });
}

pub(super) fn wire(app: &App) {
    let check = app.global::<ConnectionCheck>();
    check.set_available(available());
    check.set_blocked(preference_path().as_deref().and_then(|path| blocked(path).ok().flatten()).unwrap_or(false));
    let weak = app.as_weak();
    check.on_begin(move || {
        if let Some(app) = weak.upgrade() { begin(&app); }
    });
    let weak = app.as_weak();
    check.on_choose(move |value, start| {
        if let Some(app) = weak.upgrade() { choose(&app, value, start); }
    });
    let weak = app.as_weak();
    check.on_skip(move || {
        if let Some(app) = weak.upgrade() { skip(&app); }
    });
    let weak = app.as_weak();
    check.on_stop(move || {
        if let Some(app) = weak.upgrade() { stop(&app); }
    });
    let weak = app.as_weak();
    check.on_open_bridges(move || {
        if let Some(app) = weak.upgrade() {
            let mode = STATE.with(|state| match state.borrow().outcome {
                Some(Outcome::ReachedGitHub(mode)) => mode,
                _ => Mode::Own,
            });
            stop(&app);
            app.invoke_open_tor();
            app.set_tor_mode(mode.index());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_order_prioritizes_saved_then_tries_the_remaining_ways() {
        let sequence = |saved, blocked, available| plan(saved, blocked, available)
            .into_iter().map(|way| (way.mode, way.seconds)).collect::<Vec<_>>();
        assert_eq!(sequence(None, false, true), [(Mode::Direct, 60), (Mode::Obfs4, 90), (Mode::Snowflake, 180)]);
        assert_eq!(sequence(None, true, true), [(Mode::Obfs4, 90), (Mode::Snowflake, 180)]);
        assert_eq!(sequence(Some(Mode::Snowflake), false, true), [(Mode::Snowflake, 90), (Mode::Direct, 60), (Mode::Obfs4, 90)]);
        assert_eq!(sequence(Some(Mode::Direct), false, true), [(Mode::Direct, 90), (Mode::Obfs4, 90), (Mode::Snowflake, 180)]);
        assert_eq!(sequence(Some(Mode::Direct), true, true), [(Mode::Obfs4, 90), (Mode::Snowflake, 180)]);
        assert_eq!(sequence(Some(Mode::Own), false, true), [(Mode::Own, 90)]);
        assert_eq!(sequence(None, false, false), [(Mode::Direct, 60)]);
        assert!(sequence(None, true, false).is_empty());
    }

    #[test]
    fn setting_the_answer_keeps_existing_permissions_and_other_preferences() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("ui.txt");
        std::fs::write(&path, "tor=on\ndirect=off\nnostr=on\nlang=ru\n")?;
        assert_eq!(blocked(&path)?, None);
        remember_blocked(&path, true)?;
        assert_eq!(blocked(&path)?, Some(true));
        remember_blocked(&path, false)?;
        assert_eq!(blocked(&path)?, Some(false));
        let expected = crate::parse_ui_preferences("tor=on\ndirect=off\nnostr=on\nlang=ru\ntor_blocked=off\n");
        assert_eq!(crate::read_ui_preferences(&path)?, expected);
        Ok(())
    }

    #[test]
    fn the_reply_only_counts_if_the_attempt_was_not_skipped_or_stopped() -> crate::checked::TestResult {
        use crate::checked::Checked;
        for (cancelled, stopped, expected) in [
            (false, false, Some(Outcome::ReachedGitHub(Mode::Obfs4))),
            (true, false, Some(Outcome::NoReply)),
            (true, true, None),
        ] {
            let (send, reply) = mpsc::sync_channel(1);
            let mut state = State { check: Some(Check {
                helper: PathBuf::new(),
                scratch: PathBuf::new(),
                own: String::new(),
                remaining: VecDeque::new(),
                probing: Some(Probe {
                    attempt: Attempt { mode: Mode::Obfs4, seconds: 90 },
                    began: Instant::now(),
                    cancelled: Arc::new(AtomicBool::new(cancelled)),
                    reply,
                }),
                stopped,
            }), outcome: None };
            assert!(advance(&mut state));
            assert!(state.check.is_some(), "wait until the worker finishes");
            send.send(true).checked()?;
            assert!(advance(&mut state));
            assert!(state.check.is_none());
            assert_eq!(state.outcome, expected);
        }
        Ok(())
    }
}
