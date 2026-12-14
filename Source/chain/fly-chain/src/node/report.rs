//! What the program reports: discovery, history, acceptance, problems and the views the wallet reads.
//! Methods of `Node`, moved out of node.rs unchanged (0.5.3).

use super::*;

#[path = "parallel_dns.rs"]
mod parallel_dns;

impl Node {
    pub(super) fn discover(&mut self, now: Instant) {
        let events = &self.events;
        let route = &self.route;
        let goal = self.discovery.names.iter()
            .filter(|name| !crate::net::is_onion(name)).take(TARGET_PEERS).count();
        if goal == 0 { return; }
        let named_connected = self.control_links().take(goal).count() >= goal;
        self.discovery.lookup_if_needed(now, named_connected, |names, port, origin| {
            let events = events.clone();
            let route = route.clone();
            let round = Arc::downgrade(&origin);
            parallel_dns::start(names, move |text| {
                if round.strong_count() == 0 { return false; }
                // Use the same route for every seed, including retries.
                let addrs = route.lookup(text, port);
                let Some(origin) = round.upgrade() else { return false };
                events.send(Event::Resolved { origin, addrs }).is_ok()
            })
        });
    }

    /// What the asking is told about this moment.
    pub(super) fn refresh_history(&mut self) {
        let chain = &self.chain;
        self.history.refresh(
            chain.start().height(),
            chain.tip().height,
            |height| chain.hash_at(height),
            |height| {
                let header = chain.header_at(height).ok().flatten()?;
                Some(Block {
                    said: Said {
                        height: header.height,
                        hash: chain.hash_at(height)?,
                        total_difficulty: header.pow.total_difficulty.to_num(),
                    },
                    time: u64::try_from(header.timestamp.timestamp()).ok()?,
                })
            },
        );
    }

    pub(super) fn start_height_time(&self) -> (u64, u64) {
        let anchor = &self.chain.start().anchor;
        (anchor.height, u64::try_from(anchor.timestamp.timestamp()).unwrap_or(0))
    }

    /// Whether the tip is called selected; starts an asking if one is due.
    pub(super) fn tend_accept(&mut self, now: Instant) {
        self.refresh_history();
        let peers: Vec<std::net::IpAddr> = self.control_links().map(|l| l.addr.ip()).collect();
        let facts = Facts {
            history: &self.history,
            start: self.start_height_time(),
            caught_up: self.caught_up(),
            peers: &peers,
            now,
            clock_ms: clock_ms(),
        };
        let events = self.events.clone();
        let started = self.accept.tend_and_start(&facts, |ask| {
            thread::Builder::new()
                .name("fly-chain-tips".into())
                .spawn(move || {
                    crate::accept::survey(ask, |news| events.send(Event::Surveyed(Box::new(news))).is_ok());
                })
                .map(|_| ())
        });
        if started.is_err() {
            self.remark = Some(("a thread for asking public nodes could not be started".to_string(), now));
        }
    }

    /// News of an asking.
    pub(super) fn surveyed(&mut self, news: &Surveyed) {
        self.refresh_history();
        let peers: Vec<std::net::IpAddr> = self.control_links().map(|l| l.addr.ip()).collect();
        let facts = Facts {
            history: &self.history,
            start: self.start_height_time(),
            caught_up: self.caught_up(),
            peers: &peers,
            now: Instant::now(),
            clock_ms: clock_ms(),
        };
        self.accept.took(news, &facts);
    }

