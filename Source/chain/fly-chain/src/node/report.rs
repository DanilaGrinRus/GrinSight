//! Peer discovery, chain selection and the wallet's view of verified progress.

use super::*;

impl View {
    /// An unselected but otherwise checked view still permits a manual draft.
    /// Withdraw both the draft basis and the selected tip until revalidation.
    fn withdraw_basis(&mut self) {
        self.gpu_basis_pending = true;
        self.selected = false;
        self.clock = None;
        if let Some(blocks) = self.blocks.as_mut() {
            blocks.at_tip = false;
        }
    }
}

/// Keep the same lock as Feed::status for a header change that can revoke a
/// wallet basis. During bootstrap with no usable blocks the next publish suffices.
fn guard_header_change(shared: &SharedView, waypoint: bool) -> Option<std::sync::MutexGuard<'_, View>> {
    let mut slot = shared.lock().unwrap_or_else(|e| e.into_inner());
    if !waypoint && (slot.blocks.is_none() || slot.gpu_basis_pending) {
        return None;
    }
    slot.withdraw_basis();
    Some(slot)
}

// Only P2P seeds already present in MAIN_SEEDS. An API hostname is
// not necessarily a Grin peer and must not be used as one.
fn operator_seed(name: &str) -> bool {
    matches!(name, "grincoin.org" | "mainnet.grinffindor.org" | "mainnet.grin-coffee.com"
        | "main-seed.grin.money" | "main.seed.grin.raubritter.org")
}

#[test]
fn operator_hints_are_a_subset_of_the_normal_mainnet_seeds() {
    assert_eq!(MAIN_SEEDS.iter().filter(|name| operator_seed(name)).count(), 5);
    assert!(!operator_seed("api.grin.money"));
    assert!(!operator_seed("main.grin.raubritter.org"));
    assert!(!TEST_SEEDS.iter().any(|name| operator_seed(name)));
}

impl Node {
    pub(super) fn update_headers(&mut self, apply: impl FnOnce(&mut Self)) {
        let shared = Arc::clone(&self.published);
        let slot = guard_header_change(&shared, self.waypoint.tip().is_some());
        apply(self);
        self.drop_noncanonical_archive();
        if let Some(mut slot) = slot {
            self.refresh_waypoint();
            let mut fresh = self.current_view();
            fresh.genesis_metrics = slot.genesis_metrics.take();
            *slot = fresh;
        }
    }

    /// Called only from housekeeping before changing the proof or archive.
    /// Release the lock before any disk I/O. publish() restores the new view.
    pub(super) fn invalidate_published_basis(&self) {
        self.published.lock().unwrap_or_else(|e| e.into_inner()).withdraw_basis();
    }

    fn automatic_direct_discovery(&self) -> bool {
        self.book.automatic() && matches!(self.route, crate::net::Route::Native)
    }

    pub(super) fn discover(&mut self, now: Instant) {
        let goal = self.discovery.names.iter()
            .filter(|name| !crate::net::is_onion(name)).take(TARGET_PEERS).count();
        if goal == 0 || !self.route.prepare_peers() { return; }
        let mut sufficient = self.control_links().take(goal).count() >= goal;
        // A full set of links on one network can lack independent witnesses.
        // Rate-limit the spare-pool sort during housekeeping.
        if sufficient && self.automatic_direct_discovery() && !self.discovery.refresh_due {
            if now < self.discovery.retry_at || now < self.discovery.check_networks_at { return; }
            self.discovery.check_networks_at = later(now, RETRY_FIRST);
            sufficient = self.enough_named_networks(now);
        }
        let events = &self.events;
        let route = &self.route;
        self.discovery.lookup_if_needed(now, sufficient, |names, port, origin| {
            let events = events.clone();
            let route = route.clone();
            let round = Arc::downgrade(&origin);
            parallel_dns::start(names, move |text| {
                if round.strong_count() == 0 { return false; }
                // Use the same route for every seed, including retries.
                let addrs = route.lookup(text, port);
                let Some(origin) = round.upgrade() else { return false };
                events.send(Event::Resolved { origin, addrs, operator: operator_seed(text) }).is_ok()
            })
        });
    }

