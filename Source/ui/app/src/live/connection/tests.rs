#[cfg(feature = "layout-audit")]
#[test]
fn center_session_mask_paused_mail_and_relay_retry() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{BearTransport, Files, Glaux, Theme, ThemeName};
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
    let case = "live::connection::tests::center_session_mask_paused_mail_and_relay_retry";
    if !crate::package01_tests::in_layout_test_process(case)? { return Ok(()); }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<Theme>().set_name(ThemeName::Instrument);
    app.set_live(true);
    app.set_page(1);
    crate::live::glaux::wire(&app);
    bear_transport::wire(&app);
    let check = app.global::<ConnectionCheck>();
    check.set_available(true);
    check.set_managed(true);
    check.set_uses_tor(true);
    check.set_route_profile(0);
    check.set_glaux_paused(true);
    check.set_center_open(true);
    app.show()?;
    window.set_size(slint::PhysicalSize::new(1280, 850));
    let paint = || {
        slint::platform::update_timers_and_animations();
        let mut pixels = vec![PremultipliedRgbaColor::default(); 1280 * 850];
        window.request_redraw();
        window.draw_if_needed(|renderer| { renderer.render(&mut pixels, 1280); });
    };
    let button = |label: &str| ElementHandle::find_by_accessible_label(&app, label)
        .find(|element| matches!(element.accessible_role(), Some(AccessibleRole::Button | AccessibleRole::RadioButton)))
        .ok_or_else(|| format!("missing button: {label}"));
    paint();
    button("Hide addresses")?.invoke_accessible_default_action();
    paint();
    assert!(check.get_masked());
    let files = app.global::<Files>();
    files.set_export_kind("network".into());
    files.set_export_note("old location".into());
    button("GlauxMail Paused by profile")?.invoke_accessible_default_action();
    paint();
    assert_eq!(app.get_sheet(), 18);
    assert!(!check.get_center_open() && check.get_glaux_paused());
    assert!(files.get_export_kind().is_empty() && files.get_export_note().is_empty());
    app.global::<Glaux>().set_known(true);
    paint();
    button("Allow GlauxMail outside Tor")?;
    check.set_route_profile(1);
    paint();
    button("Allow GlauxMail outside Tor")?;
    check.set_pending(true);
    paint();
    assert!(button("Allow GlauxMail outside Tor").is_err());
    check.set_pending(false);
    app.set_sheet(0);
    app.set_page(4);
    paint();
    app.set_page(1);
    paint();
    check.set_center_open(true);
    paint();
    button("Show addresses")?;
    button("Nostr relays")?.invoke_accessible_default_action();
    app.set_nostr_on(false);
    paint();
    assert_eq!(button("Check relays")?.accessible_enabled(), Some(false));
    assert!(ElementHandle::find_by_accessible_label(&app, "Switch Nostr on to check relays.").next().is_some());
    let view = app.global::<BearTransport>();
    view.invoke_measure();
    assert!(!view.get_measuring() && view.get_result().is_empty());
    app.set_nostr_on(true);
    route_error(&app, "nostr");
    paint();
    assert!(ElementHandle::find_by_accessible_label(&app, &format!("!  {}", check.get_error())).next().is_some());
    begin_route_change(&app);
    assert!(check.get_error().is_empty() && check.get_error_target().is_empty());
    check.set_busy(false);
    paint();
    assert_eq!(button("Check relays")?.accessible_enabled(), Some(true));
    app.set_page(0);
    paint();
    assert!(!check.get_masked());
    app.hide()?;
    Ok(())
}

/// 0.5.2: the owner pastes a WebTunnel line taken from a web page; a
/// background check that ends meanwhile does not cover the editor.
#[test]
fn a_background_result_waits_behind_the_bridge_editor() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    let check = app.global::<ConnectionCheck>();
    app.set_sheet(12);
    surface(&app, true);
    assert!(!check.get_open() && check.get_return_after_bridges());
    app.set_sheet(0);
    check.set_return_after_bridges(false);
    surface(&app, true);
    assert!(check.get_open() && !check.get_return_after_bridges());
    surface(&app, false);
    assert!(!check.get_open());
    Ok(())
}

use super::*;
use crate::checked::{Checked, TestResult};

fn consent_status(revision: u64) -> TestResult<HostStatus> {
    HostStatus::read(&json!({
        "way":"tor", "network":"test", "revision":revision,
        "nostr_enabled":true, "probe_relays":["wss://example.org/"],
        "sync_over_tor":true, "route_profile":0, "glaux_paused":true
    })).checked()
}

struct Requests(mpsc::Sender<Vec<u8>>);
impl Write for Requests {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.send(bytes.to_vec()).map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

#[test]
fn address_setup_persists_only_an_explicit_immediate_start() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{Device, Onboarding};
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    for phone in [false, true] {
        for scenario in ["default", "wait", "all", "custom", "bridges", "no-plain", "second", "paused"] {
            let app = App::new()?;
            app.global::<Device>().set_phone(phone);
            let paused = scenario == "paused";
            let status = HostStatus::read(&json!({
                "way":"pending","network":"test","revision":7,"nostr_enabled":true,
                "probe_relays":["wss://example.org/"], "asked":paused,
                "route_profile":if paused { 2 } else { 0 },"nostr_direct":paused
            })).checked()?;
            wire(&app, Some(status.clone()));
            let check = app.global::<ConnectionCheck>();
            let wizard = app.global::<Onboarding>();
            wizard.set_pending(!matches!(scenario, "paused" | "second"));
            match scenario {
                "wait" => wizard.set_sync_now(false),
                "all" => wizard.set_mode(0),
                "custom" => wizard.set_mode(2),
                "bridges" => { wizard.set_bridges(true); check.set_blocked(true); }
                "no-plain" => check.set_try_direct(false),
                _ => {}
            }
            let (reader, _replies) = io::pipe()?;
            let (writes, sent) = mpsc::channel();
            let host = fly_host_link::Client::start(Box::new(reader), Box::new(Requests(writes)), Box::new(|_| {}));
            with(|f| f.client = Some(host.clone()));
            unlocked(&app, status);
            // answered in the first-start window: the login page does not ask again while the answer is saved
            assert_eq!(check.get_question(), scenario == "second", "{scenario}");
            assert!(paused || check.get_asking());
            if paused || scenario == "second" {
                assert_eq!(Arc::strong_count(&host), 2, "no implicit direct access");
                if paused {
                    assert!(check.get_can_resume_direct_sync() && check.get_offer_address_start());
                    check.invoke_resume_direct_sync();
                } else {
                    check.invoke_automatic(true);
                    assert!(check.get_offer_address_start());
                    check.invoke_sync_during_check(true);
                    assert!(check.get_busy() && check.get_question(), "an answer given here stays on screen");
                }
            }
            if scenario == "default" {
                // a refused answer brings the question back
                check.set_busy(false);
                assert!(check.get_question());
            }
            let request: Value = serde_json::from_slice(&sent.recv_timeout(Duration::from_secs(5))?)?;
            let params = request.get("params").checked()?;
            assert_eq!(params.get("expected_revision"), Some(&json!(7)));
            assert_eq!(params.get("expected_way"), Some(&json!("pending")));
            if matches!(scenario, "default" | "paused" | "second") {
                let mut expected = address_start_params();
                let fields = expected.as_object_mut().checked()?;
                fields.insert("expected_revision".into(), json!(7));
                fields.insert("expected_way".into(), json!("pending"));
                assert_eq!(params, &expected, "{scenario}");
            } else {
                assert_eq!(params.get("action"), Some(&json!("checking")), "{scenario}");
                assert_eq!(params.get("temporary_sync"), Some(&json!(!matches!(scenario, "wait" | "all"))));
                assert_eq!(params.get("sync_over_tor"), Some(&json!(scenario == "all")));
            }
            with(|f| f.client = None);
        }
    }
    Ok(())
}

