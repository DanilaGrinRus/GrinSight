//! Several wallets side by side.
//!
//! A wallet is a profile folder: the sealed `profile.json` and what the
//! wallet process keeps next to it. The first wallet lives where the only
//! one always lived; the second is the same folder name with `-2`, and so
//! on. Nothing of the first is moved or renamed. Which one opens is one
//! number in `wallet.txt` beside them; the Android service reads the same
//! file (`WalletChoice.java`). A missing or unreadable file means the first.
//!
//! Each wallet has its own password, journal, chain files and connection
//! choice. They share the tail guard root (it is keyed by the wallet's own
//! id), the window's preferences and the list of Tor bridges.

use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The file with the number of the wallet to open.
pub(crate) const CHOICE: &str = "wallet.txt";
/// Most wallets side by side.
pub(crate) const MOST: u32 = 20;

thread_local! {
    /// Where the first wallet lives: the profile folder the program was started with.
    static FIRST: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// One wallet that exists on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Slot {
    pub number: u32,
    /// `main` or `test`, as its profile file says in the clear.
    pub network: Option<String>,
}

/// The profile folder of wallet `number`, counted from one.
pub(crate) fn folder(first: &Path, number: u32) -> Option<PathBuf> {
    match number {
        1 => Some(first.to_path_buf()),
        2..=MOST => {
            let name = first.file_name()?.to_str()?;
            Some(first.with_file_name(format!("{name}-{number}")))
        }
        _ => None,
    }
}

fn network_of(profile: &Path) -> Option<String> {
    if !std::fs::symlink_metadata(profile).ok()?.is_dir() {
        return None;
    }
    let file = profile.join("profile.json");
    let meta = std::fs::symlink_metadata(&file).ok()?;
    if !meta.is_file() || meta.len() > 8 * 1024 {
        return None;
    }
    let text = std::fs::read_to_string(file).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let object = value.as_object()?;
    if object.get("format")?.as_str()? != "grinsight-fly-profile" {
        return None;
    }
    match object.get("network") {
        None => Some("main".into()),
        Some(value) => match value.as_str()? {
            network @ ("main" | "test") => Some(network.to_owned()),
            _ => None,
        },
    }
}

/// The host retains its publication lock across removal and creation.
/// Any other entry (including a journal without its profile) still owns
/// the number. Restoring by directory rename needs a truly empty target.
fn vacant(profile: &Path, allow_lock: bool) -> bool {
    match std::fs::symlink_metadata(profile) {
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        Ok(meta) if meta.is_dir() => std::fs::read_dir(profile).is_ok_and(|mut entries| {
            let Some(entry) = entries.next() else { return true };
            allow_lock && entry.is_ok_and(|entry| {
                entry.file_name() == "profile.publish.lock"
                    && std::fs::symlink_metadata(entry.path()).is_ok_and(|m| m.is_file() && m.len() == 0)
            }) && entries.next().is_none()
        }),
        Ok(_) => false,
    }
}

/// Older hosts could leave sender metadata behind after deleting a wallet.
/// Hide only this exact residue. Never erase it or make the slot reusable:
/// free() and archive restoration still require a vacant directory.
fn sender_residue_only(profile: &Path) -> bool {
    if !std::fs::symlink_metadata(profile).is_ok_and(|m| m.is_dir()) { return false; }
    let Ok(entries) = std::fs::read_dir(profile) else { return false };
    let mut sender_dir = false;
    let mut route = false;
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let name = entry.file_name();
        // up to 0.6.3 a deleted wallet left the choice of its connection
        if name == "connection-route.json" {
            if !entry.file_type().is_ok_and(|kind| kind.is_file()) { return false; }
            route = true;
            continue;
        }
        if name == "profile.publish.lock" {
            if !std::fs::symlink_metadata(entry.path()).is_ok_and(|m| m.is_file() && m.len() == 0) { return false; }
            continue;
        }
        let Some(id) = name.to_str().and_then(|name| name.strip_prefix("senders-")) else { return false };
        if sender_dir || id.len() != 32 || !id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return false;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) { return false; }
        let Ok(mut files) = std::fs::read_dir(entry.path()) else { return false };
        if !files.all(|f| f.is_ok_and(|f| f.file_name() == "state.bin" && f.file_type().is_ok_and(|kind| kind.is_file()))) {
            return false;
        }
        sender_dir = true;
    }
    sender_dir || route
}

