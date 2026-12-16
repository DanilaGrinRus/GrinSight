//! One bounded nonblocking time round per chain. Never select a chain here.
use crate::net::Route;
use fly_chain_tips::{ask::clock, nts, time::Stamp, Asker, Source};
use std::{
    sync::{mpsc, Arc},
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
    answers: mpsc::Receiver<Stamp>,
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
    pub(crate) fn interrupt(&mut self, now: Instant) {
        if self.batch.take().is_some() {
            self.samples.clear();
            self.retry(now);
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
    pub(crate) fn poll(&mut self, route: &Route, now: Instant) -> Option<Vec<Stamp>> {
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
            if self.nts_count < 2 {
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
