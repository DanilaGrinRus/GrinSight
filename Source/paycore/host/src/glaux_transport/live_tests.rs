//! Opt-in live I2P test. Use GRINSIGHT_I2P_LIVE=pair on a single machine,
//! or alice/bob on two devices. In the latter case point GRINSIGHT_I2P_EXCHANGE
//! at fresh directories and mirror only alice.glaux5 and bob.glaux5, using
//! atomic renames. The two disposable profiles never leave their devices.
use crate::checked::{Checked, TestResult};
use crate::glaux::Glaux;
use crate::profile::Network;
use fly_paycore_bridge::ports::{Envelope, GlauxControl, Mailbox, Published};
use std::env;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::{tempdir, NamedTempFile};
use zeroize::Zeroizing;

const STARTUP: Duration = Duration::from_secs(1100);
const DELIVERY: Duration = Duration::from_secs(730);
const HANDOFF: Duration = Duration::from_secs(1300);

#[test]
#[ignore = "connects to public I2P with disposable identities"]
fn signed_i2p_chat_restart_and_replay() -> TestResult {
    let role = env::var("GRINSIGHT_I2P_LIVE").checked()?;
    match role.as_str() {
        "pair" => {
            let exchange = tempdir().checked()?;
            thread::scope(|scope| {
                let bob = scope.spawn(|| run("bob", exchange.path()));
                let alice = run("alice", exchange.path());
                let other = bob.join().checked()?;
                alice.and(other)
            })
        }
        "alice" | "bob" => {
            let exchange = PathBuf::from(env::var_os("GRINSIGHT_I2P_EXCHANGE").checked()?);
            assert!(exchange.is_absolute() && exchange.is_dir());
            run(&role, &exchange)
        }
        _ => Err("Set GRINSIGHT_I2P_LIVE to pair, alice or bob".into()),
    }
}

fn ready(mail: &Glaux, role: &str, start: Instant) -> TestResult<String> {
    loop {
        let status = mail.status();
        assert!(status["enabled"] == true && status["route"] == "i2p");
        assert!(status["listen"] == "" && status["advertise"] == "" && status["outside_udp"] == "");
        assert!(!mail.discovering_nearby());
        let state = status["i2p_state"].as_str().checked()?;
        if state == "ready" {
            let address = status["i2p"].as_str().checked()?;
            assert!(super::sam::valid_address(address));
            eprintln!("{role}: I2P ready in {:?}", start.elapsed());
            return Ok(address.to_owned());
        }
        if state == "error" || start.elapsed() >= STARTUP {
            return Err(format!("{role}: I2P startup failed ({state})").into());
        }
        thread::sleep(Duration::from_millis(250));
    }
}

fn exchange_card(role: &str, dir: &Path, invite: &str) -> TestResult<String> {
    assert!(invite.starts_with("glaux5:") && invite.len() <= 1024);
    let mut public = NamedTempFile::new_in(dir).checked()?;
    public.write_all(invite.as_bytes()).checked()?;
    public.flush().checked()?;
    public
        .persist_noclobber(dir.join(format!("{role}.glaux5")))
        .checked()?;
    eprintln!("{role}: public invitation ready");
    let peer = dir.join(if role == "alice" {
        "bob.glaux5"
    } else {
        "alice.glaux5"
    });
    let start = Instant::now();
    while !peer.try_exists().checked()? {
        if start.elapsed() >= HANDOFF {
            return Err("Timed out waiting for peer invitation".into());
        }
        thread::sleep(Duration::from_millis(250));
    }
    let mut wire = String::new();
    File::open(peer)
        .checked()?
        .take(1025)
        .read_to_string(&mut wire)
        .checked()?;
    assert!(wire.starts_with("glaux5:") && wire.len() <= 1024);
    Ok(wire)
}

