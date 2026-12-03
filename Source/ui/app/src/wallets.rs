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
    pub network: String,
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
    let file = profile.join("profile.json");
    let meta = std::fs::symlink_metadata(&file).ok()?;
    if !meta.is_file() || meta.len() > 8 * 1024 {
        return None;
    }
    let text = std::fs::read_to_string(file).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(value.get("network").and_then(serde_json::Value::as_str).unwrap_or("main").to_owned())
}

/// The wallets that exist, in order.
pub(crate) fn list(first: &Path) -> Vec<Slot> {
    (1..=MOST)
        .filter_map(|number| Some(Slot { number, network: network_of(&folder(first, number)?)? }))
        .collect()
}

/// The lowest number no wallet has yet.
pub(crate) fn free(first: &Path) -> Option<u32> {
    (1..=MOST).find(|number| folder(first, *number).is_some_and(|dir| network_of(&dir).is_none()))
}

/// The number written down; the first wallet when nothing usable is.
pub(crate) fn chosen(first: &Path) -> u32 {
    let Some(file) = first.parent().map(|dir| dir.join(CHOICE)) else { return 1 };
    let small = std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file() && meta.len() <= 8);
    if !small {
        return 1;
    }
    std::fs::read_to_string(file).ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
        .filter(|number| (1..=MOST).contains(number))
        .unwrap_or(1)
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

/// Put `profile` after `--profile` in the wallet process's arguments.
pub(crate) fn point(host_args: &mut [String], profile: &Path) -> bool {
    let Some(at) = host_args.iter().position(|arg| arg == "--profile") else { return false };
    let Some(value) = host_args.get_mut(at.saturating_add(1)) else { return false };
    *value = profile.to_string_lossy().into_owned();
    true
}

/// At start: remember where the first wallet lives and open the chosen one.
pub(crate) fn apply(host_args: &mut [String]) {
    let first = host_args.windows(2).find_map(|pair| match pair {
        [name, value] if name == "--profile" => Some(PathBuf::from(value)),
        _ => None,
    });
    let Some(first) = first else { return };
    if let Some(profile) = folder(&first, chosen(&first)) {
        point(host_args, &profile);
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
        assert_eq!(list(&first), vec![Slot { number: 1, network: "main".into() }, Slot { number: 3, network: "test".into() }]);
        assert_eq!(free(&first), Some(2));
        // something large or broken under the name is not read as a wallet
        std::fs::write(root.path().join("profile-2").join("profile.json"), vec![b'x'; 9000])?;
        assert_eq!(free(&first), Some(2));
        std::fs::write(root.path().join("profile-2").join("profile.json"), "not json")?;
        assert_eq!(list(&first).len(), 2);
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
        for wrong in ["0", "21", "-2", "../x", "2 2", "", "999999999"] {
            std::fs::write(root.path().join(CHOICE), wrong)?;
            assert_eq!(chosen(&first), 1, "{wrong:?}");
        }
        std::fs::write(root.path().join(CHOICE), " 2\n")?;
        assert_eq!(chosen(&first), 2);
        assert_eq!(std::fs::read_dir(root.path())?.count(), 1, "no temporary file is left behind");

        // at start the arguments of the wallet process get the chosen folder
        let mut args = vec!["--guard-dir".to_owned(), "g".to_owned(), "--profile".to_owned(), first.to_string_lossy().into_owned()];
        apply(&mut args);
        assert_eq!(args.last().map(String::as_str), Some(root.path().join("profile-2").to_string_lossy().as_ref()));
        assert_eq!(super::first(), Some(first));
        let mut none = vec!["--guard-dir".to_owned(), "g".to_owned()];
        apply(&mut none);
        assert_eq!(none, ["--guard-dir", "g"]);
        Ok(())
    }
}
