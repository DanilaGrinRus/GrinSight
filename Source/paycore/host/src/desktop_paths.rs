use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const MARKER: &str = "grinsight-data.marker";
const MARK: &[u8] = b"GRINSIGHT-LAYOUT-1\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Notice {
    Occupied,
    Deferred,
    SharedGuards,
}

#[derive(Clone, Debug)]
pub(crate) struct GuardRoots {
    pub(crate) primary: PathBuf,
    pub(crate) previous: Option<PathBuf>,
}

impl GuardRoots {
    pub(crate) fn single(primary: PathBuf) -> Self {
        Self {
            primary,
            previous: None,
        }
    }

    /// Resolve an existing instance before opening a guard, which would
    /// otherwise create a new key when none is found at its chosen path.
    pub(crate) fn instance(&self, id: &str) -> io::Result<PathBuf> {
        let primary = self.primary.join(id);
        let Some(previous) = self.previous.as_ref().map(|dir| dir.join(id)) else {
            return Ok(primary);
        };
        match (directory(&primary)?, directory(&previous)?) {
            (true, true) => Err(io::Error::other("two guard directories for one wallet")),
            (false, true) => Ok(previous),
            _ => Ok(primary),
        }
    }
}

#[derive(Clone)]
struct Pair {
    old: PathBuf,
    new: PathBuf,
}

impl Pair {
    fn branded(parent: &Path, old: &str, new: &str) -> Self {
        Self {
            old: parent.join(old),
            new: parent.join(new),
        }
    }

    fn child(&self, name: &str) -> Self {
        Self {
            old: self.old.join(name),
            new: self.new.join(name),
        }
    }
}

struct Plan {
    guard_owner: Pair,
    // Separate data roots move with the ownership marker inside them.
    separate_data: Option<Pair>,
    installed_windows: bool,
}

fn desktop_plan(os: &str, installed: bool) -> io::Result<Plan> {
    let variable = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    if os == "windows" {
        let local = variable("LOCALAPPDATA")
            .ok_or_else(|| io::Error::other("no local application data directory"))?;
        return Ok(windows_plan(&local, installed));
    }
    let home = variable("HOME");
    let child = |path: &str| home.as_ref().map(|root| root.join(path));
    let state = variable("XDG_STATE_HOME")
        .or_else(|| child(".local/state"))
        .ok_or_else(|| io::Error::other("no state directory"))?;
    let separate_data = match os {
        "macos" if installed => {
            let support = child("Library/Application Support")
                .ok_or_else(|| io::Error::other("no application support directory"))?;
            Some(Pair::branded(&support, "GrinSightLight", "GrinSight"))
        }
        "linux" if installed => {
            let share = variable("XDG_DATA_HOME")
                .or_else(|| child(".local/share"))
                .ok_or_else(|| io::Error::other("no user data directory"))?;
            Some(Pair::branded(&share, "grinsight-light", "grinsight"))
        }
        _ => None,
    };
    Ok(Plan {
        guard_owner: Pair::branded(&state, "grinsight-light", "grinsight"),
        separate_data,
        installed_windows: false,
    })
}

fn windows_plan(local: &Path, installed: bool) -> Plan {
    Plan {
        guard_owner: Pair::branded(local, "GrinSightLight", "GrinSight"),
        separate_data: None,
        installed_windows: installed,
    }
}

pub(crate) fn desktop(os: &str, installed: bool, profile: Option<&Path>) -> io::Result<Layout> {
    resolve(desktop_plan(os, installed)?, profile, legacy_host_running, |_| Ok(()))
}

#[cfg(test)]
fn windows(
    local: &Path,
    installed: bool,
    profile: Option<&Path>,
    legacy_host: impl FnOnce() -> io::Result<bool>,
    step: impl FnMut(Stage) -> io::Result<()>,
) -> io::Result<Layout> {
    resolve(windows_plan(local, installed), profile, legacy_host, step)
}

impl Plan {
    fn installed_data(&self) -> io::Result<Pair> {
        if self.installed_windows {
            Ok(self.guard_owner.child("data"))
        } else {
            self.separate_data.clone().ok_or_else(invalid_path)
        }
    }
}

fn collection_plan(os: &str) -> io::Result<Plan> {
    desktop_plan(os, true).map_err(|_| invalid_path())
}

impl Pair {
    fn managed(&self) -> PathBuf {
        self.new.join("profiles")
    }

