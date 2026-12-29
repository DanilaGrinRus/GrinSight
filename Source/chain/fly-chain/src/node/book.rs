//! Disposable address and performance cache. It never contains chain decisions.
//! An advertisement alone can never create or renew a named entry.
use super::{later, unix_now, Candidate, Link, Net, Try};
use grin_core::core::hash::Hashed;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LIMIT: usize = 128; // each of the two routes
const MAX_BYTES: u64 = 64 * 1024;
const DAY: u64 = 86400;
// Previously handshaken peers can be retried as data sources only. A
// recommendation never grants a header role and never renews this horizon.
const RECOVERY: u64 = 90 * DAY;
const SAMPLE: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Default)]
struct Entry {
    seen: u64,
    data_only: bool,
    successes: u32,
    failures: u32,
    seconds: u64,
    down: u64,
    delay: u64,
}

impl Entry {
    fn fresh(self, now: u64) -> bool {
        self.seen > 0
            && self.seen <= now
            && now.saturating_sub(self.seen) < if self.data_only { DAY } else { 7 * DAY }
    }

    fn retained(self, now: u64, automatic: bool) -> bool {
        self.fresh(now)
            || (automatic && self.successes != 0 && self.seen != 0 && self.seen <= now
                && now.saturating_sub(self.seen) < RECOVERY)
    }

    fn score(self) -> i64 {
        let throughput = (self.down / 4096).min(80);
        let uptime = (self.seconds / 10).min(30);
        let latency = if self.delay == 0 {
            0
        } else {
            40u64.saturating_sub(self.delay / 25)
        };
        let positive = throughput.saturating_add(uptime).saturating_add(latency)
            .saturating_add(u64::from(self.successes.min(5)).saturating_mul(12));
        i64::try_from(positive).unwrap_or(i64::MAX)
            .saturating_sub(i64::from(self.failures.min(8)).saturating_mul(40))
    }

    fn read(row: &Value) -> Option<(SocketAddr, Self)> {
        let count = |n: usize| u32::try_from(row[n].as_u64()?).ok();
        let e = Self {
            seen: row[1].as_u64()?,
            data_only: row[2].as_bool()?,
            successes: count(3)?,
            failures: count(4)?,
            seconds: row[5].as_u64()?,
            down: row[6].as_u64()?,
            delay: row[7].as_u64()?,
        };
        if !e.data_only && e.successes == 0 {
            return None;
        }
        Some((row[0].as_str()?.parse().ok()?, e))
    }
}

pub(super) struct Book {
    file: PathBuf,
    scope: Option<Vec<u8>>,
    local: bool,
    automatic: bool,
    tor: bool,
    explicit: HashSet<SocketAddr>,
    entries: HashMap<SocketAddr, Entry>,
    dirty: bool,
    sample: Instant,
    write_after: Instant,
}

// Keep different network prefixes in the first wave. Loopback fixtures and
// deployments with only one subnet can still fill all remaining slots.
pub(super) fn prefix(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v) => IpAddr::V4((u32::from(v) & (u32::MAX << 8)).into()),
        IpAddr::V6(v) => IpAddr::V6((u128::from(v) & (u128::MAX << 80)).into()),
    }
}

impl Book {
    #[cfg(test)]
    pub(super) fn open(dir: &Path, net: Net, tor: bool, names: &[String], now: Instant) -> Self {
        Self::open_scope(dir, net, tor, names, true, now)
    }

    pub(super) fn open_scope(
        dir: &Path, net: Net, tor: bool, names: &[String], automatic: bool, now: Instant,
    ) -> Self {
        let route = if tor { "tor" } else { "direct" };
        let mut book = Self {
            file: dir.join(format!("peers-v1-{}-{route}.json", net.tag())),
            scope: serde_json::to_vec(&(net.tag(), tor, names))
                .ok().map(|bytes| bytes.hash().to_vec()),
            local: cfg!(feature = "test-net") && net == Net::Automated,
            automatic,
            tor,
            explicit: if !automatic && !tor {
                names.iter().filter_map(|name| name.parse::<SocketAddr>().ok()).collect()
            } else {
                HashSet::new()
            },
            entries: HashMap::new(),
            dirty: false,
            sample: later(now, SAMPLE),
            write_after: now,
        };
        book.load(unix_now());
        book
    }

