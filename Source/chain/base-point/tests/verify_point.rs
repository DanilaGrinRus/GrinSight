//! The program for people who want to check a point without a wallet. A valid
//! answer needs the finished `base.gszkr`: `GRINSIGHT_BASE_POINT` names it.
use std::{path::Path, process::Command};

fn run(args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_verify-point")).args(args).output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (out.status.code(), text(&out.stdout), text(&out.stderr))
}

#[test]
fn everything_but_a_point_is_rejected_with_a_reason() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    for (file, why) in [
        ("GrinSight-Mainnet-4149868.gsz", "earlier format"),
        ("GrinSight-Mainnet-4149868.gskpoint", "earlier format"),
        ("Grin-Mainnet-2-r0-320.gsz", "earlier format"),
    ] {
        let (code, said, error) = run(&[data.join(file).to_str().unwrap()]);
        assert_eq!((code, said.as_str()), (Some(1), ""), "{file}: {error}");
        assert!(error.starts_with("REJECTED: ") && error.contains(why), "{file}: {error}");
    }
    assert_eq!(run(&[]).0, Some(2));
    assert_eq!(run(&["a", "b"]).0, Some(2));
    assert_eq!(run(&[data.join("missing").to_str().unwrap()]).0, Some(2));
}

#[test]
#[ignore = "needs the finished base.gszkr in GRINSIGHT_BASE_POINT"]
fn the_finished_point_is_valid() {
    let file = std::env::var("GRINSIGHT_BASE_POINT").unwrap();
    let (code, said, error) = run(&[&file]);
    assert_eq!(code, Some(0), "{error}");
    assert!(said.starts_with("VALID point\n"));
    println!("{said}");
    // the setting of a point maker's computer changes nothing
    let out = Command::new(env!("CARGO_BIN_EXE_verify-point")).arg(&file).env("RISC0_DEV_MODE", "1").output().unwrap();
    assert_eq!(out.status.code(), Some(0));
}
