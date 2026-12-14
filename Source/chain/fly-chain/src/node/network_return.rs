//! Android CoreService owns the private working directory inherited by the
//! chain worker. A newer marker retries discovery on the existing route.
use super::{Candidate, Names, Try, RETRY_FIRST};
use std::sync::Arc;
use std::time::Instant;
#[cfg(target_os = "android")]
use std::time::{Duration, SystemTime};

#[cfg(target_os = "android")]
fn stamp() -> Option<SystemTime> {
    let meta = std::fs::symlink_metadata("chain-network-ready").ok()?;
    meta.is_file().then(|| meta.modified().ok()).flatten()
}

#[cfg(target_os = "android")]
pub(super) struct NetworkReturn {
    seen: Option<SystemTime>,
    check_after: Instant,
}

#[cfg(target_os = "android")]
impl NetworkReturn {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            seen: stamp(),
            check_after: now,
        }
    }

    pub(super) fn changed(&mut self, now: Instant) -> bool {
        if now < self.check_after {
            return false;
        }
        self.check_after = super::later(now, Duration::from_secs(1));
        let Some(current) = stamp() else { return false };
        if self.seen == Some(current) {
            return false;
        }
        self.seen = Some(current);
        self.check_after = super::later(now, RETRY_FIRST);
        true
    }
}

pub(super) fn retry(names: &mut Names, pool: &mut [Candidate], now: Instant) {
    // The OS resolver can still be waiting on the previous interface.
    // Invalidate that batch even when there are enough live peers for now.
    if names.pending != 0 {
        names.dns_origin = Arc::new(());
        names.pending = 0;
    }
    names.refresh_due = true;
    names.delay = RETRY_FIRST;
    names.retry_at = now;
    for peer in pool
        .iter_mut()
        .filter(|p| !p.dropped && p.state == Try::Idle)
    {
        peer.next_try = now;
        peer.wait = RETRY_FIRST;
    }
}

#[cfg(test)]
#[test]
fn healthy_cache_still_gets_one_refresh_per_network_and_retries_a_full_pool() {
    let now = Instant::now();
    let mut names = Names::new(vec!["seed.example".into()], Some(3414), now);
    let mut pool = Vec::new();
    names.lookup_if_needed(now, true, |_, _, _| false);
    assert_eq!(names.pending, 0);
    names.lookup_if_needed(now, true, |_, _, _| unreachable!());
    let retry_at = now + RETRY_FIRST;
    names.lookup_if_needed(retry_at, true, |_, _, _| true);
    assert_eq!(names.pending, 1);
    let token = names.dns_origin.clone();
    names.answered(&token, Vec::new(), &mut pool, retry_at);
    let later = retry_at + super::RETRY_MAX;
    names.lookup_if_needed(later, true, |_, _, _| unreachable!());
    retry(&mut names, &mut pool, later);
    names.lookup_if_needed(later, true, |_, _, _| true);
    assert_eq!(names.pending, 1);
    assert!(!Arc::ptr_eq(&token, &names.dns_origin));
}

#[cfg(test)]
#[test]
fn returning_network_restarts_dns_but_keeps_peer_sessions_and_exclusions() {
    let now = Instant::now();
    let mut names = Names::new(vec!["localhost".into()], Some(3414), now);
    names.lookup_if_needed(now, false, |_, _, _| true);
    let old_dns = names.dns_origin.clone();
    let peers = names.origin.clone();
    names.retry_at = now + super::RETRY_MAX;
    names.delay = super::RETRY_MAX;
    let mut pool = Vec::new();
    for (port, state, dropped) in [
        (1, Try::Idle, false),
        (2, Try::Pending, false),
        (3, Try::Idle, true),
        (4, Try::Connected, false),
    ] {
        let mut peer = Candidate::new(([127, 0, 0, 1], port).into(), false, now);
        peer.state = state;
        peer.dropped = dropped;
        peer.wait = super::RETRY_MAX;
        peer.next_try = now + peer.wait;
        pool.push(peer);
    }
    retry(&mut names, &mut pool, now);
    assert_eq!(names.retry_at, now);
    assert_eq!(names.delay, RETRY_FIRST);
    assert!(Arc::ptr_eq(&peers, &names.origin));
    assert_eq!(names.pending, 0);
    assert!(!Arc::ptr_eq(&old_dns, &names.dns_origin));
    names.lookup_if_needed(now, false, |_, _, _| true);
    names.answered(&old_dns, vec![([127, 0, 0, 1], 5).into()], &mut pool, now);
    assert_eq!(pool.len(), 4);
    assert_eq!(names.pending, 1);
    assert_eq!(pool.iter().filter(|p| p.next_try == now).count(), 1);
    assert!(pool
        .iter()
        .any(|p| p.addr.port() == 1 && p.wait == RETRY_FIRST));
    assert!(pool.iter().any(|p| p.addr.port() == 3 && p.dropped));
    let fresh_dns = names.dns_origin.clone();
    names.answered(&fresh_dns, vec![([127, 0, 0, 1], 6).into()], &mut pool, now);
    assert_eq!(names.pending, 0);
    assert_eq!(pool.len(), 5);
    assert_eq!(pool[4].addr.port(), 6);
}
