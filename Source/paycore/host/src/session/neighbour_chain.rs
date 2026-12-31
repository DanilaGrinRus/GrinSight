//! A new wallet starts from the chain files another wallet on this device
//! already has (ADR-089). Nothing copied is trusted: the chain program puts
//! every file through its checks again, as at each start.
use super::previous_chain::{directory, plain_metadata};
use crate::profile::is_lower_hex;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const HEADERS: &str = "headers.dat";
const HEADERS_START: &[u8; 8] = b"FLYHDR1\n";
const STATE: &str = "state.dat";
const STATE_START: &[u8; 8] = b"FLYSTA1\n";
const BLOCKS: &str = "blocks.dat";
/// Where the chain program puts a state collected anew, with the mark it leaves
/// once that state is the one in use. A new wallet keeps its state at the root.
const ROLLED: [&str; 2] = ["staged-archive-v1", "rolled-archive-v1"];
const LIVE_MARK: &str = "live-archive";
const PART: &str = "neighbour.part";
/// A file longer than this is not what the chain program keeps.
const MAX_FILE: u64 = 1 << 30;
/// Nodes give out the blocks of about a week. A neighbour not opened for longer
/// would leave the new wallet waiting for blocks nobody has.
const MAX_AGE: Duration = Duration::from_secs(6 * 24 * 3600);
/// Most wallets side by side, as the window has it.
const MOST: u32 = 20;

fn missing(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
}

/// The file itself, never what a link leads to, held against a program that
/// would write to it while it is read.
fn held(path: &Path) -> io::Result<Option<File>> {
    match plain_metadata(path) {
        Ok(file) if file.is_file() && file.len() <= MAX_FILE => {}
        Ok(_) => return Err(io::Error::other("not a chain file")),
        Err(error) if missing(&error) => return Ok(None),
        Err(error) => return Err(error),
    }
    let file = File::open(path)?;
    file.try_lock_shared().map_err(io::Error::from)?;
    Ok(Some(file))
}

