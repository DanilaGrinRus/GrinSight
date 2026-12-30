//! Exact GetHeaders witnesses for a durable tip. No addresses or votes persist.
use super::{Net, Node, Said};
use fly_chain_headers::{chain::HeaderChain, hash_bytes};
use fly_chain_tips::signs::PEER_GROUPS_MIN;
use grin_core::core::BlockHeader;
use serde_json::{json, Value};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod connected;
pub(super) use connected::HeaderLane;
#[cfg(test)]
mod live;
#[cfg(test)]
mod paired;
#[cfg(test)]
mod tests;
mod wire;

const MAX_PEERS: usize = if cfg!(any(target_os = "android", target_os = "ios")) {
    8
} else {
    12
};
const PARALLEL: usize = 4;
const POOL: usize = 64;
const HISTORY: u64 = 4;
// Leave room for newly mined headers in the first 32-header reply.
const FALLBACK_HISTORY: u64 = 24;
const RETRY: Duration = Duration::from_secs(30);
const NO_ATTEMPT_RETRY: Duration = Duration::from_millis(250);
const FIRST_LINK_GRACE: Duration = Duration::from_millis(1500);
const MIN_GAP: Duration = Duration::from_secs(10);
const FRESH: Duration = Duration::from_secs(90);
// Leave enough time for a complete 40-second Tor round before expiry.
const REFRESH: Duration = Duration::from_secs(45);

#[derive(Clone, Debug, PartialEq)]
struct Target {
    net: Net,
    tip: BlockHeader,
}

impl Target {
    fn matches(&self, said: Said) -> bool {
        said.height == self.tip.height
            && said.hash == hash_bytes(&self.tip)
            && said.total_difficulty == self.tip.pow.total_difficulty.to_num()
    }
}

struct Request {
    target: Target,
    locator: [u8; 32],
    fallback: Option<([u8; 32], fly_chain_headers::chain::SurveyBase)>,
    tail: Vec<BlockHeader>,
    base: Option<fly_chain_headers::chain::SurveyBase>,
}

impl Request {
    fn from_chain(chain: &HeaderChain, target: Target) -> Option<Self> {
        let height = target.tip.height;
        let base = height.saturating_sub(HISTORY).max(chain.start().height());
        if base >= height {
            return None;
        }
        let locator = chain.hash_at(base)?;
        let older = height.saturating_sub(FALLBACK_HISTORY).max(chain.start().height());
        let fallback = (older < base).then(|| {
            Some((chain.hash_at(older)?, chain.survey_base(older).ok()?))
        }).flatten();
        let mut tail = Vec::new();
        for h in base.checked_add(1)?..=height {
            let header = chain.header_at(h).ok()??;
            if header.height != h || chain.hash_at(h)? != hash_bytes(&header) {
                return None;
            }
            tail.push(header);
        }
        (tail.last()? == &target.tip).then_some(Self {
            target,
            locator,
            fallback,
            tail,
            base: Some(chain.survey_base(base).ok()?),
        })
    }