    fn load(&mut self, now: u64) -> Option<()> {
        let meta = self.file.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_BYTES {
            return None;
        }
        let mut bytes = Vec::new();
        std::fs::File::open(&self.file)
            .ok()?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_BYTES {
            return None;
        }
        let data: Value = serde_json::from_slice(&bytes).ok()?;
        let rows = data.get("rows")?.as_array()?;
        if rows.len() > LIMIT
            || data.get("scope")? != &json!(self.scope.as_ref()?)
            || data.get("hash")? != &json!(serde_json::to_vec(rows).ok()?.hash().to_vec())
        {
            return None;
        }
        for row in rows {
            if let Some((addr, e)) = Entry::read(row) {
                if crate::bulk_peers::permitted(addr, self.local)
                    && (!e.data_only || self.automatic)
                    && e.retained(now, self.automatic) {
                    self.entries.insert(addr, e);
                }
            }
        }
        self.dirty = rows.len() != self.entries.len();
        Some(())
    }

    pub(super) fn automatic(&self) -> bool {
        self.automatic
    }

    pub(super) fn permitted(&self, addr: SocketAddr, route: &crate::net::Route) -> bool {
        self.tor == route.is_tor()
            && (!self.local || addr.ip().is_loopback())
            && crate::bulk_peers::permitted(addr, self.local)
            && route.allowed(addr.ip())
    }

    pub(super) fn filter_resolved(
        &self, addrs: Vec<SocketAddr>, route: &crate::net::Route,
    ) -> Vec<SocketAddr> {
        addrs.into_iter().filter(|&a| {
            // Only a numeric socket explicitly supplied by this user may
            // target their own private node. Never grant that exception to
            // DNS names, Tor, the persisted book, surveys or advertisements.
            self.permitted(a, route) || (matches!(route, crate::net::Route::Native)
                && self.explicit.contains(&a) && a.port() != 0
                && match a.ip() {
                    IpAddr::V4(ip) => ip.is_private() || ip.is_loopback(),
                    IpAddr::V6(ip) => ip.is_unique_local() || ip.is_loopback(),
                })
        }).collect()
    }

    pub(super) fn recovery_source(&self, addr: SocketAddr, now: u64) -> bool {
        self.automatic && self.entries.get(&addr).is_some_and(|e| {
            !e.data_only && !e.fresh(now) && e.retained(now, self.automatic)
        })
    }

    pub(super) fn warm(&self, pool: &mut Vec<Candidate>, now: Instant) {
        let wall = unix_now();
        let mut saved: Vec<_> = self.entries.iter()
            .filter(|(_, e)| e.retained(wall, self.automatic) && (!e.data_only || self.automatic))
            .collect();
        saved.sort_by_key(|(addr, e)| std::cmp::Reverse((!e.data_only, e.fresh(wall), e.score(), e.seen, **addr)));
        // No advertisements can fill the control pool. Keep room for fresh DNS.
        for (&addr, e) in saved {
            if pool.iter().any(|c| c.addr == addr) {
                continue;
            }
            if e.data_only || !e.fresh(wall) {
                super::bulk_discovery::remember(pool, addr, now);
            } else if pool.iter().filter(|c| !c.bulk_only).count() < super::MAX_CANDIDATES / 2 {
                let mut candidate = Candidate::new(addr, false, now);
                candidate.named_unix = e.seen;
                pool.push(candidate);
            }
        }
    }

    /// Give only previously successful named peers a head start. Keep a
    /// control slot free for DNS answers arriving during local verification.
    pub(super) fn restart_dials(
        &self, pool: &[Candidate], route: &crate::net::Route, now: Instant,
    ) -> Vec<SocketAddr> {
        if !self.automatic || !matches!(route, crate::net::Route::Native) {
            return Vec::new();
        }
        let wall = unix_now();
        self.select(pool, now, false, super::TARGET_PEERS.saturating_sub(1))
            .into_iter()
            .filter(|&addr| self.permitted(addr, route) && self.entries.get(&addr)
                .is_some_and(|e| !e.data_only && e.successes > 0 && e.fresh(wall)))
            .collect()
    }

    // Recovery entries are for data downloads only. Recheck at poll time,
    // including for connections that have outlived their original DNS entry.
    pub(super) fn survey_fresh(&self, c: &Candidate, wall: u64) -> bool {
        !c.bulk_only && (self.explicit.contains(&c.addr)
            || Entry { seen: c.named_unix, ..Default::default() }.fresh(wall))
    }

