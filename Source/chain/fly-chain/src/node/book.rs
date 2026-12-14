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
            && now - self.seen < if self.data_only { DAY } else { 7 * DAY }
    }

    fn score(self) -> i64 {
        let throughput = (self.down / 4096).min(80);
        let uptime = (self.seconds / 10).min(30);
        let latency = if self.delay == 0 {
            0
        } else {
            40 - (self.delay / 25).min(40)
        };
        (throughput + uptime + latency + u64::from(self.successes.min(5)) * 12) as i64
            - i64::from(self.failures.min(8)) * 40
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
    scope: Vec<u8>,
    local: bool,
    entries: HashMap<SocketAddr, Entry>,
    dirty: bool,
    sample: Instant,
    write_after: Instant,
}

// Keep different network prefixes in the first wave. Loopback fixtures and
// deployments with only one subnet can still fill all remaining slots.
fn prefix(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v) => IpAddr::V4((u32::from(v) & (u32::MAX << 8)).into()),
        IpAddr::V6(v) => IpAddr::V6((u128::from(v) & (u128::MAX << 80)).into()),
    }
}

impl Book {
    pub(super) fn open(dir: &Path, net: Net, tor: bool, names: &[String], now: Instant) -> Self {
        let route = if tor { "tor" } else { "direct" };
        let mut book = Self {
            file: dir.join(format!("peers-v1-{}-{route}.json", net.tag())),
            scope: serde_json::to_vec(&(net.tag(), tor, names))
                .unwrap()
                .hash()
                .to_vec(),
            local: cfg!(feature = "test-net") && net == Net::Automated,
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
        let rows = data["rows"].as_array()?;
        if rows.len() > LIMIT
            || data["scope"] != json!(self.scope)
            || data["hash"] != json!(serde_json::to_vec(rows).ok()?.hash().to_vec())
        {
            return None;
        }
        for row in rows {
            if let Some((addr, e)) = Entry::read(row) {
                if crate::bulk_peers::permitted(addr, self.local) && e.fresh(now) {
                    self.entries.insert(addr, e);
                }
            }
        }
        self.dirty = rows.len() != self.entries.len();
        Some(())
    }

    pub(super) fn warm(&self, pool: &mut Vec<Candidate>, now: Instant) {
        let mut saved: Vec<_> = self.entries.iter().collect();
        saved.sort_by_key(|(addr, e)| std::cmp::Reverse((e.score(), e.seen, **addr)));
        // No advertisements can fill the control pool. Keep room for fresh DNS.
        for (&addr, e) in saved {
            if pool.iter().any(|c| c.addr == addr) {
                continue;
            }
            if e.data_only {
                super::bulk_discovery::remember(pool, addr, now);
            } else if pool.iter().filter(|c| !c.bulk_only).count() < super::MAX_CANDIDATES / 2 {
                pool.push(Candidate::new(addr, false, now));
            }
        }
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
                ready.push((c.bulk_only, score, c.addr));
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
        first.extend(rest.into_iter().take(wanted - first.len()));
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
        if !self.entries.contains_key(&addr) {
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

    pub(super) fn connected(&mut self, addr: SocketAddr, data_only: bool, now: Instant) {
        let mut e = self.entries.get(&addr).copied().unwrap_or_default();
        e.seen = unix_now();
        e.data_only = data_only;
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
            e.seen = unix_now();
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
        if !self.dirty {
            return Ok(());
        }
        let now = unix_now();
        self.entries.retain(|_, e| e.fresh(now));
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
        let mut tmp = tempfile::NamedTempFile::new_in(self.file.parent().unwrap())?;
        tmp.write_all(&serde_json::to_vec(
            &json!({"scope":self.scope,"rows":rows,"hash":hash}),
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
    fn cache_has_separate_routes_expiry_integrity_and_scope() {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let open = |tor| Book::open(dir.path(), Net::Test, tor, &[], now);
        let mut a = open(false);
        a.connected(peer(1), false, now);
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
    fn recommendations_cannot_evict_named_peers_or_revive_exclusions() {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let mut book = Book::open(dir.path(), Net::Test, false, &[], now);
        book.connected(peer(1), false, now);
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
        book.connected(peer(1), false, now);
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
