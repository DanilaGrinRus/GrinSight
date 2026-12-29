//! FLYSTA1 still identifies a slot. Only a matching live marker can opt an
//! empty store into the separate compact file. Readers survive feature rollback.
use super::{BlockHeader, Fetch, Node, Path, Rolling};
use fly_chain_state::{archive::State, compact};
use std::{
    fs::{self, File},
    io::{self, BufReader},
};

pub(super) const FILE: &str = "gs11-compact-v1.bin";
pub(in crate::node) const KERNELS: &str = "gs11-kernels-v1.bin";

fn decode(file: File, header: &BlockHeader, stop: &dyn Fn() -> bool) -> io::Result<(State, u64)> {
    let len = file.metadata()?.len();
    let size = usize::try_from(len).map_err(|_| io::ErrorKind::InvalidData)?;
    let state = compact::decode_stream(header, BufReader::with_capacity(131072, file), size, stop)?;
    Ok((state, len))
}
pub(in crate::node) fn read_local(dir: &Path, header: &BlockHeader) -> io::Result<(State, u64)> {
    let path = dir.join(FILE);
    if !fs::symlink_metadata(&path)?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    decode(File::open(path)?, header, &|| false)
}
pub(in crate::node) fn restore_local(fetch: &mut Fetch) {
    if fetch.complete() || fetch.progress().1 != 0 || fetch.file_len() != 48 {
        return;
    }
    match read_local(fetch.directory(), fetch.header()) {
        Ok((state, n)) => {
            fetch.local_archive = fetch.accept_compact(state, n);
            fly_debug_log::dlog!(
                Chain,
                Info,
                "GS11 reopen height={} bytes={} accepted={}",
                fetch.header().height,
                n,
                fetch.local_archive
            );
        }
        Err(e) => fly_debug_log::dlog!(
            Chain,
            Info,
            "GS11 reopen height={} result={:?} try previous or PIBD",
            fetch.header().height,
            e.kind()
        ),
    }
}
// These two reserved names are never opened on startup. At most one
// interrupted write per slot accumulates even after an unclean shutdown.
#[cfg(feature = "gs11")]
pub(in crate::node) fn pending(dir: &Path, name: &str) -> io::Result<tempfile::NamedTempFile> {
    let path = dir.join(name);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => fs::remove_file(path)?,
        Ok(_) => return Err(io::ErrorKind::WouldBlock.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    tempfile::Builder::new()
        .prefix(name)
        .rand_bytes(0)
        .tempfile_in(dir)
}
#[cfg(not(feature = "gs11"))]
impl Node {
    pub(super) fn prepare_roll(&self, roll: &mut Rolling) {
        roll.transfer.start("disabled")
    }
}
impl Rolling {
    pub(super) fn publish_local(&mut self) -> io::Result<()> {
        #[cfg(feature = "gs11")]
        if let Some(mut job) = self.local.take() {
            let dir = self.fetch.directory();
            let files = job.files.take().ok_or(io::ErrorKind::InvalidData)?;
            for (temp, name) in files {
                temp.persist(dir.join(name))
                    .map_err(|e| e.error)?
                    .sync_all()?;
            }
            fly_chain_headers::chain::sync_directory(dir)?;
        }
        Ok(())
    }
}

#[cfg(feature = "gs11")]
pub(super) use build::Job;
#[cfg(feature = "gs11")]
mod build {
    use super::*;
    use crate::follow::Follow;
    use crate::node::kernel_history::gap::Suffix;
    use fly_chain_headers::Net;
    use fly_chain_state::blocks::BlocksError;
    use std::{
        path::PathBuf,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        thread::{self, JoinHandle},
        time::Instant,
    };
    use tempfile::NamedTempFile;
    type Files = Vec<(NamedTempFile, &'static str)>;
    struct Product {
        follow: Follow,
        bytes: u64,
        unspent: usize,
        files: Files,
    }
    pub(in crate::node::rolling) struct Job {
        generation: u64,
        basis: Option<fly_chain_state::tally::Basis>,
        base: BlockHeader,
        ranges: [Option<u64>; 3],
        thread: Option<JoinHandle<io::Result<Product>>>,
        stop: Arc<AtomicBool>,
        pub(super) files: Option<Files>,
    }
    impl Drop for Job {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }
    struct Input {
        snapshot: compact::Snapshot,
        dir: PathBuf,
        dest: PathBuf,
        file: Option<&'static str>,
        suffix: Option<Suffix>,
        net: Net,
        ranges: [Option<u64>; 3],
    }
    impl Input {
        fn run(self, stop: impl Fn() -> bool) -> io::Result<Product> {
            self.net.enter();
            let t = Instant::now();
            let snap = self.snapshot;
            let header = snap.header();
            let height = header.height;
            let mut file = super::pending(&self.dest, "gs11-compact.pending")?;
            if let Some(name) = self.file {
                let path = self.dir.join(name);
                if !fs::symlink_metadata(&path)?.is_file() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                snap.from_compact(File::open(path)?, &mut file, &stop)?;
            } else {
                let mut scratch = tempfile::tempfile_in(&self.dest)?;
                snap.from_segments(&self.dir, &mut scratch, &mut file, &stop)?;
            }
            file.as_file().sync_all()?;
            let written = t.elapsed();
            let (state, bytes) = decode(file.reopen()?, header, &stop)?;
            if !snap.matches(&state) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let unspent = state.unspent.len();
            let read = t.elapsed();
            let mut files = vec![(file, FILE)];
            if let Some(suffix) = self.suffix {
                let sidecar = suffix.write(&self.dir, &self.dest, &snap, &stop)?;
                files.push((sidecar, KERNELS));
            }
            if stop() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            drop(snap);
            // An interrupted carry is disposable only here, in an unpublished slot.
            // Recopy it through Follow::carry_from under the current header chain.
            let follow = Follow::open_by(
                &self.dest,
                || Ok(state),
                self.net,
                |_| Ok(None),
                self.ranges,
            )
            .map_err(|e| match e {
                BlocksError::Io(e) => e,
                _ => io::ErrorKind::WouldBlock.into(),
            })?;
            fly_debug_log::dlog!(
                Chain,
                Info,
                "GS11 target={} bytes={bytes} write_ms={} read_ms={} open_ms={}",
                height,
                written.as_millis(),
                read.saturating_sub(written).as_millis(),
                t.elapsed().saturating_sub(read).as_millis()
            );
            Ok(Product {
                follow,
                bytes,
                unspent,
                files,
            })
        }
    }
    impl Node {
        pub(in crate::node::rolling) fn prepare_roll(&self, roll: &mut Rolling) {
            let Some(old) = self.follow.as_ref() else {
                return;
            };
            let Some(active) = self.fetch.as_ref() else {
                return;
            };
            let target = roll.fetch.header();
            if roll.fetch.progress().1 != 0 || roll.fetch.complete() || roll.fetch.fault() {
                return roll.transfer.start("resume-pibd");
            }
            let Some(snapshot) = old.live().archive_snapshot(target) else {
                return roll.transfer.start("history-incomplete");
            };
            if active.header() != snapshot.base() {
                return roll.transfer.start("generation");
            }
            let suffix = if self.chain.net() == Net::Main {
                let Some(pair) = self.active_boundary() else {
                    return roll.transfer.start("no-kernel-basis");
                };
                if !self.gpu_point.required()
                    || old.live().tally_at(target.height.max(pair.header().height)).is_none()
                {
                    return roll.transfer.start("outside-verified-sums");
                }
                if target.height > pair.header().height {
                    let Some(source) = self.kernel_suffix(snapshot.base()) else {
                        return roll.transfer.start("missing-kernel-prefix");
                    };
                    Some(source)
                } else {
                    None
                }
            } else {
                None
            };
            let dir = active.directory().to_owned();
            let file = if active.local_archive {
                Some(FILE)
            } else if fs::metadata(dir.join(fly_chain_state::store::FILE_NAME))
                .is_ok_and(|m| m.len() == 48)
            {
                Some("compact-v1.bin")
            } else {
                None
            };
            let dest = roll.fetch.directory().to_owned();
            if Self::has_live_marker(&dest, target).unwrap_or(true) {
                return roll.transfer.start("published-or-inaccessible");
            }
            let ranges = self.gpu_point.heights();
            let input = Input {
                snapshot,
                dir,
                dest,
                file,
                suffix,
                net: self.chain.net(),
                ranges,
            };
            let stop = Arc::new(AtomicBool::new(false));
            let token = stop.clone();
            let thread = thread::Builder::new()
                .name("gs11".into())
                .spawn(move || input.run(|| token.load(Ordering::Relaxed)));
            roll.transfer.source = if file.is_some() {
                "local-compact"
            } else {
                "local-segments"
            };
            roll.transfer.start("interval");
            roll.local = Some(Job {
                generation: old.generation(),
                basis: old.live().sum_basis().cloned(),
                base: active.header().clone(),
                ranges,
                thread: thread.ok(),
                files: None,
                stop,
            });
        }
        pub(in crate::node::rolling) fn poll_local(&mut self, now: Instant) -> bool {
            let Some(roll) = self.rolling.as_mut() else {
                return false;
            };
            let Some(job) = roll.local.as_mut() else {
                return false;
            };
            let h = roll.fetch.header();
            let valid =
                self.follow
                    .as_ref()
                    .is_some_and(|f| f.generation() == job.generation && f.live().sum_basis() == job.basis.as_ref())
                    && self.gpu_point.heights() == job.ranges
                    && self.fetch.as_ref().is_some_and(|f| {
                        f.header() == &job.base && !f.file_trouble() && !f.fault()
                    })
                    && !self.chain.switch_pending()
                    && super::super::archive_height(self.chain.tip().height) >= h.height
                    && matches!(self.chain.header_at(h.height),Ok(Some(selected)) if &selected==h);
            if !valid {
                job.stop.store(true, Ordering::Relaxed);
                fly_debug_log::dlog!(Chain, Info, "GS11 cancel stale-generation-or-branch");
                self.drop_rolling(now);
                return true;
            }
            if job.files.is_some() {
                return false;
            }
            if job
                .thread
                .as_ref()
                .is_some_and(|handle| !handle.is_finished())
            {
                return true;
            }
            let result = job
                .thread
                .take()
                .and_then(|h| h.join().ok())
                .unwrap_or_else(|| Err(io::ErrorKind::Other.into()));
            match result {
                Ok(product) => {
                    let header = h.clone();
                    if !roll
                        .fetch
                        .adopt_compact(&header, product.unspent, product.bytes)
                    {
                        self.drop_rolling(now);
                        return true;
                    }
                    job.files = Some(product.files);
                    roll.fetch.local_archive = true;
                    roll.follow = Some(product.follow);
                    roll.transfer.tail();
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound
                            | io::ErrorKind::InvalidData
                            | io::ErrorKind::UnexpectedEof
                    ) =>
                {
                    roll.local = None;
                    roll.transfer.source = "pibd";
                    roll.transfer.start("missing-or-corrupt-local-data");
                }
                Err(e) => {
                    fly_debug_log::dlog!(Chain, Info, "GS11 defer error={:?}", e.kind());
                    self.drop_rolling(now);
                }
            }
            true
        }
    }
}