    /// Read-only observations use the current pool plus eligible overflow
    /// addresses. Decisions, in-flight dials and retry deadlines stay untouched.
    pub(super) fn survey(
        &self, pool: &[Candidate], route: &crate::net::Route, now: Instant, wanted: usize,
    ) -> Vec<SocketAddr> {
        let wall = unix_now();
        let mut ranked = Vec::new();
        let mut seen = HashSet::new();
        let mut busy = HashSet::new();
        for c in pool {
            seen.insert(c.addr);
            if c.onion.is_some() || c.dropped || c.state != Try::Idle || c.next_try > now {
                if !self.local {
                    busy.insert(c.addr.ip());
                }
                continue;
            }
            if self.survey_fresh(c, wall) && self.permitted(c.addr, route) {
                ranked.push((c.addr, false, self.entries.get(&c.addr).map_or(0, |e| e.score())));
            }
        }
        if self.automatic {
            for (&addr, e) in &self.entries {
                if !e.data_only && !seen.contains(&addr) && e.failures == 0
                    && e.fresh(wall) && self.permitted(addr, route)
                {
                    ranked.push((addr, true, e.score()));
                }
            }
        }
        // An alternate port of an occupied IP must not consume the first
        // named slot when interleaving eligible overflow addresses.
        ranked.retain(|(addr, _, _)| !busy.contains(&addr.ip()));
        ranked.sort_by_key(|&(addr, _, score)| (std::cmp::Reverse(score), addr));
        let mut primary = ranked.iter().filter(|r| !r.1);
        let mut extra = ranked.iter().filter(|r| r.1);
        let mut prefixes = HashSet::new();
        let mut result = Vec::new();
        let mut other = Vec::new();
        // Both groups are control sources. Interleave the active pool with
        // fresh named addresses that did not fit in the connection pool.
        for _ in 0..ranked.len() {
            for &(addr, _, _) in primary.next().into_iter().chain(extra.next()) {
                if !self.local && !busy.insert(addr.ip()) {
                    continue;
                }
                if prefixes.insert(prefix(addr.ip())) {
                    result.push(addr);
                } else {
                    other.push(addr);
                }
            }
        }
        result.extend(other);
        result.truncate(wanted.min(super::MAX_CANDIDATES));
        result
    }

    /// Keep at least one of the ordinary connection slots free for new DNS
    /// answers. Recovery sockets must use an adapter with bulk_only set.
    pub(super) fn recovery_dials(
        &self, pool: &[Candidate], route: &crate::net::Route, now: Instant,
    ) -> Vec<SocketAddr> {
        let wall = unix_now();
        let mut busy = 0usize;
        let mut eligible = Vec::new();
        let mut used = HashSet::new();
        for c in pool.iter().filter(|c| c.onion.is_none()) {
            if c.state != Try::Idle {
                busy = busy.saturating_add(1);
                used.insert(prefix(c.addr.ip()));
            } else if !c.bulk_only && !c.dropped && c.next_try <= now {
                // Let a fresh seed try first, even after a failed DNS round.
                return Vec::new();
            } else if c.bulk_only && !c.dropped && c.next_try <= now
                && now.saturating_duration_since(c.last_named) >= super::BACKUP_AFTER
                && self.permitted(c.addr, route) && self.recovery_source(c.addr, wall)
            {
                let score = self.entries.get(&c.addr).map_or(0, |e| e.score());
                eligible.push((score, c.addr));
            }
        }
        let slots = super::TARGET_PEERS.saturating_sub(1).saturating_sub(busy);
        eligible.sort_by_key(|&(score, addr)| (std::cmp::Reverse(score), addr));
        eligible.into_iter().map(|(_, addr)| addr)
            .filter(|addr| used.insert(prefix(addr.ip()))).take(slots).collect()
    }

