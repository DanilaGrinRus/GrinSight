//! Direct NTS observation (RFC 8915). The caller decides if direct access
//! is allowed. No fallback to unsigned NTP, no retained cookies or tickets.
mod wire;

use crate::deadline::Socket;
use rustls::{
    client::Resumption, pki_types::ServerName, ClientConfig, ClientConnection, RootCertStore,
    StreamOwned,
};
use std::{
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

type N<T> = Result<T, &'static str>;
const KE_PORT: u16 = 4460;
const NTP_PORT: u16 = 123;
const LABEL: &[u8] = b"EXPORTER-network-time-security";

/// One authenticated server transmit time, in UNIX seconds. Only for a
/// direct route. All I/O shares one deadline including system resolution.
pub fn sample(host: &str, within: Duration) -> N<u64> {
    let zone = match host {
        "time.cloudflare.com" => "cloudflare.com",
        "nts.netnod.se" => "netnod.se",
        "ptbtime1.ptb.de" => "ptb.de",
        "ntppool1.time.nl" => "time.nl",
        _ => return Err("nts-host"),
    };
    let until = Instant::now()
        .checked_add(within.min(Duration::from_secs(30)))
        .ok_or("nts-time")?;
    let addresses = resolve(host, KE_PORT, until)?;
    let mut tcp = None;
    for addr in addresses {
        if let Ok(s) = TcpStream::connect_timeout(&addr, left(until)?.min(Duration::from_secs(3))) {
            tcp = Some((s, addr.ip()));
            break;
        }
    }
    let (stream, ip) = tcp.ok_or("nts-connect")?;
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut cfg =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|_| "nts-tls")?
            .with_root_certificates(roots)
            .with_no_client_auth();
    cfg.alpn_protocols = vec![b"ntske/1".to_vec()];
    cfg.resumption = Resumption::disabled();
    let name = ServerName::try_from(host.to_owned()).map_err(|_| "nts-host")?;
    let conn = ClientConnection::new(Arc::new(cfg), name).map_err(|_| "nts-tls")?;
    let mut tls = StreamOwned::new(conn, Socket(stream, until));
    while tls.conn.is_handshaking() {
        tls.conn
            .complete_io(&mut tls.sock)
            .map_err(|_| "nts-handshake")?;
    }
    if tls.conn.alpn_protocol() != Some(b"ntske/1".as_slice()) {
        return Err("nts-alpn");
    }
    let mut c2s = Zeroizing::new([0u8; 32]);
    let mut s2c = Zeroizing::new([0u8; 32]);
    tls.conn
        .export_keying_material(&mut *c2s, LABEL, Some(&[0, 0, 0, 15, 0]))
        .map_err(|_| "nts-export")?;
    tls.conn
        .export_keying_material(&mut *s2c, LABEL, Some(&[0, 0, 0, 15, 1]))
        .map_err(|_| "nts-export")?;
    // NTPv4, AEAD_AES_SIV_CMAC_256, End of Message.
    tls.write_all(&[128, 1, 0, 2, 0, 0, 128, 4, 0, 2, 0, 15, 128, 0, 0, 0])
        .map_err(|_| "nts-request")?;
    tls.flush().map_err(|_| "nts-request")?;
    let ke = negotiate(&mut tls)?;
    tls.conn.send_close_notify();
    let _ = tls.flush();
    drop(tls);

    let endpoint = match ke.server {
        None => ip,
        Some(ref name) if name == host || name.parse::<IpAddr>().ok() == Some(ip) => ip,
        Some(ref name) if same_zone(name, zone) => {
            let addrs = resolve(name, NTP_PORT, until)?;
            addrs
                .iter()
                .find(|a| a.is_ipv4() == ip.is_ipv4())
                .or_else(|| addrs.first())
                .ok_or("nts-address")?
                .ip()
        }
        _ => return Err("nts-redirect"),
    };
    let (bytes, id, origin) = wire::query(&ke.cookie, &c2s)?;
    let udp = UdpSocket::bind(if endpoint.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })
    .map_err(|_| "nts-udp")?;
    udp.connect(SocketAddr::new(endpoint, NTP_PORT))
        .map_err(|_| "nts-udp")?;
    udp.set_write_timeout(Some(left(until)?))
        .map_err(|_| "nts-udp")?;
    if udp.send(&bytes).map_err(|_| "nts-send")? != bytes.len() {
        return Err("nts-send");
    }
    udp.set_read_timeout(Some(left(until)?))
        .map_err(|_| "nts-udp")?;
    let mut reply = [0u8; 2048];
    let n = udp.recv(&mut reply).map_err(|_| "nts-recv")?;
    if n > bytes.len() {
        return Err("nts-length");
    }
    let time = wire::verify(reply.get(..n).ok_or("nts-length")?, &s2c, &id, &origin)?;
    left(until)?;
    Ok(time)
}