#[test]
fn unconfirmed_direct_routes_never_reach_the_host() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{Glaux, Marketplace};
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    app.set_page(1);
    wire(&app, Some(consent_status(7)?));
    crate::live::marketplace::wire(&app);
    let check = app.global::<ConnectionCheck>();
    let market = app.global::<Marketplace>();
    market.set_board_available(true);
    market.set_exchange_available(true);
    market.set_board_enabled(true);
    market.set_exchange_enabled(true);

    // Keep the reply end open. Any dispatched RPC retains a client until it
    // gets a reply, even if its worker has not reached the writer yet.
    let exercise = |invoke: &dyn Fn(bool), method: &str, action: &str| -> Result<(), Box<dyn std::error::Error>> {
        let (reader, _replies) = io::pipe()?;
        let (writes, sent) = mpsc::channel();
        let host = fly_host_link::Client::start(Box::new(reader), Box::new(Requests(writes)), Box::new(|_| {}));
        with(|f| f.client = Some(host.clone()));
        invoke(false);
        assert_eq!(Arc::strong_count(&host), 2, "unexpected worker for {method} {action}");
        assert!(matches!(sent.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert!(!check.get_busy() && !market.get_board_requesting() && !market.get_exchange_requesting());
        assert!(check.get_sync_over_tor(), "rejected switch must restore the saved route");

        // The same callback with consent must really reach the host.
        invoke(true);
        let request: Value = serde_json::from_slice(&sent.recv_timeout(Duration::from_secs(5))?)?;
        assert_eq!(request.get("method").and_then(Value::as_str), Some(method));
        let params = request.get("params").checked()?;
        assert_eq!(params.get("confirmed"), Some(&json!(true)));
        if method == "host.connection" {
            if matches!(action, "board_route" | "exchange_route") {
                assert_eq!(params["action"], "services");
                assert_eq!(params[action], "direct");
            } else {
                assert_eq!(params.get("action").and_then(Value::as_str), Some(action));
            }
            assert_eq!(params.get("expected_revision"), Some(&json!(7)));
        } else {
            assert_eq!(params.get(action), Some(&json!(true)));
        }
        with(|f| f.client = None);
        check.set_busy(false);
        market.set_board_requesting(false);
        market.set_exchange_requesting(false);
        Ok(())
    };
    for id in [0, 2] {
        exercise(&|ok| check.invoke_set_route_profile(id, ok), "host.connection", "route_profile")?;
    }
    for (id, route) in [(5, "board_route"), (2, "exchange_route")] {
        exercise(&|ok| check.invoke_set_module_route(id, true, ok), "host.connection", route)?;
    }
    exercise(&|ok| check.invoke_set_nostr_direct(true, ok), "host.connection", "nostr_route")?;
    check.set_sync_over_tor(false);
    exercise(&|ok| check.invoke_set_sync_over_tor(false, ok), "host.connection", "sync_over_tor")?;
    exercise(&|ok| market.invoke_configure("board-direct-only".into(), true, ok), "host.board.configure", "direct_only")?;
    exercise(&|ok| market.invoke_configure("exchange-direct-only".into(), true, ok), "host.exchange.configure", "direct_only")?;
    market.set_exchange_enabled(false);
    check.set_exchange_wants_direct(true);
    exercise(&|ok| market.invoke_configure("exchange-enable-direct".into(), true, ok), "host.exchange.configure", "direct_allowed")?;
    app.set_sheet(18);
    app.global::<Glaux>().set_known(true);
    for profile in [1, 0] {
        check.set_route_profile(profile);
        exercise(&|ok| check.invoke_resume_glaux(ok), "host.connection", "glaux_resume")?;
    }
    crate::live::glaux::wire(&app);
    app.set_sheet(16);
    let mail = app.global::<Glaux>();
    mail.set_known(true);
    mail.set_configured_enabled(true);
    mail.set_route("i2p".into());
    let (reader, _replies) = io::pipe()?;
    let (writes, sent) = mpsc::channel();
    let host = fly_host_link::Client::start(Box::new(reader), Box::new(Requests(writes)), Box::new(|_| {}));
    with(|f| f.client = Some(host.clone()));
    for (enabled, route) in [(true, "i2p"), (false, "direct")] {
        mail.invoke_configure(enabled, "".into(), "".into(), route.into());
        assert_eq!(Arc::strong_count(&host), 2);
    }
    mail.invoke_configure(false, "".into(), "".into(), "i2p".into());
    let request: Value = serde_json::from_slice(&sent.recv_timeout(Duration::from_secs(5))?)?;
    assert_eq!(request["method"], "host.glaux.configure");
    assert_eq!(request["params"]["enabled"], false);
    assert_eq!(request["params"]["route"], "i2p");
    with(|f| f.client = None);
    Ok(())
}

#[test]
fn main_window_review_expires_on_revision_change_or_lock() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    app.set_page(1);
    wire(&app, Some(consent_status(7)?));
    let check = app.global::<ConnectionCheck>();
    check.invoke_choose_nostr(true);
    assert!(check.get_review_current());
    update(&app, consent_status(7)?);
    assert!(check.get_review_current(), "ordinary refresh must preserve the question");
    update(&app, consent_status(8)?);
    assert!(!check.get_reviewing());
    assert_eq!(check.get_route_revision(), "8");
    check.invoke_choose_module(5, true);
    assert!(check.get_review_current());
    leave(Some(&app));
    assert!(!check.get_reviewing());
    Ok(())
}

const WEBTUNNEL: &str = "webtunnel [2001:db8::1]:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 url=https://example.org/bridge ver=0.0.1";