    pub(super) fn select(
        &self,
        pool: &[Candidate],
        now: Instant,
        bulk: bool,
        wanted: usize,
    ) -> Vec<SocketAddr> {
        if wanted == 0 {
            return Vec::new();
        }
        let mut used = HashSet::new();
        let mut ready = Vec::new();
        for c in pool.iter().filter(|c| c.onion.is_none() && !c.dropped) {
            if c.state != Try::Idle {
                used.insert(prefix(c.addr.ip()));
            } else if (bulk || !c.bulk_only) && c.next_try <= now {
                let score = self.entries.get(&c.addr).map_or(0, |e| e.score());
                ready.push(((c.bulk_only, !c.spare), score, c.addr));
            }
        }
        ready.sort_by_key(|&(role, score, _)| std::cmp::Reverse((role, score)));
        let mut first = Vec::new();
        let mut rest = Vec::new();
        for (_, _, addr) in ready {
            if used.insert(prefix(addr.ip())) {
                first.push(addr);
                if first.len() == wanted {
                    break;
                }
            } else {
                rest.push(addr);
            }
        }
        first.extend(rest.into_iter().take(wanted.saturating_sub(first.len())));
        first
    }

    fn insert(&mut self, addr: SocketAddr, e: Entry) {
        if !crate::bulk_peers::permitted(addr, self.local) {
            return;
        }
        if self.entries.len() >= LIMIT && !self.entries.contains_key(&addr) {
            // Gossip cannot displace a named or successfully checked peer.
            let victim = self
                .entries
                .iter()
                .filter(|(_, v)| {
                    (v.data_only || !e.data_only) && (v.successes == 0 || e.successes > 0)
                })
                .min_by_key(|(_, v)| (!v.data_only, v.successes != 0, v.seen, v.score()))
                .map(|(&a, _)| a);
            let Some(old) = victim else { return };
            self.entries.remove(&old);
        }
        self.entries.insert(addr, e);
        self.dirty = true;
    }

    pub(super) fn referred(&mut self, addr: SocketAddr) {
        if self.automatic && !self.entries.contains_key(&addr) {
            self.insert(
                addr,
                Entry {
                    seen: unix_now(),
                    data_only: true,
                    ..Default::default()
                },
            );
        }
    }

    pub(super) fn named(&mut self, addr: SocketAddr) {
        if let Some(e) = self.entries.get_mut(&addr).filter(|entry| !entry.data_only) {
            e.seen = unix_now();
            self.dirty = true;
        }
    }

    pub(super) fn connected(&mut self, addr: SocketAddr, data_only: bool, named_unix: u64, now: Instant) {
        let mut e = self.entries.get(&addr).copied().unwrap_or_default();
        // A recovery session is still data-only. Neither a DNS answer nor
        // a referral becomes fresh again merely by reconnecting from cache.
        if !data_only || e.seen == 0 {
            e.seen = if data_only { unix_now() } else { named_unix };
            e.data_only = data_only;
        }
        e.successes = e.successes.saturating_add(1);
        e.failures = e.failures.saturating_sub(1);
        self.insert(addr, e);
        self.flush_if_due(now);
    }

    pub(super) fn failed(&mut self, addr: SocketAddr) {
        if let Some(e) = self.entries.get_mut(&addr) {
            e.failures = e.failures.saturating_add(1);
            self.dirty = true;
        }
    }

    pub(super) fn reject(&mut self, addr: SocketAddr) {
        self.dirty |= self.entries.remove(&addr).is_some();
    }

    pub(super) fn observe(&mut self, link: &Link, now: Instant) {
        if let Some(e) = self.entries.get_mut(&link.addr) {
            e.seconds = now.saturating_duration_since(link.meter.since).as_secs();
            let down = link.rates(now).0;
            if down > 0 {
                e.down = down;
            }
            if let Some(delay) = link.meter.delay() {
                e.delay = delay;
            }
            if e.data_only { e.seen = unix_now(); }
            self.dirty = true;
        }
    }

    pub(super) fn tick(&mut self, links: &[Link], now: Instant) {
        if now >= self.sample {
            self.sample = later(now, SAMPLE);
            for link in links {
                self.observe(link, now);
            }
            self.flush_if_due(now);
        }
    }

    fn flush_if_due(&mut self, now: Instant) {
        if self.dirty && now >= self.write_after {
            self.write_after = later(now, SAMPLE);
            let _ = self.save();
        }
    }

