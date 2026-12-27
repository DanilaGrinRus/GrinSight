//! The connected nodes as the chain process lists them, in the order the owner
//! asked for. Rates are bytes a second there and KiB here; nothing of a node
//! is guessed, a number it did not give stays unknown.
#![allow(clippy::cast_precision_loss)]

use serde_json::Value;

/// One connected node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    /// Its address, or a number while addresses are hidden.
    pub address: String,
    /// An address inside Tor.
    pub onion: bool,
    /// Reached over Tor.
    pub tor: bool,
    /// It can give the state of the chain in parts.
    pub pibd: bool,
    /// KiB a second, with one place.
    pub down: String,
    /// KiB a second, with one place.
    pub up: String,
    /// The usual time to an answer, in milliseconds.
    pub delay: Option<u64>,
    /// The height it says it has.
    pub height: Option<u64>,
    /// For how long it is connected, in seconds.
    pub age: u64,
    /// What it is used for.
    pub role: String,
    /// `delay` and `rate` are too slow; the rest is work or waiting.
    pub state: String,
    /// KiB received within `window` seconds.
    pub received: String,
    /// KiB sent within `window` seconds.
    pub sent: String,
    /// The time the two volumes are of, in seconds.
    pub window: u64,
}

fn count(row: &Value, key: &str) -> u64 { row.get(key).and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(0) }
fn word<'a>(row: &'a Value, key: &str) -> &'a str { row.get(key).and_then(Value::as_str).unwrap_or_default() }
fn is(row: &Value, key: &str) -> bool { row.get(key).and_then(Value::as_bool) == Some(true) }

/// Bytes as KiB with one place.
pub fn kib(bytes: u64) -> String { format!("{:.1}", bytes as f64 / 1024.) }

/// The sum of a rate over all nodes, in KiB.
pub fn total(rows: &[Value], key: &str) -> String { kib(rows.iter().fold(0u64, |sum, row| sum.saturating_add(count(row, key)))) }

/// A slow node is there that another one can take the place of.
pub fn can_replace(rows: &[Value]) -> bool { rows.iter().any(|row| !is(row, "onion") && matches!(word(row, "state"), "delay" | "rate")) }

/// The nodes in order. `sort`: 0 address, 1 download, 2 upload, 3 answer,
/// 4 height, 5 time connected; six more turns it round. A node without the
/// number stays at the bottom either way.
pub fn sorted(rows: &[Value], sort: u32) -> Vec<Peer> {
    let turned = sort >= 6;
    let key = match sort.checked_rem(6) { Some(1) => "down", Some(2) => "up", Some(3) => "delay", Some(4) => "height", Some(5) => "age", _ => "address" };
    let mut rows: Vec<_> = rows.iter().collect();
    if key == "address" {
        rows.sort_by_cached_key(|row| {
            let address = word(row, "address");
            (address.strip_prefix('#').and_then(|n| n.parse::<usize>().ok()), address.parse::<std::net::SocketAddr>().ok(), address.to_owned())
        });
        if turned { rows.reverse(); }
    } else {
        rows.sort_by_key(|row| {
            let n = row.get(key).and_then(Value::as_u64).filter(|&n| key != "height" || n > 0);
            (n.is_none(), n.map(|n| if turned { n } else { u64::MAX.saturating_sub(n) }))
        });
    }
    rows.into_iter().map(|row| Peer {
        address: word(row, "address").into(), onion: is(row, "onion"), tor: is(row, "tor"), pibd: is(row, "pibd"),
        down: kib(count(row, "down")), up: kib(count(row, "up")),
        delay: row.get("delay").and_then(Value::as_u64), height: row.get("height").and_then(Value::as_u64).filter(|n| *n > 0),
        age: count(row, "age"), role: word(row, "role").into(), state: word(row, "state").into(),
        received: kib(count(row, "received")), sent: kib(count(row, "sent")), window: count(row, "window"),
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_node_without_a_number_stays_last_both_ways() {
        let rows = [json!({"address": "#1", "delay": null}), json!({"address": "#2", "delay": 90}), json!({"address": "#10", "delay": 400})];
        let order = |sort| sorted(&rows, sort).into_iter().map(|peer| peer.address).collect::<Vec<_>>();
        assert_eq!(order(3), ["#10", "#2", "#1"]);
        assert_eq!(order(9), ["#2", "#10", "#1"]);
        assert_eq!(order(0), ["#1", "#2", "#10"]);
    }

    #[test]
    fn only_a_slow_node_outside_tor_can_be_replaced() {
        assert!(can_replace(&[json!({"state": "rate"})]));
        assert!(!can_replace(&[json!({"state": "delay", "onion": true}), json!({"state": "active"})]));
        assert_eq!((kib(1536), total(&[json!({"down": 512}), json!({"down": 1024})], "down")), ("1.5".into(), "1.5".into()));
    }
}