/// Recheck the destination before showing the password prompt and before
/// locking the current wallet. Another instance can remove a listed wallet.
pub(crate) fn can_open(number: u32) -> bool {
    first().and_then(|base| folder(&base, number)).and_then(|path| network_of(&path)).is_some()
}

/// The wallets that exist, in order.
pub(crate) fn list(first: &Path) -> Vec<Slot> {
    (1..=MOST)
        .filter_map(|number| {
            let path = folder(first, number)?;
            if vacant(&path, true) { return None; }
            let network = network_of(&path);
            if network.is_none() && sender_residue_only(&path) { return None; }
            Some(Slot { number, network })
        })
        .collect()
}

/// The lowest number no wallet has yet.
pub(crate) fn free(first: &Path) -> Option<u32> {
    first_vacant(first, true)
}

fn first_vacant(first: &Path, allow_lock: bool) -> Option<u32> {
    (1..=MOST).find(|number| folder(first, *number).is_some_and(|dir| {
        if !vacant(&dir, allow_lock) { return false; }
        // Only desktop installations can collect profiles in a shared folder.
        #[cfg(not(target_os = "android"))]
        if *number == 1 && crate::app_layout::ProfileSearch::is_collection_anchor(&dir) {
            return false;
        }
        true
    }))
}

/// The number written down; the first wallet when nothing usable is.
pub(crate) fn chosen(first: &Path) -> u32 {
    saved_choice(first).unwrap_or(1)
}

pub(crate) fn saved_choice(first: &Path) -> Option<u32> {
    let file = first.parent()?.join(CHOICE);
    let small = std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file() && meta.len() <= 8);
    if !small {
        return None;
    }
    std::fs::read_to_string(file).ok()
        .and_then(|text| {
            // Keep the window and Android's WalletChoice on the same profile.
            let digits = text.trim_matches(|c: char| c.is_ascii_whitespace());
            if digits.len() > 2 || !digits.bytes().all(|b| b.is_ascii_digit()) { return None; }
            digits.parse::<u32>().ok()
        })
        .filter(|number| (1..=MOST).contains(number))
}

/// Write the choice down, whole or not at all.
pub(crate) fn choose(first: &Path, number: u32) -> std::io::Result<()> {
    if !(1..=MOST).contains(&number) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let dir = first.parent().ok_or(std::io::ErrorKind::NotFound)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(number.to_string().as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(dir.join(CHOICE)).map(|_| ()).map_err(|failed| failed.error)
}

/// 0.5.3: the names the owner gave the wallets, beside the choice. Only the
/// window reads them: the folders keep their numbers, which the window shows
/// next to a name, for a wallet carried to another computer by hand.
pub(crate) const NAMES: &str = "wallet-names.txt";
/// The longest name, in characters.
pub(crate) const NAME_CHARS: usize = 32;

/// A name as it is kept: trimmed, one line of printable characters, at most
/// [`NAME_CHARS`]. Empty for no name.
pub(crate) fn clean_name(name: &str) -> String {
    // a line break or a tab parts two words like a space; then one space between words
    name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(NAME_CHARS).collect()
}

/// The names written down, by number; a missing or unreadable file names none.
pub(crate) fn names(first: &Path) -> std::collections::BTreeMap<u32, String> {
    let mut found = std::collections::BTreeMap::new();
    let Some(file) = first.parent().map(|dir| dir.join(NAMES)) else { return found };
    let small = std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file() && meta.len() <= 8 * 1024);
    if !small {
        return found;
    }
    for line in std::fs::read_to_string(file).unwrap_or_default().lines() {
        let Some((number, name)) = line.split_once(' ') else { continue };
        let (Ok(number), name) = (number.trim().parse::<u32>(), clean_name(name)) else { continue };
        if (1..=MOST).contains(&number) && !name.is_empty() {
            found.insert(number, name);
        }
    }
    found
}

/// Give wallet `number` a name, or take its name away with an empty one;
/// the file is written whole or not at all.
pub(crate) fn rename(first: &Path, number: u32, name: &str) -> std::io::Result<()> {
    if !(1..=MOST).contains(&number) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut all = names(first);
    let name = clean_name(name);
    if name.is_empty() {
        all.remove(&number);
    } else {
        all.insert(number, name);
    }
    let dir = first.parent().ok_or(std::io::ErrorKind::NotFound)?;
    let text: String = all.iter().map(|(number, name)| format!("{number} {name}\n")).collect();
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(dir.join(NAMES)).map(|_| ()).map_err(|failed| failed.error)
}

