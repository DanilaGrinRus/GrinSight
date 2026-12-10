use super::*;
use std::fs;
#[test]
fn the_ui_accepts_only_a_saved_point_receipt() {
    assert_eq!(saved_point_height(&json!({"saved":true,"height":4_115_520})), Some(4_115_520));
    for invalid in [json!({"point":{"height":4_115_520}}), json!({"saved":false,"height":4_115_520}),
        json!({"saved":true}), json!({"saved":true,"height":"4115520"})] {
        assert!(saved_point_height(&invalid).is_none());
    }
}

/// Each reason the chain program gives for making no point is told
/// apart, in the window's own words, and each says nothing changed.
#[test]
fn why_no_point_was_made_is_said_plainly() {
    let said = [
        "a starting point is made only when the tip is confirmed by public nodes; it is not yet",
        "a starting point is not made while what is confirmed is provisional: nobody vouches",
        "no new starting point can be made yet: it would be at block 20",
        "the chain process is busy; ask again in a moment",
        "something never heard before",
    ]
    .map(no_point);
    let mut different: Vec<&str> = said.to_vec();
    different.sort_unstable();
    different.dedup();
    assert_eq!(different.len(), said.len());
    assert_eq!(no_point("the chain process did not answer"), said[3]);
    assert_eq!(no_point("the chain process is not running now"), said[3]);
    for line in said {
        assert!(line.ends_with(tr("Nothing was changed.", "Ничего не изменено.")), "{line}");
        assert!(!line.contains("provisional") && !line.contains("chain process"), "{line}");
    }
}

#[test]
fn node_options_ignore_invalid_legacy_points_and_preserve_old_files() -> std::io::Result<()> {
    let dir = std::env::temp_dir().join(format!("fly-migration-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let profile = dir.join("profile");
    let id = "0123456789abcdef0123456789abcdef";
    fs::create_dir(&profile)?;
    fs::create_dir(profile.join(format!("wallet-{id}")))?;
    let source = dir.join("own-point.json");
    fs::create_dir(&source)?;
    fs::write(dir.join(OWN_NODES), b"configured nodes")?;
    let chain = profile.join(format!("chain-{id}"));
    sync_own_at(&profile)?;
    assert_eq!(fs::read(chain.join(OWN_NODES))?, b"configured nodes");
    assert!(!chain.join("own-point.json").exists());
    fs::write(chain.join("own-point.json"), b"legacy data")?;
    fs::remove_file(dir.join(OWN_NODES))?;
    sync_own_at(&profile)?;
    assert!(!chain.join(OWN_NODES).exists());
    assert_eq!(fs::read(chain.join("own-point.json"))?, b"legacy data");
    fs::remove_file(chain.join("own-point.json"))?;
    fs::remove_dir(source)?;
    fs::remove_dir(chain)?;
    fs::remove_dir(profile.join(format!("wallet-{id}")))?;
    fs::remove_dir(profile)?;
    fs::remove_dir(dir)
}
