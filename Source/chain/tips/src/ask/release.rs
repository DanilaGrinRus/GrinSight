//! Read GitHub's latest published stable release redirect, without following it.
use super::{failure, limit, Asker, Failure};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use rustls::pki_types::ServerName;
use std::time::{Duration, Instant};

pub mod assets;

/// Fixed peer name for both Tor and direct connections.
pub const HOST: &str = "github.com";
/// Version of the application shipping this release client.
pub const PRODUCT_VERSION: &str = env!("GRINSIGHT_PRODUCT_VERSION");
const TAG_PATH: &str = "/DanilaGrinRus/GrinSight/releases/tag/v";
const MAX_HEADERS: usize = 16 * 1024;
const REQUEST: &[u8] = concat!(
    "HEAD /DanilaGrinRus/GrinSight/releases/latest HTTP/1.1\r\nHost: github.com\r\n",
    "User-Agent: GrinSight/",
    env!("GRINSIGHT_PRODUCT_VERSION"),
    "\r\nConnection: close\r\n\r\n",
).as_bytes();

impl Asker {
    /// Authenticate GitHub at the caller's chosen addresses and return just the version.
    pub fn latest_release_at(
        &self,
        addresses: &[SocketAddr],
        within: Duration,
    ) -> Result<String, Failure> {
        let deadline = Instant::now().checked_add(within).ok_or(Failure::Late)?;
        let (tls, _) = self.secure_stream(HOST, addresses, deadline)?;
        Self::release_from(tls, deadline)
    }

    /// As [`latest_release_at`](Self::latest_release_at), over a connection
    /// the caller made (through Tor, a stream already paired to this process).
    pub fn latest_release_on(&self, socket: TcpStream, within: Duration) -> Result<String, Failure> {
        let deadline = Instant::now().checked_add(within).ok_or(Failure::Late)?;
        let peer = socket.peer_addr().map_err(|_| Failure::Connect)?;
        let name = ServerName::try_from(HOST.to_owned()).map_err(|_| Failure::Name)?;
        let (tls, _) = self.secure_on(name, (socket, peer), deadline)?;
        Self::release_from(tls, deadline)
    }

    fn release_from(
        mut tls: rustls::StreamOwned<rustls::ClientConnection, TcpStream>,
        deadline: Instant,
    ) -> Result<String, Failure> {
        limit(&tls.sock, deadline)?;
        tls.write_all(REQUEST)
            .and_then(|()| tls.flush())
            .map_err(|e| failure(&e))?;
        let mut bytes = Vec::new();
        let mut chunk = [0; 1024];
        while bytes.len() < MAX_HEADERS {
            limit(&tls.sock, deadline)?;
            let n = tls.read(&mut chunk).map_err(|e| failure(&e))?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(chunk.get(..n).unwrap_or_default());
            if let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
                return bytes
                    .get(..end)
                    .and_then(tag)
                    .map(str::to_owned)
                    .ok_or(Failure::Format("no latest GrinSight release"));
            }
        }
        Err(Failure::Format("incomplete release headers"))
    }
}

fn tag(bytes: &[u8]) -> Option<&str> {
    let mut lines = std::str::from_utf8(bytes).ok()?.split("\r\n");
    let mut status = lines.next()?.split_whitespace();
    if !matches!(status.next(), Some("HTTP/1.1" | "HTTP/1.0"))
        || !matches!(status.next(), Some("302" | "307"))
    {
        return None;
    }
    let mut location = None;
    for line in lines {
        let (key, value) = line.split_once(':')?;
        if key.eq_ignore_ascii_case("location") && location.replace(value.trim()).is_some() {
            return None;
        }
    }
    let location = location?;
    let path = location
        .strip_prefix("https://github.com")
        .unwrap_or(location);
    let version = path.strip_prefix(TAG_PATH)?;
    version_ok(version).then_some(version)
}

/// Whether `version` is written as a release number: at most 32 digits,
/// capital letters and dots, and not empty.
fn version_ok(version: &str) -> bool {
    version.len() <= 32
        && !version.is_empty()
        && version
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase() || b == b'.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_release_query_uses_the_same_versioned_product_name_as_node_queries() {
        let line = format!("User-Agent: {}", super::super::AGENT);
        assert!(REQUEST.split(|byte| *byte == b'\n').any(|part| part.strip_suffix(b"\r") == Some(line.as_bytes())));
    }

    #[test]
    fn only_one_official_latest_redirect_supplies_a_version() {
        for target in [
            "https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.4.7A",
            "/DanilaGrinRus/GrinSight/releases/tag/v0.4.7A",
        ] {
            assert_eq!(
                tag(format!("HTTP/1.1 302 Found\r\nLocation: {target}").as_bytes()),
                Some("0.4.7A")
            );
        }
        for target in [
            "https://example.org/DanilaGrinRus/GrinSight/releases/tag/v2.0.0",
            "https://github.com.example.org/DanilaGrinRus/GrinSight/releases/tag/v2.0.0",
            "/DanilaGrinRus/other/releases/tag/v2.0.0",
            "/DanilaGrinRus/GrinSight/releases/tag/v2.0.0-beta",
            "/DanilaGrinRus/GrinSight/releases/tag/v2.0.0?next=x",
            "/DanilaGrinRus/GrinSight/releases/tag/v2.0.0\r\nLocation: /second",
        ] {
            assert!(tag(format!("HTTP/1.1 302 Found\r\nLocation: {target}").as_bytes()).is_none());
        }
        assert!(
            tag(b"HTTP/1.1 200 OK\r\nLocation: /DanilaGrinRus/GrinSight/releases/tag/v2.0.0")
                .is_none()
        );
    }
}
