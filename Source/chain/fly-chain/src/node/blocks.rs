//! Block body requests, peer selection and rejection handling after the archive.

use super::*;

// Only a missing donor warrants an extra connection. A busy but suitable
// source can serve the next sequential request on its existing link.
fn standby_target(needs_archive: bool, mut archives: impl Iterator<Item = SocketAddr>) -> usize {
    if needs_archive && archives.next().is_none() {
        TARGET_PEERS.saturating_add(1).min(BULK_PEERS)
    } else {
        TARGET_PEERS
    }
}

#[cfg(test)]
#[test]
fn restart_boundary_only_reserves_one_slot_when_no_archive_peer_can_serve() {
    let peer = SocketAddr::from(([127, 0, 0, 1], 1));
    assert_eq!(standby_target(false, std::iter::empty()), TARGET_PEERS);
    assert_eq!(standby_target(true, std::iter::empty()), TARGET_PEERS.saturating_add(1));
    assert_eq!(standby_target(true, std::iter::once(peer)), TARGET_PEERS);
}

impl Node {
    /// The blocks applied reach the tip of the verified header chain, and
    /// no connected node claims more work than that chain has.
    pub(super) fn at_tip(&self) -> bool {
        self.tip_state_current() && self.gpu_basis_ready()
    }

    pub(super) fn tip_state_current(&self) -> bool {
        !self.file_trouble && !self.chain.switch_pending() && self.recovery.is_none() && self.maturity_failure.is_none()
            && !self.waypoint.conflict() && self.caught_up()
            && self.follow.as_ref().is_some_and(|follow| {
                follow.header().height == self.chain.tip().height && follow.on_chain(&self.chain)
            })
    }

    pub(super) fn body_queue(&mut self) -> Option<&mut crate::follow::BodyQueue> {
        match self.follow.as_mut() {
            Some(follow) => Some(&mut follow.queue),
            None => self.prefetched.as_mut(),
        }
    }

    /// Start checking bodies as soon as the archive header is known. Open
    /// the applied state only after every required segment has verified.
    pub(super) fn tend_blocks(&mut self, now: Instant) {
        if self.maturity_failure.is_some() {
            return;
        }
        if self.follow.is_none() && self.fetch.as_ref().is_some_and(Fetch::complete) {
            let Some(fetch) = self.fetch.as_mut() else {
                return;
            };
            if self.blocks_retry.is_some_and(|(next, _)| now < next) {
                return;
            }
            if self.chain.hash_at(fetch.header().height) != Some(fly_chain_headers::hash_bytes(fetch.header())) {
                self.fetch = None;
                self.blocks_retry = None;
                self.blocks_note = None;
                return;
            }
            let dir = fetch.directory().to_owned();
            let header = fetch.header().clone();
            let opened = Follow::open_with_state(
                &dir,
                || {
                    if let Some(state) = fetch.take_state() {
                        return Ok(state);
                    }
                    if fetch.local_archive {
                        return super::rolling::read_local(&dir, &header).map(|(state, _)| state).map_err(BlocksError::Io);
                    }
                    if let Some(state) = super::compact_transfer::cached(&dir, &header) {
                        return Ok(state);
                    }
                    // A disk error after handing over the state consumed it.
                    // Re-verify the local archive only once the blocks file is locked.
                    let (store, _) = Store::open(&dir, header.clone()).map_err(|e| match e {
                        StoreError::Io(e) => BlocksError::Io(e),
                        StoreError::Busy => BlocksError::Busy,
                        StoreError::NotOurs | StoreError::Other(..) => BlocksError::State,
                    })?;
                    store.finish().ok_or(BlocksError::State)
                },
                &self.chain,
                self.gpu_point.heights(),
            );
            let keep_previous = fetch.local_archive;
            let defer = self.gpu_point.required();
            let settled = if opened.is_ok() && !defer { self.settled_in(&dir, &header) } else { Ok(()) };
            if opened.is_err() || settled.is_err() {
                let wait = self
                    .blocks_retry
                    .map_or(RETRY_FIRST, |(_, wait)| wait.saturating_mul(2).min(RETRY_MAX));
                self.blocks_retry = Some((later(now, wait), wait));
            } else {
                self.blocks_retry = None;
            }
            if let Err(error) = settled {
                self.archive_storage_error = true;
                self.blocks_note = Some(format!("the active archive cannot be made durable ({})", error.kind()));
                return;
            }
            match opened {
                Ok(mut follow) => {
                    self.archive_storage_error = false;
                    if let Some(queue) = self.prefetched.take() {
                        follow.queue = queue;
                    }
                    self.follow = Some(follow);
                    self.blocks_note = None;
                    if !defer && !keep_previous { self.retire_superseded(&dir); }
                }
                Err(BlocksError::NotOurs) => {
                    self.blocks_note =
                        Some("the file of blocks in the data directory is not this program's; it was left as it is".to_string())
                }
                Err(BlocksError::Busy) => self.blocks_note = Some("another process has the file of blocks open".to_string()),
                Err(BlocksError::Io(e)) => self.blocks_note = Some(format!("the file of blocks cannot be used ({})", e.kind())),
                Err(BlocksError::MaturityUnknown(height)) => {
                    self.maturity_failure = Some(height);
                    return;
                }
                Err(BlocksError::Other(..) | BlocksError::State) => {
                    self.blocks_note = Some("the collected state cannot be carried forward: a fault of this program".to_string())
                }
            }
        }
        let refused = if let Some(follow) = self.follow.as_mut() {
            if follow.rewind(&self.chain) > 0 {
                self.remark = Some((
                    "the chain moved to another branch; the blocks of the old one were taken back".into(),
                    now,
                ));
                self.old.taken_back();
            }
            follow.queue.poll(&self.chain)
        } else if let Some(queue) = self.prefetched.as_mut() {
            queue.poll(&self.chain)
        } else {
            return;
        };
        for (source, height, why) in refused {
            self.reject_body(source, height, why);
        }
        if let Some(follow) = self.follow.as_mut() {
            match follow.apply_ready(&self.chain) {
                Got::Invalid(from) => {
                    if let Some((height, why)) = follow.refused() {
                        self.reject_body(from, height, why);
                    }
                }
                Got::MaturityUnknown(height) => {
                    follow.sync();
                    self.maturity_failure = Some(height);
                    return;
                }
                Got::Taken | Got::Unasked | Got::Pushy => {}
            }
        }
        let queue = self.follow.as_mut().map(|follow| &mut follow.queue).or(self.prefetched.as_mut());
        let expired = queue.map(|q| {
            if let Some(reason) = q.take_recovery() {
                self.peer_swap.recovered("blocks", reason);
            }
            q.expire_on(now, &self.chain)
        }).unwrap_or_default();
        for addr in expired {
            self.leave(addr, false, "no answer to requests for blocks");
        }
        let request = self.block_request();
        let capable = self.links.iter().filter(|l| request.eligible(l));
        let capacity = crate::follow::window(capable.clone().count());
        let peers: Vec<_> = capable
            .filter(|l| self.body_available(l.addr, now))
            .map(|l| l.addr)
            .collect();
        let plan = if let Some(follow) = self.follow.as_mut() {
            let at = follow.header().height;
            let plan = follow.queue.plan(now, &self.chain, &peers, at, capacity);
            if plan.is_empty() && at == self.chain.tip().height {
                follow.sync();
            }
            plan
        } else if let (Some(q), Some(fetch)) = (&mut self.prefetched, &self.fetch) {
            if self.chain.hash_at(fetch.header().height) != Some(fly_chain_headers::hash_bytes(fetch.header())) {
                self.prefetched = None;
                return;
            }
            q.plan(now, &self.chain, &peers, fetch.header().height, capacity)
        } else {
            return;
        };
        let mut failed = Vec::new();
        for (addr, _, hash) in plan {
            let Some(link) = self.links.iter().find(|l| l.addr == addr) else {
                continue;
            };
            if link
                .peer
                .send_block_request(Hash::from_vec(&hash), grin_chain::Options::SYNC)
                .is_err()
            {
                failed.push(addr);
            } else {
                self.note_body_request(addr);
                self.body_turn = false;
            }
        }
        for addr in failed {
            self.leave(addr, false, "a request could not be sent");
        }
    }