    pub(super) fn problem(&self) -> Option<String> {
        if let Some(reason) = self.gpu_point.pending_reason(&self.chain) { return Some(reason); }
        if self.gpu_point.configured() && self.archive_wait.is_some() {
            if let Some(note) = &self.state_note { return Some(note.clone()); }
        }
        if self.fetch.is_some() && !self.gpu_archive_bound() {
            return Some("waiting for a checked archive and its coinbase maturity window on the ZeroRisk chain".into());
        }
        if let Some(height) = self.maturity_failure {
            return Some(format!("could not check the maturity of a mining reward in block {height}; block application stopped due to a wallet error"));
        }
        if self.file_trouble || self.chain.switch_pending() {
            return Some("verified headers could not be written to the disk".to_string());
        }
        if self.prefetched.as_ref().is_some_and(|queue| queue.storage_trouble) {
            return Some("the downloaded blocks could not be written to the disk".to_string());
        }
        if self.fetch.as_ref().is_some_and(Fetch::file_trouble) {
            return Some("the collected state could not be written to the disk".to_string());
        }
        if matches!(self.cached_archive, CachedArchive::Waiting { .. }) {
            return self.state_note.clone();
        }
        if let Some(note) = &self.rotation_note {
            return Some(note.clone());
        }
        if self.follow.as_ref().is_some_and(Follow::body_read_pending) {
            return Some("reading a verified header or block from disk will be retried".to_string());
        }
        if let Some(fetch) = &self.fetch {
            if fetch.fault() {
                return Some("a piece of the state passes the node's own check and this program cannot read it: a fault of this program".to_string());
            }
            let retries = fetch.assembly_retries();
            if retries != 0 {
                let attempt = retries.saturating_add(1);
                return Some(format!("restarting archive collection (attempt {attempt} of {ARCHIVE_ATTEMPTS})"));
            }
        }
        if self.rolling.as_ref().is_some_and(rolling::Rolling::fault) {
            return Some("background archive collection stopped because a segment could not be read".to_string());
        }
        if let Some(note) = &self.blocks_note {
            return Some(note.clone());
        }
        if self.follow.as_ref().is_some_and(Follow::file_trouble) {
            return Some("the blocks could not be written to the disk".to_string());
        }
        if self.links.is_empty() {
            if let Some((remark, _)) = &self.remark {
                return Some(format!("{remark}; no other node is connected"));
            }
            if self.discovery.pending > 0 && self.candidates.is_empty() {
                return Some("looking up nodes".to_string());
            }
            if self.candidates.is_empty() {
                return Some("no node address is known: the names of the network's nodes did not resolve".to_string());
            }
            let tried = self.candidates.len();
            return Some(match &self.last_failure {
                Some(why) => format!("no node is connected ({tried} known; last attempt: {why})"),
                None => format!("no node is connected yet ({tried} known)"),
            });
        }
        if let Some((remark, _)) = &self.remark {
            return Some(remark.clone());
        }
        if self.held {
            return Some("the newest headers are ahead of this computer's clock; check the clock".to_string());
        }
        if let Some(fetch) = &self.fetch {
            if !fetch.complete() && !self.links.iter().any(|l| l.pibd) {
                return Some("no connected node gives its state out in segments".to_string());
            }
        }
        if self.own_refused > 0 {
            return Some(format!(
                "{} line(s) of {} name no node (https://host[:port][/path]) or one too many; they are not used",
                self.own_refused,
                crate::accept::OWN_NODES_FILE
            ));
        }
        self.state_note.clone()
    }

    pub(super) fn blocks_view(&self) -> Option<BlocksView> {
        let follow = self.follow.as_ref()?;
        let reopened = follow.reopened();
        Some(BlocksView {
            base: follow.base(),
            height: follow.header().height,
            hash: fly_chain_headers::hash_bytes(follow.header()),
            unspent: u64::try_from(follow.unspent()).unwrap_or(u64::MAX),
            kept: reopened.kept,
            cut_bytes: reopened.cut_bytes,
            file_bytes: follow.file_len(),
            at_tip: self.at_tip(),
        })
    }

    pub(super) fn state_view(&self) -> Option<StateView> {
        let fetch = self.fetch.as_ref()?;
        let (segments, done) = fetch.progress();
        let opened = fetch.opened();
        Some(StateView {
            height: fetch.header().height,
            hash: fly_chain_headers::hash_bytes(fetch.header()),
            segments,
            done,
            complete: fetch.complete(),
            unspent: fetch.unspent().unwrap_or(0),
            kept: opened.kept,
            cut_bytes: opened.cut_bytes,
            file_bytes: fetch.file_len(),
            work_ms: {
                let (check, take) = fetch.work();
                (u64::try_from(check.as_millis()).unwrap_or(u64::MAX), u64::try_from(take.as_millis()).unwrap_or(u64::MAX))
            },
            again_from: self.again_from,
        })
    }

