//! The window's half of a download (ADR-081): it starts the helper that
//! fetches and checks the package, checks it once more by itself, and puts it
//! under its real name where the owner finds it. Nothing is installed or run.
use crate::{verify_release, version, Asset, VerifiedAsset, MANIFEST_FILENAME, MAX_ASSET_BYTES, MAX_SIGNATURE_BYTES, MAX_SUMS_BYTES, SIGNATURE_FILENAME};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

// The helper has two hours for the transfer, beside the start of Tor.
const WHOLE: Duration = Duration::from_secs(8_100);
/// Tor and its bridge programs are given time to end; a direct connection is
/// cut at once: the owner may have gone over to Tor.
const AFTER_CANCEL: Duration = Duration::from_secs(20);
const AFTER_CANCEL_DIRECT: Duration = Duration::from_millis(500);
/// Before it is whole and checked the package lies in Downloads under such a name.
const PART: (&str, &str) = (".GrinSight-update-", ".part");
const MAX_LINE: u64 = 4096;

/// Why there is no package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The release has no package for this system, or cannot be read.
    Unavailable,
    /// The release has no signed list of its own, or not the files it names.
    Unsigned,
    /// The connection did not come or broke; what has come is kept.
    Network,
    /// No place on the disk, or no access to it.
    Storage,
    /// The signature or the sum does not fit: the file is gone.
    Untrusted,
    /// The owner stopped it.
    Cancelled,
    /// Another window is downloading.
    Busy,
}

impl Failure {
    /// A fixed word for a window.
    pub fn code(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Unsigned => "unsigned",
            Self::Network => "network",
            Self::Storage => "storage",
            Self::Untrusted => "untrusted",
            Self::Cancelled => "cancelled",
            Self::Busy => "busy",
        }
    }

    /// The release is not to be installed, from its page neither.
    pub fn warns(self) -> bool { matches!(self, Self::Untrusted | Self::Unsigned) }

    fn check(error: &crate::Error) -> Self {
        if matches!(error, crate::Error::Read(_)) { Self::Storage } else { Self::Untrusted }
    }

    fn read(word: &str) -> Self {
        match word {
            "unsigned" => Self::Unsigned,
            "network" | "interrupted" | "redirect" => Self::Network,
            "storage" => Self::Storage,
            "cancelled" => Self::Cancelled,
            "busy" => Self::Busy,
            "unavailable" | "refused" | "version" | "asset" | "other-machine" => Self::Unavailable,
            _ => Self::Untrusted,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Downloaded,
    Progress(u64, u64),
    Failed(Failure),
}

fn event(line: &[u8]) -> Option<Event> {
    let said: serde_json::Value = serde_json::from_slice(line).ok()?;
    let number = |name: &str| said.get(name)?.as_u64();
    Some(match said.get("state")?.as_str()? {
        "downloaded" => Event::Downloaded,
        "error" => Event::Failed(Failure::read(said.get("code")?.as_str()?)),
        "progress" => {
            let (done, total) = (number("downloaded")?, number("total")?);
            if done > total || total == 0 || total > MAX_ASSET_BYTES { return None; }
            Event::Progress(done, total)
        }
        _ => return None,
    })
}

/// What the owner asked for and the way the wallet goes.
pub struct Order<'a> {
    /// The chain helper.
    pub helper: &'a Path,
    /// A private folder of the window for what is not checked yet.
    pub folder: &'a Path,
    /// The state of Tor for questions about releases; named `release-tor`.
    pub tor: &'a Path,
    pub bridges: &'a str,
    /// The wallet itself works without Tor.
    pub direct: bool,
    pub current: &'a str,
    pub version: &'a str,
    pub asset: Asset,
}

/// Download and check. `go` turns false when the owner stops it or the route
/// changes. The answer is the checked package in the private folder.
pub fn fetch(order: &Order<'_>, go: &dyn Fn() -> bool, progress: &mut dyn FnMut(u64, u64)) -> Result<(PathBuf, VerifiedAsset), Failure> {
    if !matches!((version(order.version), version(order.current)), (Some(next), Some(now)) if next > now) {
        return Err(Failure::Unavailable);
    }
    fs::create_dir_all(order.folder).and_then(|()| fs::create_dir_all(order.tor)).map_err(|_| Failure::Storage)?;
    let mut bridges = tempfile::NamedTempFile::new_in(order.folder).map_err(|_| Failure::Storage)?;
    bridges.write_all(order.bridges.as_bytes()).and_then(|()| bridges.flush()).map_err(|_| Failure::Storage)?;
    let mut command = Command::new(order.helper);
    command.arg("release-update").arg(order.folder).arg(bridges.path()).arg(if order.direct { "direct" } else { "tor" })
        .arg(order.version).arg(order.asset.kind()).arg(order.tor);
    run(command, if order.direct { AFTER_CANCEL_DIRECT } else { AFTER_CANCEL }, go, progress)?;
    ready(order)
}

