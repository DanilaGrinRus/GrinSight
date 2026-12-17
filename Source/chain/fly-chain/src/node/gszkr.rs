//! A verified public pair is a supplementary proof boundary on the selected
//! branch. It cannot replace a user's imported anchor or bypass chain startup.
use super::{zerorisk::VerifiedPair, Node};
use fly_chain_headers::{hash_bytes, Net};
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    path::Path,
    time::{Duration, Instant},
};
mod client;
pub(super) mod history;
mod server;
mod vault;
mod wire;

fn now() -> u64 {
    super::clock_ms() / 1000
}

#[derive(Default)]
pub(super) struct Session {
    history: super::zerorisk::history::History,
    importing: Option<history::Import>,
    traffic: wire::Traffic,
    mode: Option<&'static str>,
    listen: Option<SocketAddr>,
    lan: Option<server::Lan>,
    phase: Option<&'static str>,
    last: Option<Instant>,
    checked: Option<u64>,
    job: Option<client::Job>,
    server: Option<server::Server>,
    retiring: Option<server::Server>,
    pending: Option<(VerifiedPair, bool)>,
    active: Option<VerifiedPair>,
    range: Option<super::range_history::Candidate>,
    range_reason: Option<&'static str>,
    range_detail: Option<&'static str>,
    serving_range: bool,
    writing: Option<std::thread::JoinHandle<std::io::Result<vault::Prepared>>>,
    staged: Option<vault::Prepared>,
    mirroring: Option<std::thread::JoinHandle<std::io::Result<()>>>,
}

fn boundary(pair: &VerifiedPair) -> (u64, u64) {
    let h = pair.header();
    (h.height, h.pow.total_difficulty.to_num())
}

impl Session {
    pub(super) fn new(dir: &Path, net: Net) -> Self {
        let mut session = Self::default();
        if net == Net::Main {
            session.history = super::zerorisk::history::History::load(dir, now());
        }
        if net == Net::Main && !session.history.required() && dir.join("gszkr-v1").try_exists().unwrap_or(true) {
            match client::Job::start(client::Source::Disk(dir.to_owned())) {
                Ok(job) => session.job = Some(job),
                Err(_) => session.phase = Some("storage"),
            }
        }
        session
    }
    // Revocation is immediate. Wait for the previous listener to drop its
    // socket and quota slot asynchronously before binding a new generation.
    fn retire_server(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop();
            self.retiring = Some(server);
        }
    }
    fn halt(&mut self) {
        self.mode = None;
        self.range = None;
        self.range_reason = None;
        self.range_detail = None;
        self.listen = None;
        self.lan = None;
        self.retire_server();
        if let Some(job) = self.job.as_ref().filter(|j| !j.disk) {
            job.cancel()
        }
        if let Some((pair, _)) = self.pending.take_if(|(_, disk)| !*disk) {
            if let Ok(offer) = wire::Offer::new(&pair) {
                self.traffic.forget(&offer)
            }
        }
        self.staged = None;
        self.phase = None;
    }
    fn collect_storage(&mut self) {
        if self.mirroring.as_ref().is_some_and(|j| j.is_finished())
            && !matches!(self.mirroring.take().map(|h| h.join()), Some(Ok(Ok(()))))
        {
            self.phase = Some("storage");
        }
        if self.writing.as_ref().is_some_and(|j| j.is_finished()) {
            let outcome = self.writing.take().map(|h| h.join());
            if self.pending.is_some() {
                if let Some(Ok(Ok(prepared))) = outcome {
                    self.staged = Some(prepared)
                } else {
                    self.phase = Some("storage");
                    self.pending = None;
                }
            }
        }
    }
    fn apply(&mut self, dir: &Path) {
        let Some((pair, disk)) = &self.pending else {
            return;
        };
        if !*disk {
            if self.writing.is_some() {
                return;
            }
            let Some(staged) = self.staged.take() else {
                let dir = dir.to_owned();
                let pair = pair.clone();
                match std::thread::Builder::new()
                    .name("gszkr-stage".into())
                    .spawn(move || {
                        Net::Main.enter();
                        vault::prepare(&dir, pair)
                    }) {
                    Ok(handle) => self.writing = Some(handle),
                    Err(_) => {
                        self.pending = None;
                        self.phase = Some("storage")
                    }
                }
                return;
            };
            if staged.commit().is_err() {
                self.phase = Some("storage");
                self.pending = None;
                return;
            }
            self.mirroring = std::thread::Builder::new()
                .name("gszkr-reserve".into())
                .spawn(move || staged.mirror())
                .ok();
            if self.mirroring.is_none() {
                self.phase = Some("storage")
            }
        }
        self.retire_server();
        self.active = self.pending.take().map(|v| v.0);
        self.checked = Some(now());
        if self.phase != Some("storage") {
            self.phase = Some("applied")
        }
    }
    fn collect(&mut self) {
        if let Some(job) = &self.job {
            if !job.finished() {
                if job.received() && self.mode.is_some() {
                    self.phase = Some("received")
                }
                return;
            }
        } else {
            return;
        }
        let Some(job) = self.job.take() else { return };
        let disk = job.disk;
        match job.finish() {
            None => {}
            Some(Err(reason)) => self.phase = Some(reason),
            Some(Ok((pair, range, reason))) => {
                self.range_reason = reason;
                self.range_detail = None;
                self.range = range;
                self.pending = Some((pair, disk));
                self.phase = Some("verified");
            }
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.halt();
        if let Some(job) = &self.job {
            job.cancel()
        }
    }
}

