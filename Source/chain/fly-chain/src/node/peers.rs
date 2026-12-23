//! Peer connections, request routing and fork probes.

use super::*;

/// Longest handshake on an open stream. The network code bounds each read
/// only, so a node that sends one byte at a time could hold a slot for hours.
const HANDSHAKE_WITHIN: Duration = Duration::from_secs(20);

/// Shake hands over `conn`, for no longer than `within` altogether. The
/// stream is closed from outside, which ends the read this thread waits in.
fn greet(conn: std::net::TcpStream, addr: SocketAddr, work: u64, handshake: &Handshake, adapter: Arc<Adapter>, within: Duration) -> Result<Peer, String> {
    let began = Instant::now();
    let socket = conn.try_clone().map_err(|_| "no connection".to_string())?;
    let (done, ended) = std::sync::mpsc::channel::<()>();
    thread::Builder::new().name("fly-chain-greet".into()).spawn(move || {
        // Dropping `done` ends this wait as soon as the handshake is over.
        if matches!(ended.recv_timeout(within), Err(RecvTimeoutError::Timeout)) {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }).map_err(|_| "no connection".to_string())?;
    // this process listens nowhere; it says so
    let nowhere = PeerAddr(SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0));
    let peer = Peer::connect_to(conn, Capabilities::UNKNOWN, Difficulty::from_num(work), nowhere, PeerAddr(addr), handshake, adapter);
    drop(done);
    peer.map_err(|e| {
        let why = if began.elapsed() >= within { "no answer in time" } else { handshake_error(&e) };
        why.to_string()
    })
}

// Rank a whole advancing batch, not the first 32 headers. Give an unknown
// peer a turn if the current one takes longer than the request interval.
// Equal 50 ms buckets avoid switching streams for small timing variations.
fn batch_rank(sample: Option<(Instant, Duration)>, now: Instant, continuing: bool) -> (u128, bool) {
    let elapsed = sample
        .filter(|(at, _)| now.saturating_duration_since(*at) < REQUEST_TIMEOUT)
        .map_or(REQUEST_GAP, |(_, delay)| delay);
    (elapsed.as_millis() / 50, !continuing)
}

// A reorg can trigger a restart from genesis with the challenger inserted
// into the seed list. A fallback link may only extend the selected chain.
fn recovery_extends(height: u64, hash: [u8; 32], first: &BlockHeader) -> bool {
    height.checked_add(1) == Some(first.height) && first.prev_hash.as_bytes() == hash
}

impl Node {
    pub(super) fn survey_candidates(&self, now: Instant, wanted: usize) -> Vec<SocketAddr> {
        self.book.survey(&self.candidates, &self.route, now, wanted)
    }

    /// Only a requested response on an active data-only connection from a
    /// formerly named source can supply fallback headers. No tip or posting role.
    pub(super) fn recovery_headers(&self, from: SocketAddr) -> bool {
        self.control_links().next().is_none()
            && self.asked.iter().any(|r| r.addr == from && !r.superseded
                && r.verdict(Instant::now()) == Verdict::Wait)
            && self.book.recovery_source(from, unix_now())
            && self.links.iter().any(|l| l.addr == from && l.bulk_only && l.peer.is_connected())
    }

    pub(super) fn control_links(&self) -> impl Iterator<Item = &Link> {
        self.links.iter().filter(|link| !link.bulk_only)
    }

    pub(super) fn bulk_available(&self, addr: SocketAddr, now: Instant) -> bool {
        let Some(link) = self.links.iter().find(|l| l.addr == addr) else {
            return false;
        };
        let gap_ok = link.last_bulk.is_none_or(|last| now.saturating_duration_since(last) >= REQUEST_GAP);
        gap_ok && self.bulk_outstanding(link) < crate::schedule::PER_PEER
    }