fn run(mut command: Command, patience: Duration, go: &dyn Fn() -> bool, progress: &mut dyn FnMut(u64, u64)) -> Result<(), Failure> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(|_| Failure::Storage)?;
    let end = |child: &mut std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
    };
    let Some(out) = child.stdout.take() else {
        end(&mut child);
        return Err(Failure::Storage);
    };
    let (tell, hear) = mpsc::sync_channel(8);
    let reader = std::thread::Builder::new().name("update-progress".into()).spawn(move || {
        let mut out = BufReader::new(out);
        loop {
            let mut line = Vec::new();
            let read = (&mut out).take(MAX_LINE).read_until(b'\n', &mut line);
            if !matches!(read, Ok(n) if n > 0) || tell.send(event(&line)).is_err() { return; }
        }
    });
    if reader.is_err() {
        end(&mut child);
        return Err(Failure::Storage);
    }
    let began = Instant::now();
    let mut stopped: Option<Instant> = None;
    let mut last = None;
    let said = loop {
        if stopped.is_none() && !go() {
            // its input closes: the helper ends by itself and cleans up
            drop(child.stdin.take());
            stopped = Some(Instant::now());
        }
        if stopped.is_some_and(|at| at.elapsed() >= patience) { break Err(Failure::Cancelled); }
        if began.elapsed() >= WHOLE { break Err(Failure::Network); }
        match hear.recv_timeout(Duration::from_millis(100)) {
            Ok(Some(Event::Progress(done, total))) => if stopped.is_none() { progress(done, total); },
            Ok(other) => last = other,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break match last {
                _ if stopped.is_some() => Err(Failure::Cancelled),
                Some(Event::Downloaded) => Ok(()),
                Some(Event::Failed(why)) => Err(why),
                _ => Err(Failure::Network),
            },
        }
    };
    end(&mut child);
    said
}

/// The package the helper left, checked here again with the key of this program.
fn ready(order: &Order<'_>) -> Result<(PathBuf, VerifiedAsset), Failure> {
    let folder = order.folder.join(format!("verified-{}-{}", order.version, order.asset.kind()));
    let small = |name: &str, most: usize| -> Result<Vec<u8>, Failure> {
        let mut bytes = Vec::new();
        let most = u64::try_from(most).map_err(|_| Failure::Untrusted)?;
        File::open(folder.join(name)).and_then(|file| file.take(most.saturating_add(1)).read_to_end(&mut bytes)).map_err(|_| Failure::Storage)?;
        Ok(bytes)
    };
    let (sums, signature) = (small(MANIFEST_FILENAME, MAX_SUMS_BYTES)?, small(SIGNATURE_FILENAME, MAX_SIGNATURE_BYTES)?);
    let trusted = verify_release(order.current, order.version, order.asset, &sums, &signature).map_err(|_| Failure::Untrusted)?;
    let package = folder.join(trusted.filename());
    if let Err(error) = trusted.verify_file(&package) {
        let why = Failure::check(&error);
        if why == Failure::Untrusted { forget(&package); }
        return Err(why);
    }
    Ok((package, trusted))
}

/// `GrinSight-1.2.3-linux-x86_64 (2).tar.gz`: the number stands before the ending.
fn numbered(name: &str, number: u32) -> String {
    if number < 2 { return name.to_owned(); }
    let at = name.strip_suffix(".tar.gz").map_or_else(|| name.rfind('.').unwrap_or(name.len()), str::len);
    let (stem, ending) = name.split_at_checked(at).unwrap_or((name, ""));
    format!("{stem} ({number}){ending}")
}

/// Put the package under its real name into the owner's folder. A file that is
/// there is never replaced: the same one is taken as it is, beside another one
/// the package gets a number. What was written is read again before it is shown.
pub fn place(package: &Path, trusted: &VerifiedAsset, folder: &Path) -> Result<PathBuf, Failure> {
    clear_parts(folder, SystemTime::now());
    for number in 1..100 {
        let path = folder.join(numbered(trusted.filename(), number));
        match path.symlink_metadata() {
            Ok(found) => {
                if found.is_file() && trusted.verify_file(&path).is_ok() { return Ok(path); }
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(Failure::Storage),
        }
        // not under its name until it is whole and checked
        let mut part = tempfile::Builder::new().prefix(PART.0).suffix(PART.1).tempfile_in(folder).map_err(|_| Failure::Storage)?;
        File::open(package).and_then(|mut from| io::copy(&mut from, &mut part)).and_then(|_| part.as_file().sync_all()).map_err(|_| Failure::Storage)?;
        trusted.verify_file(part.path()).map_err(|error| Failure::check(&error))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = part.as_file().set_permissions(fs::Permissions::from_mode(0o644));
        }
        match part.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(Failure::Storage),
        }
    }
    Err(Failure::Storage)
}

/// Another file stood under the usual name, so the package has a number.
pub fn renamed(path: &Path, trusted: &VerifiedAsset) -> bool {
    path.file_name().is_none_or(|name| name != trusted.filename())
}

