//! Independent, authenticated HTTPS clock observations over the chosen route.
//! A single response never decides the time. The caller combines observations
//! from separate operators, including their round-trip bounds and clock floor.

use super::{direct, left, Asker};
use crate::{date, deadline::Socket, Source};
use ring::rand::{SecureRandom, SystemRandom};
use rustls::{pki_types::ServerName, ClientConnection, StreamOwned};
use std::io::{Read, Write};
use std::time::{Duration, Instant};

const LIMIT: usize = 16 * 1024;

/// Read the HTTP Date of one successful, uncached HEAD response in Unix seconds.
/// Only use preselected HTTPS hosts. For Direct, isolate the system resolver on
/// a worker as it can block past the deadline. Late answers are never accepted.
pub fn sample(asker: &Asker, source: &Source, within: Duration) -> Result<u64, &'static str> {
    let deadline = Instant::now()
        .checked_add(within.min(crate::time::RTT_MAX))
        .ok_or("deadline")?;
    let name = ServerName::try_from(source.host.clone()).map_err(|_| "host")?;
    if source.port != 443 || !matches!(name, ServerName::DnsName(_)) {
        return Err("host");
    }
    let budget = left(deadline).map_err(|_| "deadline")?;
    // A routed connector owns *all* resolution, including on failure.
    let (socket, _) = match &asker.connector {
        Some(connect) => connect(source, budget).map_err(|_| "route")?,
        None => direct(&asker.local_addresses(source), deadline).map_err(|_| "connect")?,
    };
    let client = ClientConnection::new(asker.config.clone(), name).map_err(|_| "tls")?;
    let mut stream = StreamOwned::new(client, Socket(socket, deadline));
    let mut random = [0; 16];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| "entropy")?;
    stream
        .write_all(request(&source.host, random).as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|_| "tls write")?;
    let seconds = read_date(stream)?;
    left(deadline).map_err(|_| "deadline")?;
    Ok(seconds)
}

// One nonce per host per attempt. No reusable identifier, wallet, network,
// chain height, account, application version or API path goes to the site.
fn request(host: &str, random: [u8; 16]) -> String {
    let nonce = u128::from_be_bytes(random);
    format!(
        "HEAD /?t={nonce:032x} HTTP/1.1\r\n\
         Host: {host}\r\n\
         Cache-Control: no-cache, no-store, max-age=0\r\n\
         Pragma: no-cache\r\n\
         Connection: close\r\n\r\n"
    )
}

fn read_date(mut stream: impl Read) -> Result<u64, &'static str> {
    let mut head = Vec::with_capacity(2048);
    let mut chunk = [0; 2048];
    while head.len() < LIMIT {
        let n = stream.read(&mut chunk).map_err(|_| "tls read")?;
        if n == 0 {
            return Err("incomplete headers");
        }
        let start = head.len().saturating_sub(3);
        head.extend_from_slice(chunk.get(..n).ok_or("read length")?);
        if head.len() > LIMIT {
            return Err("large headers");
        }
        if head
            .get(start..)
            .is_some_and(|tail| tail.windows(4).any(|v| v == b"\r\n\r\n"))
        {
            // HEAD may describe an arbitrary Content-Length, but no body.
            let block = head.strip_suffix(b"\r\n\r\n").ok_or("trailing bytes")?;
            return parse(std::str::from_utf8(block).map_err(|_| "header encoding")?);
        }
    }
    Err("large headers")
}

fn parse(head: &str) -> Result<u64, &'static str> {
    let mut lines = head.split("\r\n");
    let status = lines.next().ok_or("missing status")?;
    if !(status.starts_with("HTTP/1.1 200 ") || status.starts_with("HTTP/1.0 200 "))
        || status.chars().any(char::is_control)
    {
        return Err("status");
    }
    let mut stamp = None;
    for line in lines {
        let (key, value) = line.split_once(':').ok_or("header")?;
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_|~\x60".contains(&b))
            || value.bytes().any(|b| b.is_ascii_control() && b != b'\t')
        {
            return Err("header");
        }
        if key.eq_ignore_ascii_case("date") {
            if stamp.is_some() {
                return Err("duplicate date");
            }
            stamp = Some(date::parse(value.trim_matches([' ', '\t'])).ok_or("bad date")?);
        }
        // As with Grin's HTTPS responses even Age: 0 denotes a cache.
        if key.eq_ignore_ascii_case("age") || key.eq_ignore_ascii_case("warning") {
            return Err("cache");
        }
        if ["cache-status", "cf-cache-status", "x-cache"]
            .iter()
            .any(|name| key.eq_ignore_ascii_case(name))
        {
            let hint = value.to_ascii_lowercase();
            if hint.contains("hit") || hint.contains("stale") {
                return Err("cache");
            }
        }
    }
    stamp.ok_or("missing date")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    #[test]
    fn only_fresh_successful_headers() {
        let date = "Thu, 01 Jan 1970 00:00:00 GMT";
        let ok = format!("HTTP/1.1 200 OK\r\ndAtE: {date}\r\n");
        let head = format!("{ok}Content-Length: 999999999\r\n\r\n");
        assert_eq!(read_date(head.as_bytes()), Ok(0));
        assert!(read_date(format!("{head}other").as_bytes()).is_err());
        assert!(read_date(ok.as_bytes()).is_err());
        assert!(read_date(vec![b'x'; LIMIT].as_slice()).is_err());
        for bad in [
            "HTTP/1.1 200 OK\r\n".to_string(),
            ok.replace("200", "302"),
            ok.replace("200", "503"),
            ok.replace("Thu", "Fri"),
            ok.replace("dAtE:", "Date :"),
            format!("{ok}Date: {date}\r\n"),
            format!("{ok}aGe: 0\r\n"),
            format!("{ok}Age: 80\r\n"),
            format!("{ok}X-Cache: TCP_HIT\r\n"),
            format!("{ok}Cache-Status: cache1; hit\r\n"),
            format!("{ok}CF-Cache-Status: STALE\r\n"),
            format!("{ok}X: y\nAge: 1\r\n"),
        ] {
            assert!(read_date(format!("{bad}\r\n").as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn routed_failure_never_retries_direct() -> Result<(), super::super::Failure> {
        let called = Arc::new(AtomicBool::new(false));
        let mark = called.clone();
        let asker = Asker::new()?.with_connector(move |_, _| {
            mark.store(true, Ordering::Release);
            Err(std::io::ErrorKind::TimedOut.into())
        });
        let mut src = Source::listed("fixture", None, "clock.invalid");
        assert_eq!(sample(&asker, &src, Duration::ZERO), Err("deadline"));
        assert!(!called.load(Ordering::Acquire));
        assert_eq!(sample(&asker, &src, Duration::from_secs(1)), Err("route"));
        assert!(called.swap(false, Ordering::AcqRel));
        src.host.push_str("\r\nCookie: x");
        assert_eq!(sample(&asker, &src, Duration::from_secs(1)), Err("host"));
        assert!(!called.load(Ordering::Acquire));
        Ok(())
    }

    #[test]
    fn request_is_single_use_and_contains_no_product_or_wallet_details() {
        let one = request("clock.invalid", [1; 16]);
        assert_ne!(one, request("clock.invalid", [2; 16]));
        assert!(one.starts_with("HEAD /?t="));
        assert!(one.ends_with("Connection: close\r\n\r\n"));
        assert!(one.contains("Cache-Control: no-cache, no-store, max-age=0\r\n"));
        assert!(!one.contains(super::super::AGENT));
    }
}