    fn save(&mut self) -> std::io::Result<()> {
        let scope = self.scope.as_ref().ok_or_else(|| std::io::Error::other("missing peer cache scope"))?;
        if !self.dirty {
            return Ok(());
        }
        let now = unix_now();
        self.entries.retain(|_, e| e.retained(now, self.automatic));
        let rows: Vec<_> = self
            .entries
            .iter()
            .map(|(a, e)| {
                json!([
                    a.to_string(),
                    e.seen,
                    e.data_only,
                    e.successes,
                    e.failures,
                    e.seconds,
                    e.down,
                    e.delay
                ])
            })
            .collect();
        let hash = serde_json::to_vec(&rows)?.hash().to_vec();
        let mut tmp = tempfile::NamedTempFile::new_in(self.file.parent().ok_or_else(|| std::io::Error::other("missing peer cache directory"))?)?;
        tmp.write_all(&serde_json::to_vec(
            &json!({"scope":scope,"rows":rows,"hash":hash}),
        )?)?;
        tmp.persist(&self.file)?;
        self.dirty = false;
        Ok(())
    }
}

impl Drop for Book {
    fn drop(&mut self) {
        let _ = self.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(n: u16) -> SocketAddr {
        SocketAddr::from(([8, 8, 8, 8], n))
    }

    #[test]
    fn restart_respects_the_route_roles_backoff_and_dns_slot() {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let wall = unix_now();
        let direct = &crate::net::Route::Native;
        let mut book = Book::open(dir.path(), Net::Test, false, &[], now);
        for i in 1..=4 {
            book.connected(peer(i), false, wall, now);
        }
        book.referred(peer(5));
        book.connected(peer(6), false, wall.saturating_sub(8 * DAY), now);
        let mut pool = Vec::new();
        book.warm(&mut pool, now);
        let chosen = book.restart_dials(&pool, direct, now);
        assert_eq!(chosen.len(), super::super::TARGET_PEERS.saturating_sub(1));
        assert!(chosen.iter().all(|a| a.port() <= 4));
        for c in &mut pool {
            match c.addr.port() {
                1 => c.dropped = true,
                2 => c.state = Try::Pending,
                3 => c.next_try = later(now, Duration::from_secs(1)),
                _ => {}
            }
        }
        assert_eq!(book.restart_dials(&pool, direct, now), vec![peer(4)]);
        book.automatic = false;
        assert!(book.restart_dials(&pool, direct, now).is_empty());
        book.automatic = true;
        book.tor = true;
        assert!(book.restart_dials(&pool, direct, now).is_empty());
    }

    #[test]
    fn cache_has_separate_routes_expiry_integrity_and_scope() {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let open = |tor| Book::open(dir.path(), Net::Test, tor, &[], now);
        let mut a = open(false);
        a.connected(peer(1), false, unix_now(), now);
        a.referred(peer(2));
        a.referred(peer(1));
        a.referred("192.168.1.1:123".parse().unwrap());
        a.save().unwrap();
        let mut pool = Vec::new();
        open(false).warm(&mut pool, now);
        assert_eq!(pool.len(), 2);
        assert!(pool.iter().any(|c| c.addr == peer(1) && !c.bulk_only));
        assert!(pool.iter().any(|c| c.addr == peer(2) && c.bulk_only));
        assert!(open(true).entries.is_empty());
        assert!(Book::open(dir.path(), Net::Main, false, &[], now)
            .entries
            .is_empty());
        assert!(
            Book::open(dir.path(), Net::Test, false, &["other".into()], now)
                .entries
                .is_empty()
        );
        let stamp = unix_now();
        assert!(!Entry {
            seen: stamp - DAY,
            data_only: true,
            ..Default::default()
        }
        .fresh(stamp));
        assert!(!Entry {
            seen: stamp - 7 * DAY,
            ..Default::default()
        }
        .fresh(stamp));
        assert!(!Entry {
            seen: stamp + 1,
            ..Default::default()
        }
        .fresh(stamp));
        let mut v: Value = serde_json::from_slice(&std::fs::read(&a.file).unwrap()).unwrap();
        v["rows"][0][0] = json!("9.9.9.9:3414");
        std::fs::write(&a.file, v.to_string()).unwrap();
        assert!(open(false).entries.is_empty());
        std::fs::write(&a.file, b"{").unwrap();
        assert!(open(false).entries.is_empty());
    }

    #[test]
    fn cached_handshake_does_not_renew_the_dns_lifetime() {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let mut book = Book::open(dir.path(), Net::Test, false, &[], now);
        let original = unix_now() - 6 * DAY;
        book.connected(peer(1), false, original, now);
        let mut pool = Vec::new();
        book.warm(&mut pool, now);
        assert_eq!(pool[0].named_unix, original);
        book.connected(peer(1), false, pool[0].named_unix, now);
        assert!(!book.entries[&peer(1)].fresh(original + 7 * DAY));
        book.named(peer(1));
        assert!(book.entries[&peer(1)].fresh(original + 7 * DAY));
    }

    #[test]
    fn recommendations_cannot_evict_named_peers_or_revive_exclusions() {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let mut book = Book::open(dir.path(), Net::Test, false, &[], now);
        book.connected(peer(1), false, unix_now(), now);
        for n in 2..300 {
            book.referred(peer(n));
        }
        assert_eq!(book.entries.len(), LIMIT);
        assert!(!book.entries[&peer(1)].data_only);
        let mut blocked = Candidate::new(peer(1), false, now);
        blocked.dropped = true;
        let mut pool = vec![blocked];
        book.warm(&mut pool, now);
        assert!(book.select(&pool, now, false, 3).is_empty());
        book.reject(peer(1));
        assert!(!book.entries.contains_key(&peer(1)));
    }

    #[test]
    fn recovery_after_dns_loss_is_bounded_data_only_and_cannot_renew_itself() {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let route = crate::net::Route::Native;
        let stamp = unix_now();
        let old = stamp - 30 * DAY;
        let a = peer(3414);
        let b = "8.8.8.9:3414".parse().unwrap();
        let c = "9.9.9.9:3414".parse().unwrap();
        let d = "1.1.1.1:3414".parse().unwrap();
        let e = "1.0.0.1:3414".parse().unwrap();
        let open = |tor, auto| Book::open_scope(dir.path(), Net::Main, tor, &[], auto, now);
        {
            let mut book = open(false, true);
            for addr in [a, b, c] {
                book.connected(addr, false, old, now);
            }
            book.connected(d, false, stamp - RECOVERY, now);
            book.insert(e, Entry { data_only: true, seen: old, successes: 1, ..Default::default() });
            book.insert(peer(7), Entry { data_only: true, seen: old, ..Default::default() });
            book.save().unwrap();
        }
        let mut book = open(false, true);
        assert_eq!(book.entries.len(), 4);
        assert!(open(true, true).entries.is_empty());
        let mut pool = Vec::new();
        book.warm(&mut pool, now);
        assert_eq!(pool.len(), 4);
        assert!(pool.iter().all(|c| c.bulk_only));
        assert!(book.select(&pool, now, false, 3).is_empty());
        assert!(book.recovery_dials(&pool, &route, now).is_empty());
        let after = now + super::super::BACKUP_AFTER;
        assert_eq!(book.recovery_dials(&pool, &route, after), vec![a, c]);
        assert!(book.survey(&pool, &route, after, 64).is_empty());
        assert!(book.survey(&[], &route, after, 64).is_empty(), "overflow must also be fresh");
        let mut named = Candidate::new(a, false, now);
        named.named_unix = old;
        assert!(!book.survey_fresh(&named, stamp));
        named.named_unix = stamp;
        assert!(book.survey_fresh(&named, stamp));
        assert!(!book.recovery_source(e, stamp));
        book.connected(a, true, stamp, now);
        book.connected(e, true, stamp, now);
        assert_eq!(book.entries[&a].seen, old);
        assert_eq!(book.entries[&e].seen, old);
        assert!(book.survey(&pool, &route, after, 64).is_empty());
        assert!(!book.recovery_source(a, old + RECOVERY));
        let fresh = Candidate::new("1.1.1.2:3414".parse().unwrap(), false, now);
        pool.push(fresh);
        assert!(book.recovery_dials(&pool, &route, after).is_empty());
        let mut manual = open(false, false);
        assert!(manual.entries.is_empty());
        manual.referred(e);
        assert!(manual.entries.is_empty());
        assert_eq!(manual.survey(&pool, &route, after, 64), ["1.1.1.2:3414".parse::<SocketAddr>().unwrap()]);
    }

    #[test]
    fn manual_private_socket_exception_is_exact_and_never_available_to_survey() {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let route = crate::net::Route::Native;
        let lan = "192.168.1.61:3414".parse::<SocketAddr>().unwrap();
        let other = "192.168.1.61:3415".parse().unwrap();
        let names = [lan.to_string(), "home.example:3414".to_owned()];
        let open = |tor, auto| Book::open_scope(dir.path(), Net::Main, tor, &names, auto, now);
        let mut manual = open(false, false);
        assert_eq!(manual.filter_resolved(vec![lan, other], &route), [lan]);
        assert!(open(false, true).filter_resolved(vec![lan], &route).is_empty());
        assert!(open(true, false).filter_resolved(vec![lan], &route).is_empty());
        assert!(Book::open_scope(dir.path(), Net::Main, false, &names[1..], false, now)
            .filter_resolved(vec![lan], &route).is_empty());
        manual.connected(lan, false, unix_now(), now);
        assert!(manual.entries.is_empty());
        assert!(manual.survey(&[Candidate::new(lan, false, now)], &route, now, 64).is_empty());
    }

    #[test]
    fn fresh_data_sources_cannot_join_a_survey_from_the_pool_or_the_book() {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let mut book = Book::open(dir.path(), Net::Main, false, &[], now);
        let route = crate::net::Route::Native;
        let referral = peer(3414);
        let extra = "9.9.9.9:3414".parse().unwrap();
        book.referred(referral);
        book.connected(referral, true, unix_now(), now);
        book.referred(extra);
        let data = Candidate::new(referral, true, now);
        assert!(!book.survey_fresh(&data, unix_now()));
        assert!(book.survey(&[data], &route, now, 64).is_empty());
        assert!(book.survey(&[], &route, now, 64).is_empty());
        // An independent named source can later identify the same endpoint.
        let named = Candidate::new(referral, false, now);
        assert_eq!(book.survey(&[named], &route, now, 64), [referral]);
    }

    #[test]
    fn survey_interleaves_distinct_networks_and_honours_exclusions_backoff_and_route() {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let mut book = Book::open(dir.path(), Net::Main, false, &[], now);
        let route = crate::net::Route::Native;
        let a = peer(3414);
        let b = "8.8.8.9:3414".parse().unwrap();
        let c = "9.9.9.9:3414".parse().unwrap();
        let d = "1.1.1.1:3414".parse().unwrap();
        let e = "1.0.0.1:3414".parse().unwrap();
        let lan = "10.0.0.1:3414".parse().unwrap();
        assert_eq!(book.filter_resolved(vec![lan, a], &route), [a]);
        book.connected(c, false, unix_now(), now);
        for addr in [d, e] { book.referred(addr); }
        let mut pool = vec![
            Candidate::new(a, false, now),
            Candidate::new(peer(3415), false, now),
            Candidate::new(b, false, now),
            Candidate::new(lan, false, now),
            Candidate::new(d, true, now),
            Candidate::new(e, true, now),
        ];
        pool[4].dropped = true;
        pool[5].next_try = now + SAMPLE;
        assert_eq!(book.survey(&pool, &route, now, 64), [a, c, b]);
        assert_eq!(book.survey(&pool, &route, now, 2), [a, c]);
        pool[0].state = Try::Pending;
        assert_eq!(book.survey(&pool, &route, now, 64), [b, c]);
        pool[2].state = Try::Connected;
        assert_eq!(book.survey(&pool, &route, now, 64), [c]);
    }

    #[test]
    fn rank_uses_quality_and_prefix_without_starving_one_subnet() {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let mut book = Book::open(dir.path(), Net::Test, false, &[], now);
        let other = "9.9.9.9:3414".parse().unwrap();
        let mut pool = vec![
            Candidate::new(peer(1), false, now),
            Candidate::new(peer(2), false, now),
            Candidate::new(other, false, now),
        ];
        book.connected(peer(1), false, unix_now(), now);
        book.insert(
            peer(2),
            Entry {
                successes: 1,
                seen: unix_now(),
                down: 102400,
                delay: 50,
                seconds: 300,
                ..Default::default()
            },
        );
        assert_eq!(
            book.select(&pool, now, false, 3),
            vec![peer(2), other, peer(1)]
        );
        for _ in 0..4 {
            book.failed(peer(2));
        }
        assert_eq!(book.select(&pool, now, false, 1), vec![peer(1)]);
        pool[0].state = Try::Connected;
        assert_eq!(book.select(&pool, now, false, 1), vec![other]);
        assert_eq!(
            prefix("2001:db8:1::1".parse().unwrap()),
            prefix("2001:db8:1:abcd::1".parse().unwrap())
        );
    }
}
