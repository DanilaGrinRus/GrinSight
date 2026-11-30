//! Source-bound regression guard for the local SDK fork, not a whole-app log audit.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

use std::{fs, path::Path};

fn inspect(dir: &Path, sites: &mut usize) -> TestResult {
    for entry in fs::read_dir(dir).checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "SDK source is available")))? {
        let entry = entry.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "SDK entry")))?;
        let kind = entry.file_type().checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "SDK entry type")))?;
        assert!(!kind.is_symlink(), "SDK source must not contain links");
        if kind.is_dir() {
            inspect(&entry.path(), sites)?;
        } else if entry.path().extension().is_some_and(|ext| ext == "rs") {
            let source = fs::read_to_string(entry.path()).checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "SDK Rust source")))?;
            for forbidden in ["tracing::", "log::", "#[instrument", "#[tracing"] {
                assert!(!source.contains(forbidden), "unreviewed SDK logging path: {forbidden}");
            }
            *sites = sites.saturating_add(source.matches("crate::fly_private_log!").count());
        }
    }
    Ok(())
}

#[test]
fn pinned_sdk_forks_have_no_upstream_tracing_calls() -> TestResult {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().checked()?;
    for (dir, expected) in [("nostr-relay-pool-0.44.3-privacy", 49), ("nostr-sdk-0.44.1-privacy", 10)] {
        let root = repo.join("vendor").join(dir).join("src");
        let lib = fs::read_to_string(root.join("lib.rs")).checked()?;
        assert!(lib.contains("macro_rules! fly_private_log { ($($arg:tt)*) => {{}}; }"));
        let mut sites = 0;
        inspect(&root, &mut sites)?;
        assert_eq!(sites, expected, "SDK fork changed; review privacy boundary");
    }
    Ok(())
}
