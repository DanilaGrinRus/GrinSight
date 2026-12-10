//! 0.5.3: WebTunnel bridges from the Tor Project's circumvention settings
//! service (Moat), as Tor Browser asks for them.
//!
//! The service gives WebTunnel bridges for the country it sees the request
//! come from (or the one named), and none that are built in. What reaches it
//! is a stream the caller opened: through a domain-fronted CDN (the meek
//! transport) or through a Tor that already works. TLS is to
//! `bridges.torproject.org` itself, checked against the compiled-in
//! authorities, whatever carries it.
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The service's host, for TLS and HTTP.
pub const HOST: &str = "bridges.torproject.org";
/// The CDN and its fronts that carry the request where the service is
/// blocked, as Tor Browser has them (`extensions.torlauncher.bridgedb_targets`).
pub const REFLECTOR: &str = "https://1723079976.rsc.cdn77.org";
/// The fronts, tried in turn.
pub const FRONTS: &[&str] = &["cdn.zk.mk", "www.cdn77.com"];
/// The largest answer read.
const MOST: usize = 256 * 1024;
/// The most bridge lines taken from one answer.
const MOST_LINES: usize = 16;

/// Why no bridges came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoatError {
    /// TLS or the stream failed.
    Connect,
    /// It took too long.
    Late,
    /// The answer is not one of the service.
    Answer,
    /// The service gave no WebTunnel bridge.
    None,
}

impl std::fmt::Display for MoatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            MoatError::Connect => "the bridge service could not be reached",
            MoatError::Late => "the bridge service did not answer in time",
            MoatError::Answer => "the bridge service gave an answer that could not be read",
            MoatError::None => "the bridge service gave no WebTunnel bridge",
        })
    }
}

/// What the service gave.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bridges {
    /// WebTunnel bridge lines.
    pub lines: Vec<String>,
    /// The country the service answered for, as it says it.
    pub country: Option<String>,
}

fn config() -> Result<Arc<ClientConfig>, MoatError> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| MoatError::Connect)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// One request to the service over `socket`: `path` under `/moat`, with the
/// JSON `body`; the body of a 200 answer.
fn post(socket: TcpStream, path: &str, body: &str, deadline: Instant) -> Result<Vec<u8>, MoatError> {
    let left = || deadline.checked_duration_since(Instant::now()).filter(|left| !left.is_zero()).ok_or(MoatError::Late);
    socket.set_read_timeout(Some(left()?)).map_err(|_| MoatError::Connect)?;
    socket.set_write_timeout(Some(left()?)).map_err(|_| MoatError::Connect)?;
    let name = ServerName::try_from(HOST).map_err(|_| MoatError::Connect)?;
    let connection = ClientConnection::new(config()?, name).map_err(|_| MoatError::Connect)?;
    let mut tls = StreamOwned::new(connection, socket);
    // HTTP/1.0: the answer ends with the connection, never in chunks
    let request = format!(
        "POST /moat{path} HTTP/1.0\r\nHost: {HOST}\r\nContent-Type: application/vnd.api+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    tls.write_all(request.as_bytes()).map_err(|_| MoatError::Connect)?;
    tls.flush().map_err(|_| MoatError::Connect)?;
    let mut answer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        tls.sock.set_read_timeout(Some(left()?)).map_err(|_| MoatError::Connect)?;
        match tls.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                answer.extend_from_slice(chunk.get(..n).unwrap_or_default());
                if answer.len() > MOST {
                    return Err(MoatError::Answer);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Err(MoatError::Late),
            Err(_) => return Err(MoatError::Connect),
        }
    }
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n").ok_or(MoatError::Answer)?;
    let head = std::str::from_utf8(answer.get(..end).ok_or(MoatError::Answer)?).map_err(|_| MoatError::Answer)?;
    let status = head.split_whitespace().nth(1).ok_or(MoatError::Answer)?;
    if status != "200" {
        return Err(MoatError::Answer);
    }
    Ok(answer.get(end.saturating_add(4)..).unwrap_or_default().to_vec())
}