    pub(super) fn bulk_outstanding(&self, link: &Link) -> usize {
        let addr = link.addr;
        let bodies = self.follow.as_ref().map(|f| &f.queue).or(self.prefetched.as_ref())
            .map_or(0, |q| q.outstanding(addr));
        let state = self.fetch.as_ref().map_or(0, |f| f.outstanding(addr))
            .saturating_add(self.rolling.as_ref().map_or(0, |rolling| rolling.outstanding(addr)));
        let discovery = usize::from(link.discovery_ticket.load(Ordering::Acquire)
            && link.addresses_after.is_some_and(|end| Instant::now() < end));
        let headers = usize::from(self.peer_survey.busy(addr) || self.requested_headers(addr)
            || self.transfer_run.as_ref().is_some_and(|run| run.uses(addr)));
        bodies.saturating_add(state).saturating_add(self.old.outstanding(addr))
            .saturating_add(self.ranges.local.outstanding(addr))
            .saturating_add(self.history_kernels.outstanding(addr))
            .saturating_add(discovery).saturating_add(headers)
    }

    pub(super) fn note_header_request(&mut self, addr: SocketAddr) {
        if let Some(link) = self.links.iter_mut().find(|link| link.addr == addr) {
            link.survey_lane.request();
            link.last_bulk = Some(Instant::now());
        }
    }

    pub(super) fn note_bulk_request(&mut self, addr: SocketAddr) {
        if let Some(link) = self.links.iter_mut().find(|link| link.addr == addr) {
            link.last_bulk = Some(Instant::now());
        }
    }

    pub(super) fn our_work(&self) -> u64 {
        self.chain.tip().total_work
    }

    pub(super) fn candidate(&mut self, addr: SocketAddr) -> Option<&mut Candidate> {
        self.candidates.iter_mut().find(|c| c.addr == addr)
    }

    /// Leave a peer: now, and for the rest of the run if `for_good`.
    pub(super) fn leave(&mut self, addr: SocketAddr, for_good: bool, why: &str) {
        fly_debug_log::dlog!(Chain, Info, "node {addr} left{}: {why}", if for_good { " for good" } else { "" });
        self.history_link_lost(addr);
        self.peer_survey.disconnected(addr);
        if self.fork_probe.as_ref().is_some_and(|(peer, _)| *peer == addr) {
            self.fork_probe = None;
        }
        if let Some(at) = self.links.iter().position(|l| l.addr == addr) {
            let link = self.links.swap_remove(at);
            self.book.observe(&link, Instant::now());
            link.peer.stop(why);
        }
        if for_good {
            self.book.reject(addr);
        }
        self.asked.retain(|request| request.addr != addr);
        if let Some(fetch) = &mut self.fetch {
            fetch.forget(addr);
        }
        if let Some(rolling) = &mut self.rolling {
            rolling.forget(addr);
        }
        if let Some(queue) = self.body_queue() {
            queue.forget(addr);
        }
        self.old.forget(addr);
        self.ranges.local.forget(addr);
        self.history_kernels.forget(addr);
        let now = Instant::now();
        if let Some(c) = self.candidate(addr) {
            c.state = Try::Idle;
            c.dropped = c.dropped || for_good;
            c.next_try = later(now, c.wait);
            c.wait = c.wait.saturating_mul(2).min(RETRY_MAX);
            if for_good {
                if let Some(sender) = &self.sender {
                    sender.reject(addr);
                }
            }
        }
    }

    pub(super) fn requested_headers(&self, addr: SocketAddr) -> bool {
        self.asked.iter().any(|request| request.addr == addr)
    }

    // Use the same priority after a full batch and on a scheduler tick.
    // Otherwise a fast continuous download can starve other control peers
    // until their verification windows expire without having been asked.
    pub(super) fn next_header_source(&self, now: Instant, continuing: Option<SocketAddr>) -> Option<SocketAddr> {
        let ours = self.our_work();
        self.control_links()
            .filter(|l| l.work > ours && l.rest_until <= now && !self.requested_headers(l.addr)
                && !self.peer_survey.busy(l.addr)
                && !self.transfer_run.as_ref().is_some_and(|run| run.uses(l.addr))
                && self.bulk_available(l.addr, now))
            .map(|l| {
                let deadline = self.candidates.iter().find(|c| c.addr == l.addr)
                    .and_then(|c| c.claim.priority(now));
                (l, deadline)
            })
            .min_by_key(|(link, deadline)| {
                let (penalty, cost) = link.meter.headers.rank(now);
                let pace = batch_rank(link.header_batch, now, continuing == Some(link.addr));
                (deadline.is_none(), *deadline, penalty, pace, cost)
            })
            .map(|(link, _)| link.addr)
            .or(continuing)
    }

