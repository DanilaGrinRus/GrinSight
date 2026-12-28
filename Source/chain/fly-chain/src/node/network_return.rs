//! Android CoreService owns the private working directory inherited by the
//! chain worker. iOS embeds the worker and uses an in-memory generation.
//! A newer marker retries discovery on the existing route.
use super::{Candidate, Names, Try, RETRY_FIRST};
use std::sync::Arc;
use std::time::Instant;
use std::net::SocketAddr;
#[cfg(target_os = "android")]
type Stamp = std::time::SystemTime;
#[cfg(target_os = "ios")]
type Stamp = u64;
#[cfg(any(target_os = "android", target_os = "ios"))]
use std::time::Duration;

#[cfg(target_os = "ios")]
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Signal a newly usable iOS path or a foreground return. No route changes.
#[cfg(target_os = "ios")]
pub fn ios_network_ready() {
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(target_os = "ios")]
fn stamp() -> Option<Stamp> {
    Some(GENERATION.load(std::sync::atomic::Ordering::Relaxed))
}

#[cfg(target_os = "android")]
fn stamp() -> Option<Stamp> {
    let meta = std::fs::symlink_metadata("chain-network-ready").ok()?;
    meta.is_file().then(|| meta.modified().ok()).flatten()
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub(super) struct NetworkReturn {
    seen: Option<Stamp>,
    check_after: Instant,
    pub(super) probe: Probe,
}

/// Probe one other named peer after an interface change. Do not clear
/// sessions on the marker alone, since most changes leave TCP working.
#[derive(Default)]
pub(super) struct Probe {
    after: Option<(Instant, u64)>,
    dialing: Option<(SocketAddr, u64)>,
}

impl Probe {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub(super) fn due(&self, now: Instant) -> bool {
        self.after.is_some_and(|(after, _)| now >= after) && self.dialing.is_none()
    }

    pub(super) fn arm(&mut self, now: Instant, heard: u64) {
        self.after = Some((super::later(now, RETRY_FIRST), heard));
    }

    pub(super) fn start(&mut self, now: Instant, last_reply: Option<u64>, candidate: Option<SocketAddr>) -> Option<SocketAddr> {
        let (after, marker) = self.after?;
        if last_reply.is_none_or(|stamp| stamp > marker) || now >= super::later(after, super::REQUEST_TIMEOUT) {
            self.after = None;
            return None;
        }
        if now < after || self.dialing.is_some() { return None; }
        let addr = candidate?;
        self.after = None;
        self.dialing = Some((addr, marker));
        Some(addr)
    }

    pub(super) fn finish(&mut self, addr: SocketAddr) -> Option<u64> {
        let (expected, marker) = self.dialing?;
        if expected != addr { return None; }
        self.dialing = None;
        Some(marker)
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
impl NetworkReturn {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            seen: stamp(),
            check_after: now,
            probe: Probe::default(),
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

#[cfg(all(target_os = "ios", test))]
#[test]
fn ios_path_changes_coalesce_and_reach_each_reader() {
    let now = Instant::now();
    let mut first = NetworkReturn::new(now);
    let mut second = NetworkReturn::new(now);
    ios_network_ready();
    ios_network_ready();
    assert!(first.changed(now));
    assert!(second.changed(now));
    assert!(!first.changed(now));
    ios_network_ready();
    assert!(!first.changed(now));
    assert!(first.changed(super::later(now, RETRY_FIRST)));
}

pub(super) fn retry(names: &mut Names, pool: &mut [Candidate], now: Instant) {
    // The OS resolver can still be waiting on the previous interface.
    // Invalidate that batch even when there are enough live peers for now.
    if names.pending != 0 {
        names.dns_origin = Arc::new(());
        names.pending = 0;
    }
    names.operator_answers.clear();
    names.early_list_sent = false;
    names.refresh_due = true;
    names.delay = RETRY_FIRST;
    names.retry_at = now;
    for peer in pool
        .iter_mut()
        .filter(|p| !p.dropped && p.state == Try::Idle)
    {
        peer.next_try = peer.claim.paused_until(now).unwrap_or(now);
        peer.wait = RETRY_FIRST;
    }
}

#[cfg(test)]
#[test]
fn replacement_requires_silence_and_only_one_new_handshake() {
    let mut probe = Probe::default();
    let now = Instant::now();
    let due = now + RETRY_FIRST;
    let addr = SocketAddr::from(([127, 0, 0, 1], 3414));
    probe.arm(now, 42);
    assert!(probe.start(now, Some(42), Some(addr)).is_none());
    assert!(probe.start(due, Some(43), Some(addr)).is_none());
    assert!(probe.start(due, Some(42), Some(addr)).is_none());
    probe.arm(now, 43);
    assert!(probe.start(due, Some(43), None).is_none());
    assert_eq!(probe.start(due, Some(43), Some(addr)), Some(addr));
    assert!(probe.start(due, Some(43), Some(addr)).is_none());
    assert_eq!(probe.finish(addr), Some(43));
    assert!(probe.finish(addr).is_none());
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