/// The WebTunnel lines and the country of an answer of the service.
pub fn read(body: &[u8]) -> Result<Bridges, MoatError> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| MoatError::Answer)?;
    let country = value.get("country").and_then(serde_json::Value::as_str)
        .filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()))
        .map(str::to_ascii_lowercase);
    let mut lines = Vec::new();
    for setting in value.get("settings").and_then(serde_json::Value::as_array).into_iter().flatten() {
        let Some(bridges) = setting.get("bridges") else { continue };
        if bridges.get("type").and_then(serde_json::Value::as_str) != Some("webtunnel") {
            continue;
        }
        for line in bridges.get("bridge_strings").and_then(serde_json::Value::as_array).into_iter().flatten() {
            let Some(line) = line.as_str().map(str::trim) else { continue };
            // one line, of WebTunnel, printable, of a sane length
            let good = line.starts_with("webtunnel ") && line.contains("url=https://") && line.len() <= 1024
                && line.chars().all(|c| !c.is_control());
            if good && !lines.iter().any(|kept: &String| kept == line) && lines.len() < MOST_LINES {
                lines.push(line.to_owned());
            }
        }
    }
    Ok(Bridges { lines, country })
}

/// Ask the service for WebTunnel bridges over `socket`, for `country` if
/// one is named (two letters), else for where the request comes from.
/// `open` gives a second stream for the second question when the first
/// gave none (the defaults of the service).
pub fn webtunnel(
    socket: TcpStream,
    country: Option<&str>,
    mut open: impl FnMut() -> Option<TcpStream>,
    within: Duration,
) -> Result<Bridges, MoatError> {
    let deadline = Instant::now().checked_add(within).ok_or(MoatError::Late)?;
    let country = country.filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()));
    let body = match country {
        Some(country) => serde_json::json!({ "country": country.to_ascii_lowercase(), "transports": ["webtunnel"] }),
        None => serde_json::json!({ "transports": ["webtunnel"] }),
    };
    let first = read(&post(socket, "/circumvention/settings", &body.to_string(), deadline)?)?;
    if !first.lines.is_empty() {
        return Ok(first);
    }
    let Some(second) = open() else { return Err(MoatError::None) };
    let defaults = read(&post(second, "/circumvention/defaults", &serde_json::json!({ "transports": ["webtunnel"] }).to_string(), deadline)?)?;
    if defaults.lines.is_empty() {
        return Err(MoatError::None);
    }
    Ok(Bridges { lines: defaults.lines, country: first.country.or(defaults.country) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_webtunnel_lines_of_the_answer_are_taken() -> Result<(), MoatError> {
        let body = br#"{"settings":[
            {"bridges":{"type":"obfs4","source":"bridgedb","bridge_strings":["obfs4 192.0.2.1:443 AAAA cert=x iat-mode=0"]}},
            {"bridges":{"type":"webtunnel","source":"bridgedb","bridge_strings":[
                "webtunnel [2001:db8::1]:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 url=https://example.org/a ver=0.0.1",
                "webtunnel [2001:db8::1]:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 url=https://example.org/a ver=0.0.1",
                "webtunnel 192.0.2.2:443 FFFF url=http://plain.example/b",
                "webtunnel 192.0.2.3:443 FFFF url=https://two.example/c\nobfs4 bad"]}}],
            "country":"RU"}"#;
        let got = read(body)?;
        assert_eq!(got.lines.len(), 1, "{:?}", got.lines);
        assert_eq!(got.country.as_deref(), Some("ru"));
        assert_eq!(read(br#"{"errors":[{"code":404}]}"#)?, Bridges::default());
        assert_eq!(read(b"not json"), Err(MoatError::Answer));
        Ok(())
    }
}