    pub(super) fn resolved(&mut self, origin: &Arc<()>, addrs: Vec<SocketAddr>, operator: bool) {
        // A late answer must not update the address book or seed the next round.
        if !Arc::ptr_eq(&self.discovery.dns_origin, origin) { return; }
        let addrs = self.book.filter_resolved(addrs, &self.route);
        for &addr in &addrs { self.book.named(addr); }
        if operator && self.automatic_direct_discovery() && !self.discovery.early_list_sent
            && self.accept.api_enabled()
        {
            let hints = &mut self.discovery.operator_answers;
            for &addr in &addrs {
                if hints.len() >= MAX_CANDIDATES { break; }
                if !hints.contains(&addr) { hints.push(addr); }
            }
        }
        self.discovery.answered(origin, addrs, &mut self.candidates, Instant::now());
    }

    /// Refresh the history used to check tip claims against our current chain.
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
        if self.chain.net() != Net::Automated {
            let wall = clock_ms();
            if self.accept.clock_evidence().is_some() && self.accept.confirmed_time(now,wall).is_none() {
                self.independent.reset();
            }
            if self.route.prepare_peers() {
                if let Some(stamps) = self.independent.poll(&self.route, now, wall) {
                    let source = match (self.independent.nts_count, self.independent.web_count) {
                        (0, _) => "https", (_, 0) => "nts", _ => "nts+https",
                    };
                    if self.accept.observe_clock(&stamps, source, now, wall) {
                        self.independent.confirmed(now);
                    }
                }
            }
            let time = self.accept.clock_evidence();
            if time.is_some() || self.accept.clock_conflict {
                super::set_network_time(time);
            }
            self.accept.tried_clock = self.independent.tried;
            self.accept.witness = self.witness(now);
        }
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

    /// Why nobody is connected, if nobody is.
    fn no_nodes(&self) -> Option<String> {
        if !self.links.is_empty() {
            return None;
        }
        if let Some((remark, _)) = &self.remark {
            return Some(format!("{remark}; no other node is connected"));
        }
        if let Some(reason) = self.route.peer_wait() {
            return Some(reason.into());
        }
        if self.discovery.pending > 0 && self.candidates.is_empty() {
            return Some("looking up nodes".to_string());
        }
        if self.candidates.is_empty() {
            return Some("no node address is known: the names of the network's nodes did not resolve".to_string());
        }
        let tried = self.candidates.len();
        // one node may be full or refuse us; several at once hold a neighbour
        if self.candidates.iter().filter(|c| !c.bulk_only && c.closed).count() >= 3 {
            return Some(format!("no node is connected ({tried} known; nodes close the connection)"));
        }
        Some(match &self.last_failure {
            Some(why) => format!("no node is connected ({tried} known; last attempt: {why})"),
            None => format!("no node is connected yet ({tried} known)"),
        })
    }