#[test]
fn name_lookup_reserves_the_folder_and_keeps_saved_bridges() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path().join("profile");
    let bridge_file = tor::file(&profile).checked()?;
    tor::save(&bridge_file, Mode::WebTunnel, WEBTUNNEL)?.checked()?;
    let helper = dir.path().join("node");
    std::fs::write(&helper, [])?;
    with(|f| {
        f.profile = Some(profile);
        f.base_args = vec!["--chain".into(), helper.to_string_lossy().into_owned()];
        f.network_settings.path = Some(dir.path().join("ui.txt"));
    });
    let first = nip05_prepare()?;
    assert_eq!(std::fs::read(&first.file)?, std::fs::read(&bridge_file)?);
    tor::save(&bridge_file, Mode::Direct, "")?.checked()?;
    assert!(nip05_prepare().is_err());
    assert!(std::fs::read_to_string(&first.file)?.contains(WEBTUNNEL));
    leave(None);
    assert!(first.cancelled.load(Ordering::Acquire));
    assert!(!lookup_token().load(Ordering::Acquire));
    drop(first);
    assert_eq!(std::fs::read(nip05_prepare()?.file)?, Vec::<u8>::new());
    std::fs::write(&bridge_file, b"# GrinSight: webtunnel\n")?;
    assert!(nip05_prepare().is_err());
    std::fs::write(&bridge_file, [0xff])?;
    assert!(nip05_prepare().is_err());
    Ok(())
}

#[test]
fn a_background_webtunnel_failure_is_private_and_visible() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let scratch = dir.path().to_path_buf();
    let lease = reserve_helper(&scratch, "webtunnel.lock")?;
    assert!(reserve_helper(&scratch, "webtunnel.lock").is_err());
    drop(lease);
    let worker = std::thread::spawn(move || {
        ask_webtunnel(&scratch.join("absent"), &scratch, Some((Mode::WebTunnel, WEBTUNNEL)), None, &AtomicBool::new(false))
    });
    assert_eq!(worker.join().map_err(|_| "worker failed")?, Err("could not start helper"));
    let report = std::fs::read_to_string(dir.path().join("connection-check").join("webtunnel-last.txt"))?;
    assert!(report.contains(" · tor · could not start helper"));
    assert!(!report.contains("example.org"));
    assert!(!bridge_failure(WEBTUNNEL).contains("example.org"));
    Ok(())
}

#[test]
fn fetching_bridges_preserves_edits_and_other_modes() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    app.set_sheet(12);
    app.set_tor_mode(Mode::WebTunnel.index());
    app.set_tor_own_text("webtunnel draft".into());
    fill_editor(&app, true, WEBTUNNEL.into());
    assert_eq!(app.get_tor_own_text().as_str(), "webtunnel draft");
    app.set_tor_own_text("".into());
    app.set_tor_mode(Mode::Own.index());
    fill_editor(&app, true, WEBTUNNEL.into());
    assert!(app.get_tor_own_text().is_empty());
    assert_eq!(app.get_tor_mode(), Mode::Own.index());
    app.set_tor_mode(Mode::WebTunnel.index());
    fill_editor(&app, false, WEBTUNNEL.into());
    assert!(app.get_tor_own_text().is_empty());
    fill_editor(&app, true, WEBTUNNEL.into());
    assert_eq!(app.get_tor_own_text().as_str(), WEBTUNNEL);
    Ok(())
}

#[test]
fn center_checks_the_selected_webtunnel_and_never_overwrites_it_with_the_reserve() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join("connection-check"))?;
    std::fs::write(webtunnel_cache(dir.path()), format!("{WEBTUNNEL}\ncountry=de\n"))?;
    with(|f| f.network_settings.path = Some(dir.path().join("ui.txt")));
    bear_transport::wire(&app);
    let view = app.global::<crate::ui::BearTransport>();
    let second = WEBTUNNEL.replace("::1", "::2").replace("/bridge", "/second");
    let both = format!("{WEBTUNNEL}\n{second}");
    let mode = Mode::WebTunnel.index();
    view.set_mode(mode);
    view.set_own("webtunnel bad".into());
    assert!(!view.invoke_finish_edit());
    view.set_own(both.clone().into());
    assert!(view.invoke_finish_edit());
    view.set_priority(0);
    view.invoke_choose_bridge(1);
    assert_eq!(view.get_priority(), -1);
    view.invoke_load_bridges();
    assert_eq!(view.get_only(), 1);
    assert_eq!(view.get_own().as_str(), both);
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = calls.clone();
    app.on_save_tor(move |method, text| received.borrow_mut().push((method, text.to_string())));
    assert!(calls.borrow().is_empty());
    view.invoke_apply_bridges(mode, view.get_own());
    assert_eq!(calls.borrow().as_slice(), &[(mode, second)]);
    view.invoke_choose_bridge(1);
    assert_eq!(view.get_only(), -1);
    view.invoke_apply_bridges(mode, view.get_own());
    assert_eq!(calls.borrow().last(), Some(&(mode, both)));
    Ok(())
}

#[test]
fn single_bridge_and_reserve_request_have_independent_deadlines() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    bear_transport::wire(&app);
    let check = app.global::<ConnectionCheck>();
    let view = app.global::<crate::ui::BearTransport>();
    let download = download_started(true);
    asking_webtunnel(&app);
    let timer = BridgeTimer::new(Duration::from_secs(182));
    let token = timer.cancelled.clone();
    let end = timer.began + timer.limit;
    STATE.with(|s| s.borrow_mut().bridge_timer = Some(timer));
    view.set_testing(0);
    tick_bridges(&app, end - Duration::from_secs(1));
    assert!(view.get_timing().contains("181") && check.get_webtunnel_busy());
    tick_bridges(&app, end);
    assert!(view.get_testing() < 0 && token.load(Ordering::Acquire));
    assert!(check.get_webtunnel_busy() && !download.load(Ordering::Acquire));
    tick_bridges(&app, end + Duration::from_secs(100));
    assert!(!check.get_webtunnel_busy() && download.load(Ordering::Acquire));
    let timer = BridgeTimer::new(Duration::from_secs(182));
    let token = timer.cancelled.clone();
    STATE.with(|s| s.borrow_mut().bridge_timer = Some(timer));
    view.set_testing(0);
    view.invoke_cancel_bridge();
    assert!(view.get_testing() < 0 && token.load(Ordering::Acquire));
    Ok(())
}

