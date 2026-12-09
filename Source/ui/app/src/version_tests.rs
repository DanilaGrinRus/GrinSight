use super::APP_VERSION;

/// The version is three numbers with dots between them, and it stands
/// in the source exactly once, on a line of its own, in the form the
/// packing scripts look for.
#[test]
fn the_version_is_three_numbers_on_the_line_the_scripts_read() {
    let parts: Vec<&str> = APP_VERSION.trim_end_matches(|c: char| c.is_ascii_uppercase()).split('.').collect();
    assert_eq!(parts.len(), 3, "{APP_VERSION}");
    for part in parts {
        assert!(!part.is_empty() && part.len() <= 2 && part.bytes().all(|b| b.is_ascii_digit()), "{APP_VERSION}");
        assert!(part == "0" || !part.starts_with('0'), "{APP_VERSION}");
    }
    let line = format!("pub const APP_VERSION: &str = \"{APP_VERSION}\";");
    // 0.5.2B: the node gives the same version through Tor
    let chain = include_str!("../../../chain/fly-chain/src/lib.rs");
    assert!(chain.contains(&format!("pub const GRINSIGHT_VERSION: &str = \"{APP_VERSION}\";")), "fly-chain GRINSIGHT_VERSION");
    assert_eq!(include_str!("lib.rs").lines().filter(|l| *l == line).count(), 1);
}

/// The login screen names the same version.
#[test]
fn the_window_names_the_version() {
    let shown = super::fill(super::tr("GrinSight {} · a wallet for people", "GrinSight {} · кошелёк для людей"), &[APP_VERSION]);
    assert!(shown.contains(&format!("GrinSight {APP_VERSION} ")), "{shown}");
}