    pub(super) fn reject_body(&mut self, source: SocketAddr, height: u64, why: Rejected) {
        let what = match why {
            Rejected::Body => format!("a node sent, for the verified header at {height}, a block that is not a valid block; it was left"),
            _ => format!(
                "a node sent, for the verified header at {height}, a block that is not the block of the verified header; it was left"
            ),
        };
        self.remark = Some((what, Instant::now()));
        self.leave(source, true, "an invalid block");
    }

    /// Long catch-up and segment transfers have their own connection budgets.
    pub(super) fn target_peers(&self, now: Instant) -> usize {
        let lag = self.follow.as_ref().map_or(0, |f| self.chain.tip().height.saturating_sub(f.header().height));
        if lag > crate::follow::WINDOW {
            if cfg!(target_os = "android") && lag <= 256 { BULK_PEERS } else { BLOCK_PEERS }
        } else if self.segment_work(now) || self.transfer_run.is_some() {
            BULK_PEERS
        } else {
            let archives = self.links.iter()
                .filter(|l| self.usable_donor(donors::Request::HistoricalBlock, l))
                .map(|l| l.addr);
            standby_target(self.ranges.local.needs_archive_blocks(), archives)
        }
    }

    /// The connected nodes that give their state out. If there is none
    /// and every place is taken, after a while one node makes room for
    /// another.
    pub(super) fn able(&mut self, now: Instant) -> Vec<SocketAddr> {
        let able: Vec<SocketAddr> = self.links.iter()
            .filter(|l| donors::Request::Segments.eligible(l))
            .map(|l| l.addr).collect();
        if !able.is_empty() {
            self.no_state_node_since = None;
            return able;
        }
        let since = *self.no_state_node_since.get_or_insert(now);
        let full = self.links.len() >= self.target_peers(now);
        if full && now.saturating_duration_since(since) >= NO_STATE_NODE_FOR {
            let Some(addr) = self.idle_for_donor(donors::Request::Segments) else { return able };
            self.no_state_node_since = None;
            self.leave(addr, false, "looking for a PIBD_HIST_1 segment donor");
        }
        able
    }

    /// How many leaves the output MMR had after the block a wallet names
    /// as the one it knew its outputs up to; see [`old::leaves_after`].
    pub(super) fn leaves_after(&mut self, since: Tip) -> Option<u64> {
        let on_chain = self.chain.hash_at(since.height);
        let applied = self.follow.as_ref()?.live().header().height;
        // the header is read from the file: once for a block, not once
        // for every piece
        if let Some((known, leaves)) = self.old_since {
            if known == since && on_chain == Some(since.hash) && applied >= since.height {
                return Some(leaves);
            }
        }
        // A chain followed from its starting point has no headers below it. The
        // block a restored wallet begins at comes with the program (ADR-088).
        if let Some(mark) = fly_paycore_chain_port::Mark::at(since.height, &since.hash).filter(|_| applied >= since.height) {
            return on_chain.is_none_or(|hash| hash == since.hash).then_some(mark.leaves);
        }
        let leaves = crate::old::leaves_after(since, on_chain, applied, || self.chain.header_at(since.height).ok().flatten())?;
        self.old_since = Some((since, leaves));
        Some(leaves)
    }
}