fn send(mail: &mut Glaux, role: &str, step: &str, envelope: &Envelope) -> TestResult {
    let start = Instant::now();
    while start.elapsed() < DELIVERY {
        match mail.publish_chat(envelope) {
            Published::Accepted => {
                eprintln!("{role}: {step} authenticated ACK in {:?}", start.elapsed());
                return Ok(());
            }
            Published::Busy => thread::sleep(Duration::from_millis(100)),
            Published::Unknown => {
                eprintln!("{role}: {step} no ACK yet, retrying same envelope");
                thread::sleep(Duration::from_secs(2));
            }
            Published::Expired | Published::Full => return Err("Delivery rejected".into()),
        }
    }
    Err(format!("{role}: {step} timed out without authenticated ACK").into())
}

fn receive(mail: &mut Glaux, from: &[u8; 32], text: &str) -> TestResult<[u8; 32]> {
    let start = Instant::now();
    while start.elapsed() < HANDOFF {
        if let Some(incoming) = mail.next_incoming() {
            assert!(
                incoming.from == *from && incoming.text == text,
                "Unexpected or duplicate delivery"
            );
            return Ok(incoming.id);
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(format!("Timed out waiting for {text}").into())
}

fn run(role: &str, exchange: &Path) -> TestResult {
    let profile = tempdir().checked()?;
    let mut root = Zeroizing::new([0_u8; 32]);
    getrandom::getrandom(&mut *root).checked()?;
    let open = || {
        Glaux::new(
            &root,
            Network::Automated.tag(),
            None,
            profile.path().to_owned(),
        )
        .checked()
    };
    let start = Instant::now();
    let mut mail = open()?;
    mail.configure_route(true, "", "", None, Some("i2p"))?;
    let address = ready(&mail, role, start)?;
    let issued = mail.issue_invite(1)?;
    let invite = issued["invite"].as_str().checked()?;
    let wire = exchange_card(role, exchange, invite)?;
    let (key, _, _) = mail.inspect_invite(&wire)?;
    let (route, _) = mail.invite_addresses(&wire, None, &key)?;
    assert!(route.direct.is_none() && super::sam::valid_address(&route.endpoint));
    assert!(route.endpoint != address);
    let contacts = [(key, wire)];
    mail.update_contacts(&contacts);

    if role == "alice" {
        let original = mail.seal(&key, "probe")?;
        send(&mut mail, role, "probe", &original)?;
        let reply = receive(&mut mail, &key, "reopened")?;
        mail.finish_incoming(&reply)?;
        // Re-send the exact ciphertext to the original invitation after Bob's restart.
        send(&mut mail, role, "replay", &original)?;
        let last = mail.seal(&key, "last")?;
        send(&mut mail, role, "last", &last)?;
        let done = receive(&mut mail, &key, "done")?;
        mail.finish_incoming(&done)?;
    } else {
        let first = receive(&mut mail, &key, "probe")?;
        // Leave the authenticated message pending while the receiver restarts.
        thread::sleep(Duration::from_secs(2));
        let restart = Instant::now();
        drop(mail);
        mail = open()?;
        mail.update_contacts(&contacts);
        assert!(ready(&mail, role, restart)? == address);
        assert!(mail.status()["invite"] == invite);
        let pending = receive(&mut mail, &key, "probe")?;
        assert!(first == pending);
        mail.finish_incoming(&pending)?;
        let reply = mail.seal(&key, "reopened")?;
        send(&mut mail, role, "reopened", &reply)?;
        let last = receive(&mut mail, &key, "last")?;
        assert!(first != last);
        mail.finish_incoming(&last)?;
        let done = mail.seal(&key, "done")?;
        send(&mut mail, role, "done", &done)?;
    }
    // Let the last receipt leave before closing. Poll twice to cover cursor wrap.
    thread::sleep(Duration::from_secs(2));
    for _ in 0..2 {
        assert!(mail.next_incoming().is_none(), "Duplicate inbox entry");
    }
    assert!(mail.status()["inbox_issue"].is_null());
    eprintln!("{role}: complete in {:?}", start.elapsed());
    Ok(())
}
