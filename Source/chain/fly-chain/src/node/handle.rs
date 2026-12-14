//! What the program does with each message a node sends.
//! Methods of `Node`, moved out of node.rs unchanged (0.5.3).

use super::*;

impl Node {
    pub(super) fn handle(&mut self, event: Event, shared: &SharedView) {
        match event {
            Event::Resolved { origin, addrs } => {
                self.discovery.answered(&origin, addrs, &mut self.candidates, Instant::now());
            }
            Event::Connected { origin, addr, peer, ticket, heard } => {
                if !Arc::ptr_eq(&origin, &self.discovery.origin)
                    || !self.candidates.iter().any(|c| c.addr == addr && c.state == Try::Pending && !c.dropped)
                {
                    if let Ok(peer) = peer { peer.stop("connection no longer requested"); }
                    return;
                }
                let now = Instant::now();
                if let Some(c) = self.candidate(addr) {
                    c.dialing_since = None;
                }
                // the time the handshake took is not silence
                heard.store(crate::adapter::heard_clock(), Ordering::Relaxed);
                match peer {
                    Ok(peer) => {
                        let (work, height) = (peer.info.total_difficulty().to_num(), peer.info.height());
                        let pibd = peer.info.capabilities.contains(Capabilities::PIBD_HIST);
                        let bulk_only = self.candidate(addr).is_some_and(|c| c.bulk_only);
                        // A slow original handshake can finish after its replacement.
                        let replacement = self.replacement_dial(addr);
                        let replace = self.checked_swap(addr, work, pibd, bulk_only, now)
                            .filter(|_| peer.is_connected());
                        if replacement && replace.is_none() {
                            peer.stop("no suitable exchange");
                            if let Some(c) = self.candidate(addr) {
                                c.state = Try::Idle;
                                c.next_try = later(now, RETRY_FIRST);
                            }
                            return;
                        }
                        if !bulk_only && replace.is_none() && self.control_links().count() >= self.target_peers(now) {
                            peer.stop("connection target reached");
                            if let Some(c) = self.candidate(addr) {
                                c.state = Try::Idle;
                                c.next_try = later(now, RETRY_FIRST);
                            }
                            return;
                        }
                        if bulk_only && !pibd {
                            peer.stop("bulk peer does not serve PIBD");
                            self.leave(addr, true, "bulk peer does not serve PIBD");
                            return;
                        }
                        if let Some(c) = self.candidate(addr) {
                            c.state = Try::Connected;
                            c.wait = RETRY_FIRST;
                        }
                        fly_debug_log::dlog!(Chain, Info, "node {addr} connected: height {height}, pibd {pibd}, bulk only {bulk_only}");
                        self.last_failure = None;
                        self.last_failed_addr = None;
                        if self.onion(addr).is_none() {
                            self.book.connected(addr, bulk_only, now);
                        }
                        self.links.push(Link {
                            bulk_only, discovery_ticket: ticket, addresses_after: None, last_bulk: None,
                            addr,
                            peer,
                            work,
                            height,
                            meter: peer_panel::Meter::new(now),
                            last_ping: now,
                            heard,
                            detached: 0,
                            rest_until: now,
                            fruitless: 0,
                            pibd,
                        });
                        if let Some(old) = replace {
                            self.leave(old, false, "replaced after a successful handshake");
                            self.peer_swap.done += 1;
                        }
                    }
                    Err(why) => {
                        fly_debug_log::dlog!(Chain, Debug, "node {addr} not connected: {why}");
                        self.book.failed(addr);
                        self.last_failure = Some(why);
                        self.last_failed_addr = Some(addr);
                        if let Some(c) = self.candidate(addr) {
                            c.state = Try::Idle;
                            c.next_try = later(now, c.wait);
                            c.wait = c.wait.saturating_mul(2).min(RETRY_MAX);
                        }
                    }
                }
            }
            Event::Advertised { from, ticket, addrs } => self.advertised(from, &ticket, addrs),
            Event::HistoricalRun { locator, avoid, bytes, rows, reply } => self.request_history(locator, avoid, bytes, rows, reply),
            Event::DataReply { from } => {
                if let Some(link) = self.links.iter_mut().find(|l| l.addr == from && l.bulk_only) {
                    link.meter.reply(Instant::now());
                }
            }
            Event::Seen { from, work, height } => {
                if let Some(link) = self.links.iter_mut().find(|l| l.addr == from) {
                    link.meter.reply(Instant::now());
                    link.work = work;
                    link.height = height;
                }
            }
            Event::Headers { from, headers } => {
                let mut slot = shared.lock().unwrap_or_else(|p| p.into_inner());
                if self.waypoint.tip().is_some() || (slot.selected && slot.blocks.as_ref().is_some_and(|blocks| blocks.at_tip)) {
                    // A payment-basis reader must never see a selected tip
                    // that the header owner has just replaced.
                    self.take(from, &headers);
                    self.refresh_waypoint();
                    *slot = self.current_view();
                    drop(slot);
                } else {
                    drop(slot);
                    self.take(from, &headers);
                }
                self.drop_noncanonical_archive();
            }
            Event::HeaderReply { from, ticket, headers } => {
                let Some(bulk_only) = self.links.iter()
                    .find(|link| link.addr == from && Arc::ptr_eq(&link.discovery_ticket, &ticket))
                    .map(|link| link.bulk_only)
                else { return };
                if let Err(headers) = self.historical_chunk(from, headers) {
                    if !bulk_only {
                        self.handle(Event::Headers { from, headers }, shared);
                    }
                }
            }
            Event::Block { from, block } => {
                crate::adapter::count_down(&self.waiting_segments);
                if self.maturity_failure.is_none() && self.links.iter().any(|l| l.addr == from) {
                    let arrival = if let Some(follow) = self.follow.as_mut() {
                        let at = follow.header().height;
                        follow.queue.receive(from, *block, &self.chain, at)
                    } else if let (Some(queue), Some(fetch)) = (&mut self.prefetched, &self.fetch) {
                        queue.receive(from, *block, &self.chain, fetch.header().height)
                    } else { Got::Unasked };
                    match arrival {
                        Got::Invalid(source) => self.leave(source, true, "a block differs from its verified header"),
                        Got::Pushy => self.leave(from, false, "blocks nobody asked for"),
                        _ => {}
                    }
                }
            }
            Event::CheckedBodies(queued) => queued.store(false, Ordering::Release),
            Event::Surveyed(news) => self.surveyed(&news),
            Event::Ask { at, reply } => {
                // a wallet with no position yet begins at the archive header
                self.wallet_at = Some(at.map_or(0, |tip| tip.height));
                let at_tip = self.at_tip();
                let recovery = self.cursor_history.recovery(at, &self.chain);
                let allowed = self.gpu_basis_ready() && !self.waypoint.conflict();
                let answer = match self.follow.as_mut().filter(|_| allowed) {
                    Some(follow) => follow.step_with_recovery(at, &self.chain, at_tip, recovery),
                    None => Err(Unknown),
                };
                let _ = reply.try_send(answer);
            }
            Event::AskOld { piece, since, reply } => {
                let known = since.and_then(|since| self.leaves_after(since));
                if self.follow.is_some() {
                    self.old_search_measured(true);
                }
                let answer = match self.follow.as_ref().filter(|follow| self.gpu_basis_ready() && !self.waypoint.conflict() && follow.on_chain(&self.chain)) {
                    Some(follow) => self.old.ask(piece, known, Instant::now(), follow.live()),
                    None => Err(Unknown),
                };
                let _ = reply.try_send(answer);
            }
            Event::AskKernel { query, reply } => {
                let _ = reply.try_send(self.historical_kernel(query, Instant::now()));
            }
            Event::Tor { off, reply } => {
                if self.route_fixed {
                    let _ = reply.try_send(off == self.tor_off.load(Ordering::SeqCst));
                    return;
                }
                self.refresh_post_gate();
                self.tor_off.store(off, Ordering::SeqCst);
                let peers: Vec<SocketAddr> = self.control_links().map(|l| l.addr).collect();
                let todo = self.outbox.tor_switched(off, Instant::now(), &peers);
                self.carry_out(todo);
                self.tell_watch();
                let _ = reply.try_send(true);
            }
            Event::PeerPanel { data, deadline, reply } => {
                let _ = reply.try_send(self.peer_panel(&data, deadline));
            }
            Event::CheckpointControl { request, reply } => {
                let Ok(data) = serde_json::from_str::<serde_json::Value>(&request) else {
                    let _ = reply.try_send(Err("invalid checkpoint request".into()));
                    return;
                };
                if data.get("action").and_then(serde_json::Value::as_str) == Some("preview_waypoint") {
                    if let Err(error) = self.start_waypoint_preview(&data, &reply) {
                        let _ = reply.try_send(Err(error));
                    }
                    return;
                }
                // No payment-basis reader can observe the former policy between
                // a durable waypoint change and publication of its selection.
                let mut slot = shared.lock().unwrap_or_else(|p| p.into_inner());
                let result = self.checkpoint_control(&data);
                *slot = self.current_view();
                drop(slot);
                let _ = reply.try_send(result);
            }
            Event::Point { expected, reply } => {
                // Re-evaluate all prior events on the chain owner thread.
                // The normal housekeeping pass may still be behind this batch.
                self.tend_accept(Instant::now());
                let current = self.current_view();
                let made = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let result = current.check_point_request(expected).and_then(|()| {
                    let record = crate::point_from(&self.chain, made)?;
                    current.check_point_request(expected)?;
                    Ok(record)
                });
                let _ = reply.try_send(result);
            }
            Event::Post { tx, direct, reply } => {
                let at_tip = self.refresh_post_gate() && self.at_tip();
                let live = self.follow.as_ref().map(Follow::live);
                let (answer, todo) = self.outbox.post(&tx, Instant::now(), live, at_tip);
                if todo.is_some() && self.trail.at().is_none() {
                    // the blocks from here on are looked at for its kernels
                    if let Some(header) = self.follow.as_ref().map(Follow::header) {
                        self.trail.push(Tip {
                            height: header.height,
                            hash: fly_chain_headers::hash_bytes(header),
                        });
                    }
                }
                let mut todo: Vec<_> = todo.into_iter().collect();
                if direct && !self.route_fixed {
                    let peers: Vec<SocketAddr> = self.control_links().map(|l| l.addr).collect();
                    todo.extend(self.outbox.agree_direct(&tx, Instant::now(), &peers).1);
                }
                self.carry_out(todo);
                self.tell_watch();
                let _ = reply.try_send(answer);
            }
            Event::Sent { origin, key, result } => {
                if !Arc::ptr_eq(&origin, &self.discovery.origin) { return; }
                self.refresh_post_gate();
                let peers: Vec<SocketAddr> = self.control_links().map(|l| l.addr).collect();
                let done = match result {
                    Ok(way) => {
                        self.last_sent = Some(way);
                        Ok(())
                    }
                    Err(why) => Err(why),
                };
                let todo = self.outbox.sent(&key, done, Instant::now(), &peers);
                self.carry_out(todo.into_iter().collect());
                self.tell_watch();
            }
            Event::Heard { kernels } => {
                if self.outbox.heard(&kernels) {
                    self.tell_watch();
                }
            }
            Event::RequestedTransaction { kernel, reply } => {
                self.refresh_post_gate();
                let tx = self.outbox.announced_transactions().find(|(hash, _)| *hash == kernel).map(|(_, tx)| tx.clone());
                let _ = reply.try_send(tx);
            }
            Event::Segment { from, block, piece } => {
                crate::adapter::count_down(&self.waiting_segments);
                if !self.links.iter().any(|l| l.addr == from) {
                    return;
                }
                // what was asked for the state that is collected anew goes there
                if let Some(rolling) = self.rolling.as_mut().filter(|rolling| rolling.awaits(from, block, &piece)) {
                    if rolling.arrived(from, block, piece) == Took::Invalid {
                        self.remark = Some((
                            "a node sent a piece of the state that does not fit the verified header; it was left".to_string(),
                            Instant::now(),
                        ));
                        self.leave(from, true, "an invalid segment");
                    }
                    return;
                }
                if self.follow.is_some() && matches!(&piece, Arrived::Kernel(_)) {
                    if let Arrived::Kernel(segment) = piece {
                        self.arrived_kernel_history(from, block, segment);
                    }
                    return;
                }
                // once the state is collected, range proofs are for the wallet
                if let (Some(follow), Arrived::Rangeproof(_)) = (self.follow.as_ref(), &piece) {
                    let Arrived::Rangeproof(segment) = piece else {
                        return;
                    };
                    match self.old.arrived(from, block, segment, follow.live()) {
                        Came::Taken | Came::Unasked => {}
                        Came::Pushy => self.leave(from, false, "segments nobody asked for"),
                        Came::Invalid => {
                            self.remark = Some((
                                "a node sent range proofs that do not fit the verified header; it was left".to_string(),
                                Instant::now(),
                            ));
                            self.leave(from, true, "an invalid segment");
                        }
                    }
                    return;
                }
                let Some(fetch) = self.fetch.as_mut() else {
                    return;
                };
                match fetch.arrived(from, block, piece) {
                    Took::Taken | Took::Unasked | Took::Retry | Took::Fault | Took::Restarted | Took::Storage => {}
                    Took::Pushy => self.leave(from, false, "segments nobody asked for"),
                    Took::Invalid => {
                        self.remark = Some((
                            "a node sent a piece of the state that does not fit the verified header; it was left".to_string(),
                            Instant::now(),
                        ));
                        self.leave(from, true, "an invalid segment");
                    }
                }
            }
        }
    }
}
