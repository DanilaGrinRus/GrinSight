//! One bounded nonblocking time round per chain. Never select a chain here.
use crate::net::Route;
use fly_chain_tips::{ask::clock, nts, time::{confirm_operators, Stamp, Time, Unconfirmed}, Asker, Source};
use std::{
    sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc},
    thread,
    time::{Duration, Instant},
};

// Identifiers are operators, not individual connections. In particular the
// Cloudflare NTS server and web site together still cast only one vote.
const NTS: [(usize, &str); 4] = [
    (0, "time.cloudflare.com"),
    (1, "nts.netnod.se"),
    (2, "ptbtime1.ptb.de"),
    (3, "ntppool1.time.nl"),
];
const WEB: [(usize, &str); 4] = [
    (0, "www.cloudflare.com"),
    (4, "www.google.com"),
    (5, "www.apple.com"),
    (6, "www.microsoft.com"),
];

struct Batch {
    deadline: Instant,
    web: bool,
    // Speculative until the first ordinary poll after local replay.
    startup: bool,
    answers: mpsc::Receiver<Stamp>,
}

/// Whether the web has to be asked too: one answer proves nothing, and with a
/// wrong clock two are not enough either (ADR-093).
fn too_few(samples: &[Stamp], now: Instant, wall: u64) -> bool {
    samples.len() < 2 || confirm_operators(samples, now, wall, 0) == Err(Unconfirmed::Clock)
}