    pub(super) fn ask(&mut self, addr: SocketAddr) {
        if self.peer_survey.busy(addr) || self.requested_headers(addr) || !headers_due(&self.asked, Instant::now())
            || !self.bulk_available(addr, Instant::now())
            || self.transfer_run.as_ref().is_some_and(|run| run.uses(addr))
        {
            return;
        }
        let mut locator: Vec<Hash> = self.chain.locator().iter().map(|h| Hash::from_vec(h)).collect();
        if self.point.autonomous() {
            let genesis = Hash::from_vec(&self.chain.net().genesis_hash());
            let cap = usize::try_from(grin_p2p::types::MAX_LOCATORS).unwrap_or(32);
            if let Some((_, probe)) = self.fork_probe.as_ref().filter(|(peer, _)| *peer == addr) {
                locator.insert(0, Hash::from_vec(&probe.hash()));
                locator.truncate(cap);
            }
            if !locator.contains(&genesis) && cap > 0 {
                locator.truncate(cap.saturating_sub(1));
                locator.push(genesis);
            }
        }
        let sent = self
            .links
            .iter()
            .find(|l| l.addr == addr)
            .map(|l| l.peer.send_header_request(locator).is_ok());
        match sent {
            Some(true) => {
                let now = Instant::now();
                self.note_header_request(addr);
                let backup = self.asked.iter().any(|p| !p.superseded);
                for request in &mut self.asked {
                    request.hedged = true;
                }
                self.asked.push(Pending {
                    hedged: backup,
                    superseded: false,
                    addr,
                    at: now,
                    last: now,
                    got: 0,
                    progress: false,
                });
            }
            Some(false) => self.leave(addr, false, "a request could not be sent"),
            None => {}
        }
    }

    pub(super) fn retire_header_source(&mut self, addr: SocketAddr, why: &str) {
        let unsupported = !self.file_trouble && !self.chain.switch_pending()
            && self.control_links().any(|link| link.addr == addr && link.work > self.our_work());
        self.leave(addr, false, why);
        if unsupported {
            // The standard reconnect delay is very short after a good handshake.
            // Let other sources take the slot before trying this address again.
            self.book.failed(addr);
            if let Some(c) = self.candidate(addr) {
                c.next_try = c.claim.pause(Instant::now());
            }
        }
    }

    // The ordinary response timer starts when we ask. This second bound
    // also covers connections lost before the scheduler can send a request.
    pub(super) fn expire_header_claims(&mut self, now: Instant, interrupted: bool) {
        let ours = self.our_work();
        let paused = interrupted || self.file_trouble || self.chain.switch_pending();
        let mut expired = Vec::new();
        for c in &mut self.candidates {
            if c.bulk_only || c.dropped || !c.claim.expired(ours, now, paused) {
                continue;
            }
            match c.state {
                Try::Idle => c.next_try = c.claim.pause(now),
                Try::Connected => expired.push(c.addr),
                Try::Pending => {} // Already dialing. Evaluate after the handshake.
            }
        }
        for addr in expired {
            self.retire_header_source(addr, "no verified progress for the advertised work");
        }
    }

    // Only an interrupted, active request counts as a miss on remote close.
    // Local cancellation, congestion and planned rotation use leave() directly.
    pub(super) fn disconnected(&mut self, addr: SocketAddr, why: &str) {
        let unfinished = self.asked.iter().any(|p| p.addr == addr && !p.progress && !p.superseded);
        if unfinished && self.missed_claim(addr) {
            self.retire_header_source(addr, "connection lost before supporting headers arrived");
        } else {
            self.leave(addr, false, why);
        }
    }

    fn missed_claim(&mut self, addr: SocketAddr) -> bool {
        let ours = self.our_work();
        !self.file_trouble && !self.chain.switch_pending()
            && self.candidate(addr).is_some_and(|c| !c.bulk_only && c.claim.miss(ours))
    }