    fn locators(&self) -> impl Iterator<Item = [u8; 32]> + '_ {
        std::iter::once(self.locator).chain(self.fallback.iter().map(|(hash, _)| *hash))
    }

    fn compare(
        &self,
        headers: &[BlockHeader],
        work: u64,
        height: Option<u64>,
        changed: bool,
    ) -> Answer {
        let tip = &self.target.tip;
        let total = tip.pow.total_difficulty.to_num();
        // A vote requires the exact local tail and consistent metadata.
        // Work announced in a handshake is only a hint. A different tail
        // must independently pass the same checks as an ordinary extension.
        if headers == self.tail {
            return if !changed && work == total && height.is_none_or(|h| h == tip.height) {
                Answer::Match
            } else {
                Answer::Unavailable
            };
        }
        if self.tail.starts_with(headers) {
            return if work < total && height.is_none_or(|h| h < tip.height) {
                Answer::Behind
            } else {
                Answer::Unavailable
            };
        }
        // The second locator may reveal a fork outside the short tail.
        // Only the exact short reply above can cast a positive vote.
        let parent = headers.first().map(|h| h.prev_hash.as_bytes());
        let base = match &self.fallback {
            Some((hash, older)) if parent.is_some_and(|prev| prev == hash) => older,
            _ => match self.base.as_ref() {
                Some(base) => base,
                None => return Answer::Unavailable,
            },
        };
        match base.verified_work(headers, super::clock_ms() / 1000) {
            Some(found) if found == total && headers.last() == Some(tip) => Answer::Unavailable,
            Some(found) if found > total => Answer::Ahead,
            Some(found) if found == total => Answer::Conflict,
            Some(_) => Answer::Behind,
            None => Answer::Unavailable,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    Match,
    Ahead,
    Behind,
    Conflict,
    Timeout,
    Unavailable,
}

pub(super) fn group(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V4(v) => IpAddr::V4((u32::from(v) & (u32::MAX << 16)).into()),
        IpAddr::V6(v) => IpAddr::V6((u128::from(v) & (u128::MAX << 96)).into()),
    }
}

fn behind_witness_tip(height: u64, work: u64, tip: &BlockHeader) -> bool {
    height > 0 && height <= tip.height.saturating_sub(HISTORY) && work < tip.pow.total_difficulty.to_num()
}

fn enough_groups(links: &[SocketAddr]) -> bool {
    links.iter().map(|a| group(a.ip())).collect::<std::collections::HashSet<_>>().len()
        >= PEER_GROUPS_MIN
}

// Choose networks first so a subnet with many advertised addresses has
// no extra weight. Draw once per step and use bounded rejection sampling.
fn destinations(
    pool: &[SocketAddr],
    offset: usize,
    net: Net,
    mut entropy: impl FnMut(&mut [u8]) -> bool,
) -> Vec<SocketAddr> {
    let mut groups: Vec<(IpAddr, Vec<SocketAddr>)> = Vec::new();
    let local = cfg!(feature = "test-net") && net == Net::Automated;
    for &addr in pool.iter().take(POOL) {
        if !crate::bulk_peers::permitted(addr, local)
            || (net == Net::Automated && !addr.ip().is_loopback())
        {
            continue;
        }
        let prefix = group(addr.ip());
        if let Some((_, peers)) = groups.iter_mut().find(|(g, _)| *g == prefix) {
            if !peers.iter().any(|p| p.ip() == addr.ip()) {
                peers.push(addr);
            }
        } else {
            groups.push((prefix, vec![addr]));
        }
    }
    let mut bytes = [0u8; 128];
    let randomized = entropy(&mut bytes);
    let mut random = bytes.into_iter();
    let mut index = |size: usize| {
        if randomized && size > 1 {
            let bound = 256usize.saturating_sub(256usize.checked_rem(size).unwrap_or(0));
            if let Some(n) = random.by_ref().map(usize::from).find(|n| *n < bound) {
                return n.checked_rem(size).unwrap_or(0);
            }
        }
        offset.checked_rem(size).unwrap_or(0)
    };
    let mut chosen = Vec::new();
    while !groups.is_empty() && chosen.len() < MAX_PEERS {
        let (_, peers) = groups.remove(index(groups.len()));
        if let Some(addr) = peers.get(index(peers.len())) {
            chosen.push(*addr);
        }
    }
    chosen
}

#[derive(Default)]
struct Observations {
    reused: usize,
    reused_matches: usize,
    waiting: usize,
    peers: usize,
    groups: usize,
    conflicts: usize,
    ahead: usize,
    behind: usize,
    timeouts: usize,
    failed: usize,
}

impl Observations {
    // At most one worker per group. Loopback test fixtures never count.
    fn record(&mut self, answer: Answer, public: bool) {
        match answer {
            Answer::Match => {
                self.peers = self.peers.saturating_add(1);
                if public {
                    self.groups = self.groups.saturating_add(1);
                }
            }
            Answer::Ahead => self.ahead = self.ahead.saturating_add(1),
            Answer::Behind => self.behind = self.behind.saturating_add(1),
            Answer::Conflict => self.conflicts = self.conflicts.saturating_add(1),
            Answer::Timeout => self.timeouts = self.timeouts.saturating_add(1),
            Answer::Unavailable => self.failed = self.failed.saturating_add(1),
        }
    }
}

