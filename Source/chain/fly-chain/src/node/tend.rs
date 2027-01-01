//! Periodic work for historical outputs, transaction relay and state sync.

use super::*;

fn posting_nodes(pool: &[Candidate]) -> Vec<SocketAddr> {
    let eligible = pool.iter().filter(|c| !c.bulk_only && !c.dropped);
    eligible.clone().filter(|c| c.state == Try::Connected)
        .chain(eligible.filter(|c| c.state != Try::Connected))
        .map(|c| c.addr).collect()
}

#[cfg(test)]
#[test]
fn payment_fallback_omits_retired_and_data_only_peers() {
    let now = Instant::now();
    let make = |port| SocketAddr::from(([127, 0, 0, 1], port));
    let mut pool = vec![Candidate::new(make(1), false, now), Candidate::new(make(2), true, now)];
    let mut bad = Candidate::new(make(3), false, now);
    bad.dropped = true;
    pool.push(bad);
    let mut live = Candidate::new(make(4), false, now);
    live.state = Try::Connected;
    pool.push(live);
    assert_eq!(posting_nodes(&pool), [make(4), make(1)]);
}

// An outstanding range proof reserves a slot even during the request gap.
// Other busy links must not hide idle peers at the end of a long catch-up.
fn old_sources(peers: &mut Vec<SocketAddr>, pending: impl Fn(SocketAddr) -> bool, available: impl Fn(SocketAddr) -> bool) {
    let mut free = BULK_PEERS.saturating_sub(peers.iter().filter(|&&a| pending(a)).count());
    peers.retain(|&addr| {
        if !available(addr) { return false; }
        if pending(addr) { return true; }
        if free == 0 { return false; }
        free = free.saturating_sub(1);
        true
    });
}

#[cfg(test)]
#[test]
fn old_search_skips_busy_connections_and_reserves_pending_slots() {
    let mut peers: Vec<_> = (1..=12).map(|p| SocketAddr::from(([127, 0, 0, 1], p))).collect();
    old_sources(&mut peers, |a| a.port() <= 6, |a| a.port() > 8);
    assert_eq!(peers.iter().map(SocketAddr::port).collect::<Vec<_>>(), [9, 10]);
}

impl Node {
    /// Piece `piece` out of the file inside the program (ADR-094). Nothing if the
    /// piece has to be read by range proofs.
    pub(super) fn quick_piece(&mut self, piece: u64, now: Instant) -> Option<fly_paycore_chain_port::OldOutputs> {
        let (height, hash) = self.quick.as_ref().map(|file| (file.height, file.hash))?;
        let leaves = self.leaves_after(Tip { height, hash })?;
        if piece >= crate::old::full_pieces(leaves) { return None; }
        let heads = self.quick.as_ref()?.piece(usize::try_from(piece).ok()?)?;
        self.old.quick_piece(piece, leaves, heads, now, self.follow.as_ref()?.live())
    }

