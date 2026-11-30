//! Free-space budgeting for the local genesis verifier. A peer's height is an estimate only.
use super::{power::Awake, SharedView};
use fly_chain_headers::{baked_point, Net};
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const INDEX_ROW: u64 = 72;
const SNAPSHOT_BYTES: u64 = 3 << 20;
// Directory entries and an empty lock, independent of a history replay budget.
const SETUP_BYTES: u64 = 64 << 10;
// Headroom for upcoming block buffers, two verification snapshots and a transfer or write in progress.
const FIXED_RESERVE: u64 = (200 << 20) + (2 * SNAPSHOT_BYTES) + (64 << 20);
const REFRESH: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(250);

pub(super) fn last_release_height(net: Net) -> u64 {
    baked_point(net)
        .and_then(|point| serde_json::from_slice::<serde_json::Value>(point.record).ok())
        .and_then(|record| record.get("height")?.as_u64())
        .unwrap_or(0)
}

pub(super) fn target(release: u64, height: u64, advertised: Option<u64>, net: Net) -> u64 {
    let known = release.max(height);
    let extent = if net == Net::Automated {
        100_000
    } else {
        1_000_000
    };
    known.max(
        advertised
            .unwrap_or(known)
            .min(known.saturating_add(extent)),
    )
}

pub(super) fn checkpoint_bytes(rows: usize) -> io::Result<u64> {
    let rows = u64::try_from(rows).map_err(io::Error::other)?;
    // Worst case one snapshot temporary file plus rows and their batch envelope.
    Ok(SNAPSHOT_BYTES
        .saturating_add(4096)
        .saturating_add(rows.saturating_mul(INDEX_ROW)))
}

pub(super) fn required(target: u64, persisted: u64) -> u64 {
    let rows = target.saturating_add(1).saturating_sub(persisted);
    let index = rows.saturating_mul(INDEX_ROW);
    FIXED_RESERVE
        .saturating_add(index)
        .saturating_add(index.div_ceil(10))
}

#[cfg(all(unix, not(target_os = "emscripten")))]
fn available(path: &Path) -> Option<u64> {
    let fs = rustix::fs::statvfs(path).ok()?;
    fs.f_bavail.checked_mul(fs.f_frsize)
}

#[cfg(windows)]
fn available(path: &Path) -> Option<u64> {
    use sysinfo::{DiskRefreshKind, Disks};
    fn normalized(path: &Path) -> String {
        let path = path.to_string_lossy();
        path.strip_prefix(r"\\?\").unwrap_or(&path).to_lowercase()
    }
    let path = normalized(&path.canonicalize().ok()?);
    let disks = Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing().with_storage());
    disks
        .iter()
        .filter_map(|disk| {
            let mount = normalized(disk.mount_point());
            let inside = path.strip_prefix(&mount).is_some_and(|tail| {
                mount.ends_with('\\') || tail.is_empty() || tail.starts_with('\\')
            });
            (inside && disk.total_space() > 0).then_some((mount.len(), disk.available_space()))
        })
        .max_by_key(|(len, _)| *len)
        .map(|(_, free)| free)
}

#[cfg(not(any(windows, all(unix, not(target_os = "emscripten")))))]
fn available(_path: &Path) -> Option<u64> {
    None
}

fn update(view: &SharedView, short: Option<(u64, u64)>, active: bool) {
    let mut status = view.lock().unwrap_or_else(|error| error.into_inner());
    status.bootstrap_space = short;
    status.bootstrap_power_active = active;
}

pub(super) fn activity(view: &SharedView, awake: &mut Awake, active: bool) {
    awake.set(active);
    let mut status = view.lock().unwrap_or_else(|error| error.into_inner());
    if active {
        status.bootstrap_space = None;
    }
    status.bootstrap_power_active = active;
}

pub(super) struct Space {
    lookup: fn(&Path) -> Option<u64>,
    cache: Option<(Instant, Option<u64>)>,
}

impl Space {
    pub(super) fn new() -> Self {
        Self {
            lookup: available,
            cache: None,
        }
    }

    pub(super) fn setup<T>(
        &self,
        path: &Path,
        view: &SharedView,
        stop: &AtomicBool,
        awake: &mut Awake,
        mut action: impl FnMut() -> io::Result<T>,
    ) -> io::Result<T> {
        let mut paused = false;
        loop {
            if stop.load(Ordering::Relaxed) {
                awake.set(false);
                update(view, None, false);
                return Err(io::ErrorKind::Interrupted.into());
            }
            match action() {
                Err(error) if error.kind() == io::ErrorKind::StorageFull => {
                    // The path itself may not exist yet. Probe the volume of
                    // its nearest existing directory without creating anything.
                    let ancestor = path
                        .ancestors()
                        .find(|ancestor| ancestor.is_dir())
                        .or_else(|| path.is_relative().then_some(Path::new(".")));
                    let available = ancestor.and_then(self.lookup);
                    awake.set(false);
                    update(
                        view,
                        available
                            .filter(|&bytes| bytes < SETUP_BYTES)
                            .map(|bytes| (SETUP_BYTES, bytes)),
                        false,
                    );
                    paused = true;
                    std::thread::sleep(POLL);
                }
                result => {
                    if paused {
                        update(view, None, false);
                    }
                    return result;
                }
            }
        }
    }

    pub(super) fn pause_after_write_failure(&mut self, required: u64, view: &SharedView) {
        if let Some((_, Some(available))) = self
            .cache
            .filter(|(_, value)| value.is_some_and(|bytes| bytes < required))
        {
            update(view, Some((required, available)), false);
        }
        self.cache = None;
        std::thread::sleep(REFRESH);
    }