    /// The answer to the request that is out has ended: note what it was
    /// worth, and let the peer rest if it was worth nothing.
    pub(super) fn close_request(&mut self, addr: SocketAddr) {
        let Some(index) = self.asked.iter().position(|p| p.addr == addr) else { return };
        let pending = self.asked.swap_remove(index);
        if !pending.progress && (pending.superseded || self.file_trouble || self.chain.switch_pending()) {
            return;
        }
        if !pending.progress && self.missed_claim(addr) {
            self.retire_header_source(addr, "higher work not backed by requested headers");
            return;
        }
        if let Some(link) = self.links.iter_mut().find(|l| l.addr == pending.addr) {
            if pending.progress {
                link.fruitless = 0;
            } else {
                let rest = ASK_AGAIN.saturating_mul(1u32.checked_shl(link.fruitless).unwrap_or(u32::MAX)).min(ASK_AGAIN_MAX);
                link.rest_until = later(Instant::now(), rest);
                link.fruitless = link.fruitless.saturating_add(1);
            }
        }
    }

    /// A peer can earn a replay by supplying stronger verified work. One
    /// unfinished cursor stays in memory. A reconnect does not reset its
    /// source's budget for starting a fresh investigation.
    pub(super) fn investigate_fork(&mut self, from: SocketAddr, headers: &[BlockHeader]) -> std::io::Result<bool> {
        let fresh = headers.iter().position(|h| self.chain.hash_at(h.height) != Some(fly_chain_headers::hash_bytes(h)));
        let Some(batch) = fresh.and_then(|i| headers.get(i..)) else { return Ok(false) };
        let Some(first) = batch.first() else { return Ok(false) };
        let continuing = self.fork_probe.as_ref().is_some_and(|(peer, probe)|
            *peer == from && first.prev_hash.as_bytes() == probe.hash());
        if !continuing {
            let now = Instant::now();
            let Some(source) = self.candidate(from) else { return Ok(false) };
            if now < source.next_fork_probe {
                return Ok(false);
            }
            source.next_fork_probe = later(now, ASK_AGAIN_MAX);
            let Some(probe) = self.chain.fork_probe(first)? else { return Ok(false) };
            self.fork_probe = Some((from, probe));
        }
        let Some((_, probe)) = self.fork_probe.as_mut() else { return Ok(false) };
        if !probe.extend(&self.chain, batch, unix_now()) {
            self.fork_probe = None;
            return Ok(false);
        }
        if probe.heavier_than(&self.chain) {
            self.recovery = Some((from, self.our_work()));
        }
        Ok(true)
    }

