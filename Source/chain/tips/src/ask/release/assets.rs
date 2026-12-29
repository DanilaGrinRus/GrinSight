//! Bounded HTTPS requests to the official release repository and its asset hosts.
use super::{Asker, HOST, MAX_HEADERS};
use crate::ask::AGENT;
use crate::deadline::Socket;
use rustls::pki_types::ServerName;
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};

const RELEASE_HOSTS: &[&str] = &[HOST, "release-assets.githubusercontent.com"];
const REDIRECTS: usize = 5;
const CONNECT_WAIT: Duration = Duration::from_secs(12);
const HEADER_WAIT: Duration = Duration::from_secs(15);
const IDLE_WAIT: Duration = Duration::from_secs(20);
const TRANSFER_WAIT: Duration = Duration::from_secs(2 * 60 * 60);
const CANCEL_POLL: Duration = Duration::from_millis(500);
const CHUNK: usize = 32 * 1024;

/// Why an official release asset could not be fetched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetError {
    /// The server returned HTTP 404.
    Missing,
    /// The network route, connection, TLS or request failed.
    Network,
    /// A redirect was malformed, unauthorized or beyond the hop limit.
    Redirect,
    /// The response exceeded a local limit.
    Size,
    /// The reply did not describe an unambiguous complete or resumed asset.
    Response,
    /// The response was cut off, so received bytes may be retained for a retry.
    Interrupted,
    /// The user or caller cancelled the transfer.
    Cancelled,
    /// The caller could not store the streamed bytes.
    Storage,
}

/// The caller supplies a bound and the length of any locally retained prefix.
pub struct AssetRequest<'a> {
    /// Official release number without the tag's leading `v`.
    pub version: &'a str,
    /// Exact filename within the official release.
    pub filename: &'a str,
    /// Maximum total size of the asset, including any retained prefix.
    pub limit: u64,
    /// Number of bytes already available for this asset, or zero.
    pub offset: u64,
}

#[derive(Debug, PartialEq, Eq)]
struct Target {
    host: String,
    path: String,
}

impl Target {
    fn redirect(&self, location: &str) -> Result<Self, AssetError> {
        let (host, path) = if let Some(https) = location.strip_prefix("https://") {
            let (host, suffix) = https.split_once('/').ok_or(AssetError::Redirect)?;
            (host, format!("/{suffix}"))
        } else {
            (self.host.as_str(), location.to_owned())
        };
        if !RELEASE_HOSTS.contains(&host) {
            return Err(AssetError::Redirect);
        }
        if !path.starts_with('/')
            || path.starts_with("//")
            || path.len() > MAX_HEADERS
            || !path
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'#'))
        {
            return Err(AssetError::Redirect);
        }
        Ok(Self {
            host: host.to_owned(),
            path,
        })
    }

    fn request(&self, offset: u64) -> String {
        let range = if offset == 0 {
            String::new()
        } else {
            format!("Range: bytes={offset}-\r\n")
        };
        format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {AGENT}\r\nAccept-Encoding: identity\r\n{range}Connection: close\r\n\r\n",
            self.path, self.host,
        )
    }
}

#[derive(Default)]
struct Head<'a> {
    status: u16,
    length: Option<u64>,
    range: Option<&'a str>,
    location: Option<&'a str>,
    transfer_encoded: bool,
    encoded: bool,
}

fn number(input: &str) -> Option<u64> {
    (!input.is_empty() && input.bytes().all(|b| b.is_ascii_digit()))
        .then(|| input.parse().ok())
        .flatten()
}

fn head(raw: &[u8]) -> Result<Head<'_>, AssetError> {
    let mut lines = std::str::from_utf8(raw)
        .map_err(|_| AssetError::Response)?
        .split("\r\n");
    let code = crate::http::status(lines.next().ok_or(AssetError::Response)?)
        .map_err(|_| AssetError::Response)?;
    let mut response = Head {
        status: code,
        ..Head::default()
    };
    for line in lines {
        let (key, value) = line.split_once(':').ok_or(AssetError::Response)?;
        let value = value.trim_matches([' ', '\t']);
        if key.eq_ignore_ascii_case("Content-Length") {
            if response
                .length
                .replace(number(value).ok_or(AssetError::Response)?)
                .is_some()
            {
                return Err(AssetError::Response);
            }
        } else if key.eq_ignore_ascii_case("Content-Range") {
            if response.range.replace(value).is_some() {
                return Err(AssetError::Response);
            }
        } else if key.eq_ignore_ascii_case("Location") {
            if response.location.replace(value).is_some() {
                return Err(AssetError::Response);
            }
        } else if key.eq_ignore_ascii_case("Transfer-Encoding") {
            response.transfer_encoded = true;
        } else if key.eq_ignore_ascii_case("Content-Encoding")
            && !value.eq_ignore_ascii_case("identity")
        {
            response.encoded = true;
        }
    }
    Ok(response)
}

