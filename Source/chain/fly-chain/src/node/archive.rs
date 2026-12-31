//! Archive selection, coinbase maturity context and state loading.

use super::*;

/// Whether no claim, each with whether its peer is doubted, stands above our
/// work. A doubted peer's word holds nothing up, but one that claims no more
/// than we have is as good a witness as any.
fn nothing_ahead<W: Ord + Copy>(claims: impl Iterator<Item = (W, bool)>, ours: W) -> bool {
    claims.filter(|(work, doubted)| !doubted || *work <= ours)
        .map(|(work, _)| work).max().is_some_and(|best| best <= ours)
}

#[test]
fn a_doubted_node_at_our_tip_is_still_a_witness() {
    let stands = |claims: &[(u32, bool)]| nothing_ahead(claims.iter().copied(), 10);
    assert!(stands(&[(10, true)]), "the only node, once slow");
    assert!(stands(&[(10, false), (99, true)]), "an empty claim holds nothing up");
    assert!(!stands(&[(99, true)]), "nobody has confirmed our tip");
    assert!(!stands(&[(11, false), (10, true)]));
    assert!(!stands(&[]));
}

impl Node {
    /// No connected control peer claims more work than is verified here.
    /// The address budget retires a stalled link, never a check. The gate
    /// remains strict through the first rest and requires a live control peer
    /// that is not just now claiming work it could not show.
    pub(super) fn caught_up(&self) -> bool {
        let claims = self.control_links()
            .map(|l| (l.work, self.candidates.iter().any(|c| c.addr == l.addr && c.doubted)));
        nothing_ahead(claims, self.our_work())
    }

    pub(super) fn wait_for_maturity_context(&mut self, archive: u64) -> bool {
        let start = self.chain.start().height();
        let floor = maturity_floor(archive);
        if start <= floor {
            self.archive_wait = None;
            return false;
        }
        let interval = global::txhashset_archive_interval().max(1);
        let minimum = start.saturating_add(global::coinbase_maturity());
        let target = minimum.div_ceil(interval).saturating_mul(interval)
            .saturating_add(u64::from(global::state_sync_threshold()));
        let remaining = target.saturating_sub(self.chain.tip().height);
        self.archive_wait = Some(ArchiveWait {
            earliest_required: floor,
            remaining,
            release: self.release_start.filter(|height| *height <= floor),
        });
        self.state_note = Some(if archive < start {
            format!(
                "nodes give their state out at height {archive}, below this program's starting point ({start}); it can be collected in {remaining} blocks"
            )
        } else {
            format!(
                "coinbase maturity requires headers from height {floor} at archive {archive}; it can be collected in {remaining} blocks"
            )
        });
        true
    }

    /// Open or collect only when the chain carries the maturity context for
    /// the blocks that will follow this archive. Return true on a storage
    /// error that can be retried.
    pub(super) fn open_state(&mut self, dir: &Path, header: BlockHeader, over: bool) -> bool {
        if self.wait_for_maturity_context(header.height) {
            return false;
        }
        let opened = match Fetch::open(dir, header.clone(), false) {
            Err(StoreError::Other(height, _)) if over => {
                let preserved = if self.chain.start().height() > maturity_floor(height) {
                    Self::preserve_maturity_archive(dir)
                } else {
                    Ok(())
                };
                if let Err(error) = preserved {
                    self.state_note = Some(format!("the previous archive cannot be preserved ({})", error.kind()));
                    return true;
                }
                Fetch::open(dir, header, true)
            }
            other => other,
        };
        match opened {
            Ok(fetch) => {
                self.prefetched = Some(crate::follow::BodyQueue::with_events(dir, self.chain.net(), self.events.clone()));
                self.fetch = Some(fetch);
                self.state_note = None;
                false
            }
            Err(StoreError::NotOurs) => {
                self.state_note = Some("the state file in the data directory is not this program's; it was left as it is".to_string());
                false
            }
            Err(StoreError::Busy) => {
                self.state_note = Some("another process has the state file open".to_string());
                true
            }
            // an earlier run's state at a header that is not on this chain:
            // nothing to say until it is known what to collect instead
            Err(StoreError::Other(..)) => false,
            Err(StoreError::Io(e)) => {
                self.state_note = Some(format!("the state file cannot be used ({})", e.kind()));
                true
            }
        }
    }

