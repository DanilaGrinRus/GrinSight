//! Tor bridges from the Tor Project's circumvention settings service
//! (Moat), as Tor Browser asks for them.
//!
//! The service sees which country the request comes from (or is told) and
//! answers with the ways that work there, best first, each with its
//! bridges. For a country where Tor is not blocked it names no way; then it
//! is asked for the defaults. What reaches it is a stream the caller
//! opened: through a domain-fronted CDN (the meek transport) or through a
//! Tor that already works. TLS is to `bridges.torproject.org` itself,
//! checked against the compiled-in authorities, whatever carries it.
use crate::exchange::{exchange, Fault};
use rustls::pki_types::ServerName;
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// The service's host, for TLS and HTTP.
pub const HOST: &str = "bridges.torproject.org";
/// The CDN and its fronts that carry the request where the service is
/// blocked, as Tor Browser has them (`extensions.torlauncher.bridgedb_targets`).
pub const REFLECTOR: &str = "https://1723079976.rsc.cdn77.org";
/// The fronts, tried in turn. `cdn.zk.mk`, which Tor Browser 16.0.4 also names, has
/// had a certificate for another name since at least 27.12.2026.
pub const FRONTS: &[&str] = &["www.cdn77.com", "www.phpmyadmin.net"];
/// A public copy of the bridges built into Tor Browser: the host, which the
/// provider sees, and the path, which it does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Copy {
    /// The host, for the address, TLS and HTTP.
    pub host: &'static str,
    path: &'static str,
}
const AT_JSDELIVR: &str = "/gh/DanilaGrinRus/GrinSight@bridges/bridges.json";
/// Where the list is kept for the day the CDN is blocked (ADR-085), tried in
/// turn. All are hosts many projects share. jsDelivr keeps its own copy, so it
/// answers while GitHub is down; its names lead to different networks.
pub const COPIES: &[Copy] = &[
    Copy { host: "raw.githubusercontent.com", path: "/DanilaGrinRus/GrinSight/bridges/bridges.json" },
    Copy { host: "fastly.jsdelivr.net", path: AT_JSDELIVR },
    Copy { host: "cdn.jsdelivr.net", path: AT_JSDELIVR },
    Copy { host: "gcore.jsdelivr.net", path: AT_JSDELIVR },
];
/// The largest answer read.
const MOST: usize = 256 * 1024;
/// The most bridge lines taken of one kind.
const MOST_LINES: usize = 16;
/// The longest line taken: a Snowflake line names many servers.
const LONGEST: usize = 2048;
/// The kinds the wallet can use, by the service's name and by the first
/// word of their lines.
const KINDS: [(&str, &str); 4] = [("webtunnel", "webtunnel"), ("obfs4", "obfs4"), ("snowflake", "snowflake"), ("meek", "meek_lite")];

/// Why no bridges came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoatError {
    /// TLS or the stream failed.
    Connect,
    /// It took too long.
    Late,
    /// The answer is not one of the service.
    Answer,
    /// The service gave no bridge.
    None,
}

impl std::fmt::Display for MoatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            MoatError::Connect => "the bridge service could not be reached",
            MoatError::Late => "the bridge service did not answer in time",
            MoatError::Answer => "the bridge service gave an answer that could not be read",
            MoatError::None => "the bridge service gave no bridge",
        })
    }
}

/// One way to reach Tor, with the bridges the service gave for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Way {
    /// The service's word: `webtunnel`, `obfs4`, `snowflake` or `meek`.
    pub kind: &'static str,
    /// The bridge lines, never empty.
    pub lines: Vec<String>,
}

/// What the service gave.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bridges {
    /// The ways, the one the service puts first at the head; each kind once.
    pub ways: Vec<Way>,
    /// The country the service answered for, as it says it.
    pub country: Option<String>,
}

impl From<Fault> for MoatError {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Connect => MoatError::Connect,
            Fault::Late => MoatError::Late,
            Fault::Large => MoatError::Answer,
        }
    }
}