/// Put `profile` after `--profile` in the wallet process's arguments.
pub(crate) fn point(host_args: &mut [String], profile: &Path) -> bool {
    let Some(at) = host_args.iter().position(|arg| arg == "--profile") else { return false };
    let Some(value) = host_args.get_mut(at.saturating_add(1)) else { return false };
    *value = profile.to_string_lossy().into_owned();
    true
}

/// Remember the slot base. Apply the saved slot only to a default launch;
/// an explicit profile already identifies the wallet the owner selected.
pub(crate) fn apply(host_args: &mut [String], use_saved: bool) {
    let first = host_args.windows(2).find_map(|pair| match pair {
        [name, value] if name == "--profile" => Some(PathBuf::from(value)),
        _ => None,
    });
    let Some(mut first) = first else { return };
    if use_saved {
        if let Some(profile) = folder(&first, chosen(&first)) {
            point(host_args, &profile);
        }
    } else if let Some(number) = first.file_name().and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("profile-")).and_then(|s| s.parse::<u32>().ok()) {
        let base = first.with_file_name("profile");
        if folder(&base, number).as_ref() == Some(&first) {
            first = base;
        }
    }
    FIRST.with(|kept| *kept.borrow_mut() = Some(first));
}

/// Where the first wallet lives, once [`apply`] has run.
pub(crate) fn first() -> Option<PathBuf> {
    FIRST.with(|kept| kept.borrow().clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(dir: &Path, network: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join("profile.json"), format!("{{\"format\":\"grinsight-fly-profile\",\"network\":\"{network}\"}}"))
    }

    #[test]
    fn network_label_requires_a_wallet_profile() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let first = temp.path().join("profile");
        std::fs::create_dir(&first)?;
        let file = first.join("profile.json");
        std::fs::write(&file, br#"{"format":"other","network":"test"}"#)?;
        assert_eq!(list(&first), vec![Slot { number: 1, network: None }]);
        assert_eq!(free(&first), Some(2));
        std::fs::write(file, br#"{"format":"grinsight-fly-profile"}"#)?;
        assert_eq!(network_of(&first).as_deref(), Some("main"));
        Ok(())
    }

    /// The first wallet stays where it was; the others are its neighbours.
    /// A folder without a profile file is not a wallet, and its number is free.
    #[test]
    fn wallets_are_neighbouring_folders_and_the_first_is_not_moved() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let first = root.path().join("profile");
        assert_eq!(folder(&first, 1), Some(first.clone()));
        assert_eq!(folder(&first, 2), Some(root.path().join("profile-2")));
        assert_eq!(folder(&first, 0), None);
        assert_eq!(folder(&first, MOST + 1), None);
        assert!(list(&first).is_empty());
        assert_eq!(free(&first), Some(1));

        make(&first, "main")?;
        make(&root.path().join("profile-3"), "test")?;
        std::fs::create_dir(root.path().join("profile-2"))?;
        assert_eq!(list(&first), vec![Slot { number: 1, network: Some("main".into()) }, Slot { number: 3, network: Some("test".into()) }]);
        assert_eq!(free(&first), Some(2));
        // something large or broken under the name is not read as a wallet
        std::fs::write(root.path().join("profile-2").join("profile.json"), vec![b'x'; 9000])?;
        assert_eq!(free(&first), Some(4));
        std::fs::write(root.path().join("profile-2").join("profile.json"), "not json")?;
        assert_eq!(list(&first).get(1), Some(&Slot { number: 2, network: None }));
        assert_eq!(free(&first), Some(4));
        Ok(())
    }

    #[test]
    fn only_the_retained_host_lock_is_not_a_second_wallet() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let first = root.path().join("profile");
        let second = root.path().join("profile-2");
        make(&first, "test")?;
        make(&second, "test")?;
        let lock = second.join("profile.publish.lock");
        std::fs::write(&lock, b"")?;
        assert_eq!(list(&first).len(), 2);
        std::fs::remove_file(second.join("profile.json"))?;
        assert_eq!(list(&first), vec![Slot { number: 1, network: Some("test".into()) }]);
        assert_eq!(free(&first), Some(2));
        assert!(!vacant(&second, false));
        assert!(lock.is_file());
        std::fs::write(&lock, b"unexpected")?;
        assert_eq!(free(&first), Some(3));
        std::fs::write(lock, b"")?;
        std::fs::create_dir(second.join("wallet-orphan"))?;
        assert_eq!(list(&first).get(1), Some(&Slot { number: 2, network: None }));
        assert_eq!(free(&first), Some(3));
        Ok(())
    }

    #[test]
    fn legacy_sender_residue_is_hidden_but_not_vacant() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let first = root.path().join("profile");
        let second = root.path().join("profile-2");
        let senders = second.join(format!("senders-{}", "a1".repeat(16)));
        make(&first, "test")?;
        std::fs::create_dir_all(&senders)?;
        std::fs::write(second.join("profile.publish.lock"), b"")?;
        std::fs::write(senders.join("state.bin"), b"fixture")?;
        assert_eq!(list(&first), vec![Slot { number: 1, network: Some("test".into()) }]);
        assert_eq!(free(&first), Some(3));
        assert!(!vacant(&second, false));
        assert!(senders.join("state.bin").is_file());
        std::fs::write(second.join("profile.json"), b"{")?;
        assert_eq!(list(&first).get(1), Some(&Slot { number: 2, network: None }));
        std::fs::remove_file(second.join("profile.json"))?;
        std::fs::create_dir(second.join("wallet-orphan"))?;
        assert_eq!(list(&first).get(1), Some(&Slot { number: 2, network: None }));
        Ok(())
    }

    /// 0.5.3: a name is kept per number, cleaned to one short line; an empty
    /// one takes it away; a broken file names nobody; the folders keep their numbers.
    #[test]
    fn names_are_kept_by_number_and_the_folders_keep_theirs() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let first = root.path().join("profile");
        assert!(names(&first).is_empty());
        rename(&first, 2, "  Savings\n for\tlater ")?;
        rename(&first, 1, "Everyday")?;
        assert_eq!(names(&first).into_iter().collect::<Vec<_>>(), vec![(1, "Everyday".to_string()), (2, "Savings for later".to_string())]);
        assert_eq!(std::fs::read_to_string(root.path().join(NAMES))?, "1 Everyday\n2 Savings for later\n");
        rename(&first, 1, "   ")?;
        assert_eq!(names(&first).into_iter().collect::<Vec<_>>(), vec![(2, "Savings for later".to_string())]);
        assert_eq!(clean_name(&"x".repeat(100)).chars().count(), NAME_CHARS);
        assert!(rename(&first, 0, "no").is_err() && rename(&first, MOST + 1, "no").is_err());
        std::fs::write(root.path().join(NAMES), "zero two\n99 far\n3\n")?;
        assert!(names(&first).is_empty(), "nothing broken is read as a name");
        assert!(!root.path().join("profile-2").exists(), "a name moves no folder");
        Ok(())
    }

    /// The choice is one small number; anything else opens the first wallet.
    #[test]
    fn the_choice_is_a_number_and_anything_else_means_the_first() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let first = root.path().join("profile");
        assert_eq!(chosen(&first), 1);
        choose(&first, 3)?;
        assert_eq!(std::fs::read_to_string(root.path().join(CHOICE))?, "3");
        assert_eq!(chosen(&first), 3);
        assert!(choose(&first, 0).is_err() && choose(&first, MOST + 1).is_err());
        assert_eq!(chosen(&first), 3);
        for wrong in ["0", "21", "-2", "+2", "002", "2\0", "../x", "2 2", "", "999999999"] {
            std::fs::write(root.path().join(CHOICE), wrong)?;
            assert!(saved_choice(&first).is_none());
            assert_eq!(chosen(&first), 1, "{wrong:?}");
        }
        std::fs::write(root.path().join(CHOICE), "02\r\n")?;
        assert_eq!(chosen(&first), 2);
        std::fs::write(root.path().join(CHOICE), " 2\n")?;
        assert_eq!(chosen(&first), 2);
        assert_eq!(std::fs::read_dir(root.path())?.count(), 1, "no temporary file is left behind");

        // at start the arguments of the wallet process get the chosen folder
        let mut args = vec!["--guard-dir".to_owned(), "g".to_owned(), "--profile".to_owned(), first.to_string_lossy().into_owned()];
        let mut explicit = args.clone();
        apply(&mut explicit, false);
        assert_eq!(explicit.last().map(Path::new), Some(first.as_path()));
        *explicit.last_mut().ok_or("missing profile argument")? = first.with_file_name("profile-2").to_string_lossy().into_owned();
        apply(&mut explicit, false);
        assert_eq!(super::first().as_deref(), Some(first.as_path()));
        assert_eq!(explicit.last().map(Path::new), Some(first.with_file_name("profile-2").as_path()));
        apply(&mut args, true);
        assert_eq!(args.last().map(String::as_str), Some(root.path().join("profile-2").to_string_lossy().as_ref()));
        assert_eq!(super::first(), Some(first));
        let mut none = vec!["--guard-dir".to_owned(), "g".to_owned()];
        apply(&mut none, true);
        assert_eq!(none, ["--guard-dir", "g"]);
        Ok(())
    }
}

