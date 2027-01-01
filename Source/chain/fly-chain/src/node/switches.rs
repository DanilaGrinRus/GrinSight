//! What the owner is shown of the chain itself: the changes of branch this
//! process has accepted, and the pace of the last blocks.
//!
//! A change is noted once, where the chain has taken the other branch and has
//! it on disk. A branch that only waits, one that leaves too deep, an ordinary
//! block or a restart of the loop is no change. The node it came from is not
//! written down. Nothing here decides anything.
use super::*;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

/// Changes kept with their details; the totals count all of them.
const KEPT: usize = 32;
/// The pace is of so many intervals: one header more is read.
const INTERVALS: u64 = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Switch { number: u64, seen: u64, shared: u64, removed: u64, added: u64 }

/// The changes of one chain since this process watches it.
#[derive(Debug, Default)]
pub(super) struct Seen { since: u64, total: u64, deepest: u64, last: VecDeque<Switch> }

impl Seen {
    fn note(&mut self, outcome: &Outcome, now: u64) {
        let Outcome::Switched { from: shared, removed, added } = *outcome else { return };
        self.total = self.total.saturating_add(1);
        self.deepest = self.deepest.max(removed);
        if self.last.len() >= KEPT { self.last.pop_back(); }
        self.last.push_front(Switch { number: self.total, seen: now, shared, removed, added });
    }

    fn told(&self) -> Value {
        json!({"since": self.since, "total": self.total, "deepest": self.deepest,
            "last": self.last.iter().map(|s| json!({"number": s.number, "seen": s.seen, "shared": s.shared, "removed": s.removed, "added": s.added})).collect::<Vec<_>>()})
    }
}

// The loop starts anew when a branch is checked from genesis: the session goes on.
static SEEN: Mutex<Vec<(Net, Seen)>> = Mutex::new(Vec::new());

fn seen<T>(net: Net, work: impl FnOnce(&mut Seen) -> T) -> T {
    let mut all = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    let at = all.iter().position(|(of, _)| *of == net).unwrap_or_else(|| {
        all.push((net, Seen { since: unix_now(), ..Seen::default() }));
        all.len().saturating_sub(1)
    });
    match all.get_mut(at) {
        Some((_, seen)) => work(seen),
        None => work(&mut Seen::default()),
    }
}

/// The watch begins with the loop, not with the first question about it.
pub(super) fn begin(net: Net) { seen(net, |_| ()); }

/// The time and the work of headers that follow one another, oldest first.
fn pace(headers: &[(u64, i64, u64)]) -> Value {
    let spans: Vec<i64> = headers.windows(2).filter_map(|w| match w {
        [(before, from, _), (height, to, _)] if height.checked_sub(1) == Some(*before) => to.checked_sub(*from),
        _ => None,
    }).collect();
    let (Some(first), Some(last)) = (headers.first(), headers.last()) else { return Value::Null };
    // a hole in the row: no history is drawn over it
    if spans.is_empty() || spans.len().checked_add(1) != Some(headers.len()) { return Value::Null; }
    let blocks = u64::try_from(spans.len()).unwrap_or(u64::MAX);
    json!({"from": first.0, "to": last.0, "time": last.1, "spans": spans,
        "difficulty": last.2.checked_sub(first.2).and_then(|work| work.checked_div(blocks))})
}

impl Node {
    pub(super) fn note_switch(&self, outcome: &Outcome) {
        seen(self.chain.net(), |seen| seen.note(outcome, unix_now()));
    }

    /// Read from the file once for each tip, then told from memory.
    pub(super) fn chain_watch(&mut self) -> Value {
        let tip = self.chain.tip();
        if self.pace.as_ref().is_none_or(|(hash, _)| *hash != tip.hash) {
            let first = tip.height.saturating_sub(INTERVALS);
            let mut headers = Vec::new();
            for height in first..=tip.height {
                // the chain may start above the first height asked for
                if let Ok(Some(h)) = self.chain.header_at(height) {
                    headers.push((h.height, h.timestamp.timestamp(), h.total_difficulty().to_num()));
                }
            }
            self.pace = Some((tip.hash, pace(&headers)));
        }
        json!({"switches": seen(self.chain.net(), |seen| seen.told()), "height": tip.height,
            "pace": self.pace.as_ref().map(|(_, told)| told.clone())})
    }
}