#[derive(Debug, PartialEq, Eq)]
struct Span {
    offset: u64,
    length: u64,
    total: u64,
}

fn content_range(value: &str) -> Option<(u64, u64, u64)> {
    let (bounds, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = bounds.split_once('-')?;
    Some((number(start)?, number(end)?, number(total)?))
}

fn span(response: &Head<'_>, request: &AssetRequest<'_>) -> Result<Span, AssetError> {
    if response.status == 404 {
        return Err(AssetError::Missing);
    }
    if response.transfer_encoded || response.encoded {
        return Err(AssetError::Response);
    }
    let length = response
        .length
        .filter(|n| *n != 0)
        .ok_or(AssetError::Response)?;
    let (offset, total) = match response.status {
        200 if response.range.is_none() => (0, length),
        206 if request.offset != 0 => {
            let (start, end, total) = response
                .range
                .and_then(content_range)
                .ok_or(AssetError::Response)?;
            if request.offset != start
                || end.checked_add(1) != Some(total)
                || total.checked_sub(start) != Some(length)
            {
                return Err(AssetError::Response);
            }
            (start, total)
        }
        _ => return Err(AssetError::Response),
    };
    if total > request.limit {
        return Err(AssetError::Size);
    }
    Ok(Span {
        offset,
        length,
        total,
    })
}

fn active(cancelled: &impl Fn() -> bool) -> Result<(), AssetError> {
    if cancelled() {
        Err(AssetError::Cancelled)
    } else {
        Ok(())
    }
}

fn read_some(
    reader: &mut impl Read,
    buffer: &mut [u8],
    deadline: Instant,
    cancelled: &impl Fn() -> bool,
) -> Result<usize, AssetError> {
    loop {
        active(cancelled)?;
        if Instant::now() >= deadline {
            return Err(AssetError::Interrupted);
        }
        match reader.read(buffer) {
            Ok(n) => return Ok(n),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                ) => {}
            Err(_) => return Err(AssetError::Interrupted),
        }
    }
}

fn read_headers(
    stream: &mut impl Read,
    cancelled: &impl Fn() -> bool,
) -> Result<(Vec<u8>, usize), AssetError> {
    let deadline = Instant::now()
        .checked_add(HEADER_WAIT)
        .ok_or(AssetError::Network)?;
    super::read_header_block(
        |buffer| read_some(stream, buffer, deadline, cancelled),
        AssetError::Interrupted,
        // headers that are too long say nothing about the package
        AssetError::Network,
    )
}

fn receive(
    stream: &mut impl Read,
    initial: &[u8],
    span: Span,
    deadline: Instant,
    cancelled: &impl Fn() -> bool,
    mut sink: impl FnMut(u64, u64, &[u8]) -> Result<(), AssetError>,
) -> Result<(), AssetError> {
    let first = u64::try_from(initial.len()).map_err(|_| AssetError::Size)?;
    let mut remaining = span.length.checked_sub(first).ok_or(AssetError::Response)?;
    active(cancelled)?;
    // Calling even with an empty slice lets the caller reset a stale prefix
    // when the server elects to answer the entire file.
    sink(span.offset, span.total, initial)?;
    let mut position = span.offset.checked_add(first).ok_or(AssetError::Size)?;
    let mut buffer = [0u8; CHUNK];
    while remaining != 0 {
        let allowed = usize::try_from(remaining)
            .unwrap_or(usize::MAX)
            .min(buffer.len());
        let idle = Instant::now()
            .checked_add(IDLE_WAIT)
            .ok_or(AssetError::Network)?;
        let bytes = buffer.get_mut(..allowed).ok_or(AssetError::Size)?;
        let n = read_some(stream, bytes, deadline.min(idle), cancelled)?;
        if n == 0 {
            return Err(AssetError::Interrupted);
        }
        active(cancelled)?;
        sink(
            position,
            span.total,
            bytes.get(..n).ok_or(AssetError::Response)?,
        )?;
        let size = u64::try_from(n).map_err(|_| AssetError::Size)?;
        remaining = remaining.checked_sub(size).ok_or(AssetError::Response)?;
        position = position.checked_add(size).ok_or(AssetError::Size)?;
    }
    active(cancelled)
}

