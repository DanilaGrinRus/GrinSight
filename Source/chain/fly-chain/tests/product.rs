//! The program as a product is built: without the test network.
#![cfg(not(feature = "test-net"))]

#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};

use std::process::Command;

const FLY: &str = env!("CARGO_BIN_EXE_fly-chain");

/// The network of automated tests, with its tiny proofs of work and its
/// starting point read from a file, is not in the product.
#[test]
fn the_product_does_not_serve_the_test_network() -> TestResult {
    let dir = std::env::temp_dir().join(format!("fly-chain-product-{}", std::process::id()));
    std::fs::create_dir_all(&dir).checked()?;
    std::fs::write(dir.join("start.json"), b"{}").checked()?;
    let out = Command::new(FLY)
        .args(["headers", "--network", "automated", "--seconds", "2", "--data"])
        .arg(&dir)
        .output()
        .checked()?;
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        if cfg!(feature = "qa-tools") {
            "fly-chain: the network of automated tests is not served by this program"
        } else {
            "fly-chain: unsupported command"
        }
    );
    assert!(out.stdout.is_empty());
    Ok(())
}

/// The real networks start from the point compiled in, which this build
/// has as a release point (ed. 0.35: Mainnet 4 115 520, Testnet 3 345 840),
/// unless the user left a point of their own
/// in the data directory; one that does not pass its check stops the
/// program instead of being passed over.
#[test]
fn the_point_of_a_real_network() -> TestResult {
    use fly_chain::{starting_point, PointKind, OWN_POINT_FILE};
    use fly_chain_headers::{baked_point, Net};
    let dir = std::env::temp_dir().join(format!("fly-chain-point-{}", std::process::id()));
    std::fs::create_dir_all(&dir).checked()?;
    for net in [Net::Main, Net::Test] {
        let point = starting_point(net, &dir).checked()?;
        assert_eq!(point.kind, PointKind::Release);
        assert!(!point.kind.provisional());
        assert_eq!(point.record, baked_point(net).checked()?.record);
    }
    // A legacy file from the other network stays in place until opened correctly.
    let main = baked_point(Net::Main).checked()?.record;
    let legacy = dir.join(OWN_POINT_FILE);
    std::fs::write(&legacy, main).checked()?;
    let mismatch = starting_point(Net::Test, &dir).err().checked()?;
    assert!(mismatch.contains("the previous starting point belongs to another network"), "{mismatch}");
    assert_eq!(std::fs::read(&legacy).checked()?, main);
    let point = starting_point(Net::Main, &dir).checked()?;
    assert_eq!((point.kind, point.record.as_slice()), (PointKind::ReleaseAfterRetirement, main));
    assert!(!point.kind.provisional());
    assert!(!legacy.exists());
    let mut long = main.to_vec();
    long.resize(fly_chain_headers::checkpoint::MAX_RECORD_LEN.saturating_add(1), b' ');
    std::fs::write(&legacy, &long).checked()?;
    assert_eq!(starting_point(Net::Main, &dir).checked()?.kind, PointKind::ReleaseAfterRetirement);
    assert!(!legacy.exists());
    let archived = std::fs::read_dir(dir.join("retired-points-v1")).checked()?
        .map(|slot| std::fs::read(slot?.path().join(OWN_POINT_FILE)))
        .collect::<std::io::Result<Vec<_>>>().checked()?;
    assert!(archived.iter().any(|bytes| bytes == main));
    assert!(archived.contains(&long));
    // the network of automated tests is not served, own point or not
    assert_eq!(
        starting_point(Net::Automated, &dir).err().as_deref(),
        Some("the network of automated tests is not served by this program")
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!PointKind::Release.provisional());
    assert_eq!(PointKind::Release.note(), "built-in starting point: vouched for by the program");
    Ok(())
}