    pub(super) fn problem(&self) -> Option<String> {
        let now = network_unix();
        if let Some(reason) = self.gpu_point.pending_reason(&self.chain, now) {
            // a point waits for headers, and headers wait for a node
            let why = self.gpu_point.waits_for_headers(&self.chain, now).then(|| self.no_nodes()).flatten();
            return Some(why.unwrap_or(reason));
        }
        if self.gpu_point.required() && self.archive_wait.is_some() {
            if let Some(note) = &self.state_note { return Some(note.clone()); }
        }
        if self.fetch.is_some() && !self.gpu_archive_bound() {
            return Some("waiting for a checked archive and its coinbase maturity window on the ZeroRisk chain".into());
        }
        let missing_segments = self.segment_work(Instant::now())
            && !self.links.iter().any(|link| donors::Request::Segments.eligible(link));
        let donor_note = if missing_segments { "; waiting for a PIBD_HIST_1 segment donor" } else { "" };
        if self.chain.net() == Net::Main {
            let history = self.native_status();
            if !history.ready {
                return Some(format!("ZeroRisk: historical kernel check pending ({}){donor_note}", history.reason));
            }
        }
        if !self.ranges.ready(&self.chain, self.follow.as_ref()) {
            let progress = self.ranges.status(&self.chain, self.follow.as_ref());
            return Some(format!("ZeroRisk: waiting for range proofs ({}){donor_note}", progress.reason));
        }
        if self.gpu_point.required() {
            let m5 = self.kernel_status();
            if m5.reason == "sum_failed" {
                return Some("ZeroRisk: global UTXO and kernel sum verification failed. Payments paused.".into());
            }
            if m5.phase == "blocked" {
                let label = |h: Option<u64>| h.map_or_else(|| "-".into(), |n| n.to_string());
                return Some(format!("ZeroRisk M5: {} (proof {}, archive {}, kernels through {}, network tip {}){donor_note}",
                    m5.reason, label(m5.height), label(m5.archive_height),
                    label(m5.verified_height), self.chain.tip().height));
            }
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
        if let Some(why) = self.no_nodes() {
            return Some(why);
        }
        if let Some((remark, _)) = &self.remark {
            return Some(remark.clone());
        }
        if self.held {
            return Some("the newest headers are ahead of this computer's clock; check the clock".to_string());
        }
        if missing_segments {
            return Some(format!("no connected node gives its state out in segments{donor_note}"));
        }
        if self.block_request() == donors::Request::HistoricalBlock
            && !self.links.iter().any(|l| donors::Request::HistoricalBlock.eligible(l))
        {
            return Some("waiting for a BLOCK_HIST peer for blocks older than the pruning horizon".into());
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

    fn blocks_view(&self, gpu_basis_ready: bool) -> Option<BlocksView> {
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
            at_tip: gpu_basis_ready && self.tip_state_current(),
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
        let gpu_basis_ready = self.gpu_basis_ready();
        View {
            gpu_basis_pending: !gpu_basis_ready,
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
            caught_up: self.caught_up(),
            problem: self.problem(),
            bootstrap_progress: None,
            bootstrap_space: None,
            bootstrap_power_active: false,
            genesis_metrics: None,
            sync_payload_bytes: self.tip.sync_bytes.load(Ordering::Relaxed),
            stage_lines: self.stages.lines(),
            state: self.state_view(),
            blocks: self.blocks_view(gpu_basis_ready),
            maturity_unknown_refusals: u64::from(self.maturity_failure.is_some()),
            selected: gpu_basis_ready && self.accept.selected().is_some_and(|said| said.height == tip.height && said.hash == tip.hash),
            peer_deadline: self.selection_deadline(Instant::now()),
            generation: self.accept.generation(),
            clock: self.accept.clock_evidence(),
            caveat: self.accept.caveat(),
            unselected: self.accept.note(),
            signs: self.accept.signs_note(),
            unsent: self.outbox.trouble().map(|why| unsent_line(why, self.outbox.tor_trouble(), self.outbox.direct())),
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

    pub(super) fn publish(&mut self) {
        if self.gpu_point.required() {
            self.kernel_stage.observe(self.kernel_status(), self.chain.tip().height);
        }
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
        let mut slot = self.published.lock().unwrap_or_else(|e| e.into_inner());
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

#[cfg(test)]
mod payment_view_tests {
    use super::*;
    use fly_paycore_chain_port::Level;

    #[test]
    fn header_change_withdraws_draft_basis_without_quorum() {
        for at_tip in [false, true] {
            let view = View {
                ready: true,
                point: crate::PointKind::ZeroRisk,
                blocks: Some(BlocksView { at_tip, height: 40, hash: [4; 32], ..Default::default() }),
                height: 40,
                hash: [4; 32],
                ..Default::default()
            };
            let status = view.wallet_status();
            assert!(status.selected.is_none() && !status.provisional);
            assert!(matches!(status.level, Level::Behind | Level::AtTip));
            let shared = Arc::new(Mutex::new(view));
            let slot = guard_header_change(&shared, false).expect("draft was possible");
            assert!(matches!(shared.try_lock(), Err(std::sync::TryLockError::WouldBlock)));
            drop(slot);
            let after = shared.lock().unwrap().wallet_status();
            assert!(after.provisional && after.tip.is_none() && after.selected.is_none());
            assert!(matches!(after.level, Level::Unknown));
            assert!(guard_header_change(&shared, false).is_none());
            assert!(guard_header_change(&shared, true).is_some());
        }
    }
}

/// The words about a transaction that is not out. Only a failure of Tor is
/// said with the words the window answers by asking about the direct way;
/// a node's refusal or this program's own hold is said apart, because the
/// direct way would not be taken for it.
fn unsent_line(why: &str, tor: bool, direct: bool) -> String {
    if !tor {
        return format!("a transaction waits: {why}; tried again");
    }
    format!(
        "a transaction is not sent: {why}; tried again{}",
        if direct { "" } else { ", never from this computer's address" }
    )
}

#[cfg(test)]
mod unsent_words {
    use super::unsent_line;

    #[test]
    fn only_a_failure_of_tor_is_said_as_not_sent() {
        assert!(unsent_line("no connection", true, false).starts_with("a transaction is not sent: no connection; tried again, never"));
        assert_eq!(unsent_line("no connection", true, true), "a transaction is not sent: no connection; tried again");
        for direct in [false, true] {
            let held = unsent_line("the node would not take it", false, direct);
            assert_eq!(held, "a transaction waits: the node would not take it; tried again");
        }
    }
}