/// 0.5.3: a wallet found in an archive the installer made on a clean
/// installation (`GrinSight-old-<date>` beside the data folder).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Archived {
    pub path: PathBuf,
    /// `main` or `test`.
    pub network: String,
    /// When its files last changed, seconds since 1970 (UTC).
    pub changed: u64,
    /// The archive it lies in, by folder name.
    pub archive: String,
}

/// The folders of archives beside the data folder the first wallet lives in.
fn archives(first: &Path) -> Vec<PathBuf> {
    let Some(root) = data_root(first) else { return Vec::new() };
    let Some(parent) = root.parent() else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(parent) else { return Vec::new() };
    let mut found: Vec<PathBuf> = entries.filter_map(Result::ok).filter_map(|entry| {
        let name = entry.file_name().to_str()?.to_ascii_lowercase();
        let archive = ["grinsight-old-", "grinsightlight-old-", "grinsight-light-old-"].iter().any(|start| name.starts_with(start));
        let dir = std::fs::symlink_metadata(entry.path()).ok()?.is_dir();
        (archive && dir).then(|| entry.path())
    }).collect();
    found.sort();
    found
}

/// The newest change among the files right inside `dir`.
fn changed(dir: &Path) -> u64 {
    std::fs::read_dir(dir).into_iter().flatten().filter_map(Result::ok)
        .filter_map(|entry| entry.metadata().ok()?.modified().ok())
        .filter_map(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|at| at.as_secs())
        .max()
        .unwrap_or(0)
}