    /// Fetch the outputs older than the blocks, while a wallet reads them.
    pub(super) fn tend_old(&mut self, now: Instant) {
        let Some(follow) = self.follow.as_ref() else {
            self.ranges.local.cancel("m6_waiting_archive");
            return;
        };
        // nodes answer only for the archive header they have now, and
        // where that is is known once the headers have caught up
        if self.caught_up() {
            if let Ok(Some(header)) = self.chain.header_at(archive_height(self.chain.tip().height)) {
                self.old.serve_at(&header, follow.live());
            }
        }
        self.ranges.tick(&self.chain, follow);
        self.ranges.local_tick(&self.chain, follow, self.fetch.as_ref(), &mut self.old);
        self.ranges.local.serve_at(archive_height(self.chain.tip().height));
        if self.ranges.local.needs_gap() {
            let archives = self.links.iter()
                .filter(|l| super::donors::Request::HistoricalBlock.eligible(l) && self.bulk_available(l.addr,now))
                .map(|l|l.addr).collect::<Vec<_>>();
            if let Some((addr,hash))=self.ranges.local.gap_plan(&self.chain,now,&archives) {
                if let Some(link)=self.links.iter().find(|l|l.addr==addr) {
                    if link.peer.send_block_request(hash,grin_chain::Options::SYNC).is_err() {
                        self.leave(addr,false,"archive block request failed");
                    } else {self.note_bulk_request(addr);}
                }
            }
        }
        for addr in self.ranges.local.expire(now) {
            self.leave(addr, false, "no answer to archive proof requests");
        }
        for addr in self.old.expire(now) {
            self.leave(addr, false, "no answer to requests for range proofs");
        }
        if !self.old.wanted(now) {
            // lets go of what is held
            self.old.plan(now, &[]);
            if !self.ranges.local.needs_segments() { return; }
            let mut peers = self.able(now);
            peers.retain(|addr| self.bulk_available(*addr, now));
            for (addr, block, id) in self.ranges.local.plan(now, &peers) {
                if let Some(link) = self.links.iter().find(|l| l.addr == addr) {
                    if link.peer.send_rangeproof_segment_request(block, id).is_err() {
                        self.leave(addr, false, "archive proof request failed");
                    } else {
                        self.note_bulk_request(addr);
                    }
                }
            }
            return;
        }
        let mut able = self.able(now);
        old_sources(&mut able, |addr| self.old.outstanding(addr) > 0,
            |addr| self.bulk_available(addr, now));
        let mut failed = Vec::new();
        for (addr, block, id) in self.old.plan(now, &able) {
            let Some(link) = self.links.iter().find(|l| l.addr == addr) else {
                continue;
            };
            if link.peer.send_rangeproof_segment_request(block, id).is_err() {
                failed.push(addr);
            } else {
                self.ranges.local.traffic.sent(block,"wallet",id,addr);
                self.note_bulk_request(addr);
            }
        }
        for addr in failed {
            self.leave(addr, false, "a request could not be sent");
        }
    }

    /// The wallet's transactions: the kernels of the blocks applied since
    /// the last look, and what is due with those not in a block.
    pub(super) fn tend_post(&mut self, now: Instant) {
        if self.outbox.is_empty() {
            self.trail.clear();
            return;
        }
        if !self.refresh_post_gate() { return; }
        let at_tip = self.at_tip();
        // Nothing goes out while there are blocks not looked at: one of them
        // may have taken a coin a transaction wants.
        let mut looked = false;
        if let Some(follow) = self.follow.as_mut() {
            for _ in 0..MAX_LOOKED {
                let at = self.trail.at();
                let recovery = self.cursor_history.recovery(at, &self.chain);
                match follow.step_with_recovery(at, &self.chain, at_tip, recovery) {
                    Ok(Step::Block(block)) => {
                        self.outbox.block(block.height, &block.kernels);
                        self.outbox.spent(&block.inputs);
                        self.trail.push(Tip {
                            height: block.height,
                            hash: block.hash,
                        });
                    }
                    Ok(Step::Rollback { .. }) => {
                        // the chain has turned: back to the block where the branches part
                        let chain = &self.chain;
                        let parted = self.trail.back_to(|height| chain.hash_at(height));
                        self.outbox.taken_back(parted);
                    }
                    Ok(Step::Reanchor(tip) | Step::ReanchorExtending(tip) | Step::ReanchorForked(tip)) => {
                        // the blocks kept begin above everything looked at
                        if self.trail.at().is_some() {
                            self.outbox.taken_back(None);
                        }
                        self.trail.clear();
                        self.trail.push(tip);
                    }
                    Ok(Step::Nothing) => {
                        looked = true;
                        break;
                    }
                    Err(Unknown) => break,
                }
            }
        }
        if !at_tip || !looked { return; }
        if let Some(follow) = self.follow.as_ref() {
            self.outbox.settle(follow.live());
        }
        let peers: Vec<SocketAddr> = self.control_links().map(|l| l.addr).collect();
        let todo = self.outbox.tend(now, &peers);
        self.carry_out(todo);
        self.tell_watch();
    }

