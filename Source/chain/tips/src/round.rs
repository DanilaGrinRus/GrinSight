//! Asking every source of a list at once.
//!
//! Each source is asked on a thread of its own, so that a slow one holds
//! nobody up and finding a name's address - which the system does in its
//! own time - is waited for no longer than the caller chooses. What comes
//! back is handed over as it comes, with the place of the source in the
//! list; what it means is for the caller to work out.

use crate::ask::{Answer, Asker, Failure};
use crate::source::Source;
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

// System DNS may outlive a survey. Count workers across generations and
// route changes. A dropped receiver must not release a still-busy slot.
const WORKERS: usize = 24;
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

struct Slot(&'static AtomicUsize);

impl Slot {
    fn acquire(active: &'static AtomicUsize) -> Option<Self> {
        active.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < WORKERS).then(|| n.saturating_add(1))
        }).ok().map(|_| Self(active))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// One asking of a whole list.
pub struct Round {
    told: Receiver<(usize, Result<Answer, Failure>)>,
    waiting: usize,
}

impl Round {
    /// Start a bounded round. Time spent resolving names comes out of
    /// the same budget. Each skipped source also gets one outcome.
    pub fn start(asker: &Asker, sources: &[Source], limit: Duration) -> Round {
        let (tell, told) = channel();
        let started = Instant::now();
        for (index, source) in sources.iter().enumerate() {
            let Some(slot) = Slot::acquire(&ACTIVE) else {
                let _ = tell.send((index, Err(Failure::Late)));
                continue;
            };
            let source = source.clone();
            let sender = tell.clone();
            let asker = asker.clone();
            let task = thread::Builder::new().name("grinsight-tip".into()).spawn(move || {
                let _slot = slot;
                let result = if started.elapsed() >= limit {
                    Err(Failure::Late)
                } else {
                    let addresses = asker.local_addresses(&source);
                    let left = limit.saturating_sub(started.elapsed());
                    if left.is_zero() {
                        Err(Failure::Late)
                    } else {
                        asker.ask_at(&source, &addresses, left)
                    }
                };
                let _ = sender.send((index, result));
            });
            if task.is_err() {
                let _ = tell.send((index, Err(Failure::Connect)));
            }
        }
        Round {
            told,
            waiting: sources.len(),
        }
    }

    /// How many sources have not been heard of yet.
    pub fn waiting(&self) -> usize {
        self.waiting
    }

    /// The next source to be heard of and what it gave, waiting no longer
    /// than `wait`. Nothing if none was heard of in that time or none is
    /// left.
    pub fn next(&mut self, wait: Duration) -> Option<(usize, Result<Answer, Failure>)> {
        if self.waiting == 0 {
            return None;
        }
        let heard = self.told.recv_timeout(wait).ok()?;
        self.waiting = self.waiting.saturating_sub(1);
        Some(heard)
    }
}

#[test]
fn exhausted_slots_are_reusable_only_after_worker_exit() {
    static TEST: AtomicUsize = AtomicUsize::new(0);
    let mut slots: Vec<_> = (0..WORKERS).filter_map(|_| Slot::acquire(&TEST)).collect();
    assert_eq!(slots.len(), WORKERS);
    assert!(Slot::acquire(&TEST).is_none());
    slots.pop();
    assert!(Slot::acquire(&TEST).is_some());
    drop(slots);
    assert_eq!(TEST.load(Ordering::Relaxed), 0);
}