/// A read waits for a moment only, so that a cancelled download ends soon.
/// How long the whole answer may take is counted by the readers above.
struct Paced<'a>(&'a mut rustls::StreamOwned<rustls::ClientConnection, Socket>);

impl Read for Paced<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.sock.1 = Instant::now().checked_add(CANCEL_POLL).ok_or(io::ErrorKind::TimedOut)?;
        self.0.read(buffer)
    }
}

impl Asker {
    /// Stream an official release asset to `sink`. The transport uses the
    /// caller's explicit route for each allowed redirect and authenticates
    /// its DNS name with TLS. The caller must authenticate the file itself.
    ///
    /// The sink receives (file offset, entire file length, new bytes). A
    /// resumed request may receive a full reply beginning again at offset 0.
    pub fn release_asset(
        &self,
        request: &AssetRequest<'_>,
        connect: &impl Fn(&str, Instant) -> Result<(TcpStream, SocketAddr), AssetError>,
        cancelled: &impl Fn() -> bool,
        sink: impl FnMut(u64, u64, &[u8]) -> Result<(), AssetError>,
    ) -> Result<(), AssetError> {
        if !super::version_ok(request.version)
            || request.filename.is_empty()
            || request.filename.len() > 128
            || !request
                .filename
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            || matches!(request.filename, "." | "..")
            || request.offset > request.limit
        {
            return Err(AssetError::Response);
        }
        let until = Instant::now()
            .checked_add(TRANSFER_WAIT)
            .ok_or(AssetError::Network)?;
        let mut target = Target {
            host: HOST.to_owned(),
            path: format!(
                "/DanilaGrinRus/GrinSight/releases/download/v{}/{}",
                request.version, request.filename
            ),
        };
        for _ in 0..=REDIRECTS {
            active(cancelled)?;
            let within = Instant::now()
                .checked_add(CONNECT_WAIT)
                .ok_or(AssetError::Network)?
                .min(until);
            // the caller hands over the connection itself (through Tor
            // a stream already paired to this process), not an address that
            // another program on this computer could take first
            let connection = connect(&target.host, within)?;
            active(cancelled)?;
            let name = ServerName::try_from(target.host.clone()).map_err(|_| AssetError::Network)?;
            let (mut tls, _) = self
                .secure_on(name, connection, within)
                .map_err(|_| AssetError::Network)?;
            tls.write_all(target.request(request.offset).as_bytes())
                .and_then(|()| tls.flush())
                .map_err(|_| AssetError::Network)?;
            let mut tls = Paced(&mut tls);
            let (bytes, end) = read_headers(&mut tls, cancelled)?;
            let response = head(bytes.get(..end).ok_or(AssetError::Response)?)?;
            if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
                target = target.redirect(response.location.ok_or(AssetError::Redirect)?)?;
                continue;
            }
            let span = span(&response, request)?;
            let initial = end
                .checked_add(4)
                .and_then(|start| bytes.get(start..))
                .ok_or(AssetError::Response)?;
            return receive(&mut tls, initial, span, until, cancelled, sink);
        }
        Err(AssetError::Redirect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn asset_headers_preserve_the_payload_and_honour_cancellation() -> Result<(), AssetError> {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 4";
        let wire = [raw.as_slice(), b"\r\n\r\nbody"].concat();
        let (bytes, end) = read_headers(&mut Cursor::new(&wire), &|| false)?;
        assert_eq!(end, raw.len());
        assert_eq!(bytes, wire);
        assert!(matches!(read_headers(&mut Cursor::new(&wire), &|| true), Err(AssetError::Cancelled)));
        let mut large = vec![b'a'; MAX_HEADERS.saturating_add(1)];
        large.extend_from_slice(b"\r\n\r\n");
        assert!(matches!(read_headers(&mut Cursor::new(&large), &|| false), Err(AssetError::Network)));
        Ok(())
    }

    #[test]
    fn only_approved_https_release_hosts() {
        let start = Target {
            host: HOST.to_owned(),
            path: "/release".to_owned(),
        };
        for host in RELEASE_HOSTS {
            let target = start.redirect(&format!("https://{host}/asset?signature=abc%2Fdef"));
            assert_eq!(target.as_ref().map(|t| t.host.as_str()), Ok(*host));
        }
        assert!(start.redirect("/same-host").is_ok());
        for target in [
            "https://example.com/asset",
            "https://release-assets.githubusercontent.com.evil.test/asset",
            "https://github.com@evil.test/asset",
            "https://github.com:80/asset",
            "https://github.com",
            "http://github.com/asset",
            "//evil.test/asset",
            "/\\evil.test/asset",
            "/file#fragment",
            "/file\r\nRange: bytes=1-",
        ] {
            assert_eq!(
                start.redirect(target),
                Err(AssetError::Redirect),
                "{target}"
            );
        }
    }

    fn request(offset: u64, limit: u64) -> AssetRequest<'static> {
        AssetRequest {
            version: "0.4.8",
            filename: "file",
            offset,
            limit,
        }
    }