    /// Send what the outbox says is due.
    pub(super) fn carry_out(&mut self, todo: Vec<Do>) {
        let mut failed = Vec::new();
        for item in todo {
            let ready = self.refresh_post_gate() && self.at_tip();
            // A try through Tor counts as under way until its end is told,
            // so one that cannot start now is ended below, not dropped.
            if !ready && !matches!(item, Do::Send { .. }) { continue; }
            match item {
                Do::Stem { to, tx } => {
                    if !self.follow.as_ref().is_some_and(|f| crate::post::fits(&tx, f.live()).is_ok()) { continue; }
                    let sent = self.control_links().find(|l| l.addr == to)
                        .map(|link| link.peer.send_stem_transaction(&tx).is_ok());
                    match sent {
                        Some(true) => {
                            let tag = self.outbox.source_tag(to, self.onion(to));
                            self.outbox.stem_given(&tx, tag);
                            self.outbox.transmitted(&tx, Instant::now());
                        }
                        Some(false) => failed.push(to),
                        None => {}
                    }
                }
                Do::Announce { to, tx } => {
                    if !self.follow.as_ref().is_some_and(|f| crate::post::fits(&tx, f.live()).is_ok()) { continue; }
                    // A node told of it may ask at once: what may be given out
                    // is said before the first of them hears of it.
                    self.tell_watch();
                    let mut sent = false;
                    for link in self.control_links().filter(|l| to.contains(&l.addr)) {
                        match link.peer.send_transaction(&tx) {
                            Err(_) => failed.push(link.addr),
                            Ok(queued) => sent |= queued,
                        }
                    }
                    if sent { self.outbox.transmitted(&tx, Instant::now()); }
                }
                Do::Send { key, tx, fluff, turn } => {
                    // Checked before the sending thread opens connections
                    // for it. Held back here it never takes the direct way.
                    let held = if ready { crate::post::held_back(&tx, self.follow.as_ref().map(|f| f.live())) } else { Some(crate::send::HELD) };
                    if let Some(why) = held {
                        let _ = self.outbox.sent(&key, Err(crate::send::Failed::held(why)), Instant::now(), &[]);
                        continue;
                    }
                    // the nodes it may go to: those this program knows of
                    let nodes = posting_nodes(&self.candidates);
                    let job = crate::send::Job {
                        key: key.clone(),
                        tx,
                        fluff,
                        turn,
                        nodes,
                    };
                    let queued = self.sender.as_ref().is_some_and(|sender| sender.enqueue(job));
                    if !queued {
                        let peers: Vec<SocketAddr> = self.control_links().map(|l| l.addr).collect();
                        let more = self.outbox.sent(&key, Err(crate::send::Failed::held("the transaction could not be handed to the sending thread")), Instant::now(), &peers);
                        self.carry_out(more.into_iter().collect());
                    }
                }
                Do::Ask { to, kernel } => {
                    if let Some(link) = self.control_links().find(|l| l.addr == to) {
                        if link.peer.send_tx_request(kernel).is_err() {
                            failed.push(to);
                        }
                    }
                }
            }
        }
        for addr in failed {
            self.leave(addr, false, "a transaction could not be sent");
        }
    }

    /// Tell the network code which kernels to look out for and which
    /// transactions it may give out.
    pub(super) fn tell_watch(&self) {
        let fresh = Watch {
            kernels: self.outbox.watched(),
            passive: self.outbox.passive(Instant::now()),
            announced: self.outbox.announced(),
        };
        match self.watch.lock() {
            Ok(mut slot) => *slot = fresh,
            Err(poisoned) => *poisoned.into_inner() = fresh,
        }
    }