#[test]
fn webtunnel_reserve_fills_retry_without_replacing_manual_lines() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    let dir = tempfile::tempdir()?;
    let scratch = dir.path();
    let cache = webtunnel_cache(scratch);
    std::fs::create_dir_all(scratch.join("connection-check"))?;
    std::fs::write(&cache, format!("{WEBTUNNEL}\ncountry=de\n"))?;
    with(|f| {
        f.profile = Some(scratch.join("profile"));
        f.network_settings.path = Some(scratch.join("ui.txt"));
    });
    wire(&app, Some(HostStatus::read(&json!({"way":"pending","network":"test","nostr_enabled":false})).checked()?));
    super::super::wire_tor(&app);
    let check = app.global::<ConnectionCheck>();
    check.invoke_open_bridges();
    assert_eq!(app.get_tor_mode(), Mode::WebTunnel.index());
    assert_eq!(app.get_tor_own_text().as_str(), WEBTUNNEL);
    assert!(check.get_has_webtunnel());
    assert!(!check.get_webtunnel_note().contains("example.org"));
    assert!(!check.get_webtunnel_busy());
    assert!(pending());
    let mut draft = String::from("manual draft");
    prepare_bridges(&app, Mode::WebTunnel, &mut draft);
    assert_eq!(draft, "manual draft");
    asking_webtunnel(&app);
    let note = check.get_webtunnel_note();
    show_webtunnel(&app);
    assert_eq!(check.get_webtunnel_note(), note);
    check.set_webtunnel_busy(false);
    let expired = std::time::SystemTime::now() - Duration::from_secs(4 * 86400);
    std::fs::File::options().write(true).open(&cache)?.set_modified(expired)?;
    assert_eq!(check.invoke_saved_webtunnel("keep".into()).as_str(), "keep");
    assert!(!check.get_has_webtunnel());
    std::fs::write(&cache, format!("{WEBTUNNEL}\n{}", " ".repeat(65536)))?;
    assert!(kept_webtunnel(scratch).is_none());
    let last = scratch.join("connection-check").join("webtunnel-last.txt");
    std::fs::write(last, format!("0 · tor · {WEBTUNNEL}"))?;
    assert!(!webtunnel_words(scratch, &None).contains("example.org"));
    std::fs::write(cache, "webtunnel invalid")?;
    assert!(check.invoke_saved_webtunnel("".into()).is_empty());
    assert!(STATE.with(|cell| cell.borrow().check.is_none()));
    let old = lookup_token();
    asking_webtunnel(&app);
    leave(Some(&app));
    assert!(old.load(Ordering::Acquire));
    assert!(!check.get_webtunnel_busy() && check.get_webtunnel_note().is_empty());
    asking_webtunnel(&app);
    forget_host(&app);
    assert!(!check.get_webtunnel_busy());
    Ok(())
}

#[test]
fn first_setup_after_consent_probes_the_private_webtunnel_saved_on_disk() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    let dir = tempfile::tempdir()?;
    let profile = dir.path().join("profile");
    let bridge_file = tor::file(&profile).checked()?;
    tor::save(&bridge_file, Mode::WebTunnel, WEBTUNNEL)?.checked()?;
    // The empty stand-in cannot connect. Inspect the actual configured
    // attempt before polling it, independently of the network and OS.
    let node = dir.path().join("node");
    std::fs::write(&node, [])?;
    with(|f| {
        f.profile = Some(profile);
        f.base_args = vec!["--chain".into(), node.to_string_lossy().into_owned()];
        f.network_settings.path = Some(dir.path().join("ui.txt"));
        f.tor_program = true;
    });
    let pending = HostStatus::read(&json!({"way":"pending","network":"test","nostr_enabled":true,
        "asked":true,"probe_relays":["wss://example.invalid"]})).checked()?;
    wire(&app, Some(pending));
    STATE.with(|cell| cell.borrow_mut().unlocked = true);
    start_setup(&app, None);
    STATE.with(|cell| -> TestResult {
        let state = cell.borrow();
        let check = state.check.as_ref().checked()?;
        let probe = check.probing.as_ref().checked()?;
        assert_eq!(probe.attempt.mode, Mode::WebTunnel);
        assert_eq!(tor::bridge_lines(&probe.bridges).collect::<Vec<_>>(), [WEBTUNNEL]);
        assert!(check.remaining.is_empty());
        Ok(())
    })?;
    forget_host(&app);
    Ok(())
}

#[test]
fn webtunnel_rechecks_the_saved_lines_and_edits_only_the_new_candidate() -> TestResult {
    let mode = Mode::WebTunnel;
    let saved = tor::file_text(mode, WEBTUNNEL).checked()?;
    let receipt = |bridges: &str| HostStatus::read(&json!({
        "way":"webtunnel", "bridges":bridges, "network":"test", "nostr_enabled":false
    }));
    let status = receipt(&saved).checked()?;
    assert_eq!(status.route, Route::Tor(mode));
    assert_eq!(status.route.word(), "webtunnel");
    assert!(receipt("").is_none());
    assert!(receipt("# invalid\nsnowflake wrong").is_none());
    let changed = WEBTUNNEL.replace("/bridge ", "/changed ");
    let candidate = recipe(None, mode, &changed).checked()?;
    let active = (mode, status.bridges);
    assert_eq!(recipe(Some(&active), mode, "").checked()?, active.1);
    assert_eq!(tor::bridge_lines(&candidate).collect::<Vec<_>>(), [changed.as_str()]);
    assert_ne!(active.1, candidate);
    assert_ne!(check_cache(Path::new("scratch"), mode), check_cache(Path::new("scratch"), Mode::Own));
    Ok(())
}

#[test]
fn the_dashboard_waits_for_each_setup_answer() {
    for (setup, waiting) in [
        (None, false),
        (Some(SetupStage::Automatic), true),
        (Some(SetupStage::Sync), true),
        (Some(SetupStage::Running), false),
        (Some(SetupStage::Offline), false),
    ] {
        STATE.with(|state| state.borrow_mut().setup = setup);
        assert_eq!(requires_setup_answer(), waiting);
    }
}

#[test]
fn an_open_wallet_can_repeat_the_check_on_every_saved_route() -> TestResult {
    for way in ["pending", "direct", "tor", "obfs4", "snowflake", "webtunnel", "own"] {
        let bridges = match way {
            "webtunnel" => WEBTUNNEL,
            "obfs4" | "snowflake" | "own" => "saved recipe",
            _ => "",
        };
        let status = HostStatus::read(&json!({
            "way":way, "bridges":bridges, "network":"test", "nostr_enabled":false,
            "direct_consent":(way == "direct").then_some(7)
        })).checked()?;
        let mut state = State { status: Some(status), ..Default::default() };
        assert!(!state.can_repeat_check());
        state.unlocked = true;
        assert!(state.can_repeat_check(), "{way}");
        state.setup = Some(SetupStage::Automatic);
        assert!(!state.can_repeat_check());
    }
    Ok(())
}