/// Wallets lying in `dir` or in its folders down to `depth`; at most 40.
fn wallets_in(dir: &Path, depth: u32, archive: &str, out: &mut Vec<Archived>) {
    if out.len() >= 40 {
        return;
    }
    if let Some(network) = network_of(dir) {
        out.push(Archived { path: dir.to_path_buf(), network, changed: changed(dir), archive: archive.to_owned() });
        return;
    }
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    for sub in dirs {
        wallets_in(&sub, depth.saturating_sub(1), archive, out);
    }
}

/// The wallets in the archives beside the data folder, newest first.
pub(crate) fn archived(first: &Path) -> Vec<Archived> {
    let mut out = Vec::new();
    for archive in archives(first) {
        let name = archive.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_owned();
        wallets_in(&archive, 4, &name, &mut out);
    }
    out.sort_by_key(|archive| std::cmp::Reverse(archive.changed));
    out
}

/// Moves an archived wallet in as the next wallet: its folder is renamed,
/// nothing is copied. The number it got.
pub(crate) fn bring_back(first: &Path, wallet: &Path) -> std::io::Result<u32> {
    // only a wallet that the list found, in an archive beside the data folder
    let inside = archives(first).iter().any(|archive| wallet.starts_with(archive));
    if !inside || network_of(wallet).is_none() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    // Do not unlink the host lock to make room for a directory rename.
    let number = first_vacant(first, false)
        .ok_or(std::io::ErrorKind::StorageFull)?;
    let target = folder(first, number).ok_or(std::io::ErrorKind::InvalidInput)?;
    if target.exists() {
        // an empty folder of a free number goes, so that the rename lands
        std::fs::remove_dir(&target)?;
    }
    // The guards go first (audit 27 A4): a wallet whose guard cannot be moved
    // stays in its archive, where bringing it back can be tried again.
    move_guards(first, wallet)?;
    std::fs::rename(wallet, &target)?;
    Ok(number)
}