    pub(super) fn open_cached_archive(&mut self, retry: CachedArchive) -> std::io::Result<CachedArchive> {
        struct Slot {
            dir: PathBuf,
            header: BlockHeader,
            marked: bool,
        }
        let dir = self.data_dir.clone();
        self.state_note = None;
        let mut result = CachedArchive::Checked;
        let mut candidates = Vec::new();
        let mut failure = None;
        // Distinguish an unreadable slot from an absent one. Keep looking:
        // a complete, independently verified sibling can serve the wallet.
        for slot in [dir.clone(), dir.join(STAGED_ARCHIVE), dir.join(rolling::ROLLED_ARCHIVE)] {
            let is_root = slot == dir;
            let (height, hash) = match Store::peek(&slot) {
                Ok(Some(record)) => record,
                Ok(None) => continue,
                Err(error) => {
                    failure = Some(error);
                    continue;
                }
            };
            if is_root && height > self.chain.tip().height {
                result = CachedArchive::Ahead(height);
                continue;
            }
            let Some(header) = self.chain.header_at(height)? else {
                if is_root && self.point.autonomous() && height < self.chain.start().height() {
                    self.state_note = Some(format!(
                        "the saved archive at {height} is older than the local checkpoint at {}; waiting for a current archive",
                        self.chain.start().height(),
                    ));
                }
                continue;
            };
            if header.hash() != hash {
                if is_root { result = CachedArchive::OtherBranch; }
                continue;
            }
            let marked = if is_root {
                false
            } else {
                match Self::has_live_marker(&slot, &header) {
                    Ok(marked) => marked,
                    Err(error) => {
                        failure = Some(error);
                        continue;
                    }
                }
            };
            candidates.push(Slot { dir: slot, header, marked });
        }
        if self.follow.is_some() || self.fetch.as_ref().is_some_and(Fetch::complete) {
            return Ok(result);
        }
        self.resume_archive = candidates.iter()
            .filter(|slot| slot.dir != dir)
            .max_by_key(|slot| slot.header.height)
            .map(|slot| (slot.header.height, slot.header.hash(), slot.dir.clone()));
        // Root and published archives have priority over unpublished slots.
        // Within that group try the newest first and prefer root on a tie.
        candidates.sort_by_key(|slot| std::cmp::Reverse((slot.dir == dir || slot.marked, slot.header.height)));
        let mut partial = self.fetch.take().map(|fetch| (fetch, self.prefetched.take()));
        let mut retry_note = None;
        for Slot { dir: slot, header, marked } in candidates {
            if partial.as_ref().is_some_and(|(fetch, _)| fetch.directory() == slot) {
                continue;
            }
            if self.open_state(&slot, header, false) {
                retry_note = self.state_note.take();
                continue;
            }
            let Some(fetch) = &mut self.fetch else { continue };
            if marked { super::rolling::restore_local(fetch); }
            if fetch.complete() {
                return Ok(result);
            }
            if marked {
                Self::unmark(&slot);
            }
            let found = self.fetch.take().map(|fetch| (fetch, self.prefetched.take()));
            if partial.is_none() {
                partial = found;
            }
        }
        if let Some((fetch, queue)) = partial {
            self.fetch = Some(fetch);
            self.prefetched = queue;
            self.archive_wait = None;
            self.state_note = None;
        } else if let Some(note) = retry_note {
            self.state_note = Some(note);
            return Ok(retry);
        } else if let Some(error) = failure {
            return Err(error);
        }
        Ok(result)
    }