/// Nothing of the chain is here yet, and nobody asked for it from its first block.
fn untouched(own: &Path, network: u8) -> io::Result<bool> {
    if fly_paycore_bridge::chain_port::bootstrap::selected(own, network)? {
        return Ok(false);
    }
    for entry in fs::read_dir(own)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".dat") || name.ends_with("-v1") || name.starts_with("autonomous") {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The folders of the wallets on this device: each has one of its own, named
/// after the first with `-2` and so on (`wallets.rs` of the window).
fn profiles(own: &Path) -> Vec<PathBuf> {
    let Some(name) = own.file_name().and_then(|name| name.to_str()) else { return Vec::new() };
    let numbered = |text: &str| text.parse::<u32>().is_ok_and(|n| (2..=MOST).contains(&n) && n.to_string() == text);
    let first = name.rsplit_once('-').filter(|(_, number)| numbered(number)).map_or(name, |(first, _)| first);
    std::iter::once(first.to_owned())
        .chain((2..=MOST).map(|number| format!("{first}-{number}")))
        .map(|name| own.with_file_name(name))
        .filter(|folder| directory(folder).unwrap_or(false))
        .collect()
}

/// Chain folders beside `own` whose headers were written lately, the freshest first.
fn neighbours(profile: &Path, own: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in profiles(profile).into_iter().filter_map(|folder| fs::read_dir(folder).ok()).flatten().flatten() {
        let path = entry.path();
        let named = entry.file_name().to_str().and_then(|n| n.strip_prefix("chain-")).is_some_and(|n| is_lower_hex(n, 32));
        if !named || path == own || !directory(&path).unwrap_or(false) {
            continue;
        }
        let Ok(changed) = plain_metadata(&path.join(HEADERS)).and_then(|file| file.modified()) else { continue };
        // a time ahead of the clock says nothing against it
        if changed.elapsed().map_or(true, |age| age <= MAX_AGE) {
            found.push((changed, path));
        }
    }
    found.sort_by_key(|(changed, _)| std::cmp::Reverse(*changed));
    found.into_iter().map(|(_, path)| path).collect()
}

/// The height of the state in `file`.
fn state_height(file: &mut File) -> io::Result<Option<u64>> {
    let mut start = [0u8; 16];
    file.read_exact(&mut start)?;
    Ok(start.strip_prefix(STATE_START).and_then(|height| height.try_into().ok()).map(u64::from_be_bytes))
}

/// The files to copy, all held at once so that they belong together: the
/// headers and the newest state in use with its blocks. `None` for a neighbour
/// of another network or one without a state.
fn files_of(neighbour: &Path, network: u8) -> io::Result<Option<Vec<(&'static str, File)>>> {
    let Some(mut headers) = held(&neighbour.join(HEADERS))? else { return Ok(None) };
    let mut start = [0u8; 9];
    headers.read_exact(&mut start)?;
    if !start.starts_with(HEADERS_START) || !start.ends_with(&[network]) {
        return Ok(None);
    }
    let mut slots = vec![neighbour.to_path_buf()];
    for name in ROLLED {
        let slot = neighbour.join(name);
        if directory(&slot)? && plain_metadata(&slot.join(LIVE_MARK)).is_ok_and(|mark| mark.is_file()) {
            slots.push(slot);
        }
    }
    let mut newest: Option<(u64, File, PathBuf)> = None;
    for slot in slots {
        let Some(mut state) = held(&slot.join(STATE))? else { continue };
        let Some(height) = state_height(&mut state)? else { continue };
        if newest.as_ref().is_none_or(|(best, ..)| height > *best) {
            newest = Some((height, state, slot));
        }
    }
    let Some((_, state, slot)) = newest else { return Ok(None) };
    let mut files = vec![(HEADERS, headers), (STATE, state)];
    files.extend(held(&slot.join(BLOCKS))?.map(|blocks| (BLOCKS, blocks)));
    Ok(Some(files))
}

fn remove(file: &Path) -> io::Result<()> {
    fs::remove_file(file).or_else(|error| if missing(&error) { Ok(()) } else { Err(error) })
}

/// The bytes are on the disk before the file has its name: after a power cut a
/// file of the right length and no contents would never be repaired.
fn copy(mut from: File, folder: &Path, name: &str) -> io::Result<()> {
    let part = folder.join(PART);
    remove(&part)?;
    let changed = from.metadata()?.modified()?;
    from.seek(SeekFrom::Start(0))?;
    let written = OpenOptions::new().write(true).create_new(true).open(&part).and_then(|mut file| {
        io::copy(&mut from, &mut file)?;
        // as old as what is in it, for the next wallet that looks here
        file.set_modified(changed)?;
        file.sync_all()
    }).and_then(|()| fs::rename(&part, folder.join(name)));
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    written
}

#[cfg(unix)]
fn sync_folder(folder: &Path) -> io::Result<()> {
    File::open(folder)?.sync_all()
}
#[cfg(not(unix))]
fn sync_folder(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Give the chain folder `own` what a neighbour has. Whether anything was
/// taken; a failure leaves files the chain program sorts out by itself.
pub(super) fn take(profile: &Path, own: &Path, network: u8) -> io::Result<bool> {
    // of a copy that was cut short
    remove(&own.join(PART))?;
    if !untouched(own, network)? {
        return Ok(false);
    }
    for neighbour in neighbours(profile, own) {
        // held by a running program, damaged or of another network: the next one
        let Ok(Some(files)) = files_of(&neighbour, network) else { continue };
        for (name, file) in files {
            copy(file, own, name)?;
        }
        sync_folder(own)?;
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]
mod tests {
    use super::*;

    const MAIN: u8 = 1;
    const TEST: u8 = 2;

    /// Wallet `number` in its own folder, as the window makes them.
    fn wallet(home: &Path, number: u32) -> (PathBuf, PathBuf) {
        let profile = home.join(if number == 1 { "profile".to_owned() } else { format!("profile-{number}") });
        let chain = profile.join(format!("chain-{number:032x}"));
        fs::create_dir_all(&chain).unwrap();
        (profile, chain)
    }
    fn state(slot: &Path, height: u64) {
        fs::create_dir_all(slot).unwrap();
        fs::write(slot.join(STATE), [&STATE_START[..], &height.to_be_bytes(), &[7; 40]].concat()).unwrap();
        fs::write(slot.join(BLOCKS), height.to_string()).unwrap();
    }
    fn filled(home: &Path, number: u32, network: u8, height: u64) -> PathBuf {
        let (_, chain) = wallet(home, number);
        fs::write(chain.join(HEADERS), [&HEADERS_START[..], &[network], &height.to_be_bytes()].concat()).unwrap();
        state(&chain, height);
        chain
    }
    fn aged(chain: &Path, days: u64) {
        let then = SystemTime::now().checked_sub(Duration::from_secs(days * 24 * 3600)).unwrap();
        OpenOptions::new().write(true).open(chain.join(HEADERS)).unwrap().set_modified(then).unwrap();
    }
    fn names(dir: &Path) -> Vec<String> {
        let mut all: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }
    fn blocks(chain: &Path) -> String {
        fs::read_to_string(chain.join(BLOCKS)).unwrap()
    }

    #[test]
    fn the_second_wallet_takes_the_chain_and_nothing_about_the_first() {
        let home = tempfile::tempdir().unwrap();
        let first = filled(home.path(), 1, MAIN, 100);
        for own in ["peers-v1-1-direct.json", "own-nodes.txt", "own-point.json", "tips.state"] {
            fs::write(first.join(own), b"private").unwrap();
        }
        fs::create_dir(first.join("kernel-history-v1")).unwrap();
        fs::create_dir(first.join("scan-segments-v1")).unwrap();
        let (profile, own) = wallet(home.path(), 2);
        fs::write(own.join("own-nodes.txt"), b"mine").unwrap();
        assert!(take(&profile, &own, MAIN).unwrap());
        assert_eq!(names(&own), [BLOCKS, HEADERS, "own-nodes.txt", STATE]);
        assert_eq!(fs::read(own.join("own-nodes.txt")).unwrap(), b"mine");
        for name in [HEADERS, STATE, BLOCKS] {
            assert_eq!(fs::read(own.join(name)).unwrap(), fs::read(first.join(name)).unwrap());
        }
        // and the first may take from the second
        fs::remove_dir_all(&first).unwrap();
        let (profile, first) = wallet(home.path(), 1);
        assert!(take(&profile, &first, MAIN).unwrap());
    }

    #[test]
    fn the_state_in_use_is_taken_wherever_the_neighbour_keeps_it() {
        let home = tempfile::tempdir().unwrap();
        let first = filled(home.path(), 1, MAIN, 100);
        let [staged, rolled] = ROLLED.map(|name| first.join(name));
        state(&rolled, 200);
        fs::write(rolled.join(LIVE_MARK), b"mark").unwrap();
        // still being collected: not the one in use
        state(&staged, 300);
        let (profile, own) = wallet(home.path(), 2);
        assert!(take(&profile, &own, MAIN).unwrap());
        assert_eq!((names(&own), blocks(&own)), (vec![BLOCKS.into(), HEADERS.into(), STATE.into()], "200".into()));
    }

    #[test]
    fn a_wallet_with_a_chain_of_its_own_or_a_full_check_is_left_alone() {
        let home = tempfile::tempdir().unwrap();
        filled(home.path(), 1, MAIN, 100);
        let (profile, own) = wallet(home.path(), 2);
        fs::write(own.join(HEADERS), b"own").unwrap();
        fs::write(own.join(PART), b"half").unwrap();
        assert!(!take(&profile, &own, MAIN).unwrap());
        assert_eq!(names(&own), [HEADERS], "only the rest of a copy cut short goes");
        let (profile, whole) = wallet(home.path(), 3);
        fly_paycore_bridge::chain_port::bootstrap::schedule(&whole, MAIN).unwrap();
        let before = names(&whole);
        assert!(!take(&profile, &whole, MAIN).unwrap());
        assert_eq!(names(&whole), before);
    }

    #[test]
    fn another_network_no_state_and_a_long_absence_give_nothing() {
        let home = tempfile::tempdir().unwrap();
        filled(home.path(), 1, TEST, 100);
        fs::remove_file(filled(home.path(), 2, MAIN, 100).join(STATE)).unwrap();
        aged(&filled(home.path(), 3, MAIN, 100), 7);
        // not a wallet of this window
        fs::rename(filled(home.path(), 4, MAIN, 100).parent().unwrap(), home.path().join("profile-copy")).unwrap();
        let (profile, own) = wallet(home.path(), 5);
        assert!(!take(&profile, &own, MAIN).unwrap());
        assert!(names(&own).is_empty());
    }

    #[test]
    fn the_freshest_is_taken_and_one_in_use_is_passed_over() {
        let home = tempfile::tempdir().unwrap();
        let old = filled(home.path(), 1, MAIN, 100);
        aged(&old, 3);
        let new = filled(home.path(), 2, MAIN, 200);
        aged(&new, 1);
        let (profile, own) = wallet(home.path(), 3);
        assert!(take(&profile, &own, MAIN).unwrap());
        assert_eq!(blocks(&own), "200");
        let time = |chain: &Path| fs::metadata(chain.join(HEADERS)).unwrap().modified().unwrap();
        assert_eq!(time(&own), time(&new), "a copy is no fresher than what it was made from");
        fs::remove_dir_all(&profile).unwrap();
        // its state is being written to: not a file of it is taken
        let running = OpenOptions::new().read(true).write(true).open(new.join(STATE)).unwrap();
        running.try_lock().unwrap();
        let (profile, own) = wallet(home.path(), 4);
        assert!(take(&profile, &own, MAIN).unwrap());
        assert_eq!(blocks(&own), "100");
    }
}