/// The rollback guards a wallet of the archive was kept with, moved beside
/// the data folder's own (`guard`, by the wallet's id), without replacing
/// one that is there; without its guard the wallet does not open.
fn move_guards(first: &Path, wallet: &Path) -> std::io::Result<()> {
    let Some(root) = data_root(first) else { return Ok(()) };
    let Some(archive) = archives(first).into_iter().find(|archive| wallet.starts_with(archive)) else { return Ok(()) };
    let (from, to) = (archive.join("guard"), root.join("guard"));
    let Ok(entries) = std::fs::read_dir(&from) else { return Ok(()) };
    for entry in entries.filter_map(Result::ok) {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let target = to.join(entry.file_name());
        if target.exists() {
            continue;
        }
        std::fs::create_dir_all(&to)?;
        std::fs::rename(entry.path(), target)?;
    }
    Ok(())
}

/// The data folder the first wallet lives in (`GrinSight`).
fn data_root(first: &Path) -> Option<&Path> {
    first.ancestors().find(|dir| {
        dir.file_name().and_then(|name| name.to_str())
            .is_some_and(|name| matches!(name.to_ascii_lowercase().as_str(), "grinsight" | "grinsightlight" | "grinsight-light"))
    })
}

#[cfg(test)]
mod archive_tests {
    use super::*;

    fn profile(dir: &Path, network: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join("profile.json"), format!("{{\"format\":\"grinsight-fly-profile\",\"network\":\"{network}\"}}"))
    }

    /// The wallets of an installer's archive are found, newest first, and
    /// one taken back becomes the next wallet; nothing else is touched.
    #[test]
    fn archived_wallets_are_found_and_brought_back() -> std::io::Result<()> {
        let base = tempfile::tempdir()?;
        let first = base.path().join("GrinSight").join("data").join("profile");
        profile(&first, "main")?;
        let old = base.path().join("GrinSight-old-20261201-101010").join("data");
        profile(&old.join("profile"), "main")?;
        profile(&old.join("profile-2"), "test")?;
        std::fs::create_dir_all(base.path().join("Other-old-1").join("profile"))?;
        profile(&base.path().join("Other-old-1").join("profile"), "main")?;
        let found = archived(&first);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().all(|wallet| wallet.archive == "GrinSight-old-20261201-101010"));
        assert!(found.iter().any(|wallet| wallet.network == "test"));
        // what is not in an archive is not moved
        assert!(bring_back(&first, &base.path().join("Other-old-1").join("profile")).is_err());
        let archive_guard = base.path().join("GrinSight-old-20261201-101010").join("guard").join("instance-b");
        std::fs::create_dir_all(&archive_guard)?;
        let number = bring_back(&first, &old.join("profile-2"))?;
        assert_eq!(number, 2);
        // its guard came along
        assert!(base.path().join("GrinSight").join("guard").join("instance-b").is_dir());
        assert!(!archive_guard.exists());
        assert_eq!(network_of(&folder(&first, 2).ok_or(std::io::ErrorKind::NotFound)?).as_deref(), Some("test"));
        assert_eq!(archived(&first).len(), 1);
        Ok(())
    }

    /// Audit 27 A4: without its rollback guard a wallet does not open. When
    /// the guard cannot be moved the wallet is not reported as brought back:
    /// it stays in the archive with its guard, and the next try brings both.
    #[test]
    fn a_wallet_is_not_brought_back_without_its_guard() -> std::io::Result<()> {
        let base = tempfile::tempdir()?;
        let first = base.path().join("GrinSight").join("data").join("profile");
        profile(&first, "main")?;
        let archive = base.path().join("GrinSight-old-20261201-101010");
        let wallet = archive.join("data").join("profile");
        profile(&wallet, "main")?;
        let archive_guard = archive.join("guard").join("instance-a");
        std::fs::create_dir_all(&archive_guard)?;
        // the place of the guards cannot be made: a file stands there
        let guards = base.path().join("GrinSight").join("guard");
        std::fs::write(&guards, b"in the way")?;
        assert!(bring_back(&first, &wallet).is_err(), "said to be brought back, without its guard");
        assert!(wallet.is_dir() && archive_guard.is_dir(), "the wallet and its guard stay in the archive");
        assert_eq!(archived(&first).len(), 1);
        std::fs::remove_file(&guards)?;
        assert_eq!(bring_back(&first, &wallet)?, 2);
        assert!(guards.join("instance-a").is_dir() && !archive_guard.exists());
        Ok(())
    }
}