/// How many nodes of which country. No address and no node by itself: an onion
/// has no country, and neither has an address of a home network.
fn by_country(places: impl Iterator<Item = Option<crate::countries::Place>>) -> Value {
    use crate::countries::Place;
    let (mut named, mut onion, mut local, mut unknown) = (std::collections::BTreeMap::<String, u64>::new(), 0u64, 0u64, 0u64);
    for place in places {
        let count = match place {
            None => &mut onion,
            Some(Place::Local) => &mut local,
            Some(Place::Unknown) => &mut unknown,
            Some(Place::Country(code)) => named.entry(String::from_utf8_lossy(&code).into_owned()).or_default(),
        };
        *count = count.saturating_add(1);
    }
    json!({"dated": crate::countries::dated(), "nodes": named, "onion": onion, "local": local, "unknown": unknown})
}

impl Node {
    pub(super) fn countries(&mut self) -> Value {
        let nodes: Vec<Option<std::net::IpAddr>> = self.links.iter().filter(|l| l.peer.is_connected())
            .map(|l| self.onion(l.addr).is_none().then(|| l.addr.ip())).collect();
        self.places.retain(|ip, _| nodes.contains(&Some(*ip)));
        let new: Vec<_> = nodes.iter().flatten().filter(|ip| !self.places.contains_key(ip)).copied().collect();
        if !new.is_empty() { self.places.extend(crate::countries::places(&new)); }
        by_country(nodes.into_iter().map(|ip| ip.map(|ip| self.places.get(&ip).copied().unwrap_or(crate::countries::Place::Unknown))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_accepted_branch_is_a_change() {
        let mut seen = Seen { since: 5, ..Seen::default() };
        for outcome in [Outcome::Nothing, Outcome::Extended { added: 3 }, Outcome::Side { height: 9 }, Outcome::Detached, Outcome::TooDeep { depth: 80 }] {
            seen.note(&outcome, 10);
        }
        assert_eq!(seen.told(), json!({"since": 5, "total": 0, "deepest": 0, "last": []}));
        // as high as before, and a shorter one with more work
        seen.note(&Outcome::Switched { from: 100, removed: 1, added: 1 }, 11);
        seen.note(&Outcome::Switched { from: 98, removed: 3, added: 2 }, 12);
        let told = seen.told();
        assert_eq!((told["total"].as_u64(), told["deepest"].as_u64()), (Some(2), Some(3)));
        assert_eq!(told["last"][0], json!({"number": 2, "seen": 12, "shared": 98, "removed": 3, "added": 2}));
        assert_eq!(told["last"][1]["number"], 1);
    }

    #[test]
    fn the_totals_outlive_the_details() {
        let mut seen = Seen::default();
        for height in 0..50 { seen.note(&Outcome::Switched { from: height, removed: if height == 0 { 7 } else { 1 }, added: 2 }, height); }
        let told = seen.told();
        assert_eq!((told["total"].as_u64(), told["deepest"].as_u64()), (Some(50), Some(7)));
        assert_eq!(told["last"].as_array().map(Vec::len), Some(KEPT));
        assert_eq!(told["last"][31]["number"], 19);
    }

    #[test]
    fn the_pace_needs_headers_in_a_row() {
        let told = pace(&[(10, 1_000, 500), (11, 1_060, 600), (12, 1_050, 720)]);
        assert_eq!(told, json!({"from": 10, "to": 12, "time": 1_050, "spans": [60, -10], "difficulty": 110}));
        assert_eq!(pace(&[(10, 1_000, 500), (12, 1_060, 600)]), Value::Null);
        assert_eq!(pace(&[(10, 1_000, 500), (11, 1_060, 600), (13, 1_100, 700)]), Value::Null);
        assert_eq!(pace(&[(10, 1_000, 500)]), Value::Null);
        assert_eq!(pace(&[]), Value::Null);
    }

    #[test]
    fn countries_are_counted_without_an_address() {
        use crate::countries::Place;
        let told = by_country([Some(Place::Country(*b"DE")), None, Some(Place::Country(*b"DE")), Some(Place::Local), Some(Place::Unknown), Some(Place::Country(*b"CA"))].into_iter());
        assert_eq!(told, json!({"dated": "2026-12-02", "nodes": {"CA": 1, "DE": 2}, "onion": 1, "local": 1, "unknown": 1}));
    }
}