    // The folder name binds this collection to the journal of wallet 1.
    // Check the reserved location even if its vault is already missing.
    fn is_collection_anchor(&self, profile: &Path) -> bool {
        let Some(data) = profile.parent() else { return false };
        if !profile.file_name().is_some_and(|name| name == "profile")
            || !data.file_name().and_then(|name| name.to_str()).is_some_and(id)
        {
            return false;
        }
        let Some(parent) = data.parent() else { return false };
        let managed = self.managed();
        parent == managed || matches!((parent.canonicalize(), managed.canonicalize()),
            (Ok(actual), Ok(expected)) if actual == expected)
    }
}

fn id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

pub(crate) fn is_collection_anchor(profile: &Path) -> bool {
    collection_plan(std::env::consts::OS)
        .and_then(|plan| plan.installed_data())
        .is_ok_and(|data| {
            data.is_collection_anchor(profile)
                || profile.canonicalize().is_ok_and(|path| data.is_collection_anchor(&path))
        })
}

fn legacy_host_running() -> io::Result<bool> {
    use std::process::{Command, Stdio};
    // A different portable profile may still hold its guard in the old
    // directory, even with a new executable. We cannot take that profile's
    // journal lock without knowing where the other profile lives.
    #[cfg(windows)]
    let (output, names) = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let system = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .ok_or_else(invalid_path)?;
        let output = Command::new(system.join("System32/tasklist.exe"))
            .args(["/FO", "CSV", "/NH"])
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        (
            output,
            &["\"fly-paycore-host.exe\"", "\"grinsight-host.exe\""][..],
        )
    };
    #[cfg(not(windows))]
    let (output, names) = {
        let output = Command::new("/bin/ps")
            .args(["-A", "-o", "comm="])
            .stdin(Stdio::null())
            .output()?;
        // Linux may return the 15-byte comm field instead of the full name.
        (
            output,
            &["fly-paycore-host", "fly-paycore-hos", "grinsight-host"][..],
        )
    };
    if !output.status.success() {
        return Err(io::Error::other("could not check older wallet processes"));
    }
    Ok(String::from_utf8_lossy(&output.stdout).lines().any(|line| {
        let name = line.trim().split(',').next().unwrap_or_default();
        let name = Path::new(name)
            .file_name()
            .and_then(|file| file.to_str())
            .unwrap_or_default();
        names.iter().any(|old| name.eq_ignore_ascii_case(old))
    }))
}

fn invalid_path() -> io::Error {
    io::Error::other("unexpected application storage path")
}

fn occupied_path() -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, "destination already exists")
}