struct Negotiation {
    cookie: Zeroizing<Vec<u8>>,
    server: Option<String>,
}

fn negotiate(mut stream: impl Read) -> N<Negotiation> {
    let (mut protocol, mut algorithm, mut port) = (false, false, false);
    let mut cookie = None;
    let mut server = None;
    // Bound work to 64 records (up to 64 KiB of record bodies).
    for _ in 0..64 {
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).map_err(|_| "nts-ke-read")?;
        let [a, b, c, d] = header;
        let kind = u16::from_be_bytes([a, b]);
        let len = usize::from(u16::from_be_bytes([c, d]));
        if len > 1024 {
            return Err("nts-ke-size");
        }
        let mut body = Zeroizing::new(vec![0u8; len]);
        stream.read_exact(&mut body).map_err(|_| "nts-ke-read")?;
        match kind & 0x7fff {
            0 if kind == 0x8000 && len == 0 && protocol && algorithm => {
                return Ok(Negotiation {
                    cookie: cookie.ok_or("nts-no-cookie")?,
                    server,
                });
            }
            1 if !protocol && kind == 0x8001 && body.as_slice() == [0, 0] => protocol = true,
            4 if !algorithm && body.as_slice() == [0, 15] => algorithm = true,
            5 if (12..=1024).contains(&len) && len.is_multiple_of(4) => {
                if cookie.is_none() {
                    cookie = Some(body);
                }
            }
            6 if server.is_none() && (1..=254).contains(&len) && body.is_ascii() => {
                let raw = std::str::from_utf8(&body).map_err(|_| "nts-server")?;
                server = Some(raw.strip_suffix('.').unwrap_or(raw).to_ascii_lowercase());
            }
            7 if !port && body.as_slice() == NTP_PORT.to_be_bytes() => port = true,
            0..=7 => return Err("nts-negotiation"),
            _ if kind & 0x8000 != 0 => return Err("nts-critical"),
            _ => {}
        }
    }
    Err("nts-ke-limit")
}

fn same_zone(name: &str, zone: &str) -> bool {
    name.strip_suffix(zone)
        .is_some_and(|prefix| prefix.ends_with('.'))
        && name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn left(until: Instant) -> N<Duration> {
    until
        .checked_duration_since(Instant::now())
        .filter(|v| !v.is_zero())
        .ok_or("nts-time")
}

pub(crate) fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !(v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 198 && (18..=19).contains(&b))
                || (a == 192 && ((b == 0 && c == 0) || (b == 88 && c == 99))))
        }
        IpAddr::V6(v) => {
            let [a, b, ..] = v.segments();
            (0x2000..=0x3fff).contains(&a)
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
                && a != 0x2002
                && !(a == 0x3fff && b <= 0xfff)
        }
    }
}

