//! User-requested peer review. Measurements belong to a single connection,
//! never to an IP across reconnections. Optional onion peers are scoped to this chain process.
use super::*;
use super::donors::Request;
use serde_json::{json, Value};
use std::collections::VecDeque;

const WINDOW: Duration = Duration::from_secs(60);

pub(super) struct Meter {
    pub(super) since: Instant,
    pub(super) ping: Option<Instant>,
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
    pub(super) fn reply(&mut self, now: Instant) {
        if let Some(sent) = self.ping.take() {
            let elapsed = now.saturating_duration_since(sent);
            if elapsed <= PING_EVERY {
                self.responses.push_back((now, u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)));
            }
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
        if self.responses.len() >= 4 && self.delay().is_some_and(|ms| ms > limits.delay) {
            return "delay";
        }
        // Require sustained demand, not just low traffic. Discovery, header
        // probes, quiet tip followers and local disk waits are not downloads.
        if downloading && self.active.len() >= 40 && rate < limits.kib.saturating_mul(1024) {
            return "rate";
        }
        if downloading {
            "active"
        } else {
            "idle"
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Limits {
    kib: u64,
    delay: u64,
}

impl Swap {
    // Only a category and a cause, never an address or a payment.
    pub(super) fn recovered(&mut self, work: &'static str, reason: &'static str) {
        self.recovery = Some((work, reason));
    }
}

#[derive(Default)]
pub(super) struct Swap {
    recovery: Option<(&'static str, &'static str)>,
    waiting: VecDeque<(SocketAddr, Instant)>,
    expires: Option<Instant>,
    pending: Option<(SocketAddr, Instant, SocketAddr)>,
    limits: Limits,
    requested: usize,
    pub(super) done: usize,
}

impl Link {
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
            || self.history_kernels.outstanding(addr) > 0
            || self
                .rolling
                .as_ref()
                .is_some_and(|r| r.outstanding(addr) > 0)
    }

    pub(super) fn observe_peers(&mut self, now: Instant) {
        for i in 0..self.links.len() {
            let Some(link) = self.links.get(i) else { break };
            let active = self.downloading(link.addr);
            if let Some(link) = self.links.get_mut(i) {
                link.meter.observe(now, active);
            }
        }
        if self.peer_swap.expires.is_some_and(|end| now >= end) {
            self.peer_swap.waiting.clear();
            if self.peer_swap.pending.is_none() { return; }
        }
        if let Some((_, _, addr)) = self.peer_swap.pending {
            if self
                .candidates
                .iter()
                .any(|c| c.addr == addr && c.state == Try::Pending && !c.dropped)
            {
                return;
            }
            if let Some((old, since, _)) = self.peer_swap.pending.take() {
                if !self.peer_swap.expires.is_some_and(|end| now >= end) {
                    self.peer_swap.waiting.push_back((old, since));
                }
            }
        }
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
        // One extra handshake at a time. Use the same candidate pool,
        // origin, transport, eligibility and retry times as normal dialing.
        let Some(addr) = self
            .candidates
            .iter()
            .find(|c| {
                c.state == Try::Idle
                    && !c.dropped
                    && c.next_try <= now
                    && c.onion.is_none() && c.bulk_only == link.bulk_only
            })
            .map(|c| c.addr)
        else {
            self.peer_swap.waiting.push_back((old, since));
            return;
        };
        self.peer_swap.pending = Some((old, since, addr));
        self.connect(addr);
    }

    pub(super) fn replacement_dial(&self, addr: SocketAddr) -> bool {
        self.peer_swap
            .pending
            .is_some_and(|(_, _, expected)| addr == expected)
    }

    pub(super) fn checked_swap(
        &mut self,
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
        self.peer_swap.pending = None;
        if self.peer_swap.expires.is_some_and(|end| now >= end) { return None; }
        let link = self
            .links
            .iter()
            .find(|l| l.addr == old && l.meter.since == since)?;
        let request = self.bulk_request(now);
        if bulk != link.bulk_only
            || !request.preserves(link.peer.info.capabilities, caps)
            || work < link.work
            || work < self.our_work()
            || self.fork_probe.is_some()
            || self.transfer_run.is_some()
            || self.outbox.waiting()
            || !self
                .control_links()
                .any(|l| l.addr != old && l.peer.is_connected())
        {
            return None;
        }
        let reason = link.meter.reason(
            now,
            self.downloading(old),
            link.rates(now).0,
            self.peer_swap.limits,
        );
        matches!(reason, "rate" | "delay").then_some(old)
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
        let swap = &mut self.peer_swap;
        if replace && swap.waiting.is_empty() && swap.pending.is_none() {
            *swap = Swap {
                recovery: swap.recovery,
                requested: waiting.len(),
                expires: Some(later(now, Duration::from_secs(60))),
                waiting,
                limits,
                ..Default::default()
            };
        }
        let (recovery, reason) = swap.recovery.unwrap_or(("none", "none"));
        Ok(
            json!({"work":work,"eligible":eligible,"recovery":recovery,"reason":reason,"rows":rows,"peer_discovery":discovery,"tor":self.route.is_tor(),"stem":stem,"fluff":fluff,
            "onions":configured,"onion_live":connected,"onion_rejected":rejected,"requested":swap.requested,"done":swap.done,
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