#[derive(Debug, PartialEq)]
enum Decision {
    Wait,
    Old,
    Conflict,
    Linked,
    Unavailable,
}

fn decide(
    floor: (u64, u64),
    proposed: (u64, u64),
    selected: (u64, u64),
    matches: Option<bool>,
    confirmed: bool,
) -> Decision {
    if proposed.0 <= floor.0 {
        return if proposed.0 == floor.0 && matches == Some(false) {
            Decision::Conflict
        } else {
            Decision::Old
        };
    }
    if proposed.1 <= floor.1 || matches == Some(false) {
        return Decision::Conflict;
    }
    if !confirmed || matches.is_none() || proposed.0 >= selected.0 {
        return Decision::Wait;
    }
    if proposed.1 >= selected.1 {
        return Decision::Conflict;
    }
    Decision::Linked
}

fn outside_history(height: u64, base: u64, applied: u64) -> bool {
    height < base || applied.saturating_sub(height) > fly_chain_state::blocks::UNDO_KEPT as u64
}

impl Session {
    /// Bind while the old pair still authenticates the sums. After changing
    /// the pair we cannot rely on a ready basis until the audit runs again.
    fn progress(
        &mut self,
        decision: Decision,
        dir: &Path,
        ready: bool,
        bind: impl FnOnce(super::range_history::Candidate, &VerifiedPair) -> Result<(), &'static str>,
    ) {
        let Some((pair, _)) = &self.pending else { return };
        match decision {
            Decision::Wait => {
                self.phase = Some(if self.range.is_some() { "m6_waiting" } else { "verified" });
                return;
            }
            Decision::Conflict | Decision::Unavailable => {
                self.phase = Some(if decision == Decision::Conflict { "conflict" } else { "history_unavailable" });
            }
            Decision::Old | Decision::Linked => {
                if let Some(point) = self.range.take() {
                    match bind(point, pair) {
                        Ok(()) => {
                            self.range_reason = None;
                            self.range_detail = None;
                            if decision == Decision::Old {
                                self.phase = Some("m6_applied");
                                self.pending = None;
                                return;
                            }
                            // Re-evaluate the complete payment-independent
                            // publication gate before staging a different pair.
                            self.phase = Some("linked");
                            return;
                        }
                        Err(reason) => {
                            self.range_detail = Some(reason);
                            self.range_reason = Some(if reason == "m6_storage" { reason } else { "m6_rejected" });
                        }
                    }
                }
                if decision == Decision::Old {
                    self.phase = Some(if self.range_detail.is_some() { "m6_rejected" } else { "old" });
                } else if !ready {
                    self.phase = Some("m6_rejected");
                } else {
                    if self.phase == Some("linked") {
                        self.apply(dir);
                    } else {
                        self.phase = Some("linked");
                    }
                    return;
                }
            }
        }
        self.pending = None;
        self.range = None;
    }
}