    /// Collect the state: decide at which header, ask for what is wanted.
    pub(super) fn tend_state(&mut self, now: Instant) {
        self.drop_noncanonical_archive();
        if !self.tend_cached_archive(now) {
            return;
        }
        self.leave_out_of_reach(now);
        if let Some(fetch) = self.fetch.as_mut() {
            fetch.retry_write(now);
            if fetch.complete() || fetch.file_trouble() {
                return;
            }
        }
        // where nodes give their state out is known once the headers have
        // caught up with them
        if self.caught_up() {
            let archive = archive_height(self.chain.tip().height);
            let collecting = self.fetch.as_ref().map(|fetch| fetch.header().height);
            if !self.wait_for_maturity_context(archive) && collecting.is_none_or(|height| height < archive) {
                // nothing yet, or the network has moved on: nodes answer
                // only for the archive header they have now
                if let Ok(Some(header)) = self.chain.header_at(archive) {
                    let preserved = matches!(self.cached_archive, CachedArchive::Ahead(_) | CachedArchive::OtherBranch);
                    // what is being collected already stays where it is: the
                    // other slot may hold the last complete state
                    let dir = match self.fetch.as_ref().map(|fetch| fetch.directory()) {
                        Some(dir) if !preserved || dir != self.data_dir => dir.to_owned(),
                        None if !preserved => self.data_dir.clone(),
                        _ => self.data_dir.join(STAGED_ARCHIVE),
                    };
                    // the file is let go of before it is opened anew
                    self.fetch = None;
                    self.open_state(&dir, header, true);
                    if self.fetch.as_ref().is_some_and(|fetch| fetch.header().height == archive) {
                        self.again_from = collecting.or(self.again_from);
                    }
                }
            }
        }
        // whoever has left too much unanswered is left before anything
        // more is asked
        let Some(fetch) = self.fetch.as_mut().filter(|fetch| !fetch.complete()) else {
            return;
        };
        for addr in fetch.expire(now) {
            self.leave(addr, false, "no answer to requests for the state");
        }
        let mut able = self.able(now);
        able.retain(|addr|self.bulk_available(*addr,now));
        if able.is_empty() {
            return;
        }
        let Some(fetch) = self.fetch.as_mut() else {
            return;
        };
        let block = fetch.header().hash();
        let plan = fetch.plan(now, &able);
        let mut failed = Vec::new();
        for (addr, piece) in plan {
            let Some(link) = self.links.iter().find(|l| l.addr == addr) else {
                continue;
            };
            let sent = match piece {
                Piece::Bitmap(id) => link.peer.send_bitmap_segment_request(block, id),
                Piece::Output(id) => link.peer.send_output_segment_request(block, id),
                Piece::RangeproofTail(id) => link.peer.send_rangeproof_segment_request(block, id),
                Piece::KernelTail(id) => link.peer.send_kernel_segment_request(block, id),
            };
            if sent.is_err() {
                failed.push(addr);
            } else {
                self.ranges.local.traffic.piece(block,piece,addr,None);
                self.note_bulk_request(addr);
                self.body_turn = true;
            }
        }
        for addr in failed {
            self.leave(addr, false, "a request could not be sent");
        }
    }

