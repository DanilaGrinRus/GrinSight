//! The network proof diagnostic is opt-in, including in the test-network build.

#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};
use std::process::Command;

const FLY: &str = env!("CARGO_BIN_EXE_fly-chain");
const DEFERRED: &str = "Проба доказательств заголовков отложена и не входит в эту сборку (собрать с --features header-proofs-probe)";

#[test]
fn header_proofs_are_opt_in() -> TestResult {
    let (_, features) = include_str!("../Cargo.toml").split_once("[features]").checked()?;
    let (_, from_default) = features.split_once("\ndefault").checked()?;
    let (_, list) = from_default.split_once('[').checked()?;
    let (defaults, _) = list.split_once(']').checked()?;
    assert!(!defaults.contains("header-proofs-probe"));
    Ok(())
}

#[cfg(not(feature = "header-proofs-probe"))]
#[test]
fn the_disabled_probe_exits_before_network_or_storage() -> TestResult {
    let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).checked()?;
    socket.set_nonblocking(true).checked()?;
    let peer = socket.local_addr().checked()?.to_string();
    let work = tempfile::tempdir().checked()?;
    let data = work.path().join("unused");
    let out = Command::new(FLY)
        .args(["proofs", "--network", "test", "--peer", &peer, "--seconds", "1", "--data"])
        .arg(&data)
        .output().checked()?;
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert_eq!(String::from_utf8_lossy(&out.stderr).trim(), DEFERRED);
    assert!(!data.exists());
    assert!(matches!(socket.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock));
    Ok(())
}

#[test]
fn probe_help_matches_compiled_availability() -> TestResult {
    let out = Command::new(FLY).arg("--help").output().checked()?;
    let help = String::from_utf8_lossy(&out.stderr);
    if cfg!(feature = "header-proofs-probe") {
        assert!(help.contains("fly-chain proofs --network"));
        assert!(!help.contains(DEFERRED));
    } else {
        assert!(help.lines().any(|line| line == DEFERRED));
        assert!(!help.contains("[--sample N]"));
    }
    Ok(())
}