    pub(super) fn check(&mut self, path: &Path, bytes: u64, view: &SharedView) -> io::Result<()> {
        if let Some(free) = self.free(path).filter(|free| *free < bytes) {
            update(view, Some((bytes, free)), false);
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "insufficient space for genesis migration",
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn measured_by(lookup: fn(&Path) -> Option<u64>) -> Self {
        Self {
            lookup,
            cache: None,
        }
    }

    #[cfg(test)]
    pub(super) fn refresh(&mut self) {
        self.cache = None;
    }

    pub(super) fn free(&mut self, path: &Path) -> Option<u64> {
        let (at, value) = self
            .cache
            .filter(|(at, _)| at.elapsed() < REFRESH)
            .unwrap_or_else(|| (Instant::now(), (self.lookup)(path)));
        self.cache = Some((at, value));
        value
    }

    /// Pause without discarding the durable verifier. A forced pause is also
    /// used for an OS-reported full disk if the volume could not be measured.
    pub(super) fn wait(
        &mut self,
        path: &Path,
        bytes: u64,
        view: &SharedView,
        stop: &AtomicBool,
        awake: &mut Awake,
        after_full: bool,
    ) -> io::Result<()> {
        if after_full {
            self.cache = None;
        }
        loop {
            if stop.load(Ordering::Relaxed) {
                awake.set(false);
                update(view, None, false);
                return Err(io::ErrorKind::Interrupted.into());
            }
            let available = self.free(path);
            if !available.is_some_and(|free| free < bytes) {
                if after_full && available.is_none() {
                    awake.set(false);
                    update(view, None, false);
                    return Err(io::ErrorKind::StorageFull.into());
                }
                awake.set(true);
                update(view, None, true);
                return Ok(());
            }
            awake.set(false);
            update(view, available.map(|free| (bytes, free)), false);
            std::thread::sleep(POLL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap::checked::{Checked, TestResult};
    use crate::node::View;
    use std::sync::{atomic::AtomicU64, Arc, Mutex};

    #[cfg(any(windows, all(unix, not(target_os = "emscripten"))))]
    #[test]
    fn local_directory_reports_the_free_space_of_its_volume() -> TestResult {
        let temp = tempfile::tempdir().checked()?;
        assert!(available(temp.path()).is_some());
        Ok(())
    }

    #[test]
    fn metadata_enospc_uses_existing_ancestor_and_retries_without_replay_budget() -> TestResult {
        let temp = tempfile::tempdir().checked()?;
        let existing = temp.path().join("metadata-volume");
        std::fs::create_dir(&existing).checked()?;
        let missing = existing.join("new").join("generation");
        let view = Arc::new(Mutex::new(View::default()));
        let stop = AtomicBool::new(false);
        let mut awake = Awake::default();
        let disk = Space::measured_by(|path| {
            (path.file_name() == Some(std::ffi::OsStr::new("metadata-volume"))).then_some(0)
        });

        // A usable compact restart may need no writes. Measured shortage
        // alone must never delay a successful metadata operation.
        disk.setup(&existing, &view, &stop, &mut awake, || Ok(()))
            .checked()?;
        assert_eq!(view.lock().checked()?.bootstrap_space, None);

        let mut attempts = 0_u32;
        disk.setup(&missing, &view, &stop, &mut awake, || {
            attempts = attempts.saturating_add(1);
            if attempts == 1 {
                return Err(io::ErrorKind::StorageFull.into());
            }
            {
                let state = view.lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(state.bootstrap_space, Some((SETUP_BYTES, 0)));
                assert!(!state.bootstrap_power_active);
            }
            std::fs::create_dir_all(&missing)
        })
        .checked()?;
        assert_eq!(attempts, 2);
        assert!(missing.is_dir());
        assert_eq!(view.lock().checked()?.bootstrap_space, None);
        Ok(())
    }

    #[test]
    fn space_gate_pauses_before_first_write_and_during_a_large_history() -> TestResult {
        static FREE: AtomicU64 = AtomicU64::new(0);
        let view = Arc::new(Mutex::new(View::default()));
        let stop = AtomicBool::new(false);
        let mut awake = Awake::default();
        let mut disk = Space::measured_by(|_| Some(FREE.load(Ordering::Relaxed)));
        let total = required(4_199_999, 0);
        let remaining = required(4_199_999, 2_100_000);
        assert_eq!(total, 615_755_520);
        assert!(remaining < total);
        for budget in [total, remaining] {
            FREE.store(budget.saturating_sub(1), Ordering::Relaxed);
            disk.refresh();
            std::thread::scope(|scope| -> TestResult {
                let shared = &view;
                let observer = scope.spawn(move || -> TestResult {
                    let deadline = Instant::now()
                        .checked_add(Duration::from_secs(5))
                        .checked()?;
                    while Instant::now() < deadline {
                        if shared.lock().checked()?.bootstrap_space
                            == Some((budget, budget.saturating_sub(1)))
                        {
                            assert!(!shared.lock().checked()?.bootstrap_power_active);
                            FREE.store(budget, Ordering::Relaxed);
                            return Ok(());
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    // Always let the verifier return so a failed assertion can terminate.
                    FREE.store(budget, Ordering::Relaxed);
                    Err("low disk never stopped the verifier".into())
                });
                disk.wait(Path::new("."), budget, shared, &stop, &mut awake, false)
                    .checked()?;
                observer.join().checked()??;
                assert_eq!(shared.lock().checked()?.bootstrap_space, None);
                Ok(())
            })?;
        }
        Ok(())
    }
}