    pub(super) fn current_view(&self) -> View {
        let tip = self.chain.tip();
        let best = self.control_links().map(|l| l.work).max();
        let gpu_basis_ready = self.gpu_basis_ready();
        View {
            gpu_basis_pending: !gpu_basis_ready,
            gpu_replay_height: None,
            waypoint: self.waypoint,
            ready: true,
            failed: None,
            start: self.chain.start().height(),
            point: self.point,
            history: self.past,
            replaced: self.chain.replaced(),
            height: tip.height,
            hash: tip.hash,
            work: tip.total_work,
            time: tip.time,
            kept: self.opened_headers.kept,
            cut_bytes: self.opened_headers.cut_bytes,
            header_recovery: self.opened_headers.tail,
            peers: self.links.len(),
            best_seen: self.control_links().map(|l| l.height).max().unwrap_or(0),
            caught_up: best.is_some_and(|work| work <= tip.total_work),
            problem: self.problem(),
            bootstrap_progress: None,
            bootstrap_space: None,
            bootstrap_power_active: false,
            genesis_metrics: None,
            sync_payload_bytes: self.tip.sync_bytes.load(Ordering::Relaxed),
            stage_lines: self.stages.lines(),
            state: self.state_view(),
            blocks: self.blocks_view(),
            maturity_unknown_refusals: u64::from(self.maturity_failure.is_some()),
            selected: gpu_basis_ready && self.accept.selected().is_some_and(|said| said.height == tip.height && said.hash == tip.hash),
            generation: self.accept.generation(),
            clock: self.accept.clock_evidence(),
            caveat: self.accept.caveat(),
            unselected: self.accept.note(),
            signs: self.accept.signs_note(),
            unsent: self.outbox.trouble().map(|why| {
                format!(
                    "a transaction is not sent: {why}; tried again{}",
                    if self.outbox.direct() { "" } else { ", never from this computer's address without your agreement" }
                )
            }),
        }
    }

    /// What the measured stages are told at this moment.
    pub(super) fn stage_look(&self, now: Instant) -> stages::Look {
        stages::Look {
            now,
            bytes: self.tip.sync_bytes.load(Ordering::Relaxed),
            peers: self.links.len(),
            archive: self.fetch.as_ref().map(crate::state::Fetch::in_flight),
            blocks: self.follow.as_ref().map(Follow::in_flight),
            old: Some(self.old.in_flight()),
        }
    }

    /// The wallet asks for its old outputs: the search is measured from the
    /// first question, and the traffic is counted again for it.
    pub(super) fn old_search_measured(&mut self, active: bool) {
        let look = self.stage_look(Instant::now());
        if active && !self.stages.old_running() {
            self.tip.sync_samples_done.store(false, Ordering::Relaxed);
        }
        self.stages.old_search(active, &look);
    }

    pub(super) fn publish(&mut self, view: &SharedView) {
        let mut fresh = self.current_view();
        let look = self.stage_look(Instant::now());
        self.stages.observe(&fresh, &look);
        fresh.stage_lines = self.stages.lines();
        if !self.tip.sync_samples_done.load(Ordering::Relaxed) {
            self.phases.observe(&fresh, self.tip.sync_bytes.load(Ordering::Relaxed));
            // the traffic is counted while the search for old outputs is measured too
            if self.phases.complete() && !self.stages.old_running() {
                self.tip.sync_samples_done.store(true, Ordering::Relaxed);
            }
        }
        let mut slot = view.lock().unwrap_or_else(|e| e.into_inner());
        fresh.genesis_metrics = slot.genesis_metrics.clone();
        // the debug log (`GRINSIGHT_LOG=chain=...`): a problem when it changes,
        // and each stage line once, when it first appears
        if fresh.problem != slot.problem {
            match &fresh.problem {
                Some(problem) => fly_debug_log::dlog!(Chain, Warn, "problem: {problem}"),
                None => fly_debug_log::dlog!(Chain, Info, "problem cleared"),
            }
        }
        if fly_debug_log::enabled(fly_debug_log::Part::Chain, fly_debug_log::Level::Info) {
            for line in fresh.stage_lines.iter().filter(|line| !slot.stage_lines.contains(line)) {
                fly_debug_log::dlog!(Chain, Info, "{line}");
            }
        }
        *slot = fresh;
    }
}