struct Round {
    request: Arc<Request>,
    pending: Vec<SocketAddr>,
    started: Instant,
    until: Instant,
    jobs: Vec<wire::Job>,
    attempted: usize,
    result: Observations,
}

impl Round {
    fn trim_pending(&mut self) {
        if self.result.reused > 0
            && (self.result.groups >= PEER_GROUPS_MIN
                || self.result.conflicts > 0
                || self.result.ahead > 0)
        {
            self.pending.clear();
        }
    }

    fn poll(&mut self, now: Instant) {
        self.jobs.retain_mut(|job| {
            let Some(answer) = job.answer(now >= job.until) else {
                return true;
            };
            self.result.record(answer, job.public);
            false
        });
        self.trim_pending();
        if now >= self.until {
            self.pending.clear();
        }
    }

    // Existing links each cover one distinct network until their answers
    // arrive. They reserve capacity, but cannot supply missing networks.
    fn job_limit(&self) -> usize {
        let free = PARALLEL.saturating_sub(self.result.waiting);
        if self.result.reused == 0 {
            free
        } else {
            PEER_GROUPS_MIN
                .saturating_sub(self.result.groups)
                .saturating_sub(self.result.waiting)
                .min(free)
        }
    }

    fn launch(&mut self, now: Instant, route: &crate::net::Route, eligible: &[SocketAddr]) {
        let limit = self.job_limit();
        if self.jobs.len() >= limit || now >= self.until || self.pending.is_empty() || !route.prepare_peers() {
            return;
        }
        // A pending address may have become busy or been excluded while
        // the previous batch was running. Recheck it before every dial.
        self.pending.retain(|addr| eligible.contains(addr));
        let budget = Duration::from_secs(if route.is_tor() { 12 } else { 7 });
        let end = now
            .checked_add(budget)
            .unwrap_or(self.until)
            .min(self.until);
        while self.jobs.len() < limit {
            let Some(addr) = self.pending.pop() else {
                break;
            };
            match wire::Job::try_start(route.clone(), addr, self.request.clone(), end) {
                Ok(job) => {
                    self.jobs.push(job);
                    self.attempted = self.attempted.saturating_add(1);
                }
                // A worker past its deadline has not yet let go. The
                // address stays for the next pass; the round's end clears it.
                Err(true) => {
                    self.pending.push(addr);
                    break;
                }
                Err(false) => {}
            }
        }
    }

    fn phase(&self, now: Instant) -> &'static str {
        if now.saturating_duration_since(self.started) >= FRESH {
            "expired"
        } else if self.result.waiting > 0 || !self.jobs.is_empty() || !self.pending.is_empty() {
            "checking"
        } else if self.result.conflicts > 0 {
            "conflict"
        } else if self.result.ahead > 0 {
            "ahead"
        } else if self.result.groups >= PEER_GROUPS_MIN {
            "matched"
        } else {
            "insufficient"
        }
    }
}

// One sample per completed round, at the instant the last job settles.
// A cancelled round and a later change in selection leave no extra sample.
#[derive(Default)]
struct Totals {
    both: u32,
    peers_only: u32,
    policy_only: u32,
    neither: u32,
}

#[derive(Default)]
pub(super) struct Survey {
    slots: Vec<connected::Slot>,
    #[cfg(test)]
    trial: paired::Trial,
    totals: Totals,
    counted: bool,
    round: Option<Round>,
    previous_until: Option<Instant>,
    first_target: Option<Instant>,
    offset: usize,
    next: Option<Instant>,
}

impl Survey {
    // Start with connections that sync is already opening. Never hold a
    // request on a usable link or renew this allowance on a tip change.
    fn prefer_existing_links(&mut self, now: Instant, attempted: usize) -> bool {
        let first = *self.first_target.get_or_insert(now);
        attempted == 0 && now.saturating_duration_since(first) < FIRST_LINK_GRACE
    }