fn link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn directory(path: &Path) -> io::Result<bool> {
    match metadata(path)? {
        None => Ok(false),
        Some(meta) if !link(&meta) && meta.is_dir() => Ok(true),
        Some(_) => Err(invalid_path()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ownership {
    Absent,
    Ours,
    Foreign,
}

fn ownership(dir: &Path) -> io::Result<Ownership> {
    let Some(meta) = metadata(dir)? else {
        return Ok(Ownership::Absent);
    };
    if !meta.is_dir() || link(&meta) {
        return Ok(Ownership::Foreign);
    }
    let marker = dir.join(MARKER);
    let Some(meta) = metadata(&marker)? else {
        return Ok(Ownership::Foreign);
    };
    let size = u64::try_from(MARK.len()).map_err(|_| invalid_path())?;
    if !meta.is_file() || link(&meta) || meta.len() != size {
        return Ok(Ownership::Foreign);
    }
    let mut bytes = Vec::new();
    File::open(marker)?
        .take(size.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok(if bytes == MARK {
        Ownership::Ours
    } else {
        Ownership::Foreign
    })
}

fn stamp(dir: &Path) -> io::Result<()> {
    let mut marker = tempfile::NamedTempFile::new_in(dir)?;
    marker.write_all(MARK)?;
    marker.as_file().sync_all()?;
    marker
        .persist_noclobber(dir.join(MARKER))
        .map_err(|error| error.error)?;
    Ok(())
}

fn rename_absent(source: &Path, dest: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::{renameat_with, RenameFlags, CWD};
        renameat_with(CWD, source, CWD, dest, RenameFlags::NOREPLACE).map_err(Into::into)
    }
    #[cfg(windows)]
    {
        // A directory source on Windows cannot replace an existing destination.
        if metadata(dest)?.is_some() {
            return Err(occupied_path());
        }
        fs::rename(source, dest)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (source, dest);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "directory move is not supported",
        ))
    }
}

fn claim(dir: &Path) -> io::Result<()> {
    match ownership(dir)? {
        Ownership::Ours => return Ok(()),
        Ownership::Foreign => return Err(occupied_path()),
        Ownership::Absent => {}
    }
    let parent = dir.parent().ok_or_else(invalid_path)?;
    let staging = tempfile::Builder::new()
        .prefix(".grinsight-layout-")
        .tempdir_in(parent)?;
    stamp(staging.path())?;
    match rename_absent(staging.path(), dir) {
        Ok(()) => Ok(()),
        Err(_) if ownership(dir)? == Ownership::Ours => Ok(()),
        Err(error) => Err(error),
    }
}

fn lock(path: &Path) -> io::Result<File> {
    if metadata(path)?.is_some_and(|meta| !meta.is_file() || link(&meta)) {
        return Err(invalid_path());
    }
    let mut opts = OpenOptions::new();
    opts.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(path)?;
    file.try_lock().map_err(|error| match error {
        fs::TryLockError::WouldBlock => {
            io::Error::new(io::ErrorKind::WouldBlock, "wallet storage is in use")
        }
        fs::TryLockError::Error(error) => error,
    })?;
    Ok(file)
}

fn protect_profile(profile: &Path, locks: &mut Vec<File>) -> io::Result<()> {
    if !directory(profile)? {
        return Ok(());
    }
    locks.push(lock(&profile.join("profile.publish.lock"))?);
    for entry in fs::read_dir(profile)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        // Creating-attempt ownership records contain absolute paths. The
        // previous host must finish or recover them in their original place.
        if name.starts_with("creating-") && name.ends_with(".json") {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "finish recovering the previous profile before moving it",
            ));
        }
        if name
            .strip_prefix("wallet-")
            .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            && directory(&entry.path())?
        {
            locks.push(lock(&entry.path().join("lock"))?);
        }
    }
    Ok(())
}

fn only_installed_guards(guard: &Path, installed: Option<&Path>) -> io::Result<bool> {
    for entry in fs::read_dir(guard)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            return Ok(false);
        };
        let Some(installed) = installed else {
            return Ok(false);
        };
        if !directory(&entry.path())?
            || !directory(installed)?
            || !directory(&installed.join(format!("wallet-{id}")))?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    OwnedRoot,
    GuardMoved,
    DataMoved,
}