impl Node {
    pub(super) fn revoke_changed_generation(&mut self) {
        if self.points.active.is_none() && self.points.server.is_none() {
            return;
        }
        let changed = self.chain.switch_pending()
            || self
                .points
                .active
                .as_ref()
                .is_some_and(|pair| !self.linked_header(pair));
        if changed {
            self.points.retire_server();
            self.points.active = None;
            self.points.phase = Some("conflict");
        } else if self.points.server.is_some() && !self.point_ready() {
            self.points.retire_server();
        }
    }
    fn linked_header(&self, pair: &VerifiedPair) -> bool {
        let h = pair.header();
        !self.chain.switch_pending() && self.m5_header(h.height).ok().flatten()
            .is_some_and(|selected| history::same_boundary(pair, &selected))
    }
    fn point_ready(&self) -> bool {
        self.at_tip() && self.selected_now()
    }

    fn selected_now(&self) -> bool {
        self.chain.net() == Net::Main
            && self.fresh_selection(Instant::now()).is_some_and(|s| {
                s.height == self.chain.tip().height && s.hash == self.chain.tip().hash
            })
    }

    /// The local pair remains mandatory. Its verified M3 header journal
    /// authenticates the new H before any M5 shortcut is considered.
    pub(super) fn active_boundary(&self) -> Option<&VerifiedPair> {
        let local = self.gpu_point.pair()?;
        if self.points.history.required() {
            let pair = self.points.history.pair()?;
            return (history::compatible(local, pair) && self.linked_header(pair)).then_some(pair);
        }
        self.points
            .active
            .as_ref()
            .filter(|pair| {
                let h = pair.header();
                !self.chain.switch_pending()
                    && self.chain.tip().height >= h.height
                    && self.linked_header(pair)
            })
            .or(Some(local))
    }

    fn candidate_link(&self, pair: &VerifiedPair, ready: bool) -> Decision {
        let Some(base) = self.active_boundary() else {
            return Decision::Wait;
        };
        if !self.gpu_point.ready_for(&self.chain) {
            return Decision::Wait;
        }
        let h = pair.header();
        // Only activate the newer receipt when it also reproduces the
        // authenticated excess at that exact header in this generation.
        if h.height > base.header().height {
            let Some(follow) = self.follow.as_ref() else { return Decision::Wait };
            if h.height > follow.header().height {
                return Decision::Wait;
            }
            if outside_history(h.height, follow.base(), follow.header().height)
                && follow.on_chain(&self.chain) && !self.chain.switch_pending()
            {
                return Decision::Unavailable;
            }
            let Some(at) = follow.live().tally_at(h.height) else {
                return if ready { Decision::Unavailable } else { Decision::Wait };
            };
            if at.header() != h || pair.raw_excess() != Some(at.raw().1) { return Decision::Conflict; }
        }
        let matched = self.m5_header(h.height).ok().flatten().map(|v| v == *h);
        let tip = self.chain.tip();
        decide(
            boundary(base),
            boundary(pair),
            (tip.height, tip.total_work),
            matched,
            ready,
        )
    }

    pub(super) fn maintain_points(&mut self) {
        self.finish_history_import();
        self.points.collect_storage();
        if self.points.job.is_none()
            && self.points.pending.is_none()
            && self.points.active.is_none()
            && self.points.listen.is_none()
        {
            return;
        }
        self.points.collect();
        // A new branch revokes serving before it can use the old boundary.
        self.revoke_changed_generation();
        if let Some((pair, _)) = &self.points.pending {
            if !self.gpu_point.public_basis(&self.data_dir) {
                self.points.pending = None;
                self.points.phase = Some("import");
            } else {
                let ready = self.point_ready();
                // Only the act of binding a received proof can run without
                // an existing M6. All other checks, including sums, still apply.
                let local = self.chain.net() == Net::Main
                    && self.tip_state_current() && self.basis_before_range();
                let same = self.active_boundary().is_some_and(|b| b.header() == pair.header());
                // The authenticated local header suffices for M6 on the same
                // boundary. Moving the boundary still needs external selection.
                let attach = local && (same || self.selected_now());
                let mut decision = self.candidate_link(pair, ready || attach);
                // GSZKR v1 never supplies M5.1. Keep M6 processing, but do
                // not allow an M5-only renewal to replace a required history.
                if self.points.history.required() && decision == Decision::Linked {
                    decision = Decision::Old;
                }
                if decision == Decision::Old && self.points.range.is_some() && !ready && !attach {
                    decision = Decision::Wait;
                }
                if !ready && !self.ranges.ready(&self.chain, self.follow.as_ref())
                    && self.points.range.is_none() && self.points.range_reason.is_some()
                    && decision == Decision::Wait
                {
                    // No receipt can arrive from this completed job. A new
                    // request must be possible even with a missing quorum.
                    decision = Decision::Old;
                }
                if decision == Decision::Linked && self.points.phase == Some("linked")
                    && (self.points.staged.is_some() || self.points.pending.as_ref().is_some_and(|p| p.1))
                {
                    self.invalidate_published_basis();
                }
                self.points.progress(decision, &self.data_dir, ready, |point, pair| {
                    let follow = self.follow.as_ref().ok_or("m6_unavailable")?;
                    self.ranges.receive(point, pair.header(), &self.chain, follow)
                });
            }
        }
        if self.points.pending.is_none() {
            self.points.range = None;
            self.points.staged = None
        }
        self.maintain_publisher();
    }