/// One request to the service over `socket`: `path` under `/moat`, with the
/// JSON `body`; the body of a 200 answer.
fn post(socket: TcpStream, path: &str, body: &str, deadline: Instant) -> Result<Vec<u8>, MoatError> {
    // HTTP/1.0: the answer ends with the connection, never in chunks
    let request = format!(
        "POST /moat{path} HTTP/1.0\r\nHost: {HOST}\r\nContent-Type: application/vnd.api+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    answer(socket, HOST, &request, deadline)
}

/// The body of a 200 answer of `host`.
fn answer(socket: TcpStream, host: &'static str, request: &str, deadline: Instant) -> Result<Vec<u8>, MoatError> {
    let name = ServerName::try_from(host).map_err(|_| MoatError::Connect)?;
    let answer = exchange(socket, name, request.as_bytes(), MOST, deadline)?;
    match crate::http::close_response(&answer) {
        Some((200, body)) => Ok(body.to_vec()),
        _ => Err(MoatError::Answer),
    }
}

/// Whether a line can be given to the bridge program: of its kind, one
/// line, printable, of a sane length, and WebTunnel only over HTTPS.
fn usable(line: &str, word: &str) -> bool {
    line.split_ascii_whitespace().next() == Some(word) && line.len() <= LONGEST
        && line.chars().all(|c| !c.is_control()) && (word != "webtunnel" || line.contains(" url=https://"))
}

/// The ways and the country of an answer of the service.
pub fn read(body: &[u8]) -> Result<Bridges, MoatError> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| MoatError::Answer)?;
    let country = value.get("country").and_then(serde_json::Value::as_str)
        .filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()))
        .map(str::to_ascii_lowercase);
    let mut ways: Vec<Way> = Vec::new();
    for setting in value.get("settings").and_then(serde_json::Value::as_array).into_iter().flatten() {
        let Some(bridges) = setting.get("bridges") else { continue };
        let named = bridges.get("type").and_then(serde_json::Value::as_str);
        let Some((kind, word)) = KINDS.into_iter().find(|(kind, _)| named == Some(*kind)) else { continue };
        let given: Vec<&str> = bridges.get("bridge_strings").and_then(serde_json::Value::as_array).into_iter().flatten()
            .filter_map(serde_json::Value::as_str).map(str::trim).filter(|line| usable(line, word)).collect();
        if given.is_empty() { continue; }
        // a kind named twice (the built-in bridges and the service's own) keeps its first place
        let at = ways.iter().position(|way| way.kind == kind).unwrap_or(ways.len());
        if at == ways.len() { ways.push(Way { kind, lines: Vec::new() }); }
        let Some(way) = ways.get_mut(at) else { continue };
        for line in given {
            if way.lines.len() < MOST_LINES && !way.lines.iter().any(|kept| kept == line) {
                way.lines.push(line.to_owned());
            }
        }
    }
    Ok(Bridges { ways, country })
}

/// Ask the service over `socket` which ways work and for their bridges, for
/// `country` if one is named (two letters), else for where the request
/// comes from. `open` gives a second stream for the defaults, asked for
/// when the service names no way for the country.
pub fn ask(
    socket: TcpStream,
    country: Option<&str>,
    mut open: impl FnMut() -> Option<TcpStream>,
    within: Duration,
) -> Result<Bridges, MoatError> {
    let deadline = Instant::now().checked_add(within).ok_or(MoatError::Late)?;
    let country = country.filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()));
    let kinds = KINDS.map(|(kind, _)| kind);
    let mut body = serde_json::json!({ "transports": kinds });
    if let (Some(country), Some(fields)) = (country, body.as_object_mut()) {
        fields.insert("country".into(), country.to_ascii_lowercase().into());
    }
    let first = read(&post(socket, "/circumvention/settings", &body.to_string(), deadline)?)?;
    if !first.ways.is_empty() {
        return Ok(first);
    }
    let Some(second) = open() else { return Err(MoatError::None) };
    let defaults = read(&post(second, "/circumvention/defaults", &serde_json::json!({ "transports": kinds }).to_string(), deadline)?)?;
    if defaults.ways.is_empty() {
        return Err(MoatError::None);
    }
    Ok(Bridges { ways: defaults.ways, country: first.country.or(defaults.country) })
}

/// Whether a line may come from a copy. The list is that of the bridges built
/// into Tor Browser: no WebTunnel, and no address inside a home network, where
/// the bridge program would knock. Snowflake and meek name addresses that are
/// set aside for documentation; nobody connects to those.
fn from_public_list(kind: &str, line: &str) -> bool {
    use std::net::{IpAddr, SocketAddr};
    let Some(at) = line.split_ascii_whitespace().nth(1).and_then(|word| word.parse::<SocketAddr>().ok()) else { return false };
    let v4 = match at.ip() {
        IpAddr::V4(v4) => Some(v4),
        IpAddr::V6(v6) => v6.to_ipv4_mapped(),
    };
    kind != "webtunnel" && match (v4, at.ip()) {
        (Some(v4), _) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_multicast() || v4.is_broadcast()
                || a == 0 || (a == 100 && (64..128).contains(&b)))
        }
        // global unicast; the addresses for documentation are of this range
        (None, IpAddr::V6(v6)) => v6.segments().first().is_some_and(|first| first & 0xe000 == 0x2000),
        (None, IpAddr::V4(_)) => false,
    }
}

