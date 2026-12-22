//! Log sync stage timings for diagnostics. Wallet readiness is checked separately.
use super::View;
use crate::schedule::Stats;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The processor time of this process, where the system says it.
fn process_cpu() -> Option<Duration> {
    #[cfg(windows)]
    {
        fly_windows_socket::process_cpu()
    }
    #[cfg(unix)]
    {
        let spent = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
        Some(Duration::new(u64::try_from(spent.tv_sec).ok()?, u32::try_from(spent.tv_nsec).ok()?))
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

fn millis(span: Duration) -> u64 {
    u64::try_from(span.as_millis()).unwrap_or(u64::MAX)
}

struct Run {
    started: Instant,
    bytes: u64,
    cpu: Option<Duration>,
    hedged: u64,
    peers: usize,
    flight_sum: u64,
    flight_looks: u64,
}

struct Stage {
    name: &'static str,
    /// The requests of this stage, where it asks by a schedule.
    stats: Option<&'static Stats>,
    run: Option<Run>,
    done: Option<Value>,
}

impl Stage {
    const fn new(name: &'static str, stats: Option<&'static Stats>) -> Self {
        Self { name, stats, run: None, done: None }
    }
}

/// What is looked at each time the node publishes its view.
pub(super) struct Look {
    pub(super) now: Instant,
    pub(super) bytes: u64,
    pub(super) peers: usize,
    /// Requests out now: pieces of the archive, bodies of blocks, rangeproofs.
    pub(super) archive: Option<usize>,
    pub(super) blocks: Option<usize>,
    pub(super) old: Option<usize>,
}

const POINT: usize = 0;
const HEADERS: usize = 1;
const ARCHIVE: usize = 2;
const CHECK: usize = 3;
const BLOCKS: usize = 4;
const OLD: usize = 5;

pub(super) struct Stages {
    origin: Instant,
    list: [Stage; 6],
    archive_open: Option<Duration>,
    journal_open: Option<Duration>,
    first_handshake: Option<Instant>,
    /// The lines for the journal, in the order they happened.
    lines: Arc<Vec<String>>,
}

impl Stages {
    /// `origin` is when the process began to open its starting point.
    pub(super) fn new(origin: Instant) -> Self {
        let mut stages = Self {
            origin,
            archive_open: None,
            journal_open: None,
            first_handshake: None,
            list: [
                Stage::new("point", None),
                Stage::new("headers", None),
                Stage::new("archive", Some(&crate::schedule::ARCHIVE)),
                Stage::new("archive_check", None),
                Stage::new("blocks", Some(&crate::schedule::BLOCKS)),
                Stage::new("old_search", Some(&crate::schedule::OLD)),
            ],
            lines: Arc::default(),
        };
        stages.begin(POINT, origin, 0, 0);
        stages
    }

    fn begin(&mut self, index: usize, now: Instant, bytes: u64, peers: usize) {
        let origin = self.origin;
        let Some(stage) = self.list.get_mut(index) else { return };
        if stage.run.is_some() || stage.done.is_some() {
            return;
        }
        stage.run = Some(Run {
            started: now,
            bytes,
            cpu: process_cpu(),
            hedged: stage.stats.map_or(0, Stats::hedged),
            peers,
            flight_sum: 0,
            flight_looks: 0,
        });
        let line = format!("stage: name={} event=begin at_ms={}", stage.name, millis(now.saturating_duration_since(origin)));
        Arc::make_mut(&mut self.lines).push(line);
    }

    fn end(&mut self, index: usize, now: Instant, bytes: u64, peers: usize) {
        let origin = self.origin;
        let Some(stage) = self.list.get_mut(index) else { return };
        let Some(run) = stage.run.take() else { return };
        let cpu = process_cpu().zip(run.cpu).map(|(now, then)| millis(now.saturating_sub(then)));
        // in hundredths, without floating point in the journal
        let in_flight = run.flight_sum.saturating_mul(100).checked_div(run.flight_looks)
            .map(|hundredths| (hundredths.wrapping_div(100), hundredths.wrapping_rem(100)));
        let answered = stage.stats.map(|stats| stats.answered_since(run.started));
        let hedged = stage.stats.map(|stats| stats.hedged().saturating_sub(run.hedged));
        let took = millis(now.saturating_duration_since(run.started));
        let report = json!({
            "began_ms": millis(run.started.saturating_duration_since(origin)),
            "duration_ms": took,
            "p2p_payload_bytes": bytes.saturating_sub(run.bytes),
            "cpu_ms": cpu,
            // peers whose answers were taken; for a stage without a schedule
            // of requests, the most peers connected at once
            "peers_answered": answered,
            "peers_connected_max": run.peers.max(peers),
            "in_flight_avg": in_flight.map(|(whole, part)| format!("{whole}.{part:02}")),
            "hedged": hedged,
        });
        let word = |value: Option<String>| value.unwrap_or_else(|| "-".into());
        let line = format!(
            "stage: name={} event=end at_ms={} duration_ms={took} bytes={} cpu_ms={} peers_answered={} peers_connected_max={} in_flight_avg={} hedged={}",
            stage.name,
            millis(now.saturating_duration_since(origin)),
            bytes.saturating_sub(run.bytes),
            word(cpu.map(|n| n.to_string())),
            word(answered.map(|n| n.to_string())),
            run.peers.max(peers),
            word(in_flight.map(|(whole, part)| format!("{whole}.{part:02}"))),
            word(hedged.map(|n| n.to_string())),
        );
        stage.done = Some(report);
        Arc::make_mut(&mut self.lines).push(line);
    }

    fn sample(&mut self, index: usize, peers: usize, in_flight: Option<usize>) {
        let Some(run) = self.list.get_mut(index).and_then(|stage| stage.run.as_mut()) else { return };
        run.peers = run.peers.max(peers);
        if let Some(out) = in_flight {
            run.flight_sum = run.flight_sum.saturating_add(u64::try_from(out).unwrap_or(u64::MAX));
            run.flight_looks = run.flight_looks.saturating_add(1);
        }
    }

    /// The starting point is open and the node begins to talk to the network.
    pub(super) fn point_opened(&mut self, now: Instant) {
        self.end(POINT, now, 0, 0);
        self.begin(HEADERS, now, 0, 0);
    }

    /// The wallet began to ask for its old outputs, or was answered the last.
    pub(super) fn old_search(&mut self, active: bool, look: &Look) {
        if active {
            self.begin(OLD, look.now, look.bytes, look.peers);
        } else {
            self.end(OLD, look.now, look.bytes, look.peers);
        }
    }

    pub(super) fn observe(&mut self, view: &View, look: &Look) {
        let (now, bytes, peers) = (look.now, look.bytes, look.peers);
        self.sample(HEADERS, peers, None);
        self.sample(ARCHIVE, peers, look.archive);
        self.sample(CHECK, peers, None);
        self.sample(BLOCKS, peers, look.blocks);
        self.sample(OLD, peers, look.old);
        if view.caught_up {
            self.end(HEADERS, now, bytes, peers);
        }
        let state = view.state.as_ref();
        let has_blocks = view.blocks.is_some();
        if state.is_some_and(|s| !s.complete && s.done < s.segments) {
            self.begin(ARCHIVE, now, bytes, peers);
        }
        // every piece is here: what is left of the archive is its check
        if state.is_some_and(|s| s.segments > 0 && s.done >= s.segments) || has_blocks {
            let fetched = self.list.get(ARCHIVE).is_some_and(|stage| stage.run.is_some());
            self.end(ARCHIVE, now, bytes, peers);
            if fetched && !has_blocks && state.is_some_and(|s| !s.complete) {
                self.begin(CHECK, now, bytes, peers);
            }
        }
        if state.is_some_and(|s| s.complete) || has_blocks {
            self.end(CHECK, now, bytes, peers);
        }
        if let Some(blocks) = view.blocks.as_ref() {
            if blocks.at_tip {
                // a chain already at the tip when its blocks open has no catching up to measure
                self.end(BLOCKS, now, bytes, peers);
            } else {
                self.begin(BLOCKS, now, bytes, peers);
            }
        }
    }

    /// Whether the search for old outputs is being measured now.
    pub(super) fn old_running(&self) -> bool {
        self.list.get(OLD).is_some_and(|stage| stage.run.is_some())
    }

    pub(super) fn lines(&self) -> Arc<Vec<String>> {
        self.lines.clone()
    }

    pub(super) fn local_replay(&mut self, start: Instant, archive: Instant, journal: Instant) {
        self.archive_open = Some(archive.saturating_duration_since(start));
        self.journal_open = Some(journal.saturating_duration_since(archive));
    }

    /// Diagnostic only. The ordinary peer phase records admission by the node.
    pub(super) fn handshake(&mut self, finished: Instant) {
        self.first_handshake = Some(self.first_handshake.map_or(finished, |old| old.min(finished)));
    }

    pub(super) fn report(&self) -> Value {
        let mut report = serde_json::Map::new();
        for stage in &self.list {
            let state = match (&stage.done, &stage.run) {
                (Some(done), _) => done.clone(),
                (None, Some(run)) => json!({"began_ms": millis(run.started.saturating_duration_since(self.origin)), "running": true}),
                (None, None) => Value::Null,
            };
            report.insert(stage.name.to_owned(), state);
        }
        report.insert("startup".into(), json!({
            "archive_ms": self.archive_open.map(millis),
            "journal_ms": self.journal_open.map(millis),
            "handshake_ms": self.first_handshake.map(|at| millis(at.saturating_duration_since(self.origin))),
        }));
        Value::Object(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{BlocksView, StateView};

    #[test]
    fn handshake_and_local_work_have_independent_clocks() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut stages = Stages::new(start);
        assert_eq!(stages.report().pointer("/startup/handshake_ms"), Some(&Value::Null));
        stages.local_replay(at(30), at(40), at(65));
        stages.handshake(at(50));
        stages.handshake(at(35));
        stages.handshake(at(66));
        assert_eq!(stages.report().get("startup"),
            Some(&json!({"archive_ms": 10, "journal_ms": 25, "handshake_ms": 35})));
    }

    fn look(now: Instant, bytes: u64, archive: Option<usize>) -> Look {
        Look { now, bytes, peers: 3, archive, blocks: None, old: None }
    }

    #[test]
    fn each_stage_is_measured_once_from_its_begin_to_its_end() {
        let origin = Instant::now();
        let mut stages = Stages::new(origin);
        let at = |ms: u64| origin + Duration::from_millis(ms);
        stages.point_opened(at(10));
        let mut view = View::default();
        stages.observe(&view, &look(at(20), 100, None));
        view.caught_up = true;
        stages.observe(&view, &look(at(30), 400, None));
        view.state = Some(StateView { segments: 4, done: 1, ..StateView::default() });
        stages.observe(&view, &look(at(40), 500, Some(2)));
        stages.observe(&view, &look(at(50), 900, Some(4)));
        view.state = Some(StateView { segments: 4, done: 4, ..StateView::default() });
        stages.observe(&view, &look(at(60), 1000, Some(0)));
        view.state = Some(StateView { segments: 4, done: 4, complete: true, ..StateView::default() });
        stages.observe(&view, &look(at(90), 1000, None));
        view.blocks = Some(BlocksView::default());
        stages.observe(&view, &look(at(100), 1100, None));
        view.blocks = Some(BlocksView { at_tip: true, ..BlocksView::default() });
        stages.observe(&view, &look(at(140), 1500, None));
        // a later change of the view opens nothing again
        view.caught_up = false;
        stages.observe(&view, &look(at(200), 9000, None));
        let report = stages.report();
        let field = |stage: &str, name: &str| report.pointer(&format!("/{stage}/{name}")).cloned();
        assert_eq!(field("point", "duration_ms"), Some(json!(10)));
        assert_eq!(field("headers", "duration_ms"), Some(json!(20)));
        assert_eq!(field("headers", "p2p_payload_bytes"), Some(json!(400)));
        assert_eq!(field("headers", "in_flight_avg"), Some(Value::Null));
        assert_eq!(field("archive", "began_ms"), Some(json!(40)));
        assert_eq!(field("archive", "duration_ms"), Some(json!(20)));
        assert_eq!(field("archive", "p2p_payload_bytes"), Some(json!(500)));
        assert_eq!(field("archive", "in_flight_avg"), Some(json!("2.00")));
        assert_eq!(field("archive_check", "duration_ms"), Some(json!(30)));
        assert_eq!(field("blocks", "duration_ms"), Some(json!(40)));
        assert_eq!(field("blocks", "peers_connected_max"), Some(json!(3)));
        assert_eq!(report.get("old_search"), Some(&Value::Null));
        stages.old_search(true, &look(at(210), 9000, None));
        assert_eq!(stages.report().pointer("/old_search/running"), Some(&json!(true)));
        stages.old_search(false, &look(at(260), 9500, None));
        assert_eq!(stages.report().pointer("/old_search/duration_ms"), Some(&json!(50)));
        assert_eq!(stages.report().pointer("/old_search/p2p_payload_bytes"), Some(&json!(500)));
        let lines = stages.lines();
        assert_eq!(lines.len(), 12);
        assert_eq!(lines.first().map(String::as_str), Some("stage: name=point event=begin at_ms=0"));
        assert!(lines.iter().any(|line| line.starts_with("stage: name=archive event=end at_ms=60 duration_ms=20 bytes=500 ")
            && line.ends_with(" in_flight_avg=2.00 hedged=0")));
    }
}
