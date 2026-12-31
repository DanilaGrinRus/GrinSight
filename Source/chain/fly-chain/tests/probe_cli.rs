//! The diagnostic commands are opt-in: a product build knows none of them.

#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};
use std::process::Command;

const FLY: &str = env!("CARGO_BIN_EXE_fly-chain");

#[test]
fn diagnostics_are_opt_in() -> TestResult {
    let (_, features) = include_str!("../Cargo.toml").split_once("[features]").checked()?;
    let (_, from_default) = features.split_once("\ndefault").checked()?;
    let (_, list) = from_default.split_once('[').checked()?;
    let (defaults, _) = list.split_once(']').checked()?;
    assert!(defaults.trim().is_empty());
    Ok(())
}

#[test]
fn help_matches_compiled_availability() -> TestResult {
    let out = Command::new(FLY).arg("--help").output().checked()?;
    assert_eq!(out.status.code(), Some(2));
    let help = String::from_utf8_lossy(&out.stderr);
    if cfg!(feature = "qa-tools") {
        assert!(help.contains("fly-chain headers|state|blocks|old|select|segments|point|tor --network"));
        return Ok(());
    }
    assert_eq!(help.trim(), "fly-chain: unsupported command");
    for command in ["headers", "state", "blocks", "old", "select", "segments", "point", "tor"] {
        let rejected = Command::new(FLY).arg(command).output().checked()?;
        assert_eq!(rejected.status.code(), Some(2));
        assert_eq!(rejected.stderr, out.stderr);
        assert!(rejected.stdout.is_empty());
    }
    Ok(())
}
