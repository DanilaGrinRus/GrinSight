//! Dispatch discovery results, connection changes and peer messages.

use super::*;

/// The link whose data an event carries. A ping's answer counts as much as a
/// block: either one came through an open stream.
fn carried(event: &Event) -> Option<(SocketAddr, &Arc<std::sync::atomic::AtomicBool>)> {
    match event {
        Event::HeaderReply { from, ticket, .. } => Some((*from, ticket)),
        Event::Headers { from, ticket, .. } | Event::DataReply { from, ticket, .. }
            | Event::Seen { from, ticket, .. } | Event::Segment { from, ticket, .. }
            | Event::Block { from, ticket, .. } => Some((*from, ticket.as_ref()?)),
        _ => None,
    }
}

impl Node {
    fn current_link(&self, from: SocketAddr, ticket: Option<Arc<std::sync::atomic::AtomicBool>>) -> bool {
        ticket.is_some_and(|ticket| self.links.iter().any(|link| {
            link.addr == from && Arc::ptr_eq(&link.discovery_ticket, &ticket)
        }))
    }

    pub(super) fn handle(&mut self, event: Event) {
        if carried(&event).is_some_and(|(from, ticket)| self.current_link(from, Some(Arc::clone(ticket)))) {
            self.route.link_progress();
        }
        match event {
            Event::Resolved { origin, addrs, operator } => self.resolved(&origin, addrs, operator),
            Event::Connected { origin, addr, peer, ticket, heard, header_gap, finished } => {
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
                #[cfg(any(target_os = "android", target_os = "ios"))]
                let probe = self.network.probe.finish(addr);
                match peer {
                    Ok(peer) => {
                        let (work, height) = (peer.info.total_difficulty().to_num(), peer.info.height());
                        let caps = peer.info.capabilities;
                        let pibd = donors::Request::Segments.supported(caps);
                        let Some((bulk_only, named_unix)) = self.candidate(addr).map(|c| (c.bulk_only, c.named_unix)) else {
                            peer.stop("no longer a candidate");
                            return;
                        };
                        // A slow original handshake can finish after its replacement.
                        let request = self.bulk_request(now);
                        let replacement = self.replacement_dial(addr);
                        let replace = self.checked_swap(addr, work, caps, bulk_only, now)
                            .filter(|_| peer.is_connected());
                        #[cfg(any(target_os = "android", target_os = "ios"))]
                        let replace = replace.or_else(|| {
                            let marker = probe?;
                            if !peer.is_connected() || self.control_links().count() < self.target_peers(now)
                                || self.control_links().any(|l| l.heard.load(Ordering::Relaxed) > marker)
                            {
                                return None;
                            }
                            self.control_links()
                                .filter(|l| request.preserves(l.peer.info.capabilities, caps))
                                .min_by_key(|l| l.heard.load(Ordering::Relaxed)).map(|l| l.addr)
                        });
                        if replacement && replace.is_none() {
                            self.peer_swap.retry(now);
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
                        if !request.admit(caps, bulk_only) {
                            // A referral is a hint. A version mismatch is not
                            // misconduct and the address may serve blocks later.
                            let why = format!("bulk peer lacks {:?}", request.required());
                            peer.stop(&why);
                            self.leave(addr, false, &why);
                            return;
                        }
                        let ours = self.our_work();
                        let Some(c) = self.candidate(addr) else { return };
                        c.state = Try::Connected;
                        c.wait = RETRY_FIRST;
                        c.closed = false;
                        let work = if bulk_only { work } else { c.claim.observe(work, ours, now) };
                        fly_debug_log::dlog!(Chain, Info, "node {addr} connected: height {height}, pibd {pibd}, bulk only {bulk_only}");
                        self.last_failure = None;
                        self.last_failed_addr = None;
                        if self.onion(addr).is_none() && !self.candidate(addr).is_some_and(|c| c.spare) {
                            self.book.connected(addr, bulk_only, named_unix, now);
                        }
                        if peer.is_connected() && !header_gap.load(Ordering::Acquire) {
                            self.stages.handshake(finished);
                        }
                        self.links.push(Link {
                            survey_lane: Default::default(),
                            header_batch: None,
                            bulk_only, discovery_ticket: ticket, addresses_after: None, pace: Default::default(),
                            addr,
                            peer,
                            work,
                            height,
                            meter: peer_panel::Meter::new(now),
                            last_ping: now,
                            heard,
                            header_gap,
                            detached: 0,
                            rest_until: now,
                            fruitless: 0,
                            unasked: 0,
                            side_height: 0,
                        });
                        if let Some(old) = replace {
                            self.leave(old, false, "replaced after a successful handshake");
                            if replacement { self.peer_swap.swapped(old, now); }
                        }
                    }
                    Err(why) => {
                        fly_debug_log::dlog!(Chain, Debug, "node {addr} not connected: {why}");
                        self.book.failed(addr);
                        if let Some(c) = self.candidate(addr) {
                            c.failed(&why, now);
                        }
                        self.last_failure = Some(why);
                        self.last_failed_addr = Some(addr);
                    }
                }
            }
            Event::Advertised { from, ticket, addrs } => self.advertised(from, &ticket, addrs),
            Event::HistoricalRun { locator, avoid, bytes, rows, reply } => self.request_history(locator, avoid, bytes, rows, reply),
            Event::DataReply { from, ticket, received, .. } => {
                if !self.current_link(from, ticket) { return; }
                if let Some(link) = self.links.iter_mut().find(|l| l.addr == from && l.bulk_only) {
                    link.meter.reply(received);
                }
            }
            Event::Seen { from, work, height, ticket, received, .. } => {
                if !self.current_link(from, ticket) { return; }
                self.peer_survey.announcement(from, work, height);
                let now = Instant::now();
                let ours = self.our_work();
                let work = match self.candidate(from) {
                    Some(c) if !c.bulk_only => c.claim.observe(work, ours, now),
                    _ => work,
                };
                if let Some(link) = self.links.iter_mut().find(|l| l.addr == from) {
                    link.meter.reply(received);
                    link.work = work;
                    link.height = height;
                }
            }
            Event::Headers { from, headers, ticket, .. } => {
                if !self.current_link(from, ticket) { return; }
                self.update_headers(|node| node.take(from, &headers, false));
            }
            Event::HeaderReply { from, ticket, headers, slot: _slot } => {
                let Some(link) = self.links.iter()
                    .find(|link| link.addr == from && Arc::ptr_eq(&link.discovery_ticket, &ticket))
                else { return };
                if link.header_gap.load(Ordering::Acquire) {
                    self.leave(from, false, "incomplete local header queue");
                    return;
                }
                let bulk_only = link.bulk_only;
                if self.peer_survey.reply(from, &ticket, &headers, Instant::now()) { return; }
                if let Some(link) = self.links.iter_mut().find(|link| link.addr == from) {
                    link.survey_lane.chunk(headers.len());
                }
                if let Err(headers) = self.historical_chunk(from, headers) {
                    if !bulk_only || self.recovery_headers(from) {
                        self.update_headers(|node| node.take(from, &headers, true));
                    }
                }
            }
            Event::Block { from, block, ticket, share: _share } => {
                crate::adapter::count_down(&self.waiting_segments);
                if self.maturity_failure.is_none() && self.current_link(from, ticket) {
                    if self.ranges.local.gap_arrived(from, &block) { return; }
                    let arrival = if let Some(follow) = self.follow.as_mut() {
                        let at = follow.header().height;
                        follow.queue.receive(from, *block, &self.chain, at)
                    } else if let (Some(queue), Some(fetch)) = (&mut self.prefetched, &self.fetch) {
                        queue.receive(from, *block, &self.chain, fetch.header().height)
                    } else { Got::Unasked };
                    self.note_piece(from, !matches!(arrival, Got::Unasked));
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
                // Both decisions refer to the very same event-loop snapshot.
                // Rechecking the proof basis reads the archive header again.
                let allowed = !self.waypoint.conflict() && self.gpu_basis_ready();
                let at_tip = allowed && self.tip_state_current();
                let recovery = self.cursor_history.recovery(at, &self.chain);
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
                let result = if data.get("action").and_then(serde_json::Value::as_str) == Some("gszkr") {
                    Ok(self.point_panel(&data))
                } else {
                    self.peer_panel(&data, deadline)
                };
                let _ = reply.try_send(result);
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
                let shared = Arc::clone(&self.published);
                let mut slot = shared.lock().unwrap_or_else(|p| p.into_inner());
                let result = self.checkpoint_control(&data);
                *slot = self.current_view();
                drop(slot);
                let _ = reply.try_send(result);
            }
            Event::Point { expected, reply } => {
                if !self.gpu_basis_ready() {
                    let _ = reply.try_send(Err(crate::feed::POINT_UNSELECTED.into()));
                    return;
                }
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
            Event::AuthorizePost { origin, key, stem_to, reply } => {
                let allowed = Arc::ptr_eq(&origin, &self.discovery.origin)
                    && self.refresh_post_gate() && self.at_tip()
                    && self.follow.as_ref().is_some_and(|f| self.outbox.permitted_now(&key, f.live()));
                if let Some(to) = stem_to.filter(|_| allowed) {
                    let tag = self.outbox.source_tag(to, self.onion(to));
                    self.outbox.stem_goes(&key, tag);
                }
                let _ = reply.try_send(allowed);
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
            Event::Heard { kernels, source, received, .. } => {
                let Some((addr, ticket)) = source else { return };
                if !self.control_links().any(|link| link.addr == addr && link.peer.is_connected()
                    && Arc::ptr_eq(&ticket, &link.discovery_ticket)) { return; }
                let tag = self.outbox.source_tag(addr, self.onion(addr));
                if self.outbox.observe(&kernels, tag, received) {
                    self.tell_watch();
                }
            }
            Event::RequestedTransaction { kernel, reply } => {
                if !self.refresh_post_gate() || !self.at_tip() {
                    let _ = reply.try_send(None);
                    return;
                }
                let tx = self.outbox.announced_transactions().find(|(hash, tx)| {
                    *hash == kernel && self.follow.as_ref().is_some_and(|f| crate::post::fits(tx, f.live()).is_ok())
                }).map(|(_, tx)| tx.clone());
                let _ = reply.try_send(tx);
            }
            Event::Segment { from, block, piece, ticket, share: _share } => {
                crate::adapter::count_down(&self.waiting_segments);
                if !self.current_link(from, ticket) {
                    return;
                }
                // what was asked for the state that is collected anew goes there
                if let Arrived::Rangeproof(segment) = &piece {
                    if self.ranges.local.arrived(from,block,segment,&mut self.old) {
                        for addr in self.ranges.local.take_invalid() {
                            self.leave(addr, true, "an invalid segment");
                        }
                        return;
                    }
                    if self.follow.is_some() && self.rolling.is_none() {
                        self.ranges.local.traffic.received(block,"wallet",segment.id(),from,piece.payload_bytes());
                    } else {
                        self.ranges.local.traffic.piece(block,piece.key(),from,Some(piece.payload_bytes()));
                    }
                } else {
                    self.ranges.local.traffic.piece(block,piece.key(),from,Some(piece.payload_bytes()));
                }
                if let Some(rolling) = self.rolling.as_mut().filter(|rolling| rolling.awaits(from, block, &piece)) {
                    let outcome = rolling.arrived(from, block, piece);
                    if let Some(reason) = rolling.take_recovery() {
                        self.peer_swap.recovered("pibd", reason);
                    }
                    if outcome == Took::Invalid {
                        self.remark = Some((
                            "a node sent a piece of the state that does not fit the verified header; it was left".to_string(),
                            Instant::now(),
                        ));
                        self.leave(from, true, "an invalid segment");
                    }
                    return;
                }
                if matches!(&piece, Arrived::Kernel(_)) && (self.follow.is_some() || self.awaits_m5(from, block, &piece)) {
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
                    let came = self.old.arrived(from, block, segment, follow.live());
                    self.note_piece(from, !matches!(came, Came::Unasked));
                    match came {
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
                    self.note_piece(from, false);
                    return;
                };
                let outcome = fetch.arrived(from, block, piece);
                if let Some(reason) = fetch.take_recovery() {
                    self.peer_swap.recovered("pibd", reason);
                }
                self.note_piece(from, !matches!(outcome, Took::Unasked));
                match outcome {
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

#[cfg(test)]
mod tests {
    use super::*;
    use grin_p2p::PeerAddr;
    use std::sync::mpsc;

    /// Not only archive pieces keep the shared Tor client: during block
    /// catch-up the links carry blocks and answers to pings.
    #[test]
    fn blocks_and_ping_answers_count_as_data_of_their_link() -> Result<(), Box<dyn std::error::Error>> {
        use grin_p2p::types::NetAdapter;
        Net::Automated.enter();
        let (events, inbox) = mpsc::sync_channel(2);
        let base = Adapter::new(Net::Automated, events, Arc::default(), Arc::default(), Arc::default());
        let addr = SocketAddr::from(([127, 0, 0, 1], 9));
        let id = Arc::new(AtomicBool::new(false));
        let is_ours = |event: &Event| carried(event)
            .is_some_and(|(from, ticket)| from == addr && Arc::ptr_eq(ticket, &id));
        for bulk_only in [false, true] {
            let link = base.connection(addr, Arc::clone(&id), bulk_only, true);
            link.peer_difficulty(PeerAddr(addr), Difficulty::from_num(1), 1);
            assert!(is_ours(&inbox.try_recv()?));
        }
        let block = |ticket| Event::Block { share: Default::default(), ticket, from: addr, block: Box::default() };
        assert!(is_ours(&block(Some(Arc::clone(&id)))));
        assert!(carried(&block(None)).is_none());
        // Local work says nothing about the network.
        assert!(carried(&Event::CheckedBodies(Arc::default())).is_none());
        Ok(())
    }
}
