//! How Tor is reached: directly or through bridges (decision of the
//! author, 24.11: obfs4 and Snowflake, the bridges at hand in a couple of
//! clicks).
//!
//! The window only writes down the user's choice: a file of bridge lines
//! next to the profile folder, named to the wallet process, which hands
//! its text to every process that uses Tor. Those processes read and check
//! the lines for real; what is checked here is only that a line looks like
//! a bridge line, so that a slip is said at once and not at the next
//! start. No file, or a file without lines, is "directly".
use std::path::{Path, PathBuf};

/// Name of the file, next to the profile folder.
pub(crate) const FILE: &str = "tor-bridges.txt";
pub(crate) const MAX_FILE: usize = 60_000;
#[path = "../../../tor-bridges/src/wallet_file.rs"]
mod wallet_file;
#[path = "../../../tor-bridges/src/shared_list.rs"]
pub(crate) mod shared_list;
pub(crate) use wallet_file::{bridge_lines, built_in, starts_slowly};
pub(crate) use wallet_file::MAX_LINES;
use wallet_file::{is_ours, FOUND, looks_like_a_bridge, HEAD, MAX_LINE};

/// The user's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// The ordinary way, no bridges.
    Direct,
    /// The built-in obfs4 bridges.
    Obfs4,
    /// Snowflake.
    Snowflake,
    /// Lines the user gave.
    Own,
    /// WebTunnel bridge lines supplied by the user.
    WebTunnel,
    /// The built-in meek bridge: very slow, for where nothing else gets through.
    Meek,
}

impl Mode {
    /// The choice by its number in the window.
    pub(crate) fn of(index: i32) -> Option<Mode> {
        match index {
            0 => Some(Mode::Direct),
            1 => Some(Mode::Obfs4),
            2 => Some(Mode::Snowflake),
            3 => Some(Mode::Own),
            4 => Some(Mode::WebTunnel),
            5 => Some(Mode::Meek),
            _ => None,
        }
    }

    /// Its number in the window.
    pub(crate) fn index(self) -> i32 {
        match self {
            Mode::Direct => 0,
            Mode::Obfs4 => 1,
            Mode::Snowflake => 2,
            Mode::Own => 3,
            Mode::WebTunnel => 4,
            Mode::Meek => 5,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Mode::Direct => "direct",
            Mode::Obfs4 => "obfs4",
            Mode::Snowflake => "snowflake",
            Mode::Own => "own",
            Mode::WebTunnel => "webtunnel",
            Mode::Meek => "meek",
        }
    }
}

/// Why the user's lines are not taken. `usize` is the number of the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnError {
    /// No line at all.
    Empty,
    /// More than [`MAX_LINES`].
    TooMany,
    /// A line longer than [`MAX_LINE`].
    TooLong(usize),
    ListTooLong,
    /// A line that does not look like a bridge line.
    NotABridge(usize),
    NotWebTunnel(usize),
}

/// The user's lines, tidied: one bridge a line, nothing else. Empty lines
/// and lines that begin with `#` are dropped.
pub(crate) fn check_own(text: &str, mode: Mode) -> Result<Vec<String>, OwnError> {
    let mut lines = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let number = n.saturating_add(1);
        if lines.len() >= MAX_LINES {
            return Err(OwnError::TooMany);
        }
        if line.len() > MAX_LINE {
            return Err(OwnError::TooLong(number));
        }
        if mode == Mode::WebTunnel {
            if !wallet_file::is_webtunnel_bridge(line) {
                return Err(OwnError::NotWebTunnel(number));
            }
        } else if !looks_like_a_bridge(line) {
            return Err(OwnError::NotABridge(number));
        }
        lines.push(line.to_string());
    }
    if lines.is_empty() {
        return Err(OwnError::Empty);
    }
    Ok(lines)
}