    /// Nodes outside our links have shown valid headers of a heavier chain.
    pub(super) fn others_ahead(&self, now: Instant) -> bool {
        self.round.as_ref().is_some_and(|round| round.phase(now) != "expired" && round.result.ahead > 0)
    }

    fn matched_until(&self, now: Instant) -> Option<Instant> {
        let round = self.round.as_ref()?;
        if round.result.ahead > 0 || round.result.conflicts > 0 {
            return None;
        }
        match round.phase(now) {
            "matched" => round.started.checked_add(FRESH),
            "checking" | "insufficient" => self.previous_until.filter(|end| now < *end),
            _ => None,
        }
    }

    fn replace(&mut self, round: Round, now: Instant) {
        // Only a started round consumes the network budget. Keep this
        // deadline even if a different verified tip cancels the round.
        if round.attempted > 0 {
            self.next = round.started.checked_add(MIN_GAP);
        }
        // An unanswered renewal can neither erase nor extend an unexpired
        // decision about this exact header. Never combine votes across rounds.
        self.previous_until = self.matched_until(now).filter(|_| {
            self.round.as_ref().is_some_and(|r| r.request.target == round.request.target)
        });
        self.counted = false;
        self.round = Some(round);
    }

    fn matched_deadline(&self, tip: &BlockHeader, selected: Said, now: Instant) -> Option<Instant> {
        let round = self.round.as_ref()?;
        let target = &round.request.target;
        if &target.tip != tip || !target.matches(selected) {
            return None;
        }
        self.matched_until(now)
    }

    // Only accelerate a round which could never have reached the threshold.
    // Leave conflicts, stale answers and normal renewals on their own timers.
    fn can_retry_connected(&self, now: Instant) -> bool {
        self.round.as_ref().is_some_and(|r| {
            let age = now.saturating_duration_since(r.started);
            (MIN_GAP..RETRY).contains(&age) && r.attempted < PEER_GROUPS_MIN
                && r.phase(now) == "insufficient"
        })
    }

    fn due(&mut self, target: Option<&Target>, now: Instant, selected: bool, connected_retry: bool) -> bool {
        #[cfg(test)]
        self.trial.tick(self.round.as_ref(), target, now);
        if self
            .round
            .as_ref()
            .is_some_and(|r| Some(&r.request.target) != target)
        {
            self.previous_until = None;
            self.round = None; // drop closes sockets and detaches only cancelled workers
        }
        if target.is_none() {
            return false;
        }
        if let Some(round) = &mut self.round {
            round.poll(now);
            let phase = round.phase(now);
            if !self.counted && round.attempted > 0 && !matches!(phase, "checking" | "expired") {
                let counter = match (phase == "matched", selected) {
                    (true, true) => &mut self.totals.both,
                    (true, false) => &mut self.totals.peers_only,
                    (false, true) => &mut self.totals.policy_only,
                    (false, false) => &mut self.totals.neither,
                };
                *counter = counter.saturating_add(1);
                self.counted = true;
            }
            let delay = match phase {
                "matched" => REFRESH,
                "insufficient" if connected_retry && round.attempted < PEER_GROUPS_MIN => MIN_GAP,
                _ => RETRY,
            };
            #[cfg(test)]
            let delay = if self.trial.active() {
                Duration::ZERO
            } else {
                delay
            };
            if round.result.waiting > 0
                || !round.jobs.is_empty()
                || !round.pending.is_empty()
                || now.saturating_duration_since(round.started) < delay
            {
                return false;
            }
        }
        #[cfg(test)]
        if self.trial.active() && !self.trial.allow(now) {
            return false;
        }
        if self.next.is_some_and(|t| now < t) {
            return false;
        }
        // During startup the local target is often ready before the first
        // eligible link. Rate-limit preparation without delaying that link.
        self.next = now.checked_add(NO_ATTEMPT_RETRY);
        true
    }