fn resolve(host: &str, port: u16, until: Instant) -> N<Vec<SocketAddr>> {
    static WORKERS: AtomicUsize = AtomicUsize::new(0);
    struct Permit;
    impl Drop for Permit {
        fn drop(&mut self) {
            WORKERS.fetch_sub(1, Ordering::Relaxed);
        }
    }
    left(until)?;
    if WORKERS.fetch_add(1, Ordering::Relaxed) >= 8 {
        WORKERS.fetch_sub(1, Ordering::Relaxed);
        return Err("nts-dns-busy");
    }
    let permit = Permit;
    let (tx, rx) = mpsc::sync_channel(1);
    let fqdn = format!("{host}.");
    std::thread::Builder::new()
        .name("nts-dns".into())
        .spawn(move || {
            let _permit = permit;
            let result = (fqdn.as_str(), port)
                .to_socket_addrs()
                .ok()
                .map(|addresses| {
                    addresses
                        .filter(|addr| public(addr.ip()))
                        .take(4)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let _ = tx.send(result);
        })
        .map_err(|_| "nts-dns")?;
    let addresses = rx.recv_timeout(left(until)?).map_err(|_| "nts-dns")?;
    if addresses.is_empty() {
        return Err("nts-address");
    }
    Ok(addresses)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn exchange(extra: &[u8]) -> Vec<u8> {
        let mut out = vec![128, 1, 0, 2, 0, 0, 0, 4, 0, 2, 0, 15, 0, 5, 0, 16];
        out.extend([1; 16]);
        out.extend(extra);
        out.extend([128, 0, 0, 0]);
        out
    }

    #[test]
    fn bounded_negotiation() -> N<()> {
        let valid = exchange(&[
            0, 7, 0, 2, 0, 123, 0, 6, 0, 8, b'A', b'.', b'P', b'T', b'B', b'.', b'D', b'E',
        ]);
        let ke = negotiate(valid.as_slice())?;
        assert_eq!(ke.cookie.as_slice(), [1; 16]);
        assert_eq!(ke.server.as_deref(), Some("a.ptb.de"));
        for n in 0..valid.len() {
            assert!(negotiate(valid.get(..n).ok_or("test")?).is_err());
        }
        for extra in [
            [0, 7, 0, 2, 0, 53].as_slice(),
            &[128, 128, 0, 0],
            &[0, 5, 5, 0],
            &[128, 1, 0, 2, 0, 0],
            &[0, 4, 0, 2, 0, 15],
            &[128, 2, 0, 2, 0, 0],
        ] {
            assert!(negotiate(exchange(extra).as_slice()).is_err());
        }
        assert!(
            negotiate([128, 1, 0, 2, 0, 0, 0, 4, 0, 2, 0, 15, 128, 0, 0, 0].as_slice()).is_err()
        );
        assert!(negotiate(exchange(&[0, 128, 0, 0]).as_slice()).is_ok());
        Ok(())
    }

    #[test]
    fn destinations_closed_by_default() -> N<()> {
        assert_eq!(sample("localhost", Duration::from_secs(1)), Err("nts-host"));
        assert_eq!(
            sample("time.cloudflare.com", Duration::ZERO),
            Err("nts-time")
        );
        assert!(same_zone("server.nts.netnod.se", "netnod.se"));
        for name in [
            ".netnod.se",
            "xnetnod.se",
            "x..netnod.se",
            "-.netnod.se",
            "x.netnod.se.attacker",
            "127.0.0.1",
        ] {
            assert!(!same_zone(name, "netnod.se"));
        }
        for ip in [
            "0.0.0.0",
            "10.0.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "192.0.2.1",
            "100.64.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "2001:db8::1",
            "fe80::1",
            "fd00::1",
        ] {
            assert!(!public(ip.parse().map_err(|_| "test")?));
        }
        assert!(public("1.1.1.1".parse().map_err(|_| "test")?));
        assert!(public("2606:4700:4700::1111".parse().map_err(|_| "test")?));
        Ok(())
    }
}