    pub(super) fn take(&mut self, from: SocketAddr, headers: &[BlockHeader], reply: bool) {
        // Single announcements are validated too, but cannot answer GetHeaders.
        let requested = reply && self.asked.iter().any(|p| p.addr == from && !p.superseded);
        // A request may time out while validating or writing the batch. Its
        // expiry must never promote a recovery source to a control peer.
        let is_control = self.control_links().any(|l| l.addr == from);
        if !is_control {
            if !requested || !self.recovery_headers(from) || self.chain.switch_pending() {
                return;
            }
            // Match offer_before_switch's handling of an overlapping prefix.
            let tip = self.chain.tip();
            let first = headers.iter().take(MAX_BATCH).find(|h|
                self.chain.hash_at(h.height) != Some(fly_chain_headers::hash_bytes(h)));
            if first.is_some_and(|h| !recovery_extends(tip.height, tip.hash, h)) {
                self.close_request(from);
                return;
            }
        }
        let previous_work = self.our_work();
        let follow = self.follow.as_ref();
        let cursors = &mut self.cursor_history;
        let dir = &self.data_dir;
        let offered = match self.chain.offer_before_switch(headers, unix_now(), |chain, shared, height| {
            cursors.before_switch(dir, chain, follow, shared, height)
        }) {
            Ok(offered) => offered,
            Err(_) => {
                self.file_trouble = true;
                // A local write can fail after the peer has answered.
                if let Some(pending) = self.asked.iter_mut().find(|pending| pending.addr == from) {
                    pending.superseded = true;
                    pending.got = pending.got.saturating_add(headers.len());
                    pending.last = Instant::now();
                    if pending.got >= MAX_BATCH {
                        self.asked.retain(|p| p.addr != from);
                    }
                }
                if self.chain.switch_pending() && self.switch_retry.is_none() {
                    self.switch_retry = Some((from, later(Instant::now(), RETRY_FIRST), RETRY_FIRST));
                }
                return;
            }
        };
        self.file_trouble = false;
        self.held = offered.held;
        if let Some(reject) = offered.bad {
            self.remark = Some((
                format!("a node sent a header that {}; it was left", reject_words(reject)),
                Instant::now(),
            ));
            self.leave(from, true, "an invalid header");
            return;
        }
        let mut probe_progress = false;
        if self.point.autonomous()
            && is_control
            && matches!(offered.outcome, Outcome::TooDeep { .. } | Outcome::Detached)
            && requested
        {
            match self.investigate_fork(from, headers) {
                Ok(progress) => probe_progress = progress,
                Err(_) => { self.file_trouble = true; return; }
            }
            if self.recovery.is_some() {
                return;
            }
        }
        if matches!(offered.outcome, Outcome::Switched { .. }) {
            self.switched_from = Some((from, previous_work));
            if self.chain.switch_pending() && self.switch_retry.is_none() {
                self.switch_retry = Some((from, later(Instant::now(), RETRY_FIRST), RETRY_FIRST));
            }
        }
        let detached = match offered.outcome {
            Outcome::Detached => !probe_progress,
            Outcome::TooDeep { depth } => {
                self.remark = Some((
                    format!("a node shows a branch that leaves the verified chain {depth} blocks back; it is not followed"),
                    Instant::now(),
                ));
                false
            }
            _ => false,
        };
        // a branch that only waits has not made the chain longer or heavier
        let selected_progress = matches!(offered.outcome, Outcome::Extended { .. } | Outcome::Switched { .. });
        if selected_progress {
            self.fork_probe = None;
        }
        if selected_progress && requested {
            // Score only the first verified advance for this request. Neither
            // announced work nor speculative forks are positive samples.
            if let Some(request) = self.asked.iter().find(|r| r.addr == from && !r.progress && !r.superseded) {
                if request.hedged && self.asked.iter().any(|r| r.addr != from && !r.superseded && r.at < request.at) {
                    self.peer_swap.recovered("headers", "stalled");
                }
                if let Some(link) = self.links.iter_mut().find(|l| l.addr == from) {
                    let now = Instant::now();
                    let bytes = headers.iter().map(crate::schedule::payload_bytes).sum();
                    link.meter.headers.record(now, crate::schedule::quality::Outcome::Valid {
                        delay: now.saturating_duration_since(request.at), bytes,
                    });
                }
            }
            for request in &mut self.asked {
                request.superseded = request.addr != from;
            }
        }
        let mut progress = selected_progress || probe_progress;
        let complete_batch = requested && self.asked.iter().any(|request| {
            request.addr == from && !request.superseded
                && request.got.saturating_add(headers.len()) >= MAX_BATCH
        });
        let mut strikes = 0;
        if let Some(link) = self.links.iter_mut().find(|l| l.addr == from) {
            // Continue a growing, verified side branch only when the reply
            // filled the batch. A short, lighter fork must still take the
            // normal rest before another request, even on its first sighting.
            if selected_progress {
                link.side_height = 0;
            } else if let Outcome::Side { height } = offered.outcome {
                if complete_batch && height > link.side_height {
                    link.side_height = height;
                    progress = true;
                }
            }
            if requested && progress {
                link.fruitless = 0;
            }
            link.detached = if detached { link.detached.saturating_add(1) } else { 0 };
            strikes = link.detached;
        }
        if strikes >= MAX_DETACHED {
            self.leave(from, false, "answers that fit nowhere");
            return;
        }
        let now = Instant::now();
        if requested && progress {
            let ours = self.our_work();
            if let Some(c) = self.candidate(from) {
                c.claim.advanced(ours, now);
            }
        }
        let mut full = false;
        if reply {
            if let Some(pending) = self.asked.iter_mut().find(|p| p.addr == from) {
                pending.received(headers.len(), requested && progress, now);
                full = pending.verdict(now) == Verdict::Full;
                if full && requested && selected_progress && !offered.held && !self.chain.switch_pending() {
                    if let Some(link) = self.links.iter_mut().find(|l| l.addr == from) {
                        link.header_batch = Some((now, now.saturating_duration_since(pending.at)));
                    }
                }
            }
        }
        if full {
            // a full answer has more behind it
            let worth = self.asked.iter().any(|p| p.addr == from && p.progress);
            self.close_request(from);
            if worth && !offered.held {
                if let Some(next) = self.next_header_source(now, Some(from)) {
                    self.ask(next);
                }
            }
        } else if detached && self.asked.is_empty() {
            // news that hangs in the air: ask where it comes from
            self.ask(from);
        }
    }

