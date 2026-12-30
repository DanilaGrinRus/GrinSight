//! The legacy wallet bridge format. Shared by the editor and settings migration.
use std::net::SocketAddr;

pub(crate) const BUILT_IN: &str = include_str!("../../ui/app/tor/pt_config.json");
/// Lists newer than the bundle's, and the meek bridge with its fingerprint:
/// see `ui/app/tor/README.md`.
const NEWER: &str = include_str!("../../ui/app/tor/newer_bridges.json");
pub(crate) const HEAD: &str = "# GrinSight: ";
pub(crate) const MAX_LINES: usize = 32;
pub(crate) const MAX_LINE: usize = 2048;

/// The built-in bridges of one kind (`obfs4`, `snowflake`, `meek`).
pub(crate) fn built_in(kind: &str) -> Vec<String> {
    let newer = listed(NEWER, "", kind);
    if newer.is_empty() { listed(BUILT_IN, "/bridges", kind) } else { newer }
}

/// The second line of a file whose bridges the wallet got from the Tor Project.
pub(crate) const FOUND: &str = "# from the Tor Project";

/// Whether the bridges of a file named after one kind are the wallet's own
/// doing, so that the choice keeps that name: built-in ones, all or some, as
/// they are now or as the bundle has them, or ones the wallet fetched itself.
/// Anything else was put there by the owner.
pub(crate) fn is_ours(kind: &str, text: &str, lines: &[&str]) -> bool {
    if lines.is_empty() { return false; }
    let transport = if kind == "meek" { "meek_lite" } else { kind };
    let fetched = text.lines().nth(1).map(str::trim) == Some(FOUND) && lines.iter().all(|line| transport_name(line) == Some(transport));
    let known = [built_in(kind), listed(BUILT_IN, "/bridges", kind)].concat();
    fetched || lines.iter().all(|line| known.iter().any(|one| one == line))
}

fn listed(text: &str, place: &str, kind: &str) -> Vec<String> {
    let Ok(all) = serde_json::from_str::<serde_json::Value>(text) else { return Vec::new() };
    let lines = all.pointer(place).and_then(|b| b.get(kind)).and_then(|k| k.as_array()).cloned().unwrap_or_default();
    lines.iter().filter_map(|l| l.as_str()).filter(|l| looks_like_a_bridge(l)).map(str::to_string).collect()
}

/// Whether a line has the shape of a bridge line: an optional word
/// `Bridge`, an optional transport name, `address:port`, a fingerprint of
/// 40 hexadecimal digits, then `key=value` words. Plain characters only.
pub(crate) fn looks_like_a_bridge(line: &str) -> bool {
    if !line.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) {
        return false;
    }
    let mut words = line.split(' ').filter(|w| !w.is_empty()).peekable();
    if words.peek().is_some_and(|w| w.eq_ignore_ascii_case("bridge")) {
        words.next();
    }
    let Some(mut word) = words.next() else { return false };
    if word.parse::<SocketAddr>().is_err() {
        // a transport name, then the address
        let named = word.bytes().enumerate().all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()));
        if !named {
            return false;
        }
        match words.next() {
            Some(next) => word = next,
            None => return false,
        }
    }
    if word.parse::<SocketAddr>().is_err() {
        return false;
    }
    let Some(print) = words.next() else { return false };
    if print.len() != 40 || !print.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    words.all(|w| w.split_once('=').is_some_and(|(key, _)| !key.is_empty()))
}

pub(crate) fn bridge_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#'))
}

pub(crate) fn transport_name(line: &str) -> Option<&str> {
    let mut words = line.split_ascii_whitespace();
    let mut first = words.next()?;
    if first.eq_ignore_ascii_case("bridge") { first = words.next()?; }
    first.parse::<SocketAddr>().is_err().then_some(first)
}

/// A WebTunnel bridge has one HTTPS endpoint in addition to its Tor identity.
pub(crate) fn is_webtunnel_bridge(line: &str) -> bool {
    if !looks_like_a_bridge(line) || transport_name(line) != Some("webtunnel") {
        return false;
    }
    let mut endpoints = line.split_ascii_whitespace().filter_map(|word| word.strip_prefix("url="));
    let Some(endpoint) = endpoints.next() else { return false };
    let Some(authority) = endpoint.strip_prefix("https://").and_then(|rest| rest.split(['/', '?', '#']).next())
        else { return false };
    !authority.is_empty() && !authority.contains('@') && !endpoint.contains('\\') && endpoints.next().is_none()
        && url::Url::parse(endpoint).is_ok_and(|url| url.has_host() && url.fragment().is_none() && url.port() != Some(0))
}

/// Snowflake and meek take minutes to bring Tor up.
pub(crate) fn starts_slowly(text: &str) -> bool {
    bridge_lines(text).any(|line| matches!(transport_name(line), Some("snowflake" | "meek_lite")))
}
