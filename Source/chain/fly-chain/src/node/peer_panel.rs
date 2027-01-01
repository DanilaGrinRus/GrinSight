//! Automatic and user-requested peer review. Measurements belong to a single connection,
//! never to an IP across reconnections. Optional onion peers are scoped to this chain process.
use super::*;
use super::donors::Request;
use serde_json::{json, Value};
use std::collections::VecDeque;

const WINDOW: Duration = Duration::from_secs(60);

pub(super) struct Meter {
    pub(super) since: Instant,
    ping: Option<Instant>,
    pub(super) headers: crate::schedule::quality::Quality,
    responses: VecDeque<(Instant, u64)>,
    active: VecDeque<Instant>,
    sample: Instant,
}

impl Meter {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            since: now,
            ping: None,
            headers: Default::default(),
            responses: Default::default(),
            active: Default::default(),
            sample: now,
        }
    }

    // Grin reports both ping and pong via peer_difficulty. Measure time to
    // the first work report after our ping, not a network-only RTT.
    pub(super) fn reply(&mut self, received: Instant) {
        // An event queued before the latest ping cannot answer that ping.
        let Some(elapsed) = self.ping.and_then(|sent| received.checked_duration_since(sent)) else {
            return;
        };
        self.ping = None;
        if elapsed <= PING_EVERY {
            self.responses.push_back((received, u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)));
        }
    }

    fn observe(&mut self, now: Instant, downloading: bool) {
        if now.saturating_duration_since(self.sample) < Duration::from_secs(1) {
            return;
        }
        self.sample = now;
        self.responses
            .retain(|(t, _)| now.saturating_duration_since(*t) < WINDOW);
        self.active
            .retain(|t| now.saturating_duration_since(*t) < WINDOW);
        if downloading {
            self.active.push_back(now);
        }
    }

    pub(super) fn delay(&self) -> Option<u64> {
        let mut values: Vec<_> = self.responses.iter().map(|r| r.1).collect();
        values.sort_unstable();
        values.get(values.len().saturating_sub(1) / 2).copied()
    }

    fn reason(&self, now: Instant, downloading: bool, rate: u64, limits: Limits) -> &'static str {
        if now.saturating_duration_since(self.since) < WINDOW
            || now.saturating_duration_since(self.sample) > Duration::from_secs(3)
        {
            return "sampling";
        }
        // Keep the panel and manual review in agreement. Latency is
        // still shown in its own column during a productive download.
        if downloading && rate >= limits.kib.saturating_mul(1024) {
            return "active";
        }
        if self.responses.len() >= 4 && self.delay().is_some_and(|ms| ms > limits.delay) {
            return "delay";
        }
        // Require sustained demand, not just low traffic. Discovery, header
        // probes, quiet tip followers and local disk waits are not downloads.
        if downloading && self.active.len() >= 40 {
            return "rate";
        }
        if downloading {
            "active"
        } else {
            "idle"
        }
    }

    fn needs_replacement(&self, now: Instant, downloading: bool, rate: u64, limits: Limits) -> bool {
        matches!(self.reason(now, downloading, rate, limits), "rate" | "delay")
    }

    fn automatic_target(&self, now: Instant, downloading: bool, rate: u64, limits: Limits) -> bool {
        // A disk read or a short gap between batches can temporarily clear
        // demand on a productive link. Keep the whole measurement window.
        rate < limits.kib.saturating_mul(1024) && self.needs_replacement(now, downloading, rate, limits)
    }
}

/// An answer slower than this is slow through Tor as well, in milliseconds.
const TOR_DELAY: u64 = 2_500;

#[derive(Clone, Copy)]
struct Limits {
    kib: u64,
    delay: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { kib: 32, delay: 350 }
    }
}

// Keep the number of distinct control networks available for tip surveys.
fn preserves_networks(old: SocketAddr, new: SocketAddr, others: impl Iterator<Item = SocketAddr>) -> bool {
    let (old, new) = (peer_survey::group(old.ip()), peer_survey::group(new.ip()));
    if old == new { return true; }
    let mut duplicate = false;
    for other in others {
        let group = peer_survey::group(other.ip());
        if group == old { return true; }
        duplicate |= group == new;
    }
    !duplicate
}

impl Swap {
    fn review_due(&mut self, now: Instant) -> bool {
        if self.expires.is_some_and(|end| now >= end) {
            self.waiting.clear();
        }
        self.pending.is_none() && self.waiting.is_empty() && self.review_at.is_none_or(|at| now >= at)
    }

