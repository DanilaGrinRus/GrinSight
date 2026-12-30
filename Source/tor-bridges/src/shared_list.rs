//! One copy of Tor's public list of relays for every program of the wallet.
//!
//! Each program runs a Tor of its own and fetched the same list again at its
//! first start. The check of the connection has one that is fresh and at rest:
//! it is copied beside the check, and a Tor without a list begins with it.
//! Only the list goes over. Guards and keys stand in `state` and are never
//! copied. Tor checks the signatures of the list itself when it reads it.
//!
//! Only the standard library: the windows take this file as it is.
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The folder of the connection check, beside the profiles, and the copy in it.
const CHECK: &str = "connection-check";
const LIST: &str = "list";
/// Written last: `<size> <name>` of every file.
const MANIFEST: &str = "files.txt";
/// The database Arti opens; without it the other files are nothing.
const DATABASE: &str = "dir.sqlite3";
const BLOBS: &str = "dir_blobs";
/// Tor holds this one while it writes to the cache.
const LOCK: &str = "dir.lock";
/// An older list is fetched anew nearly whole, so it is not worth copying.
const FRESH: Duration = Duration::from_secs(24 * 3600);
const MOST_FILES: usize = 64;
const MOST_BYTES: u64 = 64 << 20;
/// How far above a program's own folder the check is looked for.
const LEVELS: usize = 6;

fn broken(why: &'static str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, why) }

fn plain(path: &Path) -> io::Result<u64> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_file() { Ok(meta.len()) } else { Err(broken("not a file")) }
}

fn private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    std::fs::create_dir(path)
}

/// The names of the list in a cache at rest, with their sizes. A cache with an
/// unfinished change of the database is not at rest.
fn files(cache: &Path) -> io::Result<Vec<(String, u64)>> {
    for open in ["-journal", "-wal"] {
        if plain(&cache.join(format!("{DATABASE}{open}"))).is_ok_and(|size| size > 0) { return Err(broken("in use")); }
    }
    let mut files = vec![(DATABASE.to_owned(), plain(&cache.join(DATABASE))?)];
    let blobs = cache.join(BLOBS);
    if std::fs::symlink_metadata(&blobs).is_ok_and(|meta| meta.is_dir()) {
        for entry in std::fs::read_dir(blobs)? {
            let entry = entry?;
            let name = entry.file_name().into_string().map_err(|_| broken("name"))?;
            files.push((format!("{BLOBS}/{name}"), plain(&entry.path())?));
        }
    }
    bounded(files)
}