#[test]
fn a_failed_bridge_can_be_edited_and_rechecked_without_direct_consent() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    let status = HostStatus::read(&json!({"way":"pending","network":"test","nostr_enabled":true,"probe_relays":["wss://example.org/"]})).checked()?;
    wire(&app, Some(status));
    super::super::wire_tor(&app);
    let check = app.global::<ConnectionCheck>();
    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.unlocked = true;
        state.setup = Some(SetupStage::Failed);
        state.bridge_draft = Some((Mode::WebTunnel, WEBTUNNEL.into()));
    });
    show(&app);
    for from_modal in [false, true] {
        check.set_open(from_modal);
        check.invoke_open_bridges();
        assert_eq!(app.get_sheet(), 12);
        assert_eq!(check.get_return_after_bridges(), from_modal);
        assert!(!check.get_open());
        assert_eq!(app.get_tor_mode(), Mode::WebTunnel.index());
        assert_eq!(app.get_tor_own_text().as_str(), WEBTUNNEL);
    }
    // This harness has no chain helper. The retry must return to the
    // original failure card with the private bridge draft still available.
    assert!(manual_tor(&app, Mode::WebTunnel, WEBTUNNEL));
    assert_eq!(check.get_setup_stage(), SetupStage::Failed);
    assert!(pending());
    assert!(STATE.with(|cell| direct_params(&cell.borrow()).is_none()));
    assert!(STATE.with(|cell| cell.borrow().bridge_draft.is_some()));

    let active = HostStatus::read(&json!({"way":"webtunnel","bridges":WEBTUNNEL,"network":"test","nostr_enabled":true,"probe_relays":["wss://example.org/"]})).checked()?;
    update(&app, active);
    for retry in [false, true] {
        STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            state.setup = Some(SetupStage::Success);
            state.setup_result = Some((Mode::WebTunnel, 0, 1));
        });
        show(&app);
        if retry { check.invoke_begin(); } else { check.invoke_dismiss_notice(); }
        assert_eq!(check.get_setup_stage(), SetupStage::Hidden);
        if retry {
            assert!(check.get_open());
            assert_eq!(check.get_stage(), ConnectionStage::Failed);
        }
        assert!(STATE.with(|cell| cell.borrow().status.as_ref().is_some_and(|s| s.route == Route::Tor(Mode::WebTunnel))));
    }
    Ok(())
}

#[test]
fn success_card_is_visible_until_exactly_ten_seconds() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    let check = app.global::<ConnectionCheck>();
    let started = Instant::now();
    STATE.with(|state| *state.borrow_mut() = State {
        setup: Some(SetupStage::Success),
        setup_completed: Some(started),
        ..State::default()
    });
    show(&app);
    tick_at(&app, started.checked_add(Duration::from_millis(9_999)).checked()?);
    assert_eq!(check.get_setup_stage(), SetupStage::Success);
    assert!(check.get_has_card());
    tick_at(&app, started.checked_add(Duration::from_secs(10)).checked()?);
    assert_eq!(check.get_setup_stage(), SetupStage::Hidden);
    assert!(!check.get_has_card());
    assert!(STATE.with(|state| state.borrow().setup_completed.is_none()));
    Ok(())
}

/// 0.5.3: what `moat-webtunnel` printed is kept only as good WebTunnel lines.
#[test]
fn fetched_webtunnel_lines_are_read_with_their_country() {
    let out = format!("{WEBTUNNEL}\ncountry=ru\n");
    assert_eq!(split_webtunnel(&out), Some((WEBTUNNEL.to_owned(), Some("ru".into()))));
    assert_eq!(split_webtunnel("obfs4 192.0.2.1:443 AAAA cert=x iat-mode=0\ncountry=ru"), None);
    assert_eq!(split_webtunnel(&format!("{WEBTUNNEL}\ncountry=russia")), Some((WEBTUNNEL.to_owned(), None)));
}

#[test]
fn saved_route_and_blocking_answer_define_a_bounded_attempt_order() {
    let sequence = |saved, blocked, available| plan(saved, blocked, available)
        .into_iter().map(|way| (way.mode, way.seconds)).collect::<Vec<_>>();
    assert_eq!(sequence(None, false, true), [(Mode::Direct, 120), (Mode::WebTunnel, 180), (Mode::Obfs4, 150), (Mode::Snowflake, 300)]);
    assert_eq!(sequence(None, true, true), [(Mode::WebTunnel, 180), (Mode::Obfs4, 150), (Mode::Snowflake, 300)]);
    // The last successful built-in recipe is not a manual override.
    for mode in [Mode::Direct, Mode::Obfs4, Mode::Snowflake, Mode::WebTunnel] {
        for blocked in [false, true] {
            assert_eq!(sequence(Some(mode), blocked, true), sequence(None, blocked, true));
        }
    }
    let selected = plan(None, false, true).into_iter()
        .filter(|a| ticked([false, true, false, true], a.mode))
        .map(|a| a.mode).collect::<Vec<_>>();
    assert_eq!(selected, [Mode::WebTunnel, Mode::Obfs4]);
    assert_eq!(sequence(None, false, false), [(Mode::Direct, 120)]);
    assert_eq!(sequence(Some(Mode::Direct), true, true), [(Mode::WebTunnel, 180), (Mode::Obfs4, 150), (Mode::Snowflake, 300)]);
    assert_eq!(sequence(Some(Mode::Own), false, true), [(Mode::Own, 180)]);
    assert!(sequence(None, true, false).is_empty());
}

#[test]
fn retry_of_a_pending_route_never_replaces_the_wizard_choice_with_the_phone_default() -> TestResult {
    for tor in [true, false] {
        let mut status = HostStatus::read(&json!({"way":"pending", "network":"test", "nostr_enabled":false,
            "sync_over_tor":tor, "revision":2})).checked()?;
        status.asked = false;
        assert!(setup_sync_tor(&status, None, false));
        assert_eq!(setup_sync_tor(&status, Some(SetupStage::Sync), !tor), !tor);
        status.asked = true;
        for stage in [SetupStage::Failed, SetupStage::Offline] {
            assert_eq!(setup_sync_tor(&status, Some(stage), !tor), tor);
        }
    }
    Ok(())
}

#[test]
fn a_direct_nostr_exception_is_independent_of_blocks_and_inactive_offline() -> TestResult {
    for way in ["tor", "pending"] {
        for sync in [true, false] {
            let status = HostStatus::read(&json!({"way":way,"network":"test","nostr_enabled":true,
                "probe_relays":["wss://relay.invalid"], "sync_over_tor":sync,"nostr_direct":true,"revision":3})).checked()?;
            assert_eq!(status.direct_nostr(), way == "tor");
            assert_eq!(status.sync_over_tor, sync);
            assert!(!status.direct());
        }
    }
    Ok(())
}

#[test]
fn a_direct_receipt_requires_an_explicit_confirmation_and_timestamp() -> TestResult {
    let receipt = json!({"way":"pending","network":"test","nostr_enabled":false,"revision":7});
    let status = HostStatus::read(&receipt).checked()?;
    let mut state = State { status: Some(status), outcome: Some(Outcome::NoReply), ..Default::default() };
    assert!(direct_params(&state).is_none());
    state.outcome = Some(Outcome::ConfirmDirect);
    assert_eq!(direct_params(&state), Some(json!({
        "action":"direct","expected_way":"pending","expected_revision":7,"consent":true
    })));
    assert!(HostStatus::read(&json!({"way":"direct","network":"test","nostr_enabled":false})).is_none());
    let direct = HostStatus::read(&json!({"way":"direct","network":"test","nostr_enabled":false,"direct_consent":10})).checked()?;
    assert!(direct.direct());
    state.status = Some(direct);
    assert!(direct_params(&state).is_none());
    Ok(())
}