    fn start(&mut self, now: Instant, waiting: VecDeque<(SocketAddr, Instant)>, automatic: bool, idle: bool) {
        self.recent.retain(|&(_, until)| now < until);
        self.review_at = Some(later(now, if idle { WINDOW.saturating_mul(5) } else { WINDOW.saturating_mul(2) }));
        self.automatic = automatic;
        self.single = automatic && idle;
        self.next_dial = None;
        self.requested = waiting.len();
        self.retired.clear();
        self.expires = Some(later(now, WINDOW));
        self.waiting = waiting;
    }

    // Only a category and a cause, never an address or a payment.
    pub(super) fn recovered(&mut self, work: &'static str, reason: &'static str) {
        self.recovery = Some((work, reason));
    }

    // The handshake alone is not a successful replacement. A peer may
    // lack the required service or be behind the current data source.
    pub(super) fn retry(&mut self, now: Instant) {
        if let Some((old, since, _)) = self.pending.take() {
            if self.expires.is_some_and(|end| now < end) {
                self.waiting.push_back((old, since));
            }
        }
    }

    pub(super) fn swapped(&mut self, old: SocketAddr, now: Instant) {
        self.pending = None;
        self.retired.push(old);
        if self.single { self.waiting.clear(); }
        if self.recent.len() >= 64 { self.recent.pop_front(); }
        self.recent.push_back((old, later(now, WINDOW.saturating_mul(5))));
    }

    fn candidate(&self, pool: &[Candidate], bulk: bool, now: Instant, suitable: impl Fn(SocketAddr) -> bool) -> Option<SocketAddr> {
        pool.iter()
            .filter(|c| c.state == Try::Idle && !c.dropped && c.next_try <= now
                && c.onion.is_none() && c.bulk_only == bulk && !self.retired.contains(&c.addr)
                && (!self.automatic || !self.recent.iter().any(|&(addr, until)| c.addr == addr && now < until))
                && suitable(c.addr))
            // Prefer an untried alternative over an earlier failed handshake
            // even if its cooldown elapsed while other slots were reviewed.
            .min_by_key(|c| c.next_try)
            .map(|c| c.addr)
    }
}

#[derive(Default)]
pub(super) struct Swap {
    recovery: Option<(&'static str, &'static str)>,
    waiting: VecDeque<(SocketAddr, Instant)>,
    expires: Option<Instant>,
    pending: Option<(SocketAddr, Instant, SocketAddr)>,
    limits: Limits,
    automatic: bool,
    single: bool,
    review_at: Option<Instant>,
    next_dial: Option<Instant>,
    // Only restrict proactive replacement. Emergency reconnection is independent.
    recent: VecDeque<(SocketAddr, Instant)>,
    requested: usize,
    // Only for this bounded review. Normal recovery can still use any
    // non-rejected address if the remaining connections fail.
    retired: Vec<SocketAddr>,
}

impl Link {
    pub(super) fn send_measured_ping(&mut self, work: Difficulty, height: u64) -> bool {
        // Housekeeping can spend seconds on local data before sending.
        let sent = Instant::now();
        if self.peer.send_ping(work, height).is_err() {
            return false;
        }
        self.last_ping = sent;
        self.meter.ping = Some(sent);
        true
    }

    pub(super) fn rates(&self, now: Instant) -> (u64, u64, u64, u64, u64) {
        let secs = now
            .saturating_duration_since(self.meter.since)
            .as_secs()
            .clamp(1, 60);
        let tracker = self.peer.tracker();
        let down = tracker.received_bytes.read().bytes_per_min();
        let up = tracker.sent_bytes.read().bytes_per_min();
        (down.checked_div(secs).unwrap_or_default(), up.checked_div(secs).unwrap_or_default(), down, up, secs)
    }
}

// Keep addresses, bridge details and raw OS messages out of exported diagnostics.
fn failure_code(reason: &str) -> &'static str {
    match reason {
        "no answer in time" => "timeout",
        "connection refused" | "the node refuses this address" => "refused",
        "network unreachable" => "unreachable",
        "no connection" => "transport",
        _ => "handshake",
    }
}

impl Node {
    fn peer_address(&self, addr: SocketAddr) -> String {
        match self.onion(addr) {
            Some(name) => format!("{name}:{}", addr.port()),
            None => addr.to_string(),
        }
    }