/// The text of the file for a choice: its first line names the choice, the
/// bridges follow. For "directly" there is nothing to write.
pub(crate) fn file_text(mode: Mode, own: &str) -> Result<String, OwnError> {
    let lines = match mode {
        Mode::Direct => return Ok(String::new()),
        Mode::Obfs4 => built_in("obfs4"),
        Mode::Snowflake => built_in("snowflake"),
        Mode::Meek => built_in("meek"),
        Mode::Own | Mode::WebTunnel => check_own(own, mode)?,
    };
    if lines.is_empty() {
        return Err(OwnError::Empty);
    }
    let recipe = format!("{HEAD}{}\n{}\n", mode.word(), lines.join("\n"));
    if recipe.len() > MAX_FILE { return Err(OwnError::ListTooLong); }
    Ok(recipe)
}

/// The file for bridges the wallet itself chose to try: some of the built-in
/// ones, or ones the Tor Project gave.
pub(crate) fn found_text(mode: Mode, lines: &[String]) -> Result<String, OwnError> {
    if mode == Mode::Direct { return Ok(String::new()); }
    let lines = check_own(&lines.join("\n"), mode)?;
    let recipe = format!("{HEAD}{}\n{FOUND}\n{}\n", mode.word(), lines.join("\n"));
    if recipe.len() > MAX_FILE { return Err(OwnError::ListTooLong); }
    Ok(recipe)
}

/// Whether the wallet chose these bridges itself (see [`found_text`]).
pub(crate) fn found_by_the_wallet(text: &str) -> bool { text.lines().nth(1).map(str::trim) == Some(FOUND) }

/// The recipe at `path` if its bridges are ones the wallet chose itself. They
/// are no choice of the owner: when they die, other ways are tried.
pub(crate) fn found_recipe(path: &Path) -> Option<(Mode, String)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE as u64 { return None; }
    let text = std::fs::read_to_string(path).ok()?;
    if !found_by_the_wallet(&text) { return None; }
    let lines: Vec<String> = bridge_lines(&text).map(str::to_owned).collect();
    let mode = read_text(&text).0;
    Some((mode, found_text(mode, &lines).ok()?))
}

/// The folder in the cache of a check where the Tor of the node probe lives.
pub(crate) const NODE: &str = "grin";

/// What a file says: the choice, and the user's own lines when it is
/// theirs. A file with bridges and no first line of ours is the user's own.
pub(crate) fn read_text(text: &str) -> (Mode, String) {
    let lines: Vec<&str> = bridge_lines(text).collect();
    let named = text.lines().next().and_then(|first| first.trim().strip_prefix(HEAD));
    if named == Some("webtunnel") {
        return (Mode::WebTunnel, lines.join("\n"));
    }
    if lines.is_empty() {
        return (Mode::Direct, String::new());
    }
    match named {
        Some("obfs4") if is_ours("obfs4", text, &lines) => (Mode::Obfs4, String::new()),
        Some("snowflake") if is_ours("snowflake", text, &lines) => (Mode::Snowflake, String::new()),
        Some("meek") if is_ours("meek", text, &lines) => (Mode::Meek, String::new()),
        _ => (Mode::Own, lines.join("\n")),
    }
}

/// The file for the wallet whose profile folder is `profile`.
pub(crate) fn file(profile: &Path) -> Option<PathBuf> {
    Some(profile.parent()?.join(FILE))
}