    #[test]
    fn a_resume_requires_the_expected_range_and_full_bound() -> Result<(), AssetError> {
        let valid = head(
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-7/8\r\nContent-Length: 6",
        )?;
        assert_eq!(
            span(&valid, &request(2, 8)),
            Ok(Span {
                offset: 2,
                length: 6,
                total: 8
            })
        );
        assert_eq!(span(&valid, &request(3, 8)), Err(AssetError::Response));
        assert_eq!(span(&valid, &request(2, 7)), Err(AssetError::Size));
        let unrelated = head(
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-6/8\r\nContent-Length: 5",
        )?;
        assert_eq!(span(&unrelated, &request(2, 8)), Err(AssetError::Response));
        let full = head(b"HTTP/1.1 200 OK\r\nContent-Length: 8")?;
        assert_eq!(
            span(&full, &request(2, 8)),
            Ok(Span {
                offset: 0,
                length: 8,
                total: 8
            })
        );
        Ok(())
    }

    #[test]
    fn a_short_reply_leaves_a_prefix_for_retry_and_cancel_stops_writes() -> Result<(), AssetError> {
        let until = Instant::now()
            .checked_add(Duration::from_secs(1))
            .ok_or(AssetError::Network)?;
        let mut received = vec![b'a', b'b'];
        let mut data = Cursor::new(b"de");
        let mut put = |offset, total, bytes: &[u8]| {
            assert_eq!(u64::try_from(received.len()).ok(), Some(offset));
            assert_eq!(total, 8);
            received.extend_from_slice(bytes);
            Ok(())
        };
        assert_eq!(
            receive(
                &mut data,
                b"c",
                Span {
                    offset: 2,
                    length: 6,
                    total: 8
                },
                until,
                &|| false,
                &mut put,
            ),
            Err(AssetError::Interrupted)
        );
        assert_eq!(
            receive(
                &mut Cursor::new(b"gh"),
                b"f",
                Span {
                    offset: 5,
                    length: 3,
                    total: 8
                },
                until,
                &|| false,
                &mut put,
            ),
            Ok(())
        );
        assert_eq!(
            receive(
                &mut Cursor::new(b"ab"),
                b"",
                Span {
                    offset: 0,
                    length: 2,
                    total: 2
                },
                until,
                &|| true,
                &mut put,
            ),
            Err(AssetError::Cancelled)
        );
        assert_eq!(received, b"abcdefgh");
        Ok(())
    }

    #[test]
    fn a_signed_asset_is_downloaded_only_with_unambiguous_framing() -> Result<(), AssetError> {
        assert!(head(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\ncontent-length: 8").is_err());
        assert!(head(b"HTTP/1.1 302 Found\r\nLocation: /first\r\nLocation: /second").is_err());
        for raw in [
            b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nTransfer-Encoding: chunked".as_slice(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nContent-Encoding: gzip".as_slice(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 0".as_slice(),
        ] {
            assert_eq!(span(&head(raw)?, &request(0, 8)), Err(AssetError::Response));
        }
        Ok(())
    }
}