    pub(super) fn peer_discovery(&self, reveal: bool) -> Value {
        let connected = self.links.iter().filter(|l| l.peer.is_connected()).count();
        let candidates = self.candidates.iter().filter(|c| !c.dropped);
        let pending = candidates.clone().filter(|c| c.state == Try::Pending).count();
        let known = candidates.count().max(connected.saturating_add(pending));
        let last_failure = if connected > 0 {
            None
        } else if known == 0 && self.discovery.pending == 0 && !self.discovery.names.is_empty()
            && self.discovery.retry_at > Instant::now()
        {
            Some("dns")
        } else {
            self.last_failure.as_deref().map(failure_code)
        };
        let mut summary = json!({"connected":connected,"known":known,"pending":pending,
            "resolving":self.discovery.pending,"tor":self.route.is_tor(),"last_failure":last_failure,
            "clock_wrong": self.accept.clock_evidence().is_some_and(|time| time.skew_ms != 0),
            "survey": self.peer_survey_status()});
        if reveal {
            let mut addresses: Vec<_> = self.links.iter().filter(|l| l.peer.is_connected())
                .map(|l| self.peer_address(l.addr)).take(64).collect();
            addresses.sort_unstable();
            let Some(fields) = summary.as_object_mut() else { return summary };
            fields.insert("addresses".into(), json!(addresses));
            if last_failure.is_some_and(|reason| reason != "dns") {
                if let Some(addr) = self.last_failed_addr {
                    fields.insert("failed_address".into(), json!(self.peer_address(addr)));
                }
            }
        }
        summary
    }

    fn downloading(&self, addr: SocketAddr) -> bool {
        if self.file_trouble
            || self.chain.switch_pending()
            || self
                .follow
                .as_ref()
                .is_some_and(|f| f.file_trouble() || f.body_read_pending())
            || self.prefetched.as_ref().is_some_and(|q| q.storage_trouble)
            || self.fetch.as_ref().is_some_and(Fetch::file_trouble)
            || self
                .rolling
                .as_ref()
                .is_some_and(rolling::Rolling::storage_wait)
        {
            return false;
        }
        self.follow
            .as_ref()
            .map(|f| &f.queue)
            .or(self.prefetched.as_ref())
            .is_some_and(|q| q.outstanding(addr) > 0)
            || self.fetch.as_ref().is_some_and(|f| f.outstanding(addr) > 0)
            || self.old.outstanding(addr) > 0
            || self.ranges.local.outstanding(addr) > 0
            || self.history_kernels.outstanding(addr) > 0
            || self
                .rolling
                .as_ref()
                .is_some_and(|r| r.outstanding(addr) > 0)
    }

    fn swap_allowed(&self, link: &Link) -> bool {
        !self.file_trouble && !self.chain.switch_pending() && self.fork_probe.is_none()
            && self.transfer_run.is_none()
            && !self.outbox.waiting()
            && !self.requested_headers(link.addr)
            && !self.peer_survey.busy(link.addr)
            && link.peer.is_connected()
            && self.control_links().any(|l| l.addr != link.addr && l.peer.is_connected())
    }

    fn suitable_network(&self, link: &Link, new: SocketAddr) -> bool {
        if link.bulk_only { return true; }
        let wall = unix_now();
        let eligible = |addr| self.book.permitted(addr, &self.route)
            && self.candidates.iter().any(|c| c.addr == addr && self.book.survey_fresh(c, wall));
        eligible(new) && preserves_networks(link.addr, new, self.control_links()
            .filter(|other| other.addr != link.addr && other.peer.is_connected() && eligible(other.addr))
            .map(|other| other.addr))
    }

    fn still_slow(&self, link: &Link, now: Instant, automatic: bool) -> bool {
        let active = self.downloading(link.addr);
        let rate = link.rates(now).0;
        if automatic {
            // An answer through Tor takes longer by itself: replaced for that,
            // every link would be replaced for ever.
            let mut limits = self.peer_swap.limits;
            if self.route.is_tor() { limits.delay = limits.delay.max(TOR_DELAY); }
            link.meter.automatic_target(now, active, rate, limits)
        } else {
            link.meter.needs_replacement(now, active, rate, self.peer_swap.limits)
        }
    }