/// The time asked once, for the first download, which has no tip to accept
/// yet; nothing if it was stopped or could not ask.
pub(crate) fn ask_once(route: &Route, stop: &AtomicBool) -> Option<Result<Time, Unconfirmed>> {
    let mut clock = Clock::default();
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(60) && !stop.load(Ordering::Relaxed) {
        if route.prepare_peers() {
            let (now, wall) = (Instant::now(), crate::node::clock_ms());
            if let Some(stamps) = clock.poll(route, now, wall) {
                return Some(confirm_operators(&stamps, Instant::now(), crate::node::clock_ms(), 0));
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    None
}

#[derive(Default)]
pub(crate) struct Clock {
    next: Option<Instant>,
    failures: u32,
    batch: Option<Batch>,
    samples: Vec<Stamp>,
    workers: Arc<()>,
    pub(crate) attempted: bool,
    pub(crate) nts_count: usize,
    pub(crate) web_count: usize,
    pub(crate) tried: bool,
}

impl Clock {
    fn start(&mut self, route: &Route, now: Instant, web: bool) {
        let budget = Duration::from_secs(if !web {
            6
        } else if route.is_tor() {
            22
        } else {
            9
        });
        let Some(deadline) = now.checked_add(budget) else {
            return;
        };
        let (tx, answers) = mpsc::sync_channel(4);
        self.batch = Some(Batch {
            deadline,
            web,
            startup: false,
            answers,
        });
        let client = if web {
            let Ok(asker) = Asker::new() else { return };
            Some(route.asker(asker))
        } else {
            if route.is_tor() {
                return;
            }
            self.attempted = true;
            None
        };
        for (source, host) in if web { WEB } else { NTS } {
            // Bound even OS resolver calls that outlive an expired round.
            if Arc::strong_count(&self.workers) > 8 {
                break;
            }
            let permit = Arc::clone(&self.workers);
            let sender = tx.clone();
            let asker = client.clone();
            let _ = thread::Builder::new()
                .name("grinsight-clock".into())
                .spawn(move || {
                    let _permit = permit;
                    let sent = Instant::now();
                    let Some(left) = deadline.checked_duration_since(sent) else {
                        return;
                    };
                    let date = match asker {
                        Some(client) => {
                            clock::sample(&client, &Source::listed("", None, host), left)
                        }
                        None => nts::sample(host, left),
                    };
                    let got = Instant::now();
                    if let Ok(date) = date {
                        if got <= deadline {
                            let _ = sender.try_send(Stamp {
                                source,
                                date,
                                sent,
                                got,
                            });
                        }
                    }
                });
        }
    }
    /// Overlap only the first request with replay. Do not consume any
    /// answers or start the fallback until the normal acceptance loop.
    pub(crate) fn prefetch(&mut self, route: &Route, now: Instant) {
        #[cfg(feature = "test-net")]
        if matches!(route, Route::Loopback) {
            return;
        }
        if self.batch.is_none() && self.next.is_none() && route.prepare_peers() {
            self.start(route, now, route.is_tor());
            if let Some(batch) = &mut self.batch {
                batch.startup = true;
            }
        }
    }

    pub(crate) fn interrupt(&mut self, now: Instant) {
        if let Some(batch) = self.batch.take() {
            self.samples.clear();
            if !batch.startup {
                self.retry(now);
            }
        }
    }

    fn retry(&mut self, now: Instant) {
        let delay = 30u64.saturating_mul(1u64 << self.failures.min(3));
        self.failures = self.failures.saturating_add(1);
        self.next = now.checked_add(Duration::from_secs(delay));
    }

    pub(crate) fn reset(&mut self) {
        self.batch = None;
        self.samples.clear();
        self.next = None;
        self.tried = false;
    }

    fn resume_after_replay(&mut self, now: Instant) {
        if let Some(batch) = self.batch.as_mut().filter(|b| b.startup) {
            // Replay can outlast the entire request. Never use old replies
            // or charge startup work against the ordinary retry budget.
            if now >= batch.deadline {
                self.batch = None;
            } else {
                batch.startup = false;
            }
        }
    }

    /// `wall` is the computer's clock at `now`, in milliseconds.
    pub(crate) fn poll(&mut self, route: &Route, now: Instant, wall: u64) -> Option<Vec<Stamp>> {
        self.resume_after_replay(now);
        if self.batch.is_none() {
            if self.next.is_some_and(|next| now < next) {
                return None;
            }
            self.attempted = false;
            self.nts_count = 0;
            self.web_count = 0;
            self.start(route, now, route.is_tor());
        }
        let batch = self.batch.as_ref()?;
        loop {
            match batch.answers.try_recv() {
                Ok(stamp) => self.samples.push(stamp),
                Err(mpsc::TryRecvError::Empty) if now < batch.deadline => return None,
                Err(_) => break,
            }
        }
        let batch = self.batch.take()?;
        if !batch.web {
            self.nts_count = self.samples.len();
            if too_few(&self.samples, now, wall) {
                self.start(route, now, true);
                return None;
            }
        } else {
            self.web_count = self.samples.len().saturating_sub(self.nts_count);
        }
        self.tried = true;
        self.retry(now);
        Some(std::mem::take(&mut self.samples))
    }
    pub(crate) fn confirmed(&mut self, now: Instant) {
        self.failures = 0;
        self.next = now.checked_add(Duration::from_secs(5 * 3600));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // An in-memory first batch. No OS lookups or network workers.
    fn staged(now: Instant) -> (Clock, mpsc::SyncSender<Stamp>) {
        let (send, answers) = mpsc::sync_channel(4);
        let batch = Batch {
            deadline: now + Duration::from_secs(6),
            web: false,
            startup: true,
            answers,
        };
        (Clock { batch: Some(batch), ..Clock::default() }, send)
    }

    #[test]
    fn startup_clock_keeps_all_answers_for_normal_poll() -> Result<(), Box<dyn std::error::Error>> {
        let now = Instant::now();
        let (mut clock, send) = staged(now);
        let stamp = Stamp { source: 0, date: 100, sent: now, got: now };
        send.try_send(stamp)?;
        send.try_send(Stamp { source: 1, ..stamp })?;
        clock.prefetch(&Route::Native, now);
        assert!(clock.samples.is_empty() && !clock.tried);
        // A possible late disagreement still matters.
        let resumed = now + Duration::from_millis(5100);
        assert!(clock.poll(&Route::Native, resumed, 105_100).is_none());
        send.try_send(Stamp { source: 2, date: 999, ..stamp })?;
        drop(send);
        let answers = clock.poll(&Route::Native, resumed, 105_100).ok_or("missing samples")?;
        assert_eq!(answers.len(), 3);
        assert_eq!((clock.nts_count, clock.web_count), (3, 0));
        assert_eq!(
            fly_chain_tips::time::confirm_operators(&answers, resumed, 105_100, 0),
            Err(fly_chain_tips::time::Unconfirmed::Disagree),
        );
        Ok(())
    }

    #[test]
    fn two_answers_are_enough_only_for_a_clock_that_is_right() {
        let now = Instant::now();
        let stamp = |source| Stamp { source, date: 100_000, sent: now, got: now };
        let (right, wrong) = (100_000_000, 100_000_000 + 3 * 3_600_000);
        assert!(too_few(&[stamp(0)], now, right));
        assert!(!too_few(&[stamp(0), stamp(1)], now, right));
        assert!(too_few(&[stamp(0), stamp(1)], now, wrong));
        assert!(!too_few(&[stamp(0), stamp(1), stamp(2)], now, wrong));
    }

    #[test]
    fn startup_clock_discards_expired_or_interrupted_prefetch_without_backoff() {
        let now = Instant::now();
        let (mut clock, send) = staged(now);
        clock.resume_after_replay(now + Duration::from_secs(6));
        assert!(clock.batch.is_none() && clock.next.is_none() && !clock.tried);
        assert!(send.try_send(Stamp { source: 0, date: 100, sent: now, got: now }).is_err());
        let (mut clock, _send) = staged(now);
        clock.interrupt(now);
        assert!(clock.batch.is_none() && clock.next.is_none() && !clock.tried);

        // Once polling starts the regular interruption policy still applies.
        let (mut clock, _send) = staged(now);
        assert!(clock.poll(&Route::Native, now, 100_000).is_none());
        clock.interrupt(now);
        clock.prefetch(&Route::Native, now);
        assert!(clock.batch.is_none());
        assert_eq!(clock.next, now.checked_add(Duration::from_secs(30)));
    }

    #[cfg(feature = "test-net")]
    #[test]
    fn startup_clock_skips_loopback() {
        let mut clock = Clock::default();
        clock.prefetch(&Route::Loopback, Instant::now());
        assert!(clock.batch.is_none() && !clock.attempted);
    }
}
