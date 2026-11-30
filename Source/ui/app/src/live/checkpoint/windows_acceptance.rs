//! Run by fly-chain's loopback Windows acceptance test, in its own process.
use super::*;
use crate::checked::{Checked, TestResult};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{ComponentHandle, Model, Timer, TimerMode};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn request(client: &Client, name: &str, params: Value) -> TestResult<Value> {
    client
        .call(name, params, SLOW)
        .map_err(|e| crate::checked::TestFailure::new(format_args!("{name}: {e}")))
}

fn button(app: &App, label: &str) -> TestResult<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, label)
        .find(|e| e.accessible_role() == Some(AccessibleRole::Button))
        .checked()
}

fn pump(app: &App, label: &'static str, done: impl Fn(&App) -> bool + 'static) -> TestResult {
    if done(app) {
        return Ok(());
    }
    let seen = Rc::new(Cell::new(false));
    let result = seen.clone();
    let start = Instant::now();
    let weak = app.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(60), move || {
        if let Some(a) = weak.upgrade() {
            let complete = done(&a);
            if complete || start.elapsed() > Duration::from_secs(55) {
                result.set(complete);
                let _ = slint::quit_event_loop();
            }
        }
    });
    slint::run_event_loop_until_quit().checked()?;
    assert!(
        seen.get(),
        "timeout at {label}; feedback={} {}",
        app.get_bootstrap_feedback(),
        app.get_checkpoint_export_result()
    );
    Ok(())
}

struct Wallet {
    host: Host,
    app: App,
    chain: PathBuf,
}

fn open(base: &Path, fixture: &Path, peer: &str) -> TestResult<Wallet> {
    let profile = base.join("profile");
    let host = Host::spawn(
        &PathBuf::from(std::env::var_os("FLY_TEST_CHECKPOINT_HOST").checked()?),
        &[
            "--profile".into(),
            profile.to_string_lossy().into_owned(),
            "--guard-dir".into(),
            base.join("guard").to_string_lossy().into_owned(),
            "--chain".into(),
            std::env::var("FLY_TEST_CHAIN_EXEC").or_else(|_|std::env::var("FLY_TEST_CHECKPOINT_CHAIN")).checked()?,
            "--chain-peer".into(),
            peer.into(),
        ],
        Box::new(|_| {}),
    )
    .checked()?;
    let client = host.client();
    // Only this temporary Automated wallet is accessible to the fixture.
    request(
        &client,
        "host.profile.create",
        json!({"network":"automated","password":"isolated test profile"}),
    )?;
    let dir = std::fs::read_dir(&profile)
        .checked()?
        .filter_map(Result::ok)
        .find_map(|f| {
            f.file_name()
                .to_str()?
                .strip_prefix("wallet-")
                .map(str::to_owned)
        })
        .checked()?;
    let chain = profile.join(format!("chain-{dir}"));
    std::fs::create_dir_all(&chain).checked()?;
    for name in ["start.json", "start.history", "tips.txt", "tips-ca.pem"] {
        std::fs::copy(fixture.join(name), chain.join(name)).checked()?;
    }
    request(
        &client,
        "host.unlock",
        json!({"password":"isolated test profile"}),
    )?;
    end_session();
    with(|f| {
        f.client = Some(client);
        f.profile = Some(profile);
    });
    let app = App::new().checked()?;
    crate::set_language(&app, "en");
    wire(&app);
    super::super::previous_chain::wire(&app);
    app.set_live(true);
    app.set_page(1);
    app.set_sheet(16);
    app.show().checked()?;
    app.window().set_size(slint::PhysicalSize::new(1280, 1440));
    button(&app, "Recovery")?.invoke_accessible_default_action();
    pump(&app, "confirmed tip and export offer", |a| {
        if a.get_checkpoint_can_save() {
            true
        } else {
            read_wallet(a, false);
            false
        }
    })?;
    assert!(
        app.get_checkpoint_save_note().contains("20"),
        "{}",
        app.get_checkpoint_save_note()
    );
    Ok(Wallet { host, app, chain })
}

