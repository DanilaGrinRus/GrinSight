//! User-requested peer review. Measurements belong to a single connection,
//! never to an IP across reconnections. No new route or source of addresses.
use super::*;
use serde_json::{json, Value};
use std::collections::VecDeque;

const WINDOW: Duration = Duration::from_secs(60);

pub(super) struct Meter {
    since: Instant,
    pub(super) ping: Option<Instant>,
    responses: VecDeque<(Instant, u64)>,
    active: VecDeque<Instant>,
    sample: Instant,
}

impl Meter {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            since: now,
            ping: None,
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
                self.responses.push_back((now, elapsed.as_millis() as u64));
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

    fn delay(&self) -> Option<u64> {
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
        if downloading && self.active.len() >= 40 && rate < limits.kib * 1024 {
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

#[derive(Default)]
pub(super) struct Swap {
    waiting: VecDeque<(SocketAddr, Instant)>,
    pending: Option<(SocketAddr, Instant, SocketAddr)>,
    limits: Limits,
    requested: usize,
    pub(super) done: usize,
}

impl Link {
    fn rates(&self, now: Instant) -> (u64, u64, u64, u64, u64) {
        let secs = now
            .saturating_duration_since(self.meter.since)
            .as_secs()
            .clamp(1, 60);
        let tracker = self.peer.tracker();
        let down = tracker.received_bytes.read().bytes_per_min();
        let up = tracker.sent_bytes.read().bytes_per_min();
        (down / secs, up / secs, down, up, secs)
    }
}

impl Node {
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
            || self
                .rolling
                .as_ref()
                .is_some_and(|r| r.outstanding(addr) > 0)
    }

    pub(super) fn observe_peers(&mut self, now: Instant) {
        for i in 0..self.links.len() {
            let active = self.downloading(self.links[i].addr);
            self.links[i].meter.observe(now, active);
        }
        if let Some((_, _, addr)) = self.peer_swap.pending {
            if self
                .candidates
                .iter()
                .any(|c| c.addr == addr && c.state == Try::Pending && !c.dropped)
            {
                return;
            }
            self.peer_swap.pending = None;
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
                    && c.bulk_only == link.bulk_only
            })
            .map(|c| c.addr)
        else {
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
        pibd: bool,
        bulk: bool,
        now: Instant,
    ) -> Option<SocketAddr> {
        let (old, since, expected) = self.peer_swap.pending?;
        if new != expected {
            return None;
        }
        self.peer_swap.pending = None;
        let link = self
            .links
            .iter()
            .find(|l| l.addr == old && l.meter.since == since)?;
        if bulk != link.bulk_only
            || (link.pibd && !pibd)
            || work < link.work
            || work < self.our_work()
            || self.fork_probe.is_some()
            || self.transfer_run.is_some()
            || !self.outbox.is_empty()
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
        let mut waiting = VecDeque::new();
        let mut rows = Vec::new();
        for (index, link) in self.links.iter().enumerate() {
            if !link.peer.is_connected() {
                continue;
            }
            let (down, up, received, sent, seconds) = link.rates(now);
            let active = self.downloading(link.addr);
            let state = link.meter.reason(now, active, down, limits);
            if matches!(state, "rate" | "delay") {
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
            rows.push(json!({"address":if reveal {link.addr.to_string()} else {format!("#{}",index+1)},
                "received":received,"sent":sent,"window":seconds,
                "down":down,"up":up,"delay":link.meter.delay(),"height":link.height,
                "age":now.saturating_duration_since(link.meter.since).as_secs(),"role":role,"state":state}));
        }
        // Recheck immediately before committing. The owner might have been
        // replaying blocks longer than the local wallet was willing to wait.
        if Instant::now() >= deadline {
            return Err(crate::feed::POINT_BUSY.into());
        }
        let swap = &mut self.peer_swap;
        if replace && swap.waiting.is_empty() && swap.pending.is_none() {
            *swap = Swap {
                requested: waiting.len(),
                waiting,
                limits,
                ..Default::default()
            };
        }
        Ok(
            json!({"rows":rows,"requested":swap.requested,"done":swap.done,
            "pending":swap.waiting.len()+usize::from(swap.pending.is_some())})
            .to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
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