    pub(super) fn observe_peers(&mut self, now: Instant) {
        for i in 0..self.links.len() {
            let Some(link) = self.links.get(i) else { break };
            let active = self.downloading(link.addr);
            if let Some(link) = self.links.get_mut(i) {
                link.meter.observe(now, active);
            }
        }
        if let Some((_, _, addr)) = self.peer_swap.pending {
            if self
                .candidates
                .iter()
                .any(|c| c.addr == addr && c.state == Try::Pending && !c.dropped)
            {
                return;
            }
            self.peer_swap.retry(now);
        }
        if self.peer_swap.review_due(now) && self.book.automatic() {
            self.peer_swap.review_at = Some(later(now, PING_EVERY));
            let waiting: VecDeque<_> = self.links.iter()
                .filter(|link| self.onion(link.addr).is_none() && self.still_slow(link, now, true)
                    && self.swap_allowed(link))
                .map(|link| (link.addr, link.meter.since))
                .collect();
            if !waiting.is_empty() {
                // Avoid churning a whole pool of functioning, high-latency
                // connections (notably on Tor) while following a quiet tip.
                let idle = self.at_tip() && !self.segment_work(now);
                self.peer_swap.start(now, waiting, true, idle);
            }
        }
        if self.peer_swap.next_dial.is_some_and(|at| now < at) { return; }
        let Some((old, since)) = self.peer_swap.waiting.pop_front() else {
            return;
        };
        let Some(link) = self
            .links
            .iter()
            .find(|l| l.addr == old && l.meter.since == since)
        else {
            return;
        };
        if !self.still_slow(link, now, self.peer_swap.automatic) {
            return;
        }
        // One extra handshake at a time. Use the same candidate pool,
        // origin, transport, eligibility and retry times as normal dialing.
        let Some(addr) = self.peer_swap.candidate(&self.candidates, link.bulk_only, now,
            |new| self.suitable_network(link, new))
            .filter(|_| self.swap_allowed(link) && self.route.prepare_peers())
        else {
            self.peer_swap.waiting.push_back((old, since));
            self.peer_swap.next_dial = Some(later(now, Duration::from_secs(1)));
            return;
        };
        self.peer_swap.pending = Some((old, since, addr));
        if self.peer_swap.automatic {
            self.peer_swap.next_dial = Some(later(now, PING_EVERY));
        }
        self.connect(addr);
    }

    pub(super) fn replacement_dial(&self, addr: SocketAddr) -> bool {
        self.peer_swap
            .pending
            .is_some_and(|(_, _, expected)| addr == expected)
    }

    pub(super) fn checked_swap(
        &self,
        new: SocketAddr,
        work: u64,
        caps: Capabilities,
        bulk: bool,
        now: Instant,
    ) -> Option<SocketAddr> {
        let (old, since, expected) = self.peer_swap.pending?;
        if new != expected {
            return None;
        }
        if self.peer_swap.expires.is_some_and(|end| now >= end) { return None; }
        let link = self
            .links
            .iter()
            .find(|l| l.addr == old && l.meter.since == since)?;
        let request = self.bulk_request(now);
        if bulk != link.bulk_only
            || !self.suitable_network(link, new)
            || !request.preserves(link.peer.info.capabilities, caps)
            || work < link.work
            || work < self.our_work()
            || !self.swap_allowed(link)
        {
            return None;
        }
        self.still_slow(link, now, self.peer_swap.automatic).then_some(old)
    }