    pub(super) fn keep_house(&mut self, now: Instant) {
        self.gpu_point.advance(&self.chain, network_unix());
        self.ranges.follow_point(self.gpu_point.boundary(&self.chain));
        self.tend_exchange(now);
        // A local queue overflow cancels the affected request without
        // attributing a timeout or invalid data to the remote peer.
        let interrupted: Vec<_> = self.links.iter()
            .filter(|l| l.header_gap.load(Ordering::Acquire)).map(|l| l.addr).collect();
        for addr in interrupted {
            self.leave(addr, false, "incomplete local header queue");
        }
        // connections that stay open and say nothing, not even to a ping
        let quiet = if cfg!(feature = "test-net") && self.chain.net() == Net::Automated { SILENT_AFTER_TEST_NET } else { SILENT_AFTER };
        let quiet = u64::try_from(quiet.as_millis()).unwrap_or(u64::MAX);
        let heard_now = crate::adapter::heard_clock();
        // this program itself stood still - the device slept, or a long
        // piece of work kept it from sending its pings: that is not the
        // nodes' silence, and they are given their time anew
        #[cfg(target_os = "android")]
        let changed = self.network.changed(now);
        #[cfg(not(target_os = "android"))]
        let changed = false;
        let interrupted = changed || heard_now.saturating_sub(self.house_kept) >= STOOD_STILL_MS;
        // connections that ended by themselves
        let gone: Vec<SocketAddr> = self.links.iter().filter(|l| !l.peer.is_connected()).map(|l| l.addr).collect();
        for addr in gone {
            if interrupted {
                self.leave(addr, false, "connection lost on local interruption");
            } else {
                self.disconnected(addr, "the connection ended");
            }
        }
        if interrupted {
            // A process pause or interface handover affects all roles at once.
            self.peer_survey.resume(now);
            // A long verification step also looks like a pause here.
            // Keep a valid monotonic clock and its retry budget.
            self.independent.interrupt(now);
            for request in &mut self.asked {
                request.at = now;
                request.last = now;
            }
            self.old.renew_deadlines(now);
            self.ranges.local.renew_deadlines(now);
            self.history_kernels.renew_deadlines(now);
            if let Some(fetch) = &mut self.fetch { fetch.renew_deadlines(now); }
            if let Some(roll) = &mut self.rolling { roll.renew_deadlines(now); }
            if let Some(queue) = self.body_queue() { queue.renew_deadlines(now); }
            for link in &self.links {
                link.heard.store(heard_now, Ordering::Relaxed);
            }
        }
        self.house_kept = heard_now;
        // anything a node sent counts (`Adapter::hear`), not only its pings
        let silent: Vec<SocketAddr> = self.links.iter()
            .filter(|l| heard_now.saturating_sub(l.heard.load(Ordering::Relaxed)) >= quiet)
            .map(|l| l.addr)
            .collect();
        for addr in silent {
            self.disconnected(addr, "the node has said nothing for too long");
        }
        #[cfg(target_os = "android")]
        if changed {
            network_return::retry(&mut self.discovery, &mut self.candidates, now);
            self.network.probe.arm(now, heard_now);
            for link in &mut self.links {
                if !link.bulk_only {
                    link.last_ping = now.checked_sub(PING_EVERY).unwrap_or(now);
                }
            }
        }
        self.discover(now);
        // never beside nodes the owner chose, nor before Tor is there to ask them over
        if self.chain.net() == Net::Main && self.book.automatic() && self.route.peer_wait().is_none() {
            let networks: std::collections::HashSet<_> = self.control_links()
                .filter(|link| link.peer.is_connected()).map(|link| peer_survey::group(link.addr.ip())).collect();
            self.spare.tend(now, networks.len(), &mut self.candidates);
        }
        // the request that is out: answered in full, or not at all
        // Removing a link also retires its request. Work from a bounded snapshot.
        let pending = [self.asked.first().copied(), self.asked.get(1).copied()];
        for pending in pending.into_iter().flatten() {
            match pending.verdict(now) {
                Verdict::Done => self.close_request(pending.addr),
                Verdict::Silent if pending.superseded => self.close_request(pending.addr),
                Verdict::Silent => self.retire_header_source(pending.addr, "no answer to a request"),
                Verdict::Full | Verdict::Wait => {}
            }
        }
        self.expire_header_claims(now, interrupted);
        self.connect_available(now);
        self.observe_peers(now);
        // tell peers where this chain stands; their answer says where theirs does
        let tip = self.chain.tip();
        self.tip.work.store(tip.total_work, Ordering::Relaxed);
        self.tip.height.store(tip.height, Ordering::Relaxed);
        let mut failed = Vec::new();
        for link in &mut self.links {
            if now.saturating_duration_since(link.last_ping) >= PING_EVERY
                && !link.send_measured_ping(Difficulty::from_num(tip.total_work.max(1)), tip.height)
            {
                failed.push(link.addr);
            }
        }
        for addr in failed {
            if interrupted {
                self.leave(addr, false, "ping failed on local interruption");
            } else {
                self.disconnected(addr, "a ping could not be sent");
            }
        }
        // Announced work is an eligibility check only. Prefer verified service.
        if headers_due(&self.asked, now) {
            if let Some(addr) = self.next_header_source(now, None) {
                self.ask(addr);
            }
        }
        self.tend_overlap(now);
        let transfer_waited = self.transfer_waited(now);
        if transfer_waited {
            self.tend_history_transfer(now);
        }
        // Blocks are asked for in bursts with a short gap: first in the round,
        // they would take every turn of a fast peer. The rest goes before them;
        // its longer gap leaves the blocks several turns after each of its own.
        if self.body_turn {
            self.tend_blocks(now);
        }
        self.tend_state(now);
        self.tend_old(now);
        self.tend_rolling(now);
        self.tend_kernel_history(now);
        if !self.body_turn {
            self.tend_blocks(now);
        }
        self.tend_sums(now);
        if !transfer_waited {
            self.tend_history_transfer(now);
        }
        self.tend_post(now);
        // State verification can outlast a request. Give new witnesses
        // their full deadline and compare clock answers at polling time.
        self.tend_peer_survey(Instant::now());
        self.tend_accept(Instant::now());
        if self.remark.as_ref().is_some_and(|(_, at)| now.saturating_duration_since(*at) > REMARK_FOR) {
            self.remark = None;
        }
    }
}