fn bounded(files: Vec<(String, u64)>) -> io::Result<Vec<(String, u64)>> {
    let sum = files.iter().try_fold(0u64, |sum, (_, size)| sum.checked_add(*size)).ok_or_else(|| broken("size"))?;
    let named = |name: &str| name == DATABASE || name.strip_prefix("dir_blobs/").is_some_and(|name|
        !name.is_empty() && name.len() <= 200 && !name.starts_with('.') && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')));
    if files.len() > MOST_FILES || sum > MOST_BYTES || files.iter().any(|(name, size)| *size == 0 || !named(name)) { return Err(broken("limits")); }
    Ok(files)
}

fn manifest(files: &[(String, u64)]) -> String { files.iter().map(|(name, size)| format!("{size} {name}\n")).collect() }

fn read_manifest(list: &Path) -> io::Result<(String, Vec<(String, u64)>)> {
    let path = list.join(MANIFEST);
    if plain(&path)? > 64 * 1024 { return Err(broken("limits")); }
    let text = std::fs::read_to_string(path)?;
    let files = text.lines().map(|line| {
        let (size, name) = line.split_once(' ').ok_or_else(|| broken("manifest"))?;
        Ok((name.to_owned(), size.parse().map_err(|_| broken("manifest"))?))
    }).collect::<io::Result<Vec<_>>>()?;
    if !files.iter().any(|(name, _)| name == DATABASE) { return Err(broken("manifest")); }
    Ok((text, bounded(files)?))
}

fn copy(from: &Path, to: &Path, files: &[(String, u64)]) -> io::Result<()> {
    if files.iter().any(|(name, _)| name.starts_with(BLOBS)) && !to.join(BLOBS).is_dir() { private(&to.join(BLOBS))?; }
    // the database last: without it the rest is not looked at
    for (name, size) in files.iter().rev() {
        let (from, to) = (from.join(name), to.join(name));
        plain(&from)?;
        let part = to.with_extension("part");
        if std::fs::copy(&from, &part)? != *size { return Err(broken("changed")); }
        std::fs::rename(&part, &to)?;
    }
    Ok(())
}

/// The first page of the database tells its size and counts every change.
fn head(cache: &Path) -> io::Result<[u8; 100]> {
    use std::io::Read;
    let mut head = [0; 100];
    std::fs::File::open(cache.join(DATABASE))?.read_exact(&mut head)?;
    if head.starts_with(b"SQLite format 3\0") { Ok(head) } else { Err(broken("not a database")) }
}

/// Copies the list of a check that has ended. `check` is the data directory
/// that check gave its Tor, `scratch` the folder the profiles stand in.
#[allow(dead_code)]
pub fn publish(check: &Path, scratch: &Path) -> io::Result<()> {
    let cache = check.join("tor").join("cache");
    // another window may check the same way: then its Tor owns the folder
    let lock = std::fs::OpenOptions::new().read(true).write(true).open(cache.join(LOCK))?;
    lock.try_lock().map_err(|_| broken("in use"))?;
    let (files, before) = (files(&cache)?, head(&cache)?);
    let home = scratch.join(CHECK);
    let (list, fresh) = (home.join(LIST), home.join(format!("{LIST}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&fresh);
    private(&fresh)?;
    let same = || if self::files(&cache)? == files && head(&cache)? == before && head(&fresh)? == before { Ok(()) } else { Err(broken("changed")) };
    let done = copy(&cache, &fresh, &files).and_then(|()| same()).and_then(|()| std::fs::write(fresh.join(MANIFEST), manifest(&files))).and_then(|()| {
        match std::fs::remove_dir_all(&list) { Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error), _ => {} }
        std::fs::rename(&fresh, &list)
    });
    if done.is_err() { let _ = std::fs::remove_dir_all(&fresh); }
    done
}

/// Where a copy stands for a program whose data directory is `data_dir`.
fn found(data_dir: &Path) -> Option<PathBuf> {
    data_dir.ancestors().skip(1).take(LEVELS).map(|above| above.join(CHECK).join(LIST))
        .find(|list| std::fs::symlink_metadata(list).is_ok_and(|meta| meta.is_dir()))
}

/// Gives a Tor that has no list yet the copy, if there is a fresh one. A copy
/// that was replaced meanwhile or is not whole leaves the cache empty as it was.
#[allow(dead_code)]
pub fn seed(cache: &Path, data_dir: &Path) -> io::Result<bool> {
    if std::fs::symlink_metadata(cache.join(DATABASE)).is_ok() || std::fs::symlink_metadata(cache.join(BLOBS)).is_ok() { return Ok(false); }
    let Some(list) = found(data_dir) else { return Ok(false) };
    if std::fs::metadata(list.join(MANIFEST))?.modified()?.elapsed().map_or(true, |age| age > FRESH) { return Ok(false); }
    let (text, files) = read_manifest(&list)?;
    let done = copy(&list, cache, &files).and_then(|()| if read_manifest(&list)?.0 == text { Ok(()) } else { Err(broken("replaced")) });
    if let Err(error) = done {
        // one half of a list is worse than none
        let _ = std::fs::remove_file(cache.join(DATABASE));
        let _ = std::fs::remove_file(cache.join(DATABASE).with_extension("part"));
        let _ = std::fs::remove_dir_all(cache.join(BLOBS));
        return Err(error);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Home(PathBuf);
    impl Drop for Home { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

    fn database() -> Vec<u8> { [b"SQLite format 3\0".as_slice(), &[7; 200]].concat() }

    /// A settings folder with the cache of an ended check and a new wallet beside it.
    fn home(name: &str) -> io::Result<(Home, PathBuf, PathBuf, PathBuf)> {
        let root = std::env::temp_dir().join(format!("grinsight-list-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (check, data) = (root.join(CHECK).join("tor"), root.join("profile").join("onion-1"));
        let cache = data.join("tor").join("cache");
        std::fs::create_dir_all(check.join("tor").join("cache").join(BLOBS))?;
        std::fs::create_dir_all(check.join("tor").join("state"))?;
        std::fs::create_dir_all(&cache)?;
        let from = check.join("tor").join("cache");
        std::fs::write(from.join(DATABASE), database())?;
        std::fs::write(from.join("dir.lock"), b"")?;
        std::fs::write(from.join(BLOBS).join("con_microdesc_sha3-256-00ff"), b"consensus")?;
        std::fs::write(check.join("tor").join("state").join("guards.json"), b"private")?;
        Ok((Home(root.clone()), root, data, cache))
    }

    fn all(dir: &Path) -> Vec<String> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.path().is_dir() { names.extend(all(&entry.path())); } else { names.push(entry.file_name().to_string_lossy().into_owned()); }
        }
        names.sort();
        names
    }

    #[test]
    fn a_new_tor_begins_with_the_list_and_gets_nothing_else() -> io::Result<()> {
        let (_home, root, data, cache) = home("whole")?;
        assert!(!seed(&cache, &data)?, "nothing is kept yet");
        publish(&root.join(CHECK).join("tor"), &root)?;
        assert!(seed(&cache, &data)?);
        assert_eq!(all(&cache), ["con_microdesc_sha3-256-00ff", DATABASE]);
        assert_eq!(std::fs::read(cache.join(DATABASE))?, database());
        assert!(!all(&root.join(CHECK).join(LIST)).iter().any(|name| name.contains("guards")));
        // a Tor with a list of its own keeps it, and a newer copy takes the place of the old
        std::fs::write(cache.join(DATABASE), b"its own")?;
        publish(&root.join(CHECK).join("tor"), &root)?;
        assert!(!seed(&cache, &data)?);
        assert_eq!(std::fs::read(cache.join(DATABASE))?, b"its own");
        Ok(())
    }

    #[test]
    fn a_list_in_use_or_damaged_is_not_taken() -> io::Result<()> {
        let (_home, root, data, cache) = home("damaged")?;
        let check = root.join(CHECK).join("tor");
        let journal = check.join("tor").join("cache").join("dir.sqlite3-journal");
        std::fs::write(&journal, b"unfinished")?;
        assert!(publish(&check, &root).is_err());
        std::fs::remove_file(journal)?;
        // the Tor of another window owns the folder
        let lock = std::fs::OpenOptions::new().read(true).write(true).open(check.join("tor").join("cache").join(LOCK))?;
        lock.lock()?;
        assert!(publish(&check, &root).is_err());
        drop(lock);
        publish(&check, &root)?;
        let list = root.join(CHECK).join(LIST);
        // a file of another length than written down, a name that leads elsewhere, no manifest
        std::fs::write(list.join(DATABASE), b"short")?;
        assert!(seed(&cache, &data).is_err());
        assert!(all(&cache).is_empty(), "the cache is as empty as before");
        std::fs::write(list.join(MANIFEST), "8 dir.sqlite3\n3 dir_blobs/../../x\n")?;
        assert!(seed(&cache, &data).is_err());
        std::fs::remove_file(list.join(MANIFEST))?;
        assert!(seed(&cache, &data).is_err());
        assert!(all(&cache).is_empty());
        Ok(())
    }
}