    pub(super) fn peer_panel(&mut self, data: &Value, deadline: Instant) -> Result<String, String> {
        let limits = Limits {
            kib: data["min_kib"]
                .as_u64()
                .filter(|v| (1..=65536).contains(v))
                .ok_or("invalid rate")?,
            delay: data["max_ms"]
                .as_u64()
                .filter(|v| (1..=60000).contains(v))
                .ok_or("invalid delay")?,
        };
        let replace = data["replace"].as_bool().ok_or("missing peer action")?;
        let reveal = data["reveal"].as_bool().unwrap_or(false);
        let now = Instant::now();
        let editing = data.get("onions");
        let apply_limits = match data.get("apply_limits") {
            Some(Value::Bool(apply)) => *apply,
            None => false,
            _ => return Err("invalid threshold action".into()),
        };
        if apply_limits && (replace || editing.is_some() || reveal) {
            return Err("invalid combination of peer actions".into());
        }
        if let Some(input) = editing {
            if replace { return Err("invalid combination of peer actions".into()); }
            if Instant::now() >= deadline { return Err(crate::feed::POINT_BUSY.into()); }
            self.configure_onions(input.as_str().ok_or("invalid list")?, now)?;
        }
        let mut waiting = VecDeque::new();
        let mut rows = Vec::new();
        for (index, link) in self.links.iter().enumerate() {
            if !link.peer.is_connected() {
                continue;
            }
            let (down, up, received, sent, seconds) = link.rates(now);
            let active = self.downloading(link.addr);
            let state = link.meter.reason(now, active, down, limits);
            if self.onion(link.addr).is_none() && matches!(state, "rate" | "delay") {
                waiting.push_back((link.addr, link.meter.since));
            }
            let role = if link.bulk_only {
                "bulk"
            } else if self.requested_headers(link.addr) {
                "headers"
            } else if active {
                "sync"
            } else {
                "control"
            };
            let onion = self.onion(link.addr);
            let address = if !reveal {
                format!("#{}", index.saturating_add(1))
            } else {
                self.peer_address(link.addr)
            };
            rows.push(json!({"address":address, "onion":onion.is_some(), "pibd":Request::Segments.eligible(link),
                "block_history":Request::HistoricalBlock.eligible(link),
                "tor":self.route.is_tor(),"data_only":link.bulk_only,
                "received":received,"sent":sent,"window":seconds,
                "down":down,"up":up,"delay":link.meter.delay(),"height":link.height,
                "age":now.saturating_duration_since(link.meter.since).as_secs(),"role":role,"state":state}));
        }
        // Recheck immediately before committing. The owner might have been
        // replaying blocks longer than the local wallet was willing to wait.
        if editing.is_none() && Instant::now() >= deadline {
            return Err(crate::feed::POINT_BUSY.into());
        }
        let (stem, fluff) = self.outbox.propagation();
        let onions = self.candidates.iter().filter(|c| c.onion.is_some());
        let configured = onions.clone().count();
        let rejected = onions.clone().filter(|c| c.dropped).count();
        let discovery = self.peer_discovery(reveal);
        let connected = rows.iter().filter(|row| row["onion"] == true).count();
        let work = if self.history_kernels.active(now) {
            "m5"
        } else if self.segment_work(now) {
            "pibd"
        } else if self.follow.as_ref().is_some_and(|f| f.header().height < self.chain.tip().height) {
            "blocks"
        } else if self.asked.iter().any(|request| !request.superseded) {
            "headers"
        } else {
            "idle"
        };
        let eligible = self.links.iter().filter(|l| l.peer.is_connected() && match work {
            "idle" => false,
            "headers" => !l.bulk_only && l.rest_until <= now && l.work > self.our_work()
                && !self.transfer_run.as_ref().is_some_and(|r| r.uses(l.addr)),
            "blocks" => self.block_request().eligible(l),
            _ => Request::Segments.eligible(l),
        }).count();
        let watch = self.chain_watch();
        let countries = self.countries();
        let swap = &mut self.peer_swap;
        if apply_limits || replace {
            swap.limits = limits;
            if swap.automatic && apply_limits {
                swap.review_at = Some(later(now, PING_EVERY));
            }
        }
        if replace && (swap.automatic || swap.waiting.is_empty()) && swap.pending.is_none() {
            swap.start(now, waiting, false, false);
        }
        let (recovery, reason) = swap.recovery.unwrap_or(("none", "none"));
        Ok(
            json!({"work":work,"eligible":eligible,"recovery":recovery,"reason":reason,"rows":rows,"peer_discovery":discovery,"watch":watch,"countries":countries,"tor":self.route.is_tor(),"stem":stem,"fluff":fluff,
            "onions":configured,"onion_live":connected,"onion_rejected":rejected,"requested":swap.requested,"done":swap.retired.len(),
            "pending":swap.waiting.len().saturating_add(usize::from(swap.pending.is_some()))})
            .to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn peer_errors_use_a_closed_vocabulary() {
        for (reason, code) in [
            ("no answer in time", "timeout"), ("connection refused", "refused"),
            ("network unreachable", "unreachable"), ("no connection", "transport"),
            ("the handshake failed", "handshake"), ("unexpected text", "handshake"),
        ] {
            assert_eq!(super::failure_code(reason), code);
        }
    }

    use super::*;

    const LIMITS: Limits = Limits {
        kib: 32,
        delay: 350,
    };

    #[test]
    fn automatic_review_runs_without_a_panel_and_revisits_partial_results() {
        let now = Instant::now();
        let addr = |p| SocketAddr::from(([127, 0, 0, 1], p));
        let mut swap = Swap::default();
        assert_eq!((swap.limits.kib, swap.limits.delay), (32, 350));
        assert!(swap.review_due(now));
        swap.start(now, (1..=5).map(|p| (addr(p), now)).collect(), true, false);
        assert_eq!(swap.requested, 5);
        swap.waiting.pop_front();
        swap.swapped(addr(1), now);
        assert!(!swap.review_due(now + WINDOW));
        assert!(swap.waiting.is_empty());
        assert_eq!((swap.retired.len(), swap.requested), (1, 5));
        let later = now + WINDOW * 2;
        assert!(swap.review_due(later));
        swap.start(later, [(addr(3), now)].into(), true, false);
        assert_eq!(swap.waiting.len(), 1);
        assert!(swap.candidate(&[Candidate::new(addr(1), true, now)], true, later, |_| true).is_none());
        assert!(!swap.review_due(later));
    }

    #[test]
    fn active_handshake_cannot_be_overwritten_by_a_new_review() {
        let now = Instant::now();
        let addr = |p| SocketAddr::from(([127, 0, 0, 1], p));
        let mut swap = Swap::default();
        swap.start(now, [(addr(1), now)].into(), true, false);
        swap.waiting.clear();
        swap.pending = Some((addr(1), now, addr(2)));
        assert!(!swap.review_due(now + WINDOW * 2));
        swap.retry(now + WINDOW * 2);
        assert!(swap.waiting.is_empty());
        assert!(swap.review_due(now + WINDOW * 2));
    }

    #[test]
    fn automatic_replacement_preserves_distinct_control_networks() {
        let addr = |group, host| SocketAddr::from(([192, group, host, 1], 3414));
        let old = addr(1, 1);
        let others = [addr(2, 1), addr(3, 1)];
        assert!(!preserves_networks(old, addr(2, 3), others.into_iter()));
        assert!(preserves_networks(old, addr(1, 4), others.into_iter()));
        assert!(preserves_networks(old, addr(4, 4), others.into_iter()));
        assert!(preserves_networks(old, addr(2, 3), [addr(1, 2), addr(2, 1)].into_iter()));
        let v6 = |group, host| SocketAddr::from(([0x2001_u16, group, host, 0, 0, 0, 0, 1], 3414));
        assert!(!preserves_networks(v6(1, 1), v6(2, 3), [v6(2, 1), v6(3, 1)].into_iter()));
        assert!(preserves_networks(v6(1, 1), v6(4, 3), [v6(2, 1), v6(3, 1)].into_iter()));
    }

    #[test]
    fn quiet_tip_limits_success_not_the_choice_of_target() {
        let now = Instant::now();
        let addr = |p| SocketAddr::from(([127, 0, 0, 1], p));
        let mut swap = Swap::default();
        swap.start(now, [(addr(1), now), (addr(2), now)].into(), true, true);
        assert_eq!(swap.waiting.len(), 2);
        swap.swapped(addr(2), now);
        assert!(swap.waiting.is_empty());
        assert!(!swap.review_due(now + WINDOW * 2));
        assert!(swap.review_due(now + WINDOW * 5));
    }

    #[test]
    fn long_response_does_not_cut_off_a_productive_download() {
        let start = Instant::now();
        let mut meter = Meter::new(start);
        for i in 1..=5 {
            let sent = start + PING_EVERY * i;
            meter.ping = Some(sent);
            meter.reply(sent + Duration::from_millis(800));
        }
        let now = start + WINDOW;
        meter.observe(now, true);
        assert_eq!(meter.reason(now, true, 32 * 1024, LIMITS), "active");
        assert_eq!(meter.delay(), Some(800));
        assert_eq!(meter.reason(now, false, 0, LIMITS), "delay");
        assert!(!meter.needs_replacement(now, true, 32 * 1024, LIMITS));
        assert!(meter.needs_replacement(now, true, 250, LIMITS));
        assert!(meter.needs_replacement(now, false, 0, LIMITS));
        assert!(!meter.automatic_target(now, false, 32 * 1024, LIMITS));
        assert!(meter.automatic_target(now, false, 0, LIMITS));
        meter.observe(now + WINDOW, false);
        assert!(!meter.needs_replacement(now + WINDOW, false, 0, LIMITS));
    }

    #[test]
    fn queued_announcement_cannot_consume_a_later_ping() {
        let start = Instant::now();
        let mut meter = Meter::new(start);
        let sent = start + Duration::from_secs(1);
        meter.ping = Some(sent);
        meter.reply(start);
        assert_eq!(meter.ping, Some(sent));
        assert_eq!(meter.delay(), None);
        meter.reply(sent + Duration::from_millis(75));
        assert_eq!(meter.delay(), Some(75));
    }

    #[test]
    fn unsuitable_handshake_keeps_the_target_and_tries_another_source() {
        let now = Instant::now();
        let addr = |port| SocketAddr::from(([127, 0, 0, 1], port));
        let (old, wrong, good) = (addr(1), addr(2), addr(3));
        let mut swap = Swap {
            pending: Some((old, now, wrong)),
            expires: Some(now + WINDOW),
            ..Swap::default()
        };
        swap.retry(now);
        assert_eq!(swap.waiting.pop_front(), Some((old, now)));
        assert!(swap.pending.is_none());
        let mut first = Candidate::new(wrong, true, now);
        first.next_try = now + RETRY_FIRST;
        let mut rejected = Candidate::new(addr(4), true, now);
        rejected.dropped = true;
        let pool = [
            Candidate::new(addr(5), false, now),
            rejected,
            first,
            Candidate::new(good, true, now),
        ];
        assert_eq!(swap.candidate(&pool, true, now + RETRY_FIRST, |_| true), Some(good));
        swap.pending = Some((old, now, good));
        swap.swapped(old, now);
        assert_eq!(swap.candidate(&[Candidate::new(old, true, now)], true, now + RETRY_FIRST, |_| true), None);
        assert!(swap.pending.is_none());
        assert!(swap.waiting.is_empty());
    }

    #[test]
    fn expired_swap_does_not_start_a_new_handshake() {
        let now = Instant::now();
        let old = SocketAddr::from(([127, 0, 0, 1], 1));
        let mut swap = Swap {
            pending: Some((old, now, SocketAddr::from(([127, 0, 0, 1], 2)))),
            expires: Some(now + WINDOW),
            ..Swap::default()
        };
        swap.retry(now + WINDOW);
        assert!(swap.pending.is_none());
        assert!(swap.waiting.is_empty());
    }

    #[test]
    fn require_a_full_window_and_persistent_download_demand() {
        let start = Instant::now();
        let mut meter = Meter::new(start);
        for t in 1..=60 {
            let now = start + Duration::from_secs(t);
            meter.observe(now, t > 21);
            if t < 60 {
                assert_eq!(meter.reason(now, true, 0, LIMITS), "sampling");
            }
        }
        let now = start + WINDOW;
        assert_eq!(meter.reason(now, true, 0, LIMITS), "active");
        let then = now + Duration::from_secs(1);
        meter.observe(then, true);
        assert_eq!(meter.reason(then, true, 0, LIMITS), "rate");
        assert!(meter.needs_replacement(then, true, 0, LIMITS));
        assert_eq!(meter.reason(then, true, 32 * 1024, LIMITS), "active");
        assert_eq!(meter.reason(then, false, 0, LIMITS), "idle");
        assert_eq!(meter.reason(then + WINDOW, true, 0, LIMITS), "sampling");
    }

    #[test]
    fn no_download_and_an_isolated_latency_spike_do_not_trigger_replacement() {
        let start = Instant::now();
        let mut meter = Meter::new(start);
        for i in 1..=6 {
            let now = start + PING_EVERY * i;
            meter.ping = Some(now);
            meter.reply(now + Duration::from_millis(if i == 1 { 800 } else { 180 }));
        }
        let now = start + WINDOW + Duration::from_secs(1);
        meter.observe(now, false);
        assert_eq!(meter.delay(), Some(180));
        assert_eq!(meter.reason(now, false, 0, LIMITS), "idle");
        assert_eq!(
            meter.reason(
                now,
                false,
                0,
                Limits {
                    delay: 100,
                    ..LIMITS
                }
            ),
            "delay"
        );
        meter.observe(now + WINDOW, false);
        assert_eq!(meter.reason(now + WINDOW, false, 0, LIMITS), "idle");
        assert_eq!(meter.delay(), None);
    }
}