    fn can_start_lan(&self) -> bool {
        matches!(self.route, crate::net::Route::Native)
            && self.points.mode.is_none()
            && self.points.server.is_none()
            && self.points.retiring.as_ref().is_none_or(|s| s.finished())
            && self.points.job.is_none() && self.points.pending.is_none()
            && self.points.writing.is_none() && self.points.mirroring.is_none()
            && self.point_ready() && self.gpu_point.public_basis(&self.data_dir)
            && self.active_boundary().is_some()
    }

    fn start_lan(&mut self) -> Result<(), &'static str> {
        if !self.can_start_lan() { return Err("configuration"); }
        let pair = self.active_boundary().cloned().ok_or("import")?;
        let range = self.follow.as_ref().and_then(|f| self.ranges.public_bytes(pair.header(), &self.chain, f));
        let (server, lan) = server::Server::lan(pair, range.map(<[u8]>::to_vec), self.points.traffic.clone())
            .map_err(|_| "lan_failed")?;
        self.points.serving_range = range.is_some();
        self.points.listen = Some(lan.addr);
        self.points.lan = Some(lan);
        self.points.server = Some(server);
        self.points.mode = Some("lan");
        self.points.phase = Some("lan_live");
        Ok(())
    }

    fn maintain_publisher(&mut self) {
        // A short LAN grant must never fall through to the unrestricted listener.
        if self.points.mode == Some("lan") {
            let valid = matches!(self.route, crate::net::Route::Native)
                && self.points.lan.as_ref().is_some_and(|l| l.alive())
                && self.points.server.as_ref().is_some_and(|s| !s.finished())
                && self.point_ready() && self.gpu_point.public_basis(&self.data_dir)
                && self.active_boundary().is_some_and(|pair| {
                    self.points.server.as_ref().is_some_and(|s| &s.header == pair.header())
                        && (!self.points.serving_range || self.follow.as_ref().is_some_and(|f|
                            self.ranges.public_bytes(pair.header(), &self.chain, f).is_some()))
                });
            // Never reopen the listener or extend its lifetime to attach M6.
            if valid && !self.points.serving_range {
                if let Some(bytes) = self.active_boundary().and_then(|pair| self.follow.as_ref()
                    .and_then(|f| self.ranges.public_bytes(pair.header(), &self.chain, f))) {
                    self.points.serving_range = self.points.lan.as_ref().is_some_and(|l| l.attach_range(bytes));
                }
            }
            if !valid {
                self.points.halt();
                self.points.phase = Some("lan_expired");
            }
            return;
        }
        let Some(addr) = self.points.listen else {
            return;
        };
        if !client::permitted(&self.route)
            || !self.point_ready()
            || !self.gpu_point.public_basis(&self.data_dir)
        {
            self.points.retire_server();
            return;
        }
        let Some(pair) = self.active_boundary().cloned() else {
            self.points.retire_server();
            return;
        };
        let range = self.follow.as_ref().and_then(|f| self.ranges.public_bytes(pair.header(), &self.chain, f));
        if self.points.serving_range != range.is_some() {
            self.points.retire_server();
            self.points.serving_range = range.is_some();
        }
        if let Some(retiring) = &self.points.retiring {
            if !retiring.finished() {
                return;
            }
            self.points.retiring = None;
        }
        if let Some(server) = &self.points.server {
            if server.finished() {
                self.points.retire_server();
                self.points.listen = None;
                self.points.phase = Some("network");
            }
            return;
        }
        match server::Server::open(addr, pair, range.map(<[u8]>::to_vec), self.points.traffic.clone()) {
            Ok(server) => self.points.server = Some(server),
            Err(_) => {
                self.points.listen = None;
                self.points.phase = Some("network");
            }
        }
    }

    fn point_configure(&mut self, data: &Value, at: Instant) -> Option<&'static str> {
        if data.get("mode").is_none() {
            if let Some(addr) = data["keep_lan"].as_str() {
                if self.points.lan.as_ref().is_some_and(|lan| !lan.renew(addr)) {
                    self.points.halt();
                    self.points.phase = Some("lan_expired");
                }
            }
            return None;
        }
        if data["mode"] == "lan" {
            if data.get("listen").is_some() || data.get("sources").is_some() { return Some("configuration"); }
            return self.start_lan().err();
        }
        if data["mode"] == "local" {
            self.points.halt();
            return None;
        }
        if self.chain.net() != Net::Main {
            return Some("configuration");
        }
        if !self.gpu_point.public_basis(&self.data_dir) {
            return Some("import");
        }
        let Some(config) = client::parse(data, &self.route) else {
            return Some("configuration");
        };
        if self.points.writing.is_some()
            || self.points.mirroring.is_some()
            || self.points.job.is_some()
            || self.points.pending.is_some()
            || self
                .points
                .last
                .is_some_and(|last| at.saturating_duration_since(last) < Duration::from_secs(5))
        {
            return Some("busy");
        }
        let Some(pair) = self.active_boundary() else {
            return Some("import");
        };
        let minimum = boundary(pair);
        let range_base = self.ranges.accepts_remote().then(|| Box::new(pair.clone()));
        self.points.halt();
        self.points.mode = Some(if config.listen.is_some() {
            "share"
        } else {
            "receive"
        });
        self.points.listen = config.listen;
        if !config.sources.is_empty() {
            self.points.last = Some(at);
            match client::Job::start(client::Source::Remote {
                sources: config.sources,
                range_base,
                have_range: self.ranges.status(&self.chain, self.follow.as_ref()).receipt_height.is_some_and(|h| h >= minimum.0),
                route: self.route.clone(),
                minimum,
                traffic: self.points.traffic.clone(),
            }) {
                Ok(job) => {
                    self.points.job = Some(job);
                    self.points.phase = Some("search");
                }
                Err(_) => self.points.phase = Some("network"),
            }
        }
        self.maintain_publisher();
        None
    }

    pub(super) fn point_panel(
        &mut self,
        data: &Value,
        deadline: Instant,
    ) -> Result<String, String> {
        let at = Instant::now();
        if at >= deadline && data["mode"] != "local" {
            return Err(crate::feed::POINT_BUSY.into());
        }
        let error = self.point_configure(data, at);
        let lan_address = if data["mode"] == "lan" && error.is_none() {
            self.points.lan.as_ref().map(|l| l.addr.to_string())
        } else { None };
        let session = &self.points;
        let pair = self.active_boundary();
        let height = pair.map(|pair| pair.header().height);
        let hash = pair.map(|pair| {
            hash_bytes(pair.header())
                .iter()
                .map(|v| format!("{v:02x}"))
                .collect::<String>()
        });
        let source = if pair.is_none() {
            "none"
        } else if session
            .active
            .as_ref()
            .is_some_and(|v| Some(v.header().height) == height)
        {
            "peer"
        } else {
            "local"
        };
        Ok(json!({"mode":session.mode.unwrap_or("local"),"main":self.chain.net()==Net::Main,
            "can_lan":self.can_start_lan(),"lan_address":lan_address,
            "tor":self.route.is_tor(),"can_share":client::permitted(&self.route) && self.chain.net()==Net::Main && self.gpu_point.public_basis(&self.data_dir),
            "serving":session.server.as_ref().is_some_and(|s|!s.finished()),"height":height,"hash":hash,"source":source,
            "m6_reason":session.range_reason,"m6_detail":session.range_detail,
            "sharing_m6":session.serving_range && session.server.as_ref().is_some_and(|s| !s.finished()),
            "m6_height":self.ranges.status(&self.chain,self.follow.as_ref()).receipt_height,
            "checked":session.checked,"phase":error.or(session.phase).unwrap_or("idle"),
            "candidate":session.pending.as_ref().map(|(pair,_)|pair.header().height),
            "archive":self.kernel_status().archive_height,"tip":self.chain.tip().height,"ready":self.point_ready(),
            "sent":session.traffic.sent(),"received":session.traffic.received()}).to_string())
    }
}

#[cfg(test)]
pub(super) mod replay;
#[cfg(test)]
mod test_auth;