    fn status(&self, target: Option<&Target>, selected: Option<Said>, now: Instant) -> Value {
        let round = self
            .round
            .as_ref()
            .filter(|r| Some(&r.request.target) == target);
        let phase = round.map_or(if target.is_some() { "idle" } else { "waiting" }, |r| {
            r.phase(now)
        });
        let active = round.filter(|_| phase != "expired");
        let empty = Observations::default();
        let counts = active.map_or(&empty, |r| &r.result);
        let matched = active.and_then(|r| self.matched_until(now).map(|_| &r.request.target));
        let agrees = match (matched, selected) {
            (Some(t), Some(s)) => Some(t.matches(s)),
            (_, Some(_)) if phase == "conflict" => Some(false),
            _ => None,
        };
        json!({
            "phase": phase, "height": target.map(|t|t.tip.height), "checked": matched.map(|t|t.tip.height),
            "running": phase == "checking", "attempted": active.map_or(0, |r|r.attempted),
            "reused": counts.reused, "reused_matches": counts.reused_matches,
            "peers": counts.peers, "groups": counts.groups, "conflicts": counts.conflicts,
            "ahead": counts.ahead, "behind": counts.behind, "timeouts": counts.timeouts, "failed": counts.failed,
            "both": self.totals.both, "peers_only": self.totals.peers_only,
            "policy_only": self.totals.policy_only, "neither": self.totals.neither,
            "api_selected": selected.is_some(), "agrees": agrees
        })
    }
}

impl Node {
    /// Keep the deadline tied to the original round, never to a repaint.
    /// A changed tip, contradiction or expiry revokes a peer-based decision.
    pub(super) fn selection_deadline(&self, now: Instant) -> Option<Instant> {
        if !self.accept.peer_selected {
            return None;
        }
        let deadline = self.accept.selected().and_then(|selected| {
            self.peer_survey.matched_deadline(self.chain.tip_header(), selected, now)
        });
        Some(deadline.unwrap_or(now))
    }

    pub(super) fn fresh_selection(&self, now: Instant) -> Option<Said> {
        let said = self.accept.selected()?;
        if self.selection_deadline(now).is_some_and(|end| now >= end) {
            return None;
        }
        self.accept.confirmed_time(now, super::clock_ms())?;
        Some(said)
    }

    /// A busy connection can be reused later. Data-only and stale
    /// connections cannot replace independent sources for a tip survey.
    pub(super) fn enough_named_networks(&self, now: Instant) -> bool {
        let wall = super::unix_now();
        let tip = self.chain.tip_header();
        let mut named: Vec<_> = self.control_links()
            .filter(|l| l.peer.is_connected() && self.book.permitted(l.addr, &self.route)
                && !l.addr.ip().is_loopback() && !behind_witness_tip(l.height, l.work, tip)
                && self.candidates.iter().any(|c| c.addr == l.addr && !c.dropped
                    && c.onion.is_none() && self.book.survey_fresh(c, wall)))
            .map(|l| l.addr).collect();
        if enough_groups(&named) { return true; }
        named.extend(self.survey_candidates(now, POOL));
        enough_groups(&named)
    }

    fn survey_target(&self) -> Option<Target> {
        let follow = self.follow.as_ref()?;
        if self.file_trouble
            || self.chain.switch_pending()
            || self.recovery.is_some()
            || self.maturity_failure.is_some()
            || self.waypoint.conflict()
            || !follow.durable()
            || follow.header() != self.chain.tip_header()
            || !self.gpu_basis_ready()
        {
            return None;
        }
        Some(Target {
            net: self.chain.net(),
            tip: self.chain.tip_header().clone(),
        })
    }

    pub(super) fn witness(&self, now: Instant) -> crate::accept::Witness {
        use crate::accept::Witness;
        let Some(target) = self.survey_target() else {return Witness::Preparing};
        let Some(round) = self.peer_survey.round.as_ref() else {return Witness::Waiting};
        if round.request.target != target {return Witness::Waiting;}
        if round.phase(now) != "expired" && (round.result.ahead != 0 || round.result.conflicts != 0) {
            return Witness::Conflict;
        }
        if self.peer_survey.matched_until(now).is_some() {
            self.history.tip().filter(|tip| target.matches(tip.said))
                .map_or(Witness::Waiting, |tip| Witness::Matched(tip.said))
        } else if round.phase(now) == "checking" {
            Witness::Waiting
        } else {
            Witness::Insufficient
        }
    }