/// Writes the choice down. "Directly" leaves a file without lines: the
/// wallet process takes no file and an empty one the same way.
pub(crate) fn save(path: &Path, mode: Mode, own: &str) -> Result<Result<(), OwnError>, std::io::Error> {
    let text = match file_text(mode, own) {
        Ok(text) => text,
        Err(e) => return Ok(Err(e)),
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // a write that fails leaves the choice made before whole (audit 27 A2):
    // an emptied file would mean «directly»
    let directory = crate::replace_settings(path, &text)?;
    crate::sync_settings_directory(&directory)?;
    Ok(Ok(()))
}

/// The choice that is written down at `path`; "directly" when nothing is.
pub(crate) fn load(path: &Path) -> (Mode, String) {
    use std::io::Read;
    let mut bytes = Vec::new();
    let limit = (MAX_FILE as u64).saturating_add(1);
    match std::fs::File::open(path).and_then(|file| file.take(limit).read_to_end(&mut bytes)) {
        Ok(size) if size <= MAX_FILE => read_text(&String::from_utf8_lossy(&bytes)),
        // too long a file is not ours; shown as the user's own, to be put right
        Ok(_) => (Mode::Own, String::new()),
        Err(_) => (Mode::Direct, String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OBFS4: &str = "obfs4 192.0.2.55:38114 316E643333645F6D79216558614D3931657A5F5F cert=YXJlIGZyZXF1ZW50bHkgZnVsbCBvZiBsaXR0bGUgbWVzc2FnZXMgeW91IGNhbiBmaW5kLg iat-mode=0";
    const PLAIN: &str = "198.51.100.25:443 7DD62766BF2052432051D7B7E08A22F7E34A4543";

    #[test]
    fn the_built_in_bridges_are_those_of_the_bundle() {
        // the file of Tor Expert Bundle 16.0.1, unchanged
        assert_eq!(wallet_file::BUILT_IN.len(), 2668);
        let (obfs4, snowflake) = (built_in("obfs4"), built_in("snowflake"));
        assert_eq!((obfs4.len(), snowflake.len()), (7, 2));
        assert!(obfs4.iter().all(|l| l.starts_with("obfs4 ") && l.contains(" cert=") && l.contains(" iat-mode=")));
        assert!(snowflake.iter().all(|l| l.starts_with("snowflake ") && l.contains(" url=https://") && l.contains(" ice=stun:")));
        assert!(built_in("no-such-kind").is_empty());
        let meek = built_in("meek");
        assert!(meek.len() == 1 && meek.iter().all(|l| l.starts_with("meek_lite ") && l.contains(" url=https://") && l.contains(" front=")));
        // the bundle's fronts, and two more that answered (tor/README.md)
        assert!(snowflake.iter().all(|l| l.contains(" fronts=app.datapacket.com,www.datapacket.com,www.phpmyadmin.net,cdn.kde.org ")));
        // no line of the lists names a program to start
        assert!(obfs4.iter().chain(snowflake.iter()).all(|l| !l.contains("exec") && !l.contains("ClientTransportPlugin")));
    }

    #[test]
    fn a_line_is_told_from_what_is_not_a_bridge_line() {
        for good in [OBFS4, PLAIN, "Bridge 198.51.100.25:443 7DD62766BF2052432051D7B7E08A22F7E34A4543", "webtunnel [2001:db8::1]:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 url=https://example.org/path ver=0.0.1"] {
            assert!(looks_like_a_bridge(good), "{good}");
        }
        for bad in [
            "",
            "hello",
            "obfs4",
            "obfs4 192.0.2.55:38114",
            "192.0.2.55 7DD62766BF2052432051D7B7E08A22F7E34A4543",
            "198.51.100.25:443 7DD62766BF2052432051D7B7E08A22F7E34A45",
            "198.51.100.25:443 7DD62766BF2052432051D7B7E08A22F7E34A454Z",
            "198.51.100.25:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 loose",
            "ClientTransportPlugin obfs4 exec /bin/sh",
            "4bad 198.51.100.25:443 7DD62766BF2052432051D7B7E08A22F7E34A4543",
            "198.51.100.25:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 мост=1",
            "198.51.100.25:443\t7DD62766BF2052432051D7B7E08A22F7E34A4543",
        ] {
            assert!(!looks_like_a_bridge(bad), "{bad}");
        }
    }

    #[test]
    fn the_users_lines_are_tidied_or_refused_with_the_number_of_the_line() {
        let text = format!("# from the site\n\n  {OBFS4}  \r\n{PLAIN}\n");
        let check_own = |text: &str| super::check_own(text, Mode::Own);
        assert_eq!(check_own(&text), Ok(vec![OBFS4.to_string(), PLAIN.to_string()]));
        assert_eq!(check_own(""), Err(OwnError::Empty));
        assert_eq!(check_own("# nothing\n\n"), Err(OwnError::Empty));
        assert_eq!(check_own(&format!("{PLAIN}\nnot a bridge\n{PLAIN}")), Err(OwnError::NotABridge(2)));
        let long = format!("{PLAIN} x={}", "a".repeat(MAX_LINE));
        assert_eq!(check_own(&format!("{PLAIN}\n\n{long}")), Err(OwnError::TooLong(3)));
        assert_eq!(check_own(&vec![PLAIN; MAX_LINES].join("\n")).map(|l| l.len()), Ok(MAX_LINES));
        assert_eq!(check_own(&vec![PLAIN; MAX_LINES.saturating_add(1)].join("\n")), Err(OwnError::TooMany));
    }

    #[test]
    fn webtunnel_keeps_its_method_and_refuses_mixed_or_incomplete_lines() -> std::io::Result<()> {
        let line = "webtunnel [2001:db8::1]:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 url=https://example.org/bridge ver=0.0.1";
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(FILE);
        assert_eq!(save(&path, Mode::WebTunnel, line)?, Ok(()));
        assert_eq!(load(&path), (Mode::WebTunnel, line.to_string()));
        assert_eq!(save(&path, Mode::WebTunnel, &format!("{line}\n{OBFS4}"))?, Err(OwnError::NotWebTunnel(2)));
        assert_eq!(load(&path), (Mode::WebTunnel, line.to_string()));
        assert_eq!(file_text(Mode::WebTunnel, ""), Err(OwnError::Empty));
        let long = format!("{line} padding={}", "a".repeat(1850));
        assert_eq!(file_text(Mode::WebTunnel, &vec![long; MAX_LINES].join("\n")), Err(OwnError::ListTooLong));
        assert_eq!(file_text(Mode::WebTunnel, &format!("webtunnel {PLAIN}")), Err(OwnError::NotWebTunnel(1)));
        assert_eq!(read_text(line), (Mode::Own, line.to_string()));
        Ok(())
    }

    #[test]
    fn a_choice_is_written_down_and_read_back() {
        assert_eq!(file_text(Mode::Direct, "anything"), Ok(String::new()));
        assert_eq!(read_text(""), (Mode::Direct, String::new()));
        assert_eq!(read_text("# GrinSight: obfs4\n"), (Mode::Direct, String::new()));
        for mode in [Mode::Obfs4, Mode::Snowflake, Mode::Meek] {
            let text = file_text(mode, "").unwrap_or_default();
            assert!(text.starts_with("# GrinSight: "));
            assert_eq!(read_text(&text), (mode, String::new()));
            assert_eq!(Mode::of(mode.index()), Some(mode));
        }
        assert_eq!(file_text(Mode::Obfs4, "").map(|t| t.lines().count()), Ok(8));
        assert_eq!(file_text(Mode::Snowflake, "").map(|t| t.lines().count()), Ok(3));
        // the Snowflake bridges saved before the list was renewed keep their name
        let bundle: serde_json::Value = serde_json::from_str(wallet_file::BUILT_IN).unwrap_or_default();
        let earlier: Vec<_> = bundle["bridges"]["snowflake"].as_array().into_iter().flatten().filter_map(|l| l.as_str()).collect();
        assert_eq!(earlier.len(), 2);
        assert_eq!(read_text(&format!("{HEAD}snowflake\n{}\n", earlier.join("\n"))), (Mode::Snowflake, String::new()));
        let own = file_text(Mode::Own, &format!("{PLAIN}\n{OBFS4}")).unwrap_or_default();
        assert_eq!(read_text(&own), (Mode::Own, format!("{PLAIN}\n{OBFS4}")));
        assert_eq!(file_text(Mode::Own, "no"), Err(OwnError::NotABridge(1)));
        // a file somebody changed by hand is shown as the user's own lines
        let changed = format!("# GrinSight: obfs4\n{PLAIN}\n");
        assert_eq!(read_text(&changed), (Mode::Own, PLAIN.to_string()));
        assert_eq!(read_text(PLAIN), (Mode::Own, PLAIN.to_string()));
        assert_eq!(Mode::of(4), Some(Mode::WebTunnel));
        assert_eq!(Mode::of(6), None);
        assert_eq!(Mode::of(-1), None);
    }

    #[test]
    fn bridges_the_wallet_found_keep_the_name_of_their_way() {
        let one = built_in("obfs4").into_iter().take(1).collect::<Vec<_>>();
        for (mode, lines) in [(Mode::Obfs4, one), (Mode::Obfs4, vec![OBFS4.to_string()])] {
            let text = found_text(mode, &lines).unwrap_or_default();
            assert_eq!(read_text(&text), (mode, String::new()), "{text}");
            assert_eq!(bridge_lines(&text).collect::<Vec<_>>(), lines);
        }
        // a line of another kind among them was not put there by the wallet
        let mixed = format!("{HEAD}snowflake\n{FOUND}\n{OBFS4}\n");
        assert_eq!(read_text(&mixed), (Mode::Own, OBFS4.to_string()));
        assert_eq!(found_text(Mode::Obfs4, &[]), Err(OwnError::Empty));
        assert_eq!(found_text(Mode::Direct, &[]), Ok(String::new()));
    }

    #[test]
    fn the_file_is_next_to_the_profile_and_directly_leaves_it_without_lines() {
        let base = std::env::temp_dir().join(format!("fly-ui-tor-{}", std::process::id()));
        let path = file(&base.join("profile")).unwrap_or_default();
        assert_eq!(path, base.join(FILE));
        assert_eq!(load(&path), (Mode::Direct, String::new()));
        assert!(matches!(save(&path, Mode::Snowflake, ""), Ok(Ok(()))));
        assert_eq!(load(&path), (Mode::Snowflake, String::new()));
        // a refused choice changes nothing
        assert!(matches!(save(&path, Mode::Own, "not a bridge"), Ok(Err(OwnError::NotABridge(1)))));
        assert_eq!(load(&path), (Mode::Snowflake, String::new()));
        assert!(matches!(save(&path, Mode::Own, PLAIN), Ok(Ok(()))));
        assert_eq!(load(&path), (Mode::Own, PLAIN.to_string()));
        assert!(matches!(save(&path, Mode::Direct, ""), Ok(Ok(()))));
        assert_eq!(std::fs::read_to_string(&path).unwrap_or_else(|_| "?".into()), "");
        assert_eq!(load(&path), (Mode::Direct, String::new()));
    }

    /// Audit 27 A2: a new choice is written beside the file and put in its
    /// place whole. The file is never emptied first: a write that fails
    /// half-way (a full disk) leaves the bridges chosen before, not «directly».
    #[test]
    fn a_new_choice_takes_the_place_of_the_file_without_emptying_it() -> std::io::Result<()> {
        use std::io::Read;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(FILE);
        assert!(matches!(save(&path, Mode::Own, PLAIN), Ok(Ok(()))));
        // the file as it was, held open: writing into it would show here
        let mut earlier = std::fs::File::open(&path)?;
        let saved = save(&path, Mode::Snowflake, "");
        let mut text = String::new();
        earlier.read_to_string(&mut text)?;
        assert_eq!(read_text(&text), (Mode::Own, PLAIN.to_string()), "the earlier file was written into");
        match saved {
            Ok(Ok(())) => assert_eq!(load(&path), (Mode::Snowflake, String::new())),
            // a system that does not replace a file held open: the choice made before stays whole
            _ => assert_eq!(load(&path), (Mode::Own, PLAIN.to_string())),
        }
        drop(earlier);
        assert!(matches!(save(&path, Mode::Snowflake, ""), Ok(Ok(()))));
        assert_eq!(load(&path), (Mode::Snowflake, String::new()));
        // nothing is left beside it
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