#[test]
#[ignore = "started by fly-chain's Windows test with local nodes and two fresh wallets"]
fn two_profiles_use_the_same_verified_waypoint() -> TestResult {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let base = tempfile::tempdir().checked()?;
    let fixture = PathBuf::from(std::env::var_os("FLY_TEST_CHECKPOINT_FIXTURE").checked()?);
    let peer = std::env::var("FLY_TEST_CHECKPOINT_PEER").checked()?;
    assert!(peer.starts_with("127.0.0.1:"));
    let file = base.path().join("wallet checkpoint.gshp");
    let sender = open(&base.path().join("sender"), &fixture, &peer)?;
    let from = sender.app.as_weak();
    let destination = file.to_string_lossy().into_owned();
    sender.app.on_save_checkpoint(move || {
        if let Some(a) = from.upgrade() {
            a.set_checkpoint_file_action(Action::Export as i32);
            export_picked(&a, export_target(Ok(Some(destination.clone()))), "host.export_checkpoint");
        }
    });
    button(&sender.app, "Save checkpoint to one file…")?.invoke_accessible_default_action();
    pump(&sender.app, "export receipt", |a| {
        a.get_checkpoint_export_success()
    })?;
    assert!(file.is_file() && sender.app.get_checkpoint_export_result().contains("20"));
    if let Some(destination) = std::env::var_os("FLY_TEST_CHECKPOINT_EVIDENCE") {
        let evidence = PathBuf::from(destination);
        let mut new = std::fs::File::create_new(&evidence).checked()?;
        std::io::copy(&mut std::fs::File::open(&file).checked()?, &mut new).checked()?;
        new.sync_all().checked()?;
    }
    assert_eq!(
        request(&sender.host.client(), "host.status", json!({}))?.get("profile"),
        Some(&json!("unlocked"))
    );
    sender.app.hide().checked()?;
    drop(sender);
    let receiver = open(&base.path().join("receiver"), &fixture, &peer)?;
    let start = std::fs::read(receiver.chain.join("start.json")).checked()?;
    let to = receiver.app.as_weak();
    let chosen = file.to_string_lossy().into_owned();
    receiver.app.on_choose_comparison(move || {
        if let Some(a) = to.upgrade() {
            a.set_checkpoint_file_action(Action::Compare as i32);
            comparison_picked(&a, Ok(Some(chosen.clone())));
        }
    });
    button(&receiver.app, "Choose a comparison point")?.invoke_accessible_default_action();
    pump(&receiver.app, "verified file preview", |a| {
        !a.get_checkpoint_preview().is_empty()
    })?;
    assert!(receiver
        .app
        .get_checkpoint_preview()
        .contains("Comparison point at block 20"));
    button(&receiver.app, "Use this comparison point")?.invoke_accessible_default_action();
    pump(&receiver.app, "comparison matches", |a| {
        let rows = a.get_sync_rows();
        rows.iter().any(|r| r.value.contains("Matched at block 20"))
            && a.get_checkpoint_has_waypoint()
    })?;
    assert_eq!(
        request(&receiver.host.client(), "host.status", json!({}))?.get("profile"),
        Some(&json!("unlocked"))
    );
    assert_eq!(
        std::fs::read(receiver.chain.join("start.json")).checked()?,
        start
    );
    assert!(!receiver.chain.join("imported-gshp1-v1").exists());
    button(&receiver.app, "Remove comparison point")?.invoke_accessible_default_action();
    button(&receiver.app, "Remove comparison point")?.invoke_accessible_default_action();
    pump(&receiver.app, "comparison archived", |a| {
        !a.get_checkpoint_has_waypoint() && a.get_bootstrap_feedback().contains("archived")
    })?;
    assert!(receiver.chain.join("waypoint-v1.previous").is_dir());
    assert!(!receiver.chain.join("waypoint-v1").exists());
    let profile = receiver.chain.parent().checked()?;
    let id = receiver.chain.file_name().and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("chain-")).checked()?;
    let archive = profile.join(format!("previous-chain-{id}/11111111111111111111111111111111/chain"));
    std::fs::create_dir_all(&archive).checked()?;
    std::fs::write(archive.join("old-file"), [0; 32]).checked()?;
    receiver.app.set_sheet(15);
    receiver.app.invoke_load_previous_chain();
    pump(&receiver.app, "previous archive inventory", |a| a.get_previous_chain_can_delete())?;
    assert!(receiver.app.get_previous_chain().contains("Copies: 1"));
    button(&receiver.app, "Delete previous chain data")?.invoke_accessible_default_action();
    assert!(archive.is_dir());
    button(&receiver.app, "Cancel")?.invoke_accessible_default_action();
    assert!(archive.is_dir());
    button(&receiver.app, "Delete previous chain data")?.invoke_accessible_default_action();
    button(&receiver.app, "Delete")?.invoke_accessible_default_action();
    pump(&receiver.app, "previous archive deletion", |a| {
        !a.get_previous_chain_can_delete() && a.get_previous_chain_result().contains("deleted")
    })?;
    assert!(!archive.exists());
    assert_eq!(std::fs::read(receiver.chain.join("start.json")).checked()?, start);
    receiver.app.hide().checked()?;
    Ok(())
}