    pub(super) fn tend_peer_survey(&mut self, now: Instant) {
        self.drain_survey(now);
        let target = self.survey_target();
        let selected = !self.accept.peer_selected && self.survey_selection(target.as_ref(), now).is_some();
        let connected_retry = self.peer_survey.can_retry_connected(now) && target.as_ref().is_some_and(|t| {
            enough_groups(&self.reusable_addresses(&t.tip, now))
        });
        if !self.peer_survey.due(target.as_ref(), now, selected, connected_retry) {
            if self.peer_survey.round.as_ref().is_some_and(|r| {
                !r.pending.is_empty() && r.jobs.len() < r.job_limit()
            }) {
                let eligible = self.survey_candidates(now, POOL);
                if let Some(round) = &mut self.peer_survey.round {
                    round.launch(now, &self.route, &eligible);
                }
            }
            return;
        }
        let Some(target) = target else {
            return;
        };
        // Do not reread the header tail or spend the initial reuse grace
        // until a connection can actually be made. Keep draining live slots.
        if self.control_links().next().is_none() && !self.route.prepare_peers() {
            return;
        }
        let pool = self.survey_candidates(now, POOL);
        let addrs = destinations(&pool, self.peer_survey.offset, target.net, |buf| {
            getrandom::getrandom(buf).is_ok()
        });
        let Some(req) = Request::from_chain(&self.chain, target) else {
            return;
        };
        let timeout = Duration::from_secs(if self.route.is_tor() { 40 } else { 24 });
        let Some(until) = now.checked_add(timeout) else {
            return;
        };
        self.peer_survey.offset = self.peer_survey.offset.wrapping_add(1);
        let mut round = Round {
            request: Arc::new(req),
            pending: addrs,
            started: now,
            until,
            jobs: Vec::new(),
            attempted: 0,
            result: Observations::default(),
        };
        self.reuse(&mut round, now);
        if self.peer_survey.prefer_existing_links(now, round.attempted) {
            return;
        }
        round.launch(now, &self.route, &pool);
        if round.attempted == 0 {
            return;
        }
        #[cfg(test)]
        self.peer_survey
            .trial
            .begin(&round, &self.chain, &self.route, &self.data_dir);
        self.peer_survey.replace(round, now);
    }

    fn survey_selection(&self, target: Option<&Target>, now: Instant) -> Option<Said> {
        self.fresh_selection(now).filter(|said| target.is_some_and(|t| t.matches(*said)))
    }

    pub(super) fn peer_survey_status(&self) -> Value {
        let now = Instant::now();
        let target = self.survey_target();
        let selected = self.survey_selection(target.as_ref(), now);
        let api = selected.filter(|_| !self.accept.peer_selected);
        let mut status = self.peer_survey.status(target.as_ref(), api, now);
        let Some(fields) = status.as_object_mut() else { return status };
        fields.insert("api_enabled".into(), json!(self.accept.api_enabled()));
        fields.insert("tip_source".into(), json!(selected.map(|_| if self.accept.peer_selected { "p2p" } else { "api" })));
        fields.insert("time_source".into(), json!(self.accept.confirmed_time(now, super::clock_ms()).map(|_| self.accept.independent_source.unwrap_or("api"))));
        fields.insert("nts_attempted".into(), json!(self.independent.attempted));
        fields.insert("nts_ok".into(), json!(self.independent.nts_count));
        fields.insert("https_ok".into(), json!(self.independent.web_count));
        fields.insert("signs".into(), json!(self.accept.signs_note()));
        fields.insert("api_exact".into(), json!(api.is_some() && self.accept.selected_exactly()));
        status
    }
}
