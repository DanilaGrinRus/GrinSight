//! Process scope for disk checks, wake inhibition and display-only header counts.
use super::{index, metrics::{Metrics, Sizes}, power::Awake, snapshot, space, status, Progress, Rate, Replay, SharedView};
use fly_chain_headers::Net;
use grin_core::core::BlockHeader;
use std::{io, path::Path, sync::{atomic::AtomicBool, Arc}, time::Instant};

pub(super) struct Pass<'a> {
    pub(super) view: &'a SharedView,
    pub(super) stop: &'a AtomicBool,
    pub(super) disk: space::Space,
    awake: Awake,
    net: Net,
    release: u64,
    rate: Rate,
    optional_migration: bool,
    metrics: Option<Arc<Metrics>>,
    sizes: Sizes,
}

impl<'a> Pass<'a> {
    pub(super) fn new(net: Net, view: &'a SharedView, stop: &'a AtomicBool) -> Self {
        Self {
            view,
            stop,
            disk: space::Space::new(),
            awake: Awake::default(),
            net,
            release: space::last_release_height(net),
            rate: Rate::default(),
            optional_migration: false,
            metrics: None,
            sizes: Sizes::default(),
        }
    }

    pub(super) fn collect_metrics(&mut self, metrics: Arc<Metrics>) {
        self.metrics = Some(metrics);
    }

    pub(super) fn apply_batch(
        &mut self,
        path: &Path,
        index: &mut index::Index,
        replay: &mut Replay,
        rows: &mut Vec<index::Entry>,
        batch: &[BlockHeader],
        target: Option<u64>,
    ) -> io::Result<bool> {
        for checked in replay.verifier.precheck(batch) {
            if replay.push_checked(&checked, super::now(), 0).is_err() {
                return Ok(false);
            }
            let header = checked.header();
            if let Some(metrics) = &self.metrics {
                self.sizes.note(header, metrics);
            }
            rows.push(snapshot::entry(header));
            if rows.len() == super::BATCH {
                self.save(path, index, replay, rows, target)?;
            }
        }
        Ok(true)
    }

    pub(super) fn optional_migration(&mut self) {
        self.optional_migration = true;
    }

    pub(super) fn active(&mut self, active: bool) {
        space::activity(self.view, &mut self.awake, active);
    }

    pub(super) fn setup<T>(
        &mut self,
        path: &Path,
        action: impl FnMut() -> io::Result<T>,
    ) -> io::Result<T> {
        self.disk
            .setup(path, self.view, self.stop, &mut self.awake, action)
    }

    pub(super) fn preflight(
        &mut self,
        path: &Path,
        height: u64,
        target: Option<u64>,
        count: u64,
    ) -> io::Result<()> {
        let estimate = space::target(self.release, height, target, self.net);
        let bytes = space::required(estimate, count);
        self.wait(path, bytes, false)
    }

    fn wait(&mut self, path: &Path, bytes: u64, after_full: bool) -> io::Result<()> {
        if self.optional_migration {
            if let Err(err) = self.disk.check(path, bytes, self.view) {
                self.active(false);
                return Err(err);
            }
        }
        self.disk.wait(
            path,
            bytes,
            self.view,
            self.stop,
            &mut self.awake,
            after_full,
        )
    }

    pub(super) fn checking(&mut self, replay: &Replay, target: Option<u64>, note: &str) {
        let progress = Progress::checking(
            replay.verifier.tip().height,
            target,
            &mut self.rate,
            Instant::now(),
        );
        self.view
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .bootstrap_progress = Some(progress);
        status(self.view, replay, note);
    }

    pub(super) fn migrating(&self, replay: &Replay, bytes: u64, note: &str) {
        let progress = Progress::migrating(replay.verifier.tip().height, replay.end, bytes);
        self.view
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .bootstrap_progress = Some(progress);
        status(self.view, replay, note);
    }

    pub(super) fn save(
        &mut self,
        path: &Path,
        index: &mut index::Index,
        replay: &Replay,
        rows: &mut Vec<index::Entry>,
        target: Option<u64>,
    ) -> io::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let budget = self.budget(replay, target, index);
        self.flush_before_pause(path, index, replay, rows, budget)?;
        if rows.is_empty() {
            return self.wait(path, self.budget(replay, target, index), false);
        }
        self.write(path, index, replay, rows, budget)
    }

    pub(super) fn can_stage(
        &mut self,
        path: &Path,
        index: &index::Index,
        replay: &Replay,
        target: Option<u64>,
    ) -> bool {
        let budget = self.budget(replay, target, index);
        self.disk.free(path).is_none_or(|available| available >= budget)
    }

    pub(super) fn preflight_batch(
        &mut self,
        path: &Path,
        index: &mut index::Index,
        replay: &Replay,
        rows: &mut Vec<index::Entry>,
        target: Option<u64>,
    ) -> io::Result<()> {
        let budget = self.budget(replay, target, index);
        self.flush_before_pause(path, index, replay, rows, budget)?;
        self.wait(path, self.budget(replay, target, index), false)
    }

    fn budget(&self, replay: &Replay, target: Option<u64>, index: &index::Index) -> u64 {
        let height = replay.verifier.tip().height;
        space::required(
            space::target(self.release, height, target, self.net),
            index.len(),
        )
    }

    fn flush_before_pause(
        &mut self,
        path: &Path,
        index: &mut index::Index,
        replay: &Replay,
        rows: &mut Vec<index::Entry>,
        budget: u64,
    ) -> io::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let checkpoint = space::checkpoint_bytes(rows.len())?;
        // A pass may be below its full budget while it can still commit a small
        // verified batch. Preserve that work before waiting for more disk.
        if self
            .disk
            .free(path)
            .is_some_and(|free| free < budget && free >= checkpoint)
        {
            self.write(path, index, replay, rows, checkpoint)?;
        }
        Ok(())
    }

    fn write(
        &mut self,
        path: &Path,
        index: &mut index::Index,
        replay: &Replay,
        rows: &mut Vec<index::Entry>,
        budget: u64,
    ) -> io::Result<()> {
        let payload = snapshot::encode(replay)?;
        let mut after_full = false;
        loop {
            self.wait(path, budget, after_full)?;
            if after_full {
                let initial = Replay::new(self.net)?;
                if index.recover_append(snapshot::entry(initial.verifier.tip()), rows, &payload)? {
                    rows.clear();
                    return Ok(());
                }
            }
            match index.append_and_checkpoint(rows, &payload) {
                Ok(()) => {
                    rows.clear();
                    return Ok(());
                }
                Err(err) if err.kind() == io::ErrorKind::StorageFull => {
                    // Avoid retrying an OS storage error in a tight loop, including
                    // a write quota that differs from the volume-level estimate.
                    self.active(false);
                    self.disk.pause_after_write_failure(budget, self.view);
                    if self.optional_migration {
                        return Err(err);
                    }
                    after_full = true;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        self.active(false);
    }
}