/// A wallet that was closed while it copied leaves a part: it goes after a day.
fn clear_parts(folder: &Path, now: SystemTime) {
    let Ok(entries) = fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let ours = name.to_str().is_some_and(|name| name.starts_with(PART.0) && name.ends_with(PART.1));
        if ours && entry.metadata().is_ok_and(|meta| meta.is_file() && meta.modified().ok()
            .and_then(|at| now.duration_since(at).ok()).is_some_and(|age| age > Duration::from_secs(24 * 60 * 60)))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Let go of the private copy: only the three files the helper makes.
pub fn forget(package: &Path) {
    let Some(folder) = package.parent() else { return };
    for path in [package.to_owned(), folder.join(MANIFEST_FILENAME), folder.join(SIGNATURE_FILENAME)] {
        let _ = fs::remove_file(path);
    }
    let _ = fs::remove_dir(folder);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit;

    const LATEST: &str = "0.4.8";
    const GOOD: &[u8] = b"abcdef";
    const DIGEST: &str = "bef57ec7f53a6d40beb640a780a639c83bc29ac8a9816f1fc6c5c6dcd93c4721";

    fn trusted() -> Option<VerifiedAsset> {
        let name = Asset::LinuxTarGz.filename(LATEST).ok()?;
        let sums = format!("{DIGEST}  {name}\n").into_bytes();
        let signed = testkit::sign_manifest(&sums).ok()?;
        testkit::verify_test_release("0.4.7A", LATEST, Asset::LinuxTarGz, &sums, signed.as_ref()).ok()
    }

    #[test]
    fn a_package_never_replaces_a_file_and_is_checked_where_it_lands() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let trusted = trusted().ok_or(io::ErrorKind::InvalidData)?;
        let package = dir.path().join("package");
        let out = dir.path().join("out");
        fs::create_dir(&out)?;
        fs::write(&package, GOOD)?;
        let first = place(&package, &trusted, &out).map_err(|_| io::ErrorKind::Other)?;
        assert!(first.ends_with("GrinSight-0.4.8-linux-x86_64.tar.gz"));
        assert_eq!(place(&package, &trusted, &out), Ok(first.clone()), "the same file is not written twice");
        fs::write(&first, b"notes of the owner")?;
        let second = place(&package, &trusted, &out).map_err(|_| io::ErrorKind::Other)?;
        assert!(second.ends_with("GrinSight-0.4.8-linux-x86_64 (2).tar.gz"));
        assert!(!renamed(&first, &trusted) && renamed(&second, &trusted), "the owner is told that another file is there");
        fs::write(out.join(".GrinSight-update-x.part"), b"cut")?;
        fs::write(out.join(".another.part"), b"not ours")?;
        clear_parts(&out, SystemTime::now());
        assert_eq!(fs::read_dir(&out)?.count(), 4);
        clear_parts(&out, SystemTime::now() + Duration::from_secs(90_000));
        assert_eq!(fs::read_dir(&out)?.count(), 3);
        fs::remove_file(out.join(".another.part"))?;
        assert_eq!((fs::read(&first)?, fs::read(&second)?), (b"notes of the owner".to_vec(), GOOD.to_vec()));
        // a package that changed meanwhile lands nowhere
        fs::write(&package, b"abcdeX")?;
        fs::remove_file(&second)?;
        assert_eq!(place(&package, &trusted, &out), Err(Failure::Untrusted));
        assert_eq!(fs::read_dir(&out)?.count(), 1);
        assert_eq!(place(&package, &trusted, &dir.path().join("none")), Err(Failure::Storage));
        Ok(())
    }

    #[test]
    fn the_helper_is_believed_only_in_its_own_words() {
        assert_eq!(event(br#"{"state":"progress","downloaded":3,"total":9}"#), Some(Event::Progress(3, 9)));
        for wrong in [r#"{"state":"progress","downloaded":9,"total":3}"#, r#"{"state":"progress","downloaded":0,"total":0}"#, r#"{"state":"done"}"#, "progress"] {
            assert_eq!(event(wrong.as_bytes()), None, "{wrong}");
        }
        for (word, why) in [("unsigned", Failure::Unsigned), ("signature", Failure::Untrusted), ("hash", Failure::Untrusted), ("anything new", Failure::Untrusted),
            ("interrupted", Failure::Network), ("version", Failure::Unavailable)] {
            assert_eq!(event(format!(r#"{{"state":"error","code":"{word}"}}"#).as_bytes()), Some(Event::Failed(why)), "{word}");
        }
    }

    #[test]
    fn an_older_or_the_same_release_is_not_asked_for() {
        let here = Path::new("nowhere");
        for latest in ["0.6.6", "0.6.7", "x"] {
            let order = Order { helper: here, folder: here, tor: here, bridges: "", direct: false, current: "0.6.7", version: latest, asset: Asset::WindowsSetup };
            assert_eq!(fetch(&order, &|| true, &mut |_, _| {}).err(), Some(Failure::Unavailable));
        }
        assert!(!here.exists());
    }
}