    pub(super) fn tend_switch(&mut self, now: Instant) {
        let Some((from, next, wait)) = self.switch_retry else { return };
        if !self.chain.switch_pending() {
            self.switch_retry = None;
            return;
        }
        if now < next {
            return;
        }
        let previous_work = self.our_work();
        let follow = self.follow.as_ref();
        let cursors = &mut self.cursor_history;
        let dir = &self.data_dir;
        let switched = self.chain.retry_switch(|chain, shared, height| {
            cursors.before_switch(dir, chain, follow, shared, height)
        });
        match switched {
            Ok(Outcome::Switched { .. }) => {
                self.switch_retry = self.chain.switch_pending()
                    .then_some((from, later(now, RETRY_FIRST), RETRY_FIRST));
                self.file_trouble = false;
                self.switched_from = Some((from, previous_work));
                self.fork_probe = None;
                self.refresh_waypoint();
                self.drop_noncanonical_archive();
            }
            Ok(_) => {
                self.switch_retry = None;
                self.file_trouble = false;
            }
            Err(_) => {
                self.file_trouble = true;
                let delay = wait.saturating_mul(2).min(RETRY_MAX);
                self.switch_retry = self.chain.switch_pending().then_some((from, later(now, delay), delay));
            }
        }
    }

    pub(super) fn connect(&mut self, addr: SocketAddr) {
        let Some((bulk_only, onion)) = self.candidate(addr).map(|c| (c.bulk_only, c.onion.clone())) else { return };
        fly_debug_log::dlog!(Chain, Debug, "connecting to {addr}{}", if bulk_only { " (bulk only)" } else { "" });
        let ticket = Arc::new(AtomicBool::new(false));
        let local_fixture = cfg!(feature = "test-net") && self.chain.net() == Net::Automated;
        let adapter = Arc::new(self.adapter.connection(addr, ticket.clone(), bulk_only, local_fixture));
        let heard = adapter.heard.clone();
        let header_gap = adapter.header_gap.clone();
        let (events, handshake) = (self.events.clone(), self.handshake.clone());
        let route = self.route.clone();
        let origin = self.discovery.origin.clone();
        let work = self.our_work().max(1);
        let slot = onion.as_ref().map(|_| self.onion_dials.clone());
        let spawned = thread::Builder::new().name("fly-chain-connect".into()).spawn(move || {
            let _slot = slot;
            let stream = match onion {
                Some(host) => route.connect_onion(&host, addr.port()),
                None => route.connect(&addr, CONNECT_TIMEOUT),
            };
            let peer = stream
                .map_err(|err| {
                    use std::io::ErrorKind::*;
                    match err.kind() {
                        TimedOut | WouldBlock => "no answer in time",
                        ConnectionRefused => "connection refused",
                        NetworkUnreachable | HostUnreachable => "network unreachable",
                        _ => "no connection",
                    }.to_string()
                })
                .and_then(|conn| greet(conn, addr, work, &handshake, adapter, HANDSHAKE_WITHIN).map(Arc::new));
            let finished = Instant::now();
            let _ = events.send(Event::Connected { origin, addr, peer, ticket, heard, header_gap, finished });
        });
        if let Some(c) = self.candidate(addr) {
            c.dialing_since = spawned.is_ok().then(Instant::now);
            c.state = if spawned.is_ok() { Try::Pending } else { Try::Idle };
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};

    type Checked = Result<(), Box<dyn std::error::Error>>;

    fn greeting(listener: &TcpListener, within: Duration) -> Result<Result<Peer, String>, Box<dyn std::error::Error>> {
        Net::Automated.enter();
        let addr = listener.local_addr()?;
        let (events, _inbox) = std::sync::mpsc::sync_channel(1);
        let adapter = Adapter::new(Net::Automated, events, Arc::default(), Arc::default(), Arc::default())
            .connection(addr, Arc::default(), false, true);
        let handshake = crate::handshake(Hash::from_vec(&Net::Automated.genesis_hash()));
        Ok(greet(TcpStream::connect(addr)?, addr, 1, &handshake, Arc::new(adapter), within))
    }

    #[test]
    fn a_handshake_sent_byte_by_byte_ends_at_its_deadline() -> Checked {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let server = listener.try_clone()?;
        // Every byte restarts the read timeout of the network code.
        let slow = thread::spawn(move || {
            let Ok((mut socket, _)) = server.accept() else { return };
            for _ in 0..20 {
                if socket.write_all(&[0]).is_err() { break; }
                thread::sleep(Duration::from_millis(150));
            }
        });
        let began = Instant::now();
        let ended = greeting(&listener, Duration::from_millis(200))?.err();
        // The eleven bytes of a message header alone would take longer.
        assert!(began.elapsed() < Duration::from_millis(1_400));
        assert_eq!(ended.as_deref(), Some("no answer in time"));
        slow.join().map_err(|_| "server panicked")?;
        Ok(())
    }

    #[test]
    fn a_finished_handshake_is_not_cut_at_the_deadline() -> Checked {
        use grin_core::ser::{self, ProtocolVersion};
        use grin_p2p::msg::{self, MsgHeader, Type};
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let server = listener.try_clone()?;
        let node = thread::spawn(move || -> Result<TcpStream, String> {
            Net::Automated.enter();
            let (mut socket, _) = server.accept().map_err(|e| e.to_string())?;
            let version = ProtocolVersion::local();
            let hand: msg::Hand = msg::read_message(&mut socket, version, Type::Hand).map_err(|e| format!("{e:?}"))?;
            let shake = msg::Shake {
                version, capabilities: Capabilities::UNKNOWN, genesis: hand.genesis,
                total_difficulty: hand.total_difficulty, user_agent: "loopback".into(),
            };
            let body = ser::ser_vec(&shake, version).map_err(|e| e.to_string())?;
            let length = u64::try_from(body.len()).map_err(|e| e.to_string())?;
            let mut frame = ser::ser_vec(&MsgHeader::new(Type::Shake, length), version).map_err(|e| e.to_string())?;
            frame.extend(body);
            socket.write_all(&frame).map_err(|e| e.to_string())?;
            Ok(socket)
        });
        let within = Duration::from_millis(500);
        let peer = greeting(&listener, within)??;
        let mut socket = node.join().map_err(|_| "node panicked")??;
        // Read past the deadline: an open, quiet stream has nothing to give.
        socket.set_read_timeout(Some(within.saturating_add(Duration::from_millis(200))))?;
        let quiet = socket.read(&mut [0u8]).err().map(|e| e.kind());
        assert!(matches!(quiet, Some(std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)), "{quiet:?}");
        assert!(peer.is_connected());
        peer.stop("test finished");
        Ok(())
    }

    #[test]
    fn header_stream_prefers_recent_fast_batches_and_explores_when_slow() {
        let now = Instant::now();
        let sample = |ms| Some((now, Duration::from_millis(ms)));
        assert!(batch_rank(sample(100), now, false) < batch_rank(sample(500), now, true));
        assert!(batch_rank(None, now, false) < batch_rank(sample(500), now, true));
        assert!(batch_rank(sample(149), now, true) < batch_rank(sample(100), now, false));
        let expired = now.checked_add(REQUEST_TIMEOUT).unwrap_or(now);
        assert_eq!(batch_rank(sample(500), expired, true), batch_rank(None, expired, true));
    }

    #[test]
    fn recovery_only_extends_the_current_tip_and_cannot_start_a_branch_challenge() {
        Net::Automated.enter();
        let hash = [5u8; 32];
        let first = BlockHeader { height: 41, prev_hash: Hash::from_vec(&hash), ..Default::default() };
        assert!(recovery_extends(40, hash, &first));
        assert!(!recovery_extends(40, [6; 32], &first));
        assert!(!recovery_extends(41, hash, &first));
        assert!(!recovery_extends(39, hash, &first));
        assert!(!recovery_extends(u64::MAX, hash, &first));
    }
}
