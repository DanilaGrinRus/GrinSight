//! The real transport process, started the way the wallet starts it.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

use fly_paycore_mailbox::Mailbox;
use fly_paycore_mailbox_pipe::{Config, PipeMailbox};
use ::nostr::prelude::Keys;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_fly-mailbox");

fn config(data_dir: &str, start_secs: u32) -> Config {
    let me = Keys::generate();
    Config {
        identity_secret: me.secret_key().to_secret_bytes(),
        identity_public: me.public_key().to_bytes(),
        store_key: [9; 32],
        relay: "wss://relay.invalid".into(),
        chat_relay: String::new(),
        data_dir: data_dir.into(),
        contacts: vec![Keys::generate().public_key().to_bytes()],
        delivery_window_secs: 600,
        publish_timeout_ms: 2000,
        poll_ms: 200,
        start_timeout_secs: start_secs,
        socks_proxy: String::new(),
        direct_chat: false,
        payments_without_tor: false,
        tor_bridges: String::new(),
    }
}

/// The process speaks the protocol and refuses, before touching the network,
/// a start-up message it cannot use.
#[test]
fn the_process_refuses_an_unusable_configuration_without_network() {
    let started = Instant::now();
    let r = PipeMailbox::spawn(Path::new(PROGRAM), &config("relative/dir", 30), Duration::from_secs(10));
    assert_eq!(
        r.err().as_deref(),
        Some("the transport did not start: the data directory must exist and be given in full")
    );
    let mut zero = config("relative/dir", 30);
    zero.identity_secret = [0; 32];
    let r = PipeMailbox::spawn(Path::new(PROGRAM), &zero, Duration::from_secs(10));
    assert_eq!(r.err().as_deref(), Some("the transport did not start: the identity key is not usable"));
    // a public key that does not belong to the secret
    let mut other = config("relative/dir", 30);
    other.identity_public = Keys::generate().public_key().to_bytes();
    let r = PipeMailbox::spawn(Path::new(PROGRAM), &other, Duration::from_secs(10));
    assert_eq!(r.err().as_deref(), Some("the transport did not start: the identity key is not usable"));
    assert!(started.elapsed() < Duration::from_secs(10), "it waited for the network: {:?}", started.elapsed());
}

#[test]
fn a_non_tor_route_requires_both_the_host_launch_grant_and_matching_configuration() {
    let word = Some("the transport did not start: the transport route does not match the wallet's launch grant");
    let timeout = Duration::from_secs(3);
    let mut c = config("relative/dir", 3);
    let program = Path::new(PROGRAM);
    let got = PipeMailbox::spawn_begin_without_tor(program, &c, timeout).and_then(|start| start.wait());
    assert_eq!(got.err().as_deref(), word);
    c.payments_without_tor = true;
    let got = PipeMailbox::spawn(program, &c, timeout);
    assert_eq!(got.err().as_deref(), word);
    c.direct_chat = true;
    let got = PipeMailbox::spawn(program, &c, timeout);
    assert_eq!(got.err().as_deref(), word);
    c.direct_chat = false;
    c.socks_proxy = "127.0.0.1:1".into();
    let got = PipeMailbox::spawn(program, &c, timeout);
    assert_eq!(got.err().as_deref(), word);
}

#[test]
fn probe_reports_no_relay_when_the_selected_bridge_cannot_be_used() -> TestResult {
    let root = tempfile::tempdir().checked()?;
    let bridges = root.path().join("bridges.txt");
    std::fs::write(&bridges, "intentionally invalid bridge line\n").checked()?;
    let mut child = Command::new(PROGRAM)
        .arg("probe-relay")
        .arg(root.path())
        .arg(bridges)
        .arg("3")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn().checked()?;
    child.stdin.take().checked()?.write_all(b"wss://relay.invalid/\n").checked()?;
    let out = child.wait_with_output().checked()?;
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stdout.is_empty(), "{}", String::from_utf8_lossy(&out.stdout));
    // since 0.5.1G the probe names why Tor did not start (the connection
    // check shows it); it never repeats the bridge line it was given
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.starts_with("probe-relays: ") && said.lines().count() == 1, "{said}");
    assert!(!said.contains("intentionally invalid bridge line"), "{said}");
    assert!(!root.path().join("tor").exists());
    Ok(())
}

/// Brings up Tor for real and seals one message. Uses the network: run it on
/// purpose with `cargo test -- --ignored`.
#[test]
#[ignore = "bootstraps Tor over the network"]
fn live_the_process_brings_up_tor_and_seals() -> TestResult {
    let dir = std::env::temp_dir().join(format!("fly-mailbox-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).checked()?;
    let c = config(&dir.to_string_lossy(), 180);
    let to = *c.contacts.first().checked()?;
    let started = Instant::now();
    let mut m = PipeMailbox::spawn(Path::new(PROGRAM), &c, Duration::from_secs(30)).checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "the transport did not start")))?;
    println!("Tor came up in {:?}", started.elapsed());
    let envelope = m
        .seal(&to, "BEGINSLATEPACK. 4H1qx1wHe668tFW yC2gfL8PPd8kSgv pcXQhyRkHbyKHZg GN75o7uWoT3dkib R2tj1fFGN2FoRLY GWmtgsneoXf7N4D uVWuyZSamPhfF1u AHRaYWvhF7jQvKx wNJAc7qmVm9JVcm NJLEw4k5BU7jY6S eb. ENDSLATEPACK.")
        .checked()?;
    assert!(!envelope.bytes.is_empty());
    // the relay does not exist: honest "unknown", through Tor
    println!("publish to a relay that does not exist: {:?}", m.publish(&envelope));
    assert!(m.next_incoming().is_none());
    drop(m);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