fn resolve(
    plan: Plan,
    profile: Option<&Path>,
    legacy_host: impl FnOnce() -> io::Result<bool>,
    mut step: impl FnMut(Stage) -> io::Result<()>,
) -> io::Result<Layout> {
    let Plan {
        guard_owner,
        separate_data,
        installed_windows,
    } = plan;
    let parent = guard_owner.new.parent().ok_or_else(invalid_path)?;
    fs::create_dir_all(parent)?;
    let _lock = lock(&parent.join("grinsight-layout.lock"))?;
    let guard = guard_owner.child("guard");
    let data = if installed_windows {
        Some(guard_owner.child("data"))
    } else {
        separate_data
    };
    let whole_data = data.as_ref().filter(|_| !installed_windows);
    let old_profile = data.as_ref().map(|dirs| dirs.old.join("profile"));
    let overlaps = whole_data.is_some_and(|dirs| {
        if dirs.new == guard_owner.new {
            return true;
        }
        let shared = dirs
            .new
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            == parent.canonicalize().ok();
        shared
            && dirs
                .new
                .file_name()
                .zip(guard_owner.new.file_name())
                .is_some_and(|(data, guard)| data.eq_ignore_ascii_case(guard))
    });
    let old_data_present = data
        .as_ref()
        .map(|dirs| directory(&dirs.old))
        .transpose()?
        .unwrap_or(false);
    let owns_guard = ownership(&guard_owner.new)? != Ownership::Foreign;
    let owns_data = match whole_data {
        Some(dirs) => ownership(&dirs.new)? != Ownership::Foreign,
        None => owns_guard,
    };
    let mut notice = None;
    if !owns_guard || !owns_data {
        notice = Some(Notice::Occupied);
    } else if overlaps {
        // An XDG data root and state root may have been set to the same
        // directory. The two legacy units cannot then be moved separately.
        notice = Some(Notice::Deferred);
    } else if data.is_some()
        && directory(&guard.old)?
        && !only_installed_guards(&guard.old, old_profile.as_deref())?
    {
        // A closed portable copy still expects its original guard the next
        // time its previous executable opens. Never move the shared root
        // out from under it, even when no older process is running now.
        notice = Some(Notice::SharedGuards);
    } else {
        let move_old = data.is_some();
        let mut profile_locks = Vec::new();
        let attempt = (|| -> io::Result<()> {
            if move_old {
                if let Some(path) = old_profile.as_deref() {
                    protect_profile(path, &mut profile_locks)?;
                }
                if let Some(path) = profile.filter(|path| Some(*path) != old_profile.as_deref()) {
                    protect_profile(path, &mut profile_locks)?;
                }
            }
            let move_guard = move_old && directory(&guard.old)?;
            if move_guard && legacy_host()? {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "another wallet is running",
                ));
            }
            claim(&guard_owner.new)?;
            step(Stage::OwnedRoot)?;
            if move_guard {
                if directory(&guard.new)? {
                    return Err(occupied_path());
                }
                rename_absent(&guard.old, &guard.new)?;
                step(Stage::GuardMoved)?;
            }
            if let Some(data) = data.as_ref().filter(|_| old_data_present) {
                if whole_data.is_some() && ownership(&data.old)? == Ownership::Foreign {
                    stamp(&data.old)?;
                }
                // NTFS refuses a directory move with an open file inside
                // it, including this process's preflight lock handles.
                // Keep the layout lock; if another process reopened the
                // journal the rename itself now fails on Windows.
                #[cfg(windows)]
                profile_locks.clear();
                rename_absent(&data.old, &data.new)?;
                step(Stage::DataMoved)?;
            } else if let Some(data) = whole_data {
                fs::create_dir_all(data.new.parent().ok_or_else(invalid_path)?)?;
                claim(&data.new)?;
            }
            Ok(())
        })();
        if attempt.is_err() {
            notice = Some(Notice::Deferred);
        }
    }

    let guard_is_ours = ownership(&guard_owner.new)? == Ownership::Ours;
    let guard = if guard_is_ours && !overlaps {
        let old_guard_exists = directory(&guard.old)?;
        let new_guard_exists = directory(&guard.new)?;
        if old_guard_exists && old_data_present && notice.is_some() {
            // Unfinished creation markers alongside the old vault contain
            // absolute guard paths. Keep that writer on its original root.
            GuardRoots {
                primary: guard.old,
                previous: new_guard_exists.then_some(guard.new),
            }
        } else if !new_guard_exists
            && (!owns_data || (old_guard_exists && (notice.is_some() || data.is_none())))
        {
            GuardRoots::single(guard.old)
        } else {
            GuardRoots {
                primary: guard.new,
                previous: old_guard_exists.then_some(guard.old),
            }
        }
    } else {
        GuardRoots::single(guard.old)
    };
    let data_is_ours = match whole_data {
        Some(dirs) => ownership(&dirs.new)? == Ownership::Ours,
        None => guard_is_ours,
    };
    let data = data
        .map(|dirs| -> io::Result<PathBuf> {
            if !data_is_ours || overlaps {
                return Ok(dirs.old);
            }
            let has_previous = directory(&dirs.old)?;
            match directory(&dirs.new) {
                Ok(_) if !has_previous => return Ok(dirs.new),
                Ok(false) => return Ok(dirs.old),
                Ok(true) => {}
                Err(_) if has_previous => {
                    notice = Some(Notice::Occupied);
                    return Ok(dirs.old);
                }
                Err(error) => return Err(error),
            }
            let existing = |dir: &Path| {
                metadata(&dir.join("profile/profile.json")).map(|entry| entry.is_some())
            };
            match (existing(&dirs.old)?, existing(&dirs.new)?) {
                (true, true) => Err(io::Error::other(
                    "two wallet profiles in different storage layouts",
                )),
                (false, true) => Ok(dirs.new),
                _ => Ok(dirs.old),
            }
        })
        .transpose()?;
    Ok(finish_layout(data, guard, notice))
}

