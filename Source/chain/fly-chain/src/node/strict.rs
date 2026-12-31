//! Settings of early versions that no window ever showed: files in the folder of
//! the chain that asked for more checks, or shared the state with a chosen
//! address. 0.6.8 has none of them. Who had asked for the stricter check is told
//! that it is gone; until then the wallet would simply pay without it.
use crate::files::{read_whole, store};
use std::{fs, io, path::Path, time::{Duration, SystemTime}};

const TOLD: &str = "stricter-check-ended-v1";
/// So long the owner is told of it.
const TOLD_FOR: Duration = Duration::from_secs(7 * 24 * 3600);
const RANGES: &str = "range-policy-v1.txt";
/// Files and folders that made a check a condition of paying.
const STRICT: [&str; 4] = ["native-required-v1", "native-policy-v1.txt", "native-individual-v1.txt", "range-policy-v1.lock"];
/// The rest of what those settings left.
const OTHERS: [&str; 4] = [RANGES, "compact-v1.txt", "compact-v1.bin", "kernel-history-v1/native-main-v1"];

fn there(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Removes them. Whether the owner is to be told that a stricter check of this
/// wallet has ended.
pub(super) fn retire(root: &Path) -> bool {
    let demanded = STRICT.iter().any(|name| there(&root.join(name)))
        || !matches!(read_whole(&root.join(RANGES), 32), Ok(None)) && !matches!(read_whole(&root.join(RANGES), 32),
            Ok(Some(text)) if text.trim_ascii() == b"optional");
    // written first: what is removed is not known after a crash
    let told = root.join(TOLD);
    if demanded && !there(&told) && store(root, TOLD, b"", true).is_err() {
        return true;
    }
    for name in STRICT.iter().chain(&OTHERS) {
        let _ = remove(&root.join(name));
    }
    let Ok(since) = fs::metadata(&told).and_then(|meta| meta.modified()) else { return demanded };
    let over = SystemTime::now().duration_since(since).is_ok_and(|age| age > TOLD_FOR);
    if over { let _ = remove(&told); }
    !over
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_asked_for_more_is_told_for_a_week_and_nobody_else() -> io::Result<()> {
        let plain = tempfile::tempdir()?;
        assert!(!retire(plain.path()));
        fs::write(plain.path().join(RANGES), "optional\n")?;
        fs::write(plain.path().join("compact-v1.txt"), "share 192.0.2.1:9000")?;
        assert!(!retire(plain.path()) && fs::read_dir(plain.path())?.next().is_none());
        for (name, folder) in [("native-required-v1", true), ("native-policy-v1.txt", false), ("native-individual-v1.txt", false),
            ("range-policy-v1.lock", false), (RANGES, false)] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join(name);
            if folder { fs::create_dir_all(path.join("individual"))?; } else { fs::write(&path, "required")?; }
            fs::create_dir_all(dir.path().join("kernel-history-v1/native-main-v1/segments"))?;
            fs::write(dir.path().join("kernel-history-v1/kept"), "")?;
            assert!(retire(dir.path()), "{name}");
            assert!(!there(&path) && there(&dir.path().join("kernel-history-v1/kept")));
            assert!(!there(&dir.path().join("kernel-history-v1/native-main-v1")));
            assert!(retire(dir.path()), "after a restart too");
            let told = fs::File::options().write(true).open(dir.path().join(TOLD))?;
            told.set_modified(SystemTime::now().checked_sub(TOLD_FOR + Duration::from_secs(60)).ok_or(io::ErrorKind::Other)?)?;
            drop(told);
            assert!(!retire(dir.path()) && !there(&dir.path().join(TOLD)));
            assert!(!retire(dir.path()));
        }
        Ok(())
    }
}