#[test]
fn probe_accepts_the_full_configured_peer_list() -> TestResult {
    let read = |peers| HostStatus::read(&json!({
        "way":"pending", "network":"test", "nostr_enabled":false, "peers":peers
    }));
    let peer = "x".repeat(MAX_PEER_BYTES);
    let max = vec![peer.clone(); MAX_PEERS];
    let status = read(max.clone()).checked()?;
    assert_eq!(status.peers.lines().count(), MAX_PEERS);
    assert!(status.peers.len() > 8192);
    let mut too_many = max;
    too_many.push(peer);
    assert!(read(too_many).is_none());
    assert!(read(vec!["x".repeat(MAX_PEER_BYTES.saturating_add(1))]).is_none());
    assert!(read(vec!["other\nhost".to_string()]).is_none());
    Ok(())
}

#[test]
fn the_fifth_direct_launch_checks_tor_unless_the_user_declined() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("ui.txt");
    std::fs::write(&file, "tor=on\ndirect=off\nnostr=on\nlang=ru\n")?;
    remember_blocked(&file, true)?;
    assert_eq!(blocked(&file)?, Some(true));
    for ask in [false, false, false, false, true, false] {
        assert_eq!(count_direct_launch(&file)?, (ask, false));
    }
    write_preferences(&file, |saved| { saved.insert("direct_no_ask", "on".into()); })?;
    for _ in 0..8 {
        assert_eq!(count_direct_launch(&file)?, (false, true));
    }
    let saved = crate::read_ui_preferences(&file)?;
    assert_eq!(saved.get("direct").map(String::as_str), Some("off"));
    assert_eq!(saved.get("lang").map(String::as_str), Some("ru"));
    Ok(())
}

#[test]
fn long_setup_renews_only_its_own_temporary_reader() -> TestResult {
    let (_sender, mut state) = test_attempt(false, false, false);
    let start = Instant::now();
    state.unlocked = true;
    state.setup = Some(SetupStage::Running);
    state.status = Some(HostStatus::read(&json!({
        "way":"pending","asked":true,"network":"test","nostr_enabled":false,
        "temporary_sync":true,"sync_over_tor":false,"revision":4
    })).checked()?);
    state.check.as_mut().checked()?.kind = CheckKind::Setup;
    state.next_sync_renewal = Some(start + RENEW_SYNC_EVERY);
    for seconds in 0..=480 {
        let now = start + Duration::from_secs(seconds);
        assert_eq!(state.due_sync_renewal(now), (seconds != 0 && seconds % 30 == 0).then_some(4));
        assert_eq!(state.due_sync_renewal(now), None);
    }
    let now = start + Duration::from_secs(510);
    state.status.as_mut().checked()?.temporary_sync = false;
    assert_eq!(state.due_sync_renewal(now), None);
    state.status.as_mut().checked()?.temporary_sync = true;
    state.status.as_mut().checked()?.revision = Some(5);
    assert_eq!(state.due_sync_renewal(now), None);
    state.status.as_mut().checked()?.revision = Some(4);
    state.unlocked = false;
    assert_eq!(state.due_sync_renewal(now), None);
    state.unlocked = true;
    state.check.as_mut().checked()?.stopped = true;
    assert_eq!(state.due_sync_renewal(now), None);
    state.check.as_mut().checked()?.stopped = false;
    state.check.as_ref().checked()?.probing.as_ref().checked()?.cancelled.store(true, Ordering::Release);
    assert_eq!(state.due_sync_renewal(now), None);
    Ok(())
}

#[test]
fn retry_sync_requires_an_uninterrupted_direct_setup_in_this_session() -> TestResult {
    let mut state = State {
        unlocked: true, setup: Some(SetupStage::Failed),
        status: HostStatus::read(&json!({
            "way":"pending","asked":true,"network":"test","nostr_enabled":false,
            "temporary_sync":false,"sync_over_tor":false,"revision":5
        })),
        ..Default::default()
    };
    assert!(!state.retry_with_direct_sync());
    state.after_revocation(Some(5), false); // No active grant to revoke.
    assert!(!state.retry_with_direct_sync());
    state.after_revocation(Some(4), false);
    assert!(state.retry_with_direct_sync());
    state.status.as_mut().checked()?.revision = Some(6);
    assert!(!state.retry_with_direct_sync());
    state.status.as_mut().checked()?.revision = Some(5);
    state.unlocked = false;
    assert!(!state.retry_with_direct_sync());
    state.unlocked = true;
    state.after_revocation(Some(4), true);
    assert!(!state.retry_with_direct_sync());
    state.status.as_mut().checked()?.sync_over_tor = true;
    state.after_revocation(Some(4), false);
    assert!(!state.retry_with_direct_sync());
    Ok(())
}

#[test]
fn relay_warning_and_fast_probe_follow_active_route_and_roles() -> TestResult {
    let mut view = json!({"way":"tor","nostr_enabled":true,"verified_relays":[],
        "relay":"a","chat_relay":"a","probe_relays":["wss://a.invalid","wss://b.invalid","wss://c.invalid"]});
    let tor = HostStatus::read(&view).checked()?;
    assert!(tor.using_builtin_fallback() && tor.quick_relays);
    view["chat_relay"] = json!("b");
    view["nostr_direct"] = json!(true);
    let mixed = HostStatus::read(&view).checked()?;
    assert!(!mixed.using_builtin_fallback() && !mixed.quick_relays);
    view["nostr_direct"] = json!(false);
    view["direct_consent"] = json!(1);
    for way in ["pending", "direct"] {
        view["way"] = json!(way);
        assert!(!HostStatus::read(&view).checked()?.using_builtin_fallback());
    }
    view["way"] = json!("tor");
    view["nostr_enabled"] = json!(false);
    assert!(!HostStatus::read(&view).checked()?.using_builtin_fallback());
    Ok(())
}

#[test]
fn repeat_keeps_working_route_until_nostr_is_confirmed() -> TestResult {
    for mask in [0, 1] {
        let (tx, mut state) = test_attempt(true, false, false);
        state.check.as_mut().checked()?.keep_partial = Some(Mode::Obfs4);
        tx.send(Ok(Evidence { node: true, mask })).checked()?;
        let step = advance(&mut state);
        if mask == 0 {
            assert!(matches!(step, Step::Refresh));
            assert!(matches!(state.outcome, Some(Outcome::NodeOnly(Mode::Obfs4))));
        } else {
            assert!(matches!(step, Step::Success(s) if s.relays.len() == 1));
        }
    }
    Ok(())
}

fn test_attempt(nostr: bool, cancelled: bool, stopped: bool) -> (mpsc::SyncSender<Result<Evidence, ProbeError>>, State) {
    let (send, reply) = mpsc::sync_channel(1);
    let check = Check {
        targets: Targets {
            chain: PathBuf::new(), transport: None, scratch: PathBuf::new(), network: "test",
            webtunnel_route: None, allow_bridge_download: false,
            quick_relays: false,
            relays: vec!["wss://first.invalid".into(), "wss://second.invalid".into()], peers: String::new(), nostr,
        },
        own: String::new(),
        preferred: None, saved: None,
        expected: Route::Pending,
        revision: Some(4),
        kind: CheckKind::Foreground,
        keep_partial: None,
        remaining: VecDeque::new(),
        probing: Some(Probe {
            attempt: Attempt { mode: Mode::Direct, seconds: 60 },
            priority_only: false,
            download_budget: Duration::ZERO,
            bridges: "".into(),
            fetched: Arc::new(Mutex::new(None)),
            began: Instant::now(),
            cancelled: Arc::new(AtomicBool::new(cancelled)),
            first_answers: Arc::default(),
            node_ready: Arc::new(AtomicBool::new(false)),
            confirming: Arc::new(AtomicBool::new(false)),
            reply,
        }),
        stopped,
    };
    (send, State { check: Some(check), ..Default::default() })
}