#[cfg(test)]
pub(crate) fn test_windows_move(local: &Path, stop_after_guard: bool) -> io::Result<Layout> {
    windows(
        local,
        true,
        None,
        || Ok(false),
        |stage| {
            if stop_after_guard && stage == Stage::GuardMoved {
                Err(io::Error::new(io::ErrorKind::Interrupted, "injected stop"))
            } else {
                Ok(())
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "00112233445566778899aabbccddeeff";

    fn resolve_windows(
        local: &Path,
        installed: bool,
        step: impl FnMut(Stage) -> io::Result<()>,
    ) -> io::Result<Layout> {
        windows(local, installed, None, || Ok(false), step)
    }

    fn fixture(local: &Path) -> io::Result<()> {
        fs::create_dir_all(local.join("GrinSightLight/guard").join(ID))?;
        fs::write(
            local
                .join("GrinSightLight/guard")
                .join(ID)
                .join("guard.key"),
            b"an existing guard",
        )?;
        fs::create_dir_all(
            local.join("GrinSightLight/data/profile/wallet-00112233445566778899aabbccddeeff"),
        )?;
        fs::write(
            local.join("GrinSightLight/data/profile/profile.json"),
            b"an existing wallet",
        )
    }

    #[test]
    fn a_foreign_directory_is_left_untouched() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let local = temp.path();
        fixture(local)?;
        fs::create_dir(local.join("GrinSight"))?;
        fs::write(local.join("GrinSight/existing.txt"), b"foreign")?;
        let chosen = resolve_windows(local, true, |_| Ok(()))?;
        assert_eq!(chosen.notice, Some(Notice::Occupied));
        assert_eq!(chosen.data, Some(local.join("GrinSightLight/data")));
        assert_eq!(chosen.guard.primary, local.join("GrinSightLight/guard"));
        assert_eq!(fs::read(local.join("GrinSight/existing.txt"))?, b"foreign");
        assert_eq!(fs::read_dir(local.join("GrinSight"))?.count(), 1);
        Ok(())
    }

    #[test]
    fn a_clean_install_claims_its_root_and_keeps_the_empty_destination_unmodified() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let local = temp.path();
        let picked = resolve_windows(local, true, |_| Ok(()))?;
        assert_eq!(picked.data, Some(local.join("GrinSight/data")));
        assert_eq!(picked.guard.primary, local.join("GrinSight/guard"));
        assert_eq!(fs::read(local.join("GrinSight").join(MARKER))?, MARK);

        let existing = local.join("GrinSight/data");
        fs::create_dir(&existing)?;
        let source = local.join("old");
        fs::create_dir(&source)?;
        fs::write(source.join("file.txt"), b"only the source")?;
        assert!(rename_absent(&source, &existing).is_err());
        assert_eq!(fs::read_dir(existing)?.count(), 0);
        assert_eq!(fs::read(source.join("file.txt"))?, b"only the source");
        Ok(())
    }

    #[test]
    fn distinct_desktop_data_and_state_roots_are_moved_in_order() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let local = temp.path();
        let state = local.join("state");
        let share = local.join("share");
        fs::create_dir_all(state.join("grinsight-light/guard").join(ID))?;
        fs::create_dir_all(
            share
                .join("grinsight-light/profile")
                .join(format!("wallet-{ID}")),
        )?;
        fs::write(
            share.join("grinsight-light/profile/profile.json"),
            b"profile",
        )?;
        let mut trace = Vec::new();
        let picked = resolve(
            Plan {
                guard_owner: Pair::branded(&state, "grinsight-light", "grinsight"),
                separate_data: Some(Pair::branded(&share, "grinsight-light", "grinsight")),
                installed_windows: false,
            },
            None,
            || Ok(false),
            |stage| {
                trace.push(stage);
                Ok(())
            },
        )?;
        assert_eq!(
            trace,
            [Stage::OwnedRoot, Stage::GuardMoved, Stage::DataMoved]
        );
        assert_eq!(picked.data, Some(share.join("grinsight")));
        assert_eq!(
            picked.guard.instance(ID)?,
            state.join("grinsight/guard").join(ID)
        );
        assert_eq!(
            fs::read(share.join("grinsight/profile/profile.json"))?,
            b"profile"
        );
        assert_eq!(fs::read(share.join("grinsight").join(MARKER))?, MARK);
        Ok(())
    }

    #[test]
    fn interrupted_moves_keep_the_original_guard_with_the_wallet() -> io::Result<()> {
        for stop in [Stage::OwnedRoot, Stage::GuardMoved, Stage::DataMoved] {
            let temp = tempfile::tempdir()?;
            let local = temp.path();
            fixture(local)?;
            let mut saw = false;
            let chosen = resolve_windows(local, true, |stage| {
                if stage == stop {
                    saw = true;
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "injected stop"));
                }
                Ok(())
            })?;
            assert!(saw, "{stop:?} not reached");
            let data = chosen.data.ok_or_else(invalid_path)?;
            assert_eq!(
                fs::read(data.join("profile/profile.json"))?,
                b"an existing wallet"
            );
            assert_eq!(
                fs::read(chosen.guard.instance(ID)?.join("guard.key"))?,
                b"an existing guard"
            );
            let resumed = resolve_windows(local, true, |_| Ok(()))?;
            assert_eq!(resumed.data, Some(local.join("GrinSight/data")));
            assert_eq!(
                resumed.guard.instance(ID)?,
                local.join("GrinSight/guard").join(ID)
            );
            assert!(!local.join("GrinSightLight/data").exists());
        }
        Ok(())
    }

    #[test]
    fn migration_resumes_after_the_guard_move_with_an_unchanged_instance() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        fixture(temp.path())?;
        let cut = test_windows_move(temp.path(), true)?;
        assert_eq!(cut.data, Some(temp.path().join("GrinSightLight/data")));
        assert_eq!(
            cut.guard.instance(ID)?,
            temp.path().join("GrinSight/guard").join(ID)
        );
        Ok(())
    }

    #[test]
    fn portable_uses_the_existing_guard_and_leaves_the_old_profile_alone() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let local = temp.path();
        fixture(local)?;
        claim(&local.join("GrinSight"))?;
        fs::create_dir_all(local.join("GrinSight/guard/other-instance"))?;
        let picked = resolve_windows(local, false, |_| Ok(()))?;
        assert_eq!(picked.data, None);
        assert_eq!(picked.guard.primary, local.join("GrinSight/guard"));
        assert_eq!(
            picked.guard.instance(ID)?,
            local.join("GrinSightLight/guard").join(ID)
        );
        assert_eq!(
            picked.guard.instance("new-wallet")?,
            local.join("GrinSight/guard/new-wallet")
        );
        assert!(local
            .join("GrinSightLight/data/profile/profile.json")
            .is_file());
        Ok(())
    }

    #[test]
    fn the_old_journal_blocks_renaming_even_without_a_profile_lease() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let local = temp.path();
        fixture(local)?;
        let journal =
            local.join("GrinSightLight/data/profile/wallet-00112233445566778899aabbccddeeff/lock");
        let old = lock(&journal)?;
        let busy = resolve_windows(local, true, |_| Ok(()))?;
        assert_eq!(busy.notice, Some(Notice::Deferred));
        assert_eq!(busy.data, Some(local.join("GrinSightLight/data")));
        assert_eq!(
            busy.guard.instance(ID)?,
            local.join("GrinSightLight/guard").join(ID)
        );
        drop(old);
        let done = resolve_windows(local, true, |_| Ok(()))?;
        assert_eq!(done.data, Some(local.join("GrinSight/data")));
        Ok(())
    }

    #[test]
    fn another_legacy_portable_host_blocks_the_shared_guard_move() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let local = temp.path();
        fixture(local)?;
        let picked = windows(local, true, None, || Ok(true), |_| Ok(()))?;
        assert_eq!(picked.notice, Some(Notice::Deferred));
        assert_eq!(picked.data, Some(local.join("GrinSightLight/data")));
        assert_eq!(
            picked.guard.instance(ID)?,
            local.join("GrinSightLight/guard").join(ID)
        );
        assert!(!local.join("GrinSight").exists());
        Ok(())
    }

    #[test]
    fn a_closed_portable_wallet_keeps_its_guard_in_the_old_namespace() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let local = temp.path();
        fixture(local)?;
        let unrelated = local
            .join("GrinSightLight/guard")
            .join("ffeeddccbbaa99887766554433221100");
        fs::create_dir(&unrelated)?;
        fs::write(unrelated.join("guard.key"), b"the portable wallet guard")?;
        let picked = resolve_windows(local, true, |_| Ok(()))?;
        assert_eq!(picked.notice, Some(Notice::SharedGuards));
        assert_eq!(picked.data, Some(local.join("GrinSightLight/data")));
        assert_eq!(picked.guard.primary, local.join("GrinSightLight/guard"));
        assert_eq!(
            fs::read(unrelated.join("guard.key"))?,
            b"the portable wallet guard"
        );
        assert!(!local.join("GrinSight").exists());
        Ok(())
    }
}
