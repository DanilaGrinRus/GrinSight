#[path = "../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../chain/headers/points")
        .join(name)
}
fn run(command: &str, net: &str, args: &[&Path]) -> TestResult<bool> {
    Ok(Command::new(env!("CARGO_BIN_EXE_grin-proof-provider"))
        .args([command, net])
        .args(args)
        .output()
        .checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "launch provider")))?
        .status
        .success())
}

#[test]
fn imports_the_real_pair_preserves_the_previous_publication_and_rejects_mismatches() -> TestResult {
    let test = tempfile::tempdir().checked()?;
    let out = test.path().join("publication");
    let point = fixture("main.json");
    let history = fixture("main.history");
    assert!(run("bundle", "main", &[&point, &history, &out])?);
    assert!(run("check", "main", &[&out])?);
    assert!(!run("check", "test", &[&out])?);
    let manifest = out.join("manifest.json");
    let good = fs::read(&manifest).checked()?;
    assert!(run("bundle", "main", &[&point, &history, &out])?);
    assert_eq!(good, fs::read(&manifest).checked()?);
    assert_eq!(1, fs::read_dir(out.join("objects")).checked()?.count());

    let incomplete = test.path().join("truncated.proof");
    fs::write(&incomplete, b"GSHP1").checked()?;
    assert!(!run("bundle", "main", &[&point, &incomplete, &out])?);
    assert!(!run(
        "bundle",
        "main",
        &[&fixture("mainnet-4110480.json"), &history, &out]
    )?);
    assert_eq!(good, fs::read(&manifest).checked()?);

    let mut changed: Value = serde_json::from_slice(&good).checked()?;
    *changed.get_mut("total_work").checked()? = 0.into();
    fs::write(&manifest, serde_json::to_vec(&changed).checked()?).checked()?;
    assert!(!run("check", "main", &[&out])?);
    *changed.get_mut("method").checked()? = "Verified".into();
    fs::write(&manifest, serde_json::to_vec(&changed).checked()?).checked()?;
    assert!(!run("check", "main", &[&out])?);

    fs::write(&manifest, &good).checked()?;
    let object = fs::read_dir(out.join("objects"))
        .checked()?
        .next()
        .checked()?
        .checked()?
        .path();
    fs::write(object.join("history.proof"), b"x").checked()?;
    assert!(!run("check", "main", &[&out])?);
    fs::write(&manifest, vec![b' '; 4097]).checked()?;
    assert!(!run("check", "main", &[&out])?);
    Ok(())
}

#[test]
fn corrupt_source_cannot_publish() -> TestResult {
    let dir = tempfile::tempdir().checked()?;
    let input = dir.path().join("broken.bin");
    fs::write(&input, [0, 3, 0, 1]).checked()?;
    let out = dir.path().join("public");
    let result = Command::new(env!("CARGO_BIN_EXE_grin-proof-provider"))
        .args(["generate", "main"])
        .arg(&input)
        .arg("300")
        .arg(&out)
        .output()
        .checked()?;
    assert!(!result.status.success());
    assert!(!out.join("manifest.json").exists());
    Ok(())
}