#[test]
fn stalled_webtunnel_expires_and_late_success_cannot_change_the_route() -> TestResult {
    for (download, limit) in [(Duration::ZERO, 284), (download_timeout(false), 384), (download_timeout(true), 544)] {
        let (send, mut state) = test_attempt(true, false, false);
        let probe = state.check.as_mut().checked()?.probing.as_mut().checked()?;
        probe.attempt = Attempt { mode: Mode::WebTunnel, seconds: budget(Mode::WebTunnel) };
        probe.download_budget = download;
        let token = probe.cancelled.clone();
        assert_eq!(probe.maximum(), Duration::from_secs(limit));
        let end = probe.began + probe.maximum();
        assert!(matches!(advance_at(&mut state, end - Duration::from_millis(1)), Step::Refresh));
        assert!(!token.load(Ordering::Acquire));
        assert!(matches!(advance_at(&mut state, end), Step::Refresh));
        assert_eq!(state.outcome, Some(Outcome::TimedOut));
        assert!(token.load(Ordering::Acquire) && state.check.is_none());
        assert!(send.send(Ok(Evidence { node: true, mask: 1 })).is_err());
        assert!(state.last_bridge_check.is_none());
    }
    Ok(())
}

#[test]
fn failed_download_and_failed_start_are_not_failed_grin_handshakes() -> TestResult {
    for (failure, expected) in [(ProbeError::Download, Outcome::DownloadFailed), (ProbeStart, Outcome::SetupError)] {
        let (send, mut state) = test_attempt(true, false, false);
        send.send(Err(failure)).checked()?;
        assert!(matches!(advance(&mut state), Step::Refresh));
        assert_eq!(state.outcome, Some(expected));
        assert!(state.check.is_none() && state.last_bridge_check.is_none());
    }
    Ok(())
}

#[test]
fn a_starred_bridge_cannot_replace_the_pool_but_an_explicit_single_bridge_can() -> TestResult {
    for priority_only in [true, false] {
        let (send, mut state) = test_attempt(false, false, false);
        let check = state.check.as_mut().checked()?;
        let probe = check.probing.as_mut().checked()?;
        probe.attempt.mode = Mode::WebTunnel;
        probe.priority_only = priority_only;
        probe.bridges = WEBTUNNEL.into();
        send.send(Ok(Evidence { node: true, mask: 0 })).checked()?;
        let step = advance(&mut state);
        if priority_only {
            // The full attempt is unavailable in this fixture. Fail closed.
            assert!(matches!(step, Step::Refresh));
            assert!(state.last_bridge_check.is_none());
        } else {
            assert!(matches!(step, Step::Success(success) if success.bridges == WEBTUNNEL));
        }
    }
    Ok(())
}

#[test]
fn a_bridge_program_error_finishes_all_builtin_bridge_attempts_without_activating_a_route() -> TestResult {
    let (send, mut state) = test_attempt(true, false, false);
    let check = state.check.as_mut().checked()?;
    check.remaining = plan(None, true, true);
    send.send(Err(BridgeProgramFailed)).checked()?;
    assert!(matches!(advance(&mut state), Step::Refresh));
    assert!(state.check.is_none() && state.bridge_program_failed);
    assert_eq!(state.outcome, Some(Outcome::NoReply));
    assert!(state.suggestion.is_none());
    Ok(())
}

#[test]
fn two_samples_must_agree_on_grin_and_each_confirmed_relay() -> TestResult {
    let first = Evidence { node: true, mask: 0b011 };
    assert_eq!(first.confirmed_by(Evidence { node: false, mask: 0b011 }), Evidence::default());
    assert_eq!(Evidence::default().confirmed_by(first), Evidence::default());
    let common = first.confirmed_by(Evidence { node: true, mask: 0b110 });
    assert_eq!(common, Evidence { node: true, mask: 0b010 });

    for (nostr, mask, outcome) in [
        (true, 0b100, Outcome::NodeOnly(Mode::Direct)),
        (true, 0b010, Outcome::Verified(Mode::Direct, 1, 2)),
        (false, 0, Outcome::Verified(Mode::Direct, 0, 0)),
    ] {
        let (send, mut state) = test_attempt(nostr, false, false);
        send.send(Ok(first.confirmed_by(Evidence { node: true, mask }))).checked()?;
        let Step::Success(proof) = advance(&mut state) else { return Err("missing Grin result".into()); };
        assert_eq!(proof.outcome(), outcome);
    }
    Ok(())
}

#[test]
fn payment_tor_failure_never_revokes_the_direct_reader() -> TestResult {
    let saved = HostStatus::read(&json!({
        "way":"tor","network":"test","revision":4,"nostr_enabled":true,"asked":true,
        "probe_relays":["wss://example.org/"],"route_profile":2,"nostr_direct":true,
        "sync_over_tor":false,"checked":null
    })).checked()?;
    assert!(saved.direct_nostr() && !saved.probe_relays_over_tor());
    assert!(!saved.direct() && !saved.temporary_sync);
    for ready in [false, true] {
        let (send, mut state) = test_attempt(saved.probe_relays_over_tor(), false, false);
        state.status = Some(saved.clone());
        state.unlocked = true;
        let check = state.check.as_mut().checked()?;
        check.kind = CheckKind::Payments;
        check.expected = saved.route;
        send.send(Ok(Evidence { node: ready, mask: 0 })).checked()?;
        match advance(&mut state) {
            Step::Refresh if !ready => assert_eq!(state.outcome, Some(Outcome::NoReply)),
            Step::Success(proof) if ready => {
                assert!(proof.apply_immediately() && proof.matches_status(&saved, true));
                assert!(!proof.nostr && proof.relays.is_empty());
            }
            _ => return Err("payment check must not trigger setup failure or revocation".into()),
        }
        assert!(state.setup.is_none() && !state.can_resume_direct_sync());
        assert!(state.due_sync_renewal(Instant::now()).is_none());
        assert_eq!(state.status.as_ref().checked()?.route, Route::Tor(Mode::Direct));
    }
    Ok(())
}