    /// Resolve the local archive before competing for its file over the network.
    pub(super) fn tend_cached_archive(&mut self, now: Instant) -> bool {
        let delay = match self.cached_archive {
            CachedArchive::Ahead(height) if self.chain.tip().height < height => return true,
            CachedArchive::Unchecked | CachedArchive::Ahead(_) => RETRY_FIRST,
            CachedArchive::Waiting { next, delay } if now >= next => delay.saturating_mul(2).min(RETRY_MAX),
            CachedArchive::Waiting { .. } => return false,
            CachedArchive::Checked | CachedArchive::OtherBranch => return true,
        };
        let retry = CachedArchive::Waiting { next: later(now, delay), delay };
        self.cached_archive = self.open_cached_archive(retry).unwrap_or_else(|error| {
            self.state_note = Some(format!("the saved archive cannot be read ({})", error.kind()));
            retry
        });
        !matches!(self.cached_archive, CachedArchive::Waiting { .. })
    }

    pub(super) fn preserve_maturity_archive(dir: &Path) -> std::io::Result<()> {
        use fly_chain_state::store::FILE_NAME;
        let slot = tempfile::Builder::new()
            .prefix("retired-maturity-state-")
            .tempdir_in(dir)?;
        std::fs::rename(dir.join(FILE_NAME), slot.path().join(FILE_NAME))?;
        let slot = slot.keep();
        fly_chain_headers::chain::sync_directory(&slot)?;
        fly_chain_headers::chain::sync_directory(dir)
    }

    pub(super) fn drop_noncanonical_archive(&mut self) {
        if self.fetch.as_ref().is_none_or(|fetch| {
            let header = fetch.header();
            // Ordinary compact rotation can discard the maturity window of
            // a completed archive. With a GPU point that archive would block
            // both wallet readiness and normal rolling indefinitely. Release
            // its handles and let ordinary state acquisition choose another.
            if self.gpu_point.required() && maturity_floor(header.height) < self.chain.start().height() {
                return false;
            }
            // A running follower can still build on a valid archive below a
            // newer local compact point on that same branch.
            (self.follow.is_some() && header.height < self.chain.start().height())
                || self.chain.hash_at(header.height) == Some(fly_chain_headers::hash_bytes(header))
        }) {
            return;
        }
        self.release_archive();
        self.cached_archive = CachedArchive::Unchecked;
    }

    /// Let go of the state in use and of all that was worked out from it. Its files stay.
    pub(super) fn release_archive(&mut self) {
        self.again_from = self.fetch.as_ref().map(|archive| archive.header().height);
        self.follow = None;
        self.prefetched = None;
        self.fetch = None;
        self.blocks_retry = None;
        self.blocks_note = None;
        self.maturity_failure = None;
        self.old.taken_back();
        self.old_since = None;
        self.history_kernels = kernel_history::HistoryKernels::new(&self.data_dir);
    }

    /// Wallet data must come from the selected headers and the independently
    /// checked archive. The proof journal never supplies wallet outputs.
    pub(super) fn gpu_archive_bound(&self) -> bool {
        !self.gpu_point.required() || self.fetch.as_ref()
            .is_some_and(|fetch| gpu_archive::binds_archive(&self.chain, fetch.header()))
    }

    pub(super) fn gpu_basis_ready(&self) -> bool {
        self.basis_before_range() && self.ranges.ready(&self.chain, self.follow.as_ref())
    }

    /// Only used for binding a verified M6 and composing the full gate.
    pub(super) fn basis_before_range(&self) -> bool {
        self.gpu_point.ready_for(&self.chain) && self.gpu_archive_bound()
            && (self.chain.net() != Net::Main || self.native_status().ready)
            && (!self.gpu_point.required() || self.kernel_status().covers(self.chain.tip().height))
    }

    pub(super) fn refresh_post_gate(&mut self) -> bool {
        let ready = !self.chain.switch_pending() && self.gpu_basis_ready() && !self.waypoint.conflict()
            && self.follow.as_ref().is_some_and(|follow| follow.on_chain(&self.chain));
        self.outbox.set_delivery_ready(ready);
        ready
    }
}
