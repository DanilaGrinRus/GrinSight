//! Resolve independent seeds concurrently. An OS lookup cannot be cancelled,
//! so account for workers across Android network changes and chain restarts.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

const PER_ROUND: usize = 8;
// Leave two slots for a new interface while the old round drains.
const TOTAL: usize = PER_ROUND + 2;
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

struct Slot(&'static AtomicUsize);

impl Slot {
    fn take(active: &'static AtomicUsize) -> Option<Self> {
        active
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < TOTAL).then(|| n.saturating_add(1))
            })
            .ok()
            .map(|_| Self(active))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) fn start(
    names: Vec<String>,
    visit: impl Fn(&str) -> bool + Send + Sync + 'static,
) -> bool {
    start_with(&ACTIVE, names, visit)
}

fn start_with(
    active: &'static AtomicUsize,
    names: Vec<String>,
    visit: impl Fn(&str) -> bool + Send + Sync + 'static,
) -> bool {
    let names = Arc::new(names);
    let next = Arc::new(AtomicUsize::new(0));
    let visit = Arc::new(visit);
    let mut started = false;
    for _ in 0..names.len().min(PER_ROUND) {
        let Some(slot) = Slot::take(active) else {
            break;
        };
        let names = names.clone();
        let next = next.clone();
        let visit = visit.clone();
        let result = thread::Builder::new()
            .name("fly-chain-names".into())
            .spawn(move || {
                let _slot = slot;
                while let Some(name) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if !visit(name) {
                        break;
                    }
                }
            });
        if result.is_err() {
            break;
        }
        started = true;
    }
    // A single successful worker can drain every name. When none started,
    // let Names retry later instead of awaiting replies that cannot arrive.
    started
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Mutex};
    use std::time::Duration;

    #[test]
    fn a_slow_first_seed_does_not_block_the_rest_in_a_partial_pool() {
        static BUSY: AtomicUsize = AtomicUsize::new(TOTAL - 2);
        let (release, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        let (tx, rx) = mpsc::channel();
        let names = (0..32).map(|i| i.to_string()).collect();
        assert!(start_with(&BUSY, names, move |name| {
            if name == "0" {
                wait.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            }
            tx.send(name.parse::<usize>().unwrap()).is_ok()
        }));
        let mut seen: Vec<_> = (1..32)
            .map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect();
        seen.sort_unstable();
        assert_eq!(seen, (1..32).collect::<Vec<_>>());
        release.send(()).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), 0);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        assert_eq!(BUSY.load(Ordering::Relaxed), TOTAL - 2);
    }

    #[test]
    fn full_pool_requests_retry_instead_of_stranding_pending_names() {
        static BUSY: AtomicUsize = AtomicUsize::new(TOTAL);
        assert!(!start_with(
            &BUSY,
            vec!["seed.example".into()],
            |_| unreachable!()
        ));
    }
}