#[test]
fn first_working_tor_route_keeps_only_answering_relays() -> TestResult {
    for (nostr, mask) in [(true, 2), (true, 0), (false, 0)] {
        let (send, mut state) = test_attempt(nostr, false, false);
        assert!(matches!(advance(&mut state), Step::Refresh));
        send.send(Ok(Evidence { node: true, mask })).checked()?;
        let Step::Success(proof) = advance(&mut state) else { return Err("missing Tor proof".into()); };
        assert_eq!(proof.relay_total, 2);
        let expected: Vec<String> = if mask == 2 { vec!["wss://second.invalid".into()] } else { Vec::new() };
        assert_eq!(proof.relays, expected);
    }
    assert_eq!(relay_receipt("relay-mask 2"), Some(2));
    assert!(relay_receipt("relay-mask 1024").is_none());
    assert!(relay_receipt("relay-mask 1\nextra").is_none());
    Ok(())
}

#[test]
fn a_skipped_or_stopped_probe_cannot_activate_a_route() -> TestResult {
    for (cancelled, stopped, expected) in [(true, false, Some(Outcome::NoReply)), (true, true, None)] {
        let (send, mut state) = test_attempt(true, cancelled, stopped);
        send.send(Ok(Evidence { node: true, mask: 2 })).checked()?;
        assert!(matches!(advance(&mut state), Step::Refresh));
        assert!(state.check.is_none());
        assert_eq!(state.outcome, expected);
    }
    Ok(())
}

#[test]
fn direct_route_return_requires_the_return_action() {
    let mut proof = Success {
        mode: Mode::Direct, bridges: String::new(), expected: Route::Direct, revision: Some(3),
        network: "test", nostr: true, kind: CheckKind::Background,
        relays: Vec::new(), relay_total: 0,
    };
    assert!(!proof.apply_immediately());
    proof.kind = CheckKind::Foreground;
    assert!(!proof.apply_immediately());
    proof.kind = CheckKind::Return;
    assert!(proof.apply_immediately());
    proof.kind = CheckKind::Foreground;
    proof.expected = Route::Pending;
    assert!(proof.apply_immediately());
}

#[test]
fn a_saved_bridge_recipe_is_reused_as_checked_and_old_return_evidence_is_ignored() -> TestResult {
    let status = HostStatus::read(&json!({
        "way":"obfs4", "network":"test", "revision":4, "nostr_enabled":false,
        "bridges":"# retained from earlier release\nobfs4 example recipe\n"
    })).checked()?;
    let keep = (Mode::Obfs4, status.bridges);
    assert_eq!(recipe(Some(&keep), Mode::Obfs4, "").checked()?, keep.1);
    assert!(recipe(Some(&keep), Mode::Direct, "").checked()?.is_empty());

    let proof = Success {
        mode: Mode::Obfs4, bridges: keep.1.to_string(), expected: Route::Direct,
        revision: Some(4), network: "test", nostr: false, kind: CheckKind::Background,
        relays: Vec::new(), relay_total: 0,
    };
    let status = |revision, network| HostStatus::read(&json!({
        "way":"direct", "network":network, "revision":revision, "nostr_enabled":false,
        "direct_consent":100
    })).checked();
    assert!(proof.matches_status(&status(4, "test")?, false));
    assert!(!proof.matches_status(&status(5, "test")?, false));
    assert!(!proof.matches_status(&status(4, "main")?, true));
    Ok(())
}

#[test]
fn a_paused_direct_setup_requires_a_new_explicit_action_after_lock() -> TestResult {
    let mut state = State {
        unlocked: true,
        setup: Some(SetupStage::Offline),
        status: HostStatus::read(&json!({
            "way":"pending","asked":true,"network":"test","nostr_enabled":false,
            "temporary_sync":false,"sync_over_tor":false,"revision":5
        })),
        ..Default::default()
    };
    assert!(state.can_resume_direct_sync());
    assert!(!state.retry_with_direct_sync());
    state.setup = Some(SetupStage::Failed);
    state.after_revocation(Some(4), true);
    assert!(state.can_resume_direct_sync());
    assert!(!state.retry_with_direct_sync());
    state.unlocked = false;
    assert!(!state.can_resume_direct_sync());
    state.unlocked = true;
    state.status.as_mut().checked()?.sync_over_tor = true;
    assert!(!state.can_resume_direct_sync());
    state.status.as_mut().checked()?.sync_over_tor = false;
    state.status.as_mut().checked()?.revision = None;
    assert!(!state.can_resume_direct_sync());
    Ok(())
}

/// Audit 24 A1: the first setup says «Checking the connection…» only while a
/// check runs. A check stopped by a new status of the wallet, or one whose
/// find is for an older status, ends the setup as «Cancel» does; it can be
/// started again.
#[cfg(feature = "layout-audit")]
#[test]
fn a_first_setup_that_lost_its_check_does_not_stay_checking() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let case = "live::connection::tests::a_first_setup_that_lost_its_check_does_not_stay_checking";
    if !crate::package01_tests::in_layout_test_process(case)? { return Ok(()); }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    let running = || -> Result<_, Box<dyn std::error::Error>> {
        let (send, mut state) = test_attempt(false, false, false);
        state.unlocked = true;
        state.setup = Some(SetupStage::Running);
        state.status = HostStatus::read(&json!({
            "way":"pending","asked":true,"network":"test","nostr_enabled":false,
            "temporary_sync":false,"sync_over_tor":false,"revision":4
        }));
        state.check.as_mut().checked()?.kind = CheckKind::Setup;
        Ok((send, state))
    };
    let now = || STATE.with(|state| {
        let state = state.borrow();
        (state.setup, state.check.is_some(), state.setup_interrupted)
    });

    // a new status of the wallet stops the check, as `update` does
    let (_send, state) = running()?;
    STATE.with(|cell| *cell.borrow_mut() = state);
    cancel_checks();
    tick_at(&app, Instant::now());
    assert_eq!(now(), (Some(SetupStage::Failed), false, true), "the check was stopped under the setup");
    assert!(STATE.with(|state| state.borrow().can_repeat_check()));

    // the check finds a way, but the wallet's status is no longer the one it was made for
    let (send, mut state) = running()?;
    state.status.as_mut().checked()?.revision = Some(5);
    STATE.with(|cell| *cell.borrow_mut() = state);
    send.send(Ok(Evidence { node: true, mask: 0 })).map_err(|_| "the check is gone")?;
    tick_at(&app, Instant::now());
    assert_eq!(now(), (Some(SetupStage::Failed), false, true), "the find was for an older status");

    // while a decision is on its way to the wallet, its answer ends the setup
    let (_send, state) = running()?;
    STATE.with(|cell| *cell.borrow_mut() = state);
    cancel_checks();
    app.global::<ConnectionCheck>().set_busy(true);
    tick_at(&app, Instant::now());
    assert_eq!(now().0, Some(SetupStage::Running));
    app.global::<ConnectionCheck>().set_busy(false);
    tick_at(&app, Instant::now());
    assert_eq!(now().0, Some(SetupStage::Failed));

    // a setup with its check running is left alone
    let (_send, state) = running()?;
    STATE.with(|cell| *cell.borrow_mut() = state);
    tick_at(&app, Instant::now());
    assert_eq!(now(), (Some(SetupStage::Running), true, false));
    cancel_checks();
    STATE.with(|cell| *cell.borrow_mut() = State::default());
    Ok(())
}