/// The public list, over a stream to the host of `copy`. It is written as
/// the service answers; it names no country.
pub fn from_copy(copy: Copy, socket: TcpStream, within: Duration) -> Result<Bridges, MoatError> {
    let deadline = Instant::now().checked_add(within).ok_or(MoatError::Late)?;
    let Copy { host, path } = copy;
    let request = format!("GET {path} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    let mut bridges = read(&answer(socket, host, &request, deadline)?)?;
    for way in &mut bridges.ways { way.lines.retain(|line| from_public_list(way.kind, line)); }
    bridges.ways.retain(|way| !way.lines.is_empty());
    if bridges.ways.is_empty() { Err(MoatError::None) } else { Ok(bridges) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ways_keep_the_order_of_the_service_and_only_usable_lines() -> Result<(), MoatError> {
        let body = br#"{"settings":[
            {"bridges":{"type":"snowflake","source":"bridgedb","bridge_strings":["snowflake 192.0.2.3:80 AAAA url=https://broker.example/"]}},
            {"bridges":{"type":"conjure","source":"bridgedb","bridge_strings":["conjure 192.0.2.9:80 AAAA"]}},
            {"bridges":{"type":"webtunnel","source":"bridgedb","bridge_strings":[
                "webtunnel [2001:db8::1]:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 url=https://example.org/a ver=0.0.1",
                "webtunnel [2001:db8::1]:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 url=https://example.org/a ver=0.0.1",
                "webtunnel 192.0.2.2:443 FFFF url=http://plain.example/b",
                "obfs4 192.0.2.7:443 FFFF cert=x",
                "webtunnel 192.0.2.3:443 FFFF url=https://two.example/c\nobfs4 bad"]}},
            {"bridges":{"type":"obfs4","source":"builtin","bridge_strings":["obfs4 192.0.2.1:443 AAAA cert=x iat-mode=0"]}},
            {"bridges":{"type":"obfs4","source":"bridgedb","bridge_strings":["obfs4 192.0.2.4:443 AAAA cert=y iat-mode=0", 7]}},
            {"bridges":{"type":"meek","source":"builtin","bridge_strings":["meek_lite 192.0.2.20:80 url=https://cdn.example front=www.example"]}}],
            "country":"RU"}"#;
        let got = read(body)?;
        let shape: Vec<_> = got.ways.iter().map(|way| (way.kind, way.lines.len())).collect();
        assert_eq!(shape, [("snowflake", 1), ("webtunnel", 1), ("obfs4", 2), ("meek", 1)]);
        assert_eq!(got.country.as_deref(), Some("ru"));
        Ok(())
    }

    #[test]
    fn a_copy_gives_only_the_public_kinds_and_no_address_of_a_home_network() {
        for (kind, line) in [("obfs4", "obfs4 45.145.95.6:27015 AAAA cert=x"), ("obfs4", "obfs4 [2a0c:4d80:42:702::1]:27015 AAAA cert=x"),
            ("snowflake", "snowflake 192.0.2.3:80 AAAA url=https://a.example"), ("meek", "meek_lite 192.0.2.20:80 url=https://a.example"),
            ("snowflake", "snowflake [2001:db8::3]:80 AAAA url=https://a.example")] {
            assert!(from_public_list(kind, line), "{line}");
        }
        for (kind, line) in [("webtunnel", "webtunnel [2001:db8::1]:443 AAAA url=https://a.example"), ("obfs4", "obfs4 127.0.0.1:80 AAAA cert=x"),
            ("obfs4", "obfs4 192.168.1.1:80 AAAA cert=x"), ("obfs4", "obfs4 10.0.0.1:80 AAAA cert=x"), ("obfs4", "obfs4 169.254.1.1:80 AAAA cert=x"),
            ("obfs4", "obfs4 100.64.0.1:80 AAAA cert=x"), ("obfs4", "obfs4 [::1]:80 AAAA cert=x"), ("obfs4", "obfs4 [fe80::1]:80 AAAA cert=x"),
            ("obfs4", "obfs4 [fd00::1]:80 AAAA cert=x"), ("obfs4", "obfs4 [::ffff:127.0.0.1]:80 AAAA cert=x"), ("obfs4", "obfs4 router.home:80 AAAA")] {
            assert!(!from_public_list(kind, line), "{line}");
        }
    }

    #[test]
    fn an_answer_without_ways_is_no_failure_and_a_broken_one_is() -> Result<(), MoatError> {
        // a country where Tor is open, as the service answers for it
        assert_eq!(read(br#"{"country":"us"}"#)?, Bridges { ways: Vec::new(), country: Some("us".into()) });
        assert_eq!(read(br#"{"errors":[{"code":404}]}"#)?, Bridges::default());
        assert_eq!(read(b"not json"), Err(MoatError::Answer));
        Ok(())
    }

    #[test]
    fn no_kind_takes_more_than_its_share() -> Result<(), MoatError> {
        let lines: Vec<String> = (0..40).map(|n| format!("obfs4 192.0.2.1:{} AAAA cert=x", 1000 + n)).collect();
        let long = format!("obfs4 192.0.2.1:1 AAAA cert={}", "x".repeat(LONGEST));
        let given = [vec![long], lines].concat();
        let body = serde_json::json!({ "settings": [{ "bridges": { "type": "obfs4", "bridge_strings": given } }] });
        let got = read(body.to_string().as_bytes())?;
        assert_eq!(got.ways.first().map(|way| way.lines.len()), Some(MOST_LINES));
        assert!(got.ways.iter().flat_map(|way| &way.lines).all(|line| line.len() <= LONGEST));
        Ok(())
    }
}
