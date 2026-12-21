//! HTTPS bootstrap only. I2P names and destinations never enter the resolver.
//! See https://i2p.net/en/docs/specs/updates/#su3-reseed-file-specification
//! Server list adapted from emissary-util 0.4.0 (MIT, see certificates.rs).
//! Only public-WebPKI HTTPS endpoints are included. No redirect or proxy support.

#[path = "certificates.rs"]
mod certificates;

include!("../../../transport/tls_provider.rs");

use futures::{stream, StreamExt};
use futures_rustls::{
    pki_types::ServerName,
    rustls::{self, ClientConfig, RootCertStore},
    TlsConnector,
};
use rand::seq::SliceRandom;
use rsa::{BoxedUint, Pkcs1v15Sign, PublicKey as RsaPublicKey};
use sha2::{Digest, Sha512};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{SocketAddr, ToSocketAddrs},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    sync::{oneshot, Semaphore},
    time::{timeout, timeout_at, Instant},
};
use tokio_util::compat::{FuturesAsyncReadCompatExt, TokioAsyncReadCompatExt};

const SERVERS: &[&str] = &[
    "reseed.stormycloud.org",
    "reseed-pl.i2pd.xyz",
    "reseed-fr.i2pd.xyz",
    "www2.mk16.de",
    "reseed2.i2p.net",
    "banana.incognet.io",
    "reseed.diva.exchange",
    "reseed.i2pgit.org",
    "i2p.novg.net",
    "reseed.onion.im",
    "reseed.memcpy.io",
    "reseed.sahil.world",
    "i2p.diyarciftci.xyz",
];

const MAX_HEADER: usize = 16 * 1024;
const MAX_BUNDLE: usize = 2 * 1024 * 1024;
const MAX_ROUTER: usize = 4096;
const MAX_ENTRIES: usize = 512;
const MAX_AGE: u64 = 7 * 24 * 60 * 60;
const MAX_CLOCK_SKEW: u64 = 60 * 60;
// Combine independent bootstrap samples when available. Once we have
// one usable sample, a slow second server must not hold up the router.
const TARGET: usize = 240;
// SSU2-only and IPv6-only routers can help with transit, but our local
// transport cannot start a session with them. Count usable first hops
// separately without removing the rest from the router database.
const FIRST_HOPS: usize = 64;

use emissary_core::primitives::{RouterAddress, RouterInfo};

// Only the original signed bytes are reusable. Never persist the router's
// identity, live connections, peer rankings, or any tunnel information.
pub const MAX_CATALOG: usize = 1024 * 1024;
// A sample can span all requested servers. Keep the aggregate byte bound
// independent of how the servers split the records into signed responses.
pub const MAX_BUNDLES: usize = 8;

fn first_hop(info: &RouterInfo) -> Option<[u8; 2]> {
    let RouterAddress::Ntcp2 {
        iv: Some(_),
        socket_address: Some(SocketAddr::V4(peer)),
        ..
    } = info.ntcp2_ipv4()?
    else {
        return None;
    };
    if !info.is_usable()
        || !info.is_reachable()
        || peer.port() == 0
        || !super::runtime::public_peer(*peer.ip())
    {
        return None;
    }
    let [a, b, _, _] = peer.ip().octets();
    Some([a, b])
}

// Bootstrap archives are assembled periodically and can lag live NetDb.
// Limit the age of their initial contact hints. This does not affect
// NetDb's own rules for accepting or replacing a live RouterInfo.
const MAX_HINT_AGE: u64 = 6 * 60 * 60;

fn recent(published_ms: u64, now: u64) -> bool {
    let issued = published_ms / 1000;
    issued <= now.saturating_add(60) && now.saturating_sub(issued) <= MAX_HINT_AGE
}

#[derive(Default)]
struct Sample {
    entries: BTreeMap<[u8; 32], Candidate>,
}

struct Candidate {
    raw: Vec<u8>,
    published: u64,
    subnet: Option<[u8; 2]>,
    floodfill: bool,
}

impl Sample {
    fn add(&mut self, entries: BTreeMap<String, Vec<u8>>, now: u64) {
        for raw in entries.into_values() {
            let Ok(info) = RouterInfo::parse::<super::runtime::Runtime>(&raw) else {
                continue;
            };
            if info.net_id() != 2 {
                continue;
            }
            let Ok(id) = <[u8; 32]>::try_from(info.identity.hash().as_ref()) else {
                continue;
            };
            let published = *info.published.date();
            if self
                .entries
                .get(&id)
                .is_some_and(|old| old.published >= published)
            {
                continue;
            }
            let subnet = first_hop(&info).filter(|_| recent(published, now));
            self.entries.insert(
                id,
                Candidate {
                    raw,
                    published,
                    subnet,
                    floodfill: info.is_floodfill(),
                },
            );
            if self.entries.len() == MAX_ENTRIES {
                break;
            }
        }
    }

    fn diverse(&self) -> bool {
        let mut nets = BTreeSet::new();
        let mut hops = 0;
        let mut floodfills = 0;
        for item in self.entries.values() {
            if let Some(net) = item.subnet {
                nets.insert(net);
                hops += 1;
                floodfills += usize::from(item.floodfill);
            }
        }
        hops >= FIRST_HOPS && nets.len() >= 24 && floodfills >= 4
    }

    fn complete(&self) -> bool {
        let total = self.entries.len();
        total >= MAX_ENTRIES || (total >= TARGET && self.diverse())
    }

    fn into_routers(self) -> Vec<Vec<u8>> {
        // With a small online sample retain transit-only entries as well.
        let prefer_recent = self.diverse();
        self.entries
            .into_values()
            .filter(|item| !prefer_recent || item.subnet.is_some())
            .map(|item| item.raw)
            .collect()
    }
}

pub(super) fn restore(bundles: &[Vec<u8>], now: u64) -> Option<Vec<Vec<u8>>> {
    if bundles.is_empty() || bundles.len() > MAX_BUNDLES {
        return None;
    }
    let mut left = MAX_CATALOG;
    let mut sample = Sample::default();
    for body in bundles {
        left = left.checked_sub(body.len())?;
        let content = check_reseed(body, now).ok()?;
        let entries = unzip(content)?;
        if sample.entries.len() < MAX_ENTRIES {
            sample.add(entries, now);
        }
    }
    sample.diverse().then(|| sample.into_routers())
}

/// Return even a partial set on timeout. Dropping this future cancels outstanding
/// downloads. The router validates each RouterInfo's own signature and network.
pub(crate) async fn reseed() -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let Ok(builder) = ClientConfig::builder_with_provider(Arc::new(tls_provider()))
        .with_safe_default_protocol_versions()
    else {
        return Default::default();
    };
    let config = builder.with_root_certificates(roots).with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let mut hosts = SERVERS.to_vec();
    hosts.shuffle(&mut rand::rng());
    let mut deadline = Instant::now() + Duration::from_secs(40);
    let mut requests = stream::iter(hosts.into_iter().take(MAX_BUNDLES))
        .map(|host| {
            let connector = &connector;
            async move {
                (
                    host,
                    timeout(Duration::from_secs(12), fetch(host, connector)).await,
                )
            }
        })
        .buffer_unordered(3);
    let mut found = Sample::default();
    let mut bundles = Vec::new();
    let mut space = MAX_CATALOG;
    while let Ok(Some((_host, result))) = timeout_at(deadline, requests.next()).await {
        let Ok(Some(body)) = result else { continue };
        let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            break;
        };
        let content = match check_reseed(&body, now.as_secs()) {
            Ok(content) => content,
            Err(_reason) => {
                #[cfg(feature = "diagnostics")]
                eprintln!("I2P reseed {_host} dropped: {_reason}");
                continue;
            }
        };
        if let Some(entries) = unzip(content) {
            found.add(entries, now.as_secs());
            if body.len() <= space {
                space -= body.len();
                bundles.push(body);
            } else {
                // Incomplete copies cannot describe the sample used here.
                space = 0;
                bundles.clear();
            }
            let count = found.entries.len();
            if count >= 100 {
                // Give a thin sample a small extra window to reach the
                // first-hop quota. Never extend an already chosen deadline.
                let grace = if found.diverse() { 4 } else { 6 };
                deadline = deadline.min(Instant::now() + Duration::from_secs(grace));
            }
            if found.complete() {
                break;
            }
        }
    }
    if !found.diverse() {
        bundles.clear();
    }
    #[cfg(feature = "diagnostics")]
    eprintln!(
        "I2P sample entries={} fresh={} bundles={}",
        found.entries.len(),
        found
            .entries
            .values()
            .filter(|r| r.subnet.is_some())
            .count(),
        bundles.len()
    );
    (found.into_routers(), bundles)
}

// Limit OS resolver calls across restarts. A queued job checks whether
// its receiver still exists. An in-progress libc lookup cannot be stopped,
// but owns no sockets or router and holds its permit until it returns.
static RESOLVERS: Semaphore = Semaphore::const_new(2);

async fn bootstrap_addresses(host: &'static str) -> Option<Vec<SocketAddr>> {
    // HTTPS transfers overlap. Queue the next lookup instead of throwing
    // away a server just because both bounded DNS workers are still busy.
    // A cancelled bootstrap may still have two libc calls blocked. Do not
    // wait indefinitely for them, even outside the outer HTTPS timeout.
    let permit = timeout(Duration::from_millis(500), RESOLVERS.acquire())
        .await
        .ok()?
        .ok()?;
    let (tx, rx) = oneshot::channel();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if !tx.is_closed() {
            let _ = tx.send(
                (host, 443)
                    .to_socket_addrs()
                    .ok()
                    .map(|it| it.take(8).collect()),
            );
        }
    });
    timeout(Duration::from_secs(4), rx).await.ok()?.ok()?
}

async fn fetch(host: &'static str, connector: &TlsConnector) -> Option<Vec<u8>> {
    if !SERVERS.contains(&host) || host.ends_with(".i2p") {
        return None;
    }
    let name = ServerName::try_from(host).ok()?;
    let mut addrs: Vec<_> = bootstrap_addresses(host).await?;
    // Some reseeders advertise unreachable IPv6 addresses. Keep IPv6 for
    // mobile networks that have no IPv4 connectivity.
    addrs.sort_by_key(|addr| addr.is_ipv6());
    let mut socket = None;
    for addr in addrs {
        let ip = addr.ip().to_canonical();
        if match ip {
            std::net::IpAddr::V4(ip) => !super::runtime::public_peer(ip),
            std::net::IpAddr::V6(ip) => {
                ip.is_loopback()
                    || ip.is_multicast()
                    || ip.is_unspecified()
                    || ip.is_unique_local()
                    || ip.is_unicast_link_local()
            }
        } {
            continue;
        }
        if let Ok(Ok(stream)) = timeout(Duration::from_secs(3), TcpStream::connect(addr)).await {
            socket = Some(stream);
            break;
        }
    }
    let mut tls = connector
        .connect(name, socket?.compat())
        .await
        .ok()?
        .compat();
    let request = format!(
        "GET /i2pseeds.su3?netid=2 HTTP/1.1\r\nHost: {host}\r\n\
         User-Agent: Wget/1.11.4\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
    );
    tls.write_all(request.as_bytes()).await.ok()?;
    tls.flush().await.ok()?;
    read_response(tls).await
}

async fn read_response(input: impl AsyncRead + Unpin) -> Option<Vec<u8>> {
    let mut reader = BufReader::new(input);
    let mut head = Vec::new();
    let mut limited = (&mut reader).take(MAX_HEADER as u64);
    while !head.ends_with(b"\r\n\r\n") {
        if limited.read_until(b'\n', &mut head).await.ok()? == 0 {
            return None;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    if !response.parse(&head).ok()?.is_complete() || response.code != Some(200) {
        return None;
    }
    let mut length = None;
    let mut chunked = false;
    for field in response.headers.iter() {
        if field.name.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() || chunked || !field.value.iter().all(u8::is_ascii_digit) {
                return None;
            }
            let len = std::str::from_utf8(field.value)
                .ok()?
                .parse::<usize>()
                .ok()?;
            if len > MAX_BUNDLE {
                return None;
            }
            length = Some(len);
        } else if field.name.eq_ignore_ascii_case("Transfer-Encoding") {
            if length.is_some() || chunked || !field.value.eq_ignore_ascii_case(b"chunked") {
                return None;
            }
            chunked = true;
        } else if field.name.eq_ignore_ascii_case("Content-Encoding")
            && !field.value.eq_ignore_ascii_case(b"identity")
        {
            return None;
        }
    }
    if chunked {
        return read_chunks(reader).await;
    }
    let mut body = Vec::new();
    let limit = length.unwrap_or(MAX_BUNDLE + 1);
    reader
        .take(limit as u64)
        .read_to_end(&mut body)
        .await
        .ok()?;
    if body.len() > MAX_BUNDLE || length.is_some_and(|len| len != body.len()) {
        return None;
    }
    Some(body)
}

async fn read_chunks(mut reader: BufReader<impl AsyncRead + Unpin>) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    let mut line = Vec::new();
    // Bound chunk metadata as well as the actual response body.
    for _ in 0..1024 {
        line.clear();
        (&mut reader)
            .take(256)
            .read_until(b'\n', &mut line)
            .await
            .ok()?;
        let httparse::Status::Complete((used, size)) = httparse::parse_chunk_size(&line).ok()?
        else {
            return None;
        };
        if used != line.len() || size > (MAX_BUNDLE - body.len()) as u64 {
            return None;
        }
        let offset = body.len();
        body.resize(offset + size as usize, 0);
        reader.read_exact(&mut body[offset..]).await.ok()?;
        let mut crlf = [0; 2];
        reader.read_exact(&mut crlf).await.ok()?;
        if crlf != *b"\r\n" {
            return None;
        }
        if size == 0 {
            return Some(body);
        }
    }
    None
}

/// Why a downloaded bundle was dropped. Signer names come from the pinned
/// table, never from the download. Times are Unix seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rejected {
    Malformed,
    UnknownSigner,
    KeyNotYetValid {
        signer: &'static str,
        not_before: u64,
    },
    KeyExpired {
        signer: &'static str,
        not_after: u64,
    },
    IssuedOutsideKeyValidity {
        signer: &'static str,
        issued: u64,
    },
    UnusableKey {
        signer: &'static str,
    },
    BadSignature {
        signer: &'static str,
    },
}

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Malformed => f.write_str("not an acceptable SU3 reseed file"),
            Self::UnknownSigner => f.write_str("signer is not pinned"),
            Self::KeyNotYetValid { signer, not_before } => {
                write!(f, "pinned key of {signer} is not valid before {not_before}")
            }
            Self::KeyExpired { signer, not_after } => {
                write!(f, "pinned key of {signer} expired at {not_after}")
            }
            Self::IssuedOutsideKeyValidity { signer, issued } => write!(
                f,
                "bundle issued at {issued}, outside the validity of the pinned key of {signer}"
            ),
            Self::UnusableKey { signer } => write!(f, "pinned key of {signer} is unusable"),
            Self::BadSignature { signer } => write!(f, "signature of {signer} does not verify"),
        }
    }
}

fn pinned_key(id: &str, issued: u64, now: u64) -> Result<(&'static str, RsaPublicKey), Rejected> {
    let &(signer, start, end, modulus) = certificates::SIGNERS
        .iter()
        .find(|row| row.0 == id)
        .ok_or(Rejected::UnknownSigner)?;
    if now > end {
        return Err(Rejected::KeyExpired {
            signer,
            not_after: end,
        });
    }
    if now < start {
        return Err(Rejected::KeyNotYetValid {
            signer,
            not_before: start,
        });
    }
    if !(start..=end).contains(&issued) {
        return Err(Rejected::IssuedOutsideKeyValidity { signer, issued });
    }
    BoxedUint::from_str_radix_vartime(modulus, 16)
        .ok()
        .and_then(|modulus| RsaPublicKey::new(modulus, BoxedUint::from(65_537_u32)).ok())
        .map(|key| (signer, key))
        .ok_or(Rejected::UnusableKey { signer })
}

#[cfg(test)]
fn signer_key(id: &str, issued: u64, now: u64) -> Option<RsaPublicKey> {
    pinned_key(id, issued, now).ok().map(|(_, key)| key)
}

#[cfg(test)]
fn verify_reseed(input: &[u8], now: u64) -> Option<&[u8]> {
    check_reseed(input, now).ok()
}

/// Accept only format 0, RSA4096/SHA512, ZIP, reseed. Nothing enters the
/// ZIP parser before the full header, signer ID and contents authenticate.
fn check_reseed(input: &[u8], now: u64) -> Result<&[u8], Rejected> {
    su3_signer_and_issue_time(input)
        .ok_or(Rejected::Malformed)
        .and_then(|(id, issued, content, signature)| {
            if issued > now.saturating_add(MAX_CLOCK_SKEW) || now.saturating_sub(issued) > MAX_AGE {
                return Err(Rejected::Malformed);
            }
            let (signer, key) = pinned_key(id, issued, now)?;
            let digest = Sha512::digest(&input[..signature]);
            if valid_signature(&key, &digest, &input[signature..]) {
                Ok(&input[content..signature])
            } else {
                Err(Rejected::BadSignature { signer })
            }
        })
}

/// Signer ID, issue time and the content and signature offsets of a
/// structurally valid SU3 file. Nothing here is authenticated yet.
fn su3_signer_and_issue_time(input: &[u8]) -> Option<(&str, u64, usize, usize)> {
    let header = input.get(..40)?;
    if input.len() > MAX_BUNDLE
        || &header[..8] != b"I2Psu3\0\0"
        || header[8..13] != [0, 6, 2, 0, 0]
        || header[13] < 16
        || header[14] != 0
        || header[15] == 0
        || header[24..28] != [0, 0, 0, 3]
        || header[28..40] != [0; 12]
    {
        return None;
    }
    let signer = 40 + usize::from(header[13]);
    let content = signer + usize::from(header[15]);
    let len = u64::from_be_bytes(header[16..24].try_into().ok()?);
    let signature = content.checked_add(usize::try_from(len).ok()?)?;
    if signature.checked_add(512)? != input.len() {
        return None;
    }
    let version = std::str::from_utf8(&input[40..signer])
        .ok()?
        .trim_end_matches('\0');
    if !version.as_bytes().iter().all(u8::is_ascii_digit) {
        return None;
    }
    let issued = version.parse::<u64>().ok()?;
    let id = std::str::from_utf8(&input[signer..content]).ok()?;
    Some((id, issued, content, signature))
}

fn valid_signature(key: &RsaPublicKey, digest: &[u8], signature: &[u8]) -> bool {
    // SU3 uses raw PKCS#1 v1.5, without an ASN.1 DigestInfo prefix.
    key.verify(Pkcs1v15Sign::new_unprefixed(), digest, signature)
        .is_ok()
}

fn router_name(name: &str) -> Option<&str> {
    let hash = name.strip_prefix("routerInfo-")?.strip_suffix("=.dat")?;
    (hash.len() == 43
        && hash
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'~')))
    .then_some(hash)
}

fn unzip(content: &[u8]) -> Option<BTreeMap<String, Vec<u8>>> {
    use std::io::{Cursor, Read};
    if content.len() > MAX_BUNDLE {
        return None;
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(content)).ok()?;
    // ZipArchive indexes by name, so len() alone does not bound duplicate records.
    if archive.len() > MAX_ENTRIES
        || archive.has_duplicate_names()
        || archive.has_overlapping_entries().ok()?
    {
        return None;
    }
    let mut entries = BTreeMap::new();
    for index in 0..archive.len() {
        let options = zip::ZipReadOptions::new().enforce_header_consistency(true);
        let file = archive.by_index_with_options(index, options).ok()?;
        // RouterInfo names are ASCII on the wire. Never use decoded path aliases.
        let Some(hash) = std::str::from_utf8(file.name_raw())
            .ok()
            .and_then(router_name)
            .map(str::to_owned)
        else {
            continue;
        };
        let size = usize::try_from(file.size()).ok()?;
        if !(387..=MAX_ROUTER).contains(&size) || file.compressed_size() > 2 * MAX_ROUTER as u64 {
            return None;
        }
        let mut bytes = Vec::with_capacity(size);
        // Read one byte past the declared end to trigger CRC verification and
        // reject a deflate stream that expands beyond its declared length.
        file.take((size + 1) as u64).read_to_end(&mut bytes).ok()?;
        if bytes.len() != size {
            return None;
        }
        entries.insert(hash, bytes);
    }
    Some(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn blocked_resolvers_cannot_pile_up_on_restarts() {
        let _busy = RESOLVERS.try_acquire_many(2).unwrap();
        let blocked = timeout(Duration::from_secs(2), bootstrap_addresses("localhost"))
            .await
            .expect("blocked DNS must not stall a restart");
        assert!(blocked.is_none());
    }

    #[tokio::test]
    async fn exact_http_body_only() {
        let fixed = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc";
        let chunks =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n1\r\nc\r\n0\r\n\r\n";
        for body in [&fixed[..], &chunks[..]] {
            assert_eq!(read_response(body).await.unwrap(), b"abc");
            assert!(read_response(&body[..body.len() - 1]).await.is_none());
        }
        for header in [
            "HTTP/1.1 302 Found\r\nLocation: http://example.i2p",
            "HTTP/1.1 200 OK\r\nContent-Length: 2100000",
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nTransfer-Encoding: chunked",
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 3",
        ] {
            let input = format!("{header}\r\n\r\nabc");
            assert!(read_response(input.as_bytes()).await.is_none());
        }
    }

    #[test]
    fn pinned_keys_have_finite_validity() {
        for &(id, start, end, _) in certificates::SIGNERS {
            assert!(signer_key(id, start, end).is_some());
            assert!(signer_key(id, start - 1, end).is_none());
            assert!(signer_key(id, start, end + 1).is_none());
        }
        assert!(signer_key("unknown", 0, 0).is_none());
    }

    #[test]
    fn verifies_reference_signature_and_rejects_changes() {
        // Digest and signature of emissary-util 0.4.0 assets/i2pseeds.su3.
        // Only the test vector is embedded, never the bundled routers.
        let key = signer_key("r4sas-reseed@mail.i2p", 1745582702, 1745582702).unwrap();
        let digest = BoxedUint::from_str_radix_vartime(
            concat!(
                "662813b406cfbf20de3010b682aa830352380eb93b0f0e270f2b9081bb16623a2408ca7cfd5a4161",
                "98b45fb947bac4398b25a56a7e0fb718dc2d02ecd9c68ab8",
            ),
            16,
        )
        .unwrap()
        .to_be_bytes();
        let mut signature = BoxedUint::from_str_radix_vartime(
            concat!(
                "0e011c590003424915c1369bc3475c581be695044978384b714b8cb79f16c53f64e0387f629b2492",
                "dd041f2dbd26cfb3283da28f047058ab06ef4b557d8f26a11337df2fd315d82fb56c6a9e553f80a7",
                "c4f8e8113f0e8abd253f927ae0a9786706d29030a8c38b8f2cecaae88cf07c530e5b5b1411bfc7db",
                "14ca8b8f3700dbebc2115557ab8952decdc97a293dd7d5991ee7ffd219db884c5c57adf42d4b9de1",
                "5d9455fbb40fef997a5bcebbcca0a0eb04929c4c83f551809e6691defbb7483fa040749cb01100d1",
                "c90f1d15842595fd1fbeb879481737eaf083c423a744ca1e0b3e0077a8ddc0b8a08157fc5269417b",
                "ba7bb9a8049650521fa92617fffe54ffc3308afe4ea212ccabe353b2ee2eef176ff89978dd508ae4",
                "c80a93e6363a1a442b3c7d93a527b48d8283386df5c314e8a980391fe74f524384d03ca9dad16e8c",
                "4dc29f032a0e98619a925f09f26cc096bb7565e20916de5659dfd1aa81a763134605f28ef1cd2d9f",
                "060b8fc936e6bfc7c93eda069b87253bc094b6f1d8d2311b2ae518869d17f5878ada024c67c30ebd",
                "8c57fed84c074a0cd9323b3a7852b9d2600305803b186a644fa70810abb96fd1a74f83d23874e13a",
                "9eb37e79d6f89f639d5489459b5be86f628cf79117d8a657ff87a10b9b9be80ca776b97d90808a49",
                "b9d09f220f2f116531fad0dcbb4e0c2f4b3f9b45698f0c10dd2e95dcbc65a7bf",
            ),
            16,
        )
        .unwrap()
        .to_be_bytes();
        assert_eq!((digest.len(), signature.len()), (64, 512));
        assert!(valid_signature(&key, &digest, &signature));
        assert!(!valid_signature(&key, &digest, &signature[..511]));
        signature[0] ^= 1;
        assert!(!valid_signature(&key, &digest, &signature));
    }

    #[test]
    fn no_unsigned_or_overlong_payload() {
        let now = 1745582702;
        let mut file = vec![0_u8; 40 + 16 + 21 + 4 + 512];
        file[..8].copy_from_slice(b"I2Psu3\0\0");
        file[9] = 6;
        file[10] = 2;
        file[13] = 16;
        file[15] = 21;
        file[23] = 4;
        file[27] = 3;
        file[40..50].copy_from_slice(b"1745582702");
        file[56..77].copy_from_slice(b"r4sas-reseed@mail.i2p");
        file[77..81].copy_from_slice(b"PK\x03\x04");
        for len in 0..=file.len() {
            assert!(verify_reseed(&file[..len], now).is_none());
        }
        file[16..24].fill(255);
        assert!(verify_reseed(&file, now).is_none());
    }

    /// Well-formed SU3 header naming `signer`, with an all-zero signature.
    fn unsigned_bundle(signer: &str, issued: u64) -> Vec<u8> {
        let version = issued.to_string();
        let mut file = vec![0_u8; 40 + 16 + signer.len() + 4 + 512];
        file[..8].copy_from_slice(b"I2Psu3\0\0");
        file[9] = 6;
        file[10] = 2;
        file[13] = 16;
        file[15] = signer.len() as u8;
        file[23] = 4;
        file[27] = 3;
        file[40..40 + version.len()].copy_from_slice(version.as_bytes());
        file[56..56 + signer.len()].copy_from_slice(signer.as_bytes());
        file[56 + signer.len()..60 + signer.len()].copy_from_slice(b"PK\x03\x04");
        file
    }

    #[test]
    fn expired_pinned_key_rejection_states_reason() {
        let &(id, start, end, _) = certificates::SIGNERS
            .iter()
            .min_by_key(|row| row.2)
            .unwrap();
        // Issued while the key was valid, received one second after notAfter.
        let now = end + 1;
        let (stale, stranger) = (
            unsigned_bundle(id, end),
            unsigned_bundle("nobody@mail.i2p", end),
        );
        let expired = check_reseed(&stale, now);
        let unknown = check_reseed(&stranger, now);
        assert!(verify_reseed(&stale, now).is_none() && verify_reseed(&stranger, now).is_none());
        assert_ne!(
            format!("{expired:?}"),
            format!("{unknown:?}"),
            "expired pinned key is dropped without a reason"
        );
        assert_eq!(
            expired,
            Err(Rejected::KeyExpired {
                signer: id,
                not_after: end
            })
        );
        assert_eq!(unknown, Err(Rejected::UnknownSigner));
        let reason = expired.unwrap_err().to_string();
        assert!(reason.contains(id) && reason.contains(&end.to_string()));
        assert!(reason.contains("expired"), "{reason}");

        // The other key rejections are named as well.
        assert_eq!(
            check_reseed(&unsigned_bundle(id, start), start - 1),
            Err(Rejected::KeyNotYetValid {
                signer: id,
                not_before: start
            })
        );
        assert_eq!(
            check_reseed(&unsigned_bundle(id, start - 1), start),
            Err(Rejected::IssuedOutsideKeyValidity {
                signer: id,
                issued: start - 1
            })
        );
        // A valid key with a forged signature is still refused, with a reason.
        assert_eq!(
            check_reseed(&unsigned_bundle(id, end), end),
            Err(Rejected::BadSignature { signer: id })
        );
        // The bundle text never reaches the reason: only pinned names do.
        assert_eq!(
            check_reseed(&unsigned_bundle("x\x1b[2J@mail.i2p", end), now),
            Err(Rejected::UnknownSigner)
        );
    }

    #[test]
    fn pinned_keys_do_not_expire_within_90_days() {
        const WARN_BEFORE: u64 = 90 * 24 * 60 * 60;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let due: Vec<_> = certificates::SIGNERS
            .iter()
            .filter(|row| row.2 < now + WARN_BEFORE)
            .map(|row| (row.0, row.2))
            .collect();
        assert!(
            due.is_empty(),
            "pinned reseed keys expired or expiring within 90 days \
             (signer, notAfter in Unix seconds; now={now}): {due:?}"
        );
    }

    fn archive(count: usize, size: usize, method: zip::CompressionMethod) -> Vec<u8> {
        use std::io::{Cursor, Write};
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(method);
        for i in 0..count {
            zip.start_file(format!("routerInfo-{i:043}=.dat"), options)
                .unwrap();
            zip.write_all(&vec![1; size]).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn in_memory_archive_has_strict_names_and_size_bounds() {
        use zip::CompressionMethod::{Deflated, Stored};
        let name = format!("routerInfo-{}=.dat", "A".repeat(43));
        assert!(router_name(&format!("../{name}")).is_none());
        for method in [Stored, Deflated] {
            for size in [387, MAX_ROUTER] {
                let entries = unzip(&archive(1, size, method)).unwrap();
                assert_eq!(entries[&"0".repeat(43)], vec![1; size]);
            }
            for size in [386, MAX_ROUTER + 1] {
                assert!(unzip(&archive(1, size, method)).is_none());
            }
        }
        assert_eq!(
            unzip(&archive(MAX_ENTRIES, 387, Stored)).unwrap().len(),
            MAX_ENTRIES
        );
        assert!(unzip(&archive(MAX_ENTRIES + 1, 387, Stored)).is_none());
    }

    #[test]
    fn corrupt_archive_never_returns_partial_routers() {
        use zip::CompressionMethod::{Deflated, Stored};
        let data = archive(2, 500, Stored);
        assert!(unzip(&data[..data.len() - 1]).is_none());
        let mut damaged = data.clone();
        let second_body = damaged.windows(500).rposition(|w| w == [1; 500]).unwrap();
        damaged[second_body] ^= 1;
        assert!(unzip(&damaged).is_none());
        let mut duplicate = data;
        let name = format!("routerInfo-{:043}=.dat", 1);
        for _ in 0..2 {
            let pos = duplicate
                .windows(name.len())
                .position(|w| w == name.as_bytes())
                .unwrap();
            duplicate[pos + "routerInfo-".len() + 42] = b'0';
        }
        assert!(unzip(&duplicate).is_none());

        // Both size declarations agree but the stream expands to more bytes.
        let mut deflate = archive(1, 500, Deflated);
        let central = deflate
            .windows(4)
            .rposition(|w| w == b"PK\x01\x02")
            .unwrap();
        for offset in [22, central + 24] {
            deflate[offset..offset + 4].copy_from_slice(&499u32.to_le_bytes());
        }
        assert!(unzip(&deflate).is_none());
    }

    #[test]
    fn first_hop_quota_cannot_be_filled_with_unusable_records() {
        let mut sample = Sample::default();
        sample.add(BTreeMap::from([(String::new(), vec![0; 400])]), 77);
        assert!(sample.entries.is_empty());
        for i in 0..TARGET {
            let mut id = [0; 32];
            id[..2].copy_from_slice(&(i as u16).to_be_bytes());
            sample.entries.insert(
                id,
                Candidate {
                    raw: vec![0],
                    published: 0,
                    subnet: (i < FIRST_HOPS).then_some([1, 1]),
                    floodfill: i < 3,
                },
            );
        }
        assert!(!sample.complete(), "a single network is insufficient");
        for (i, item) in sample.entries.values_mut().take(24).enumerate() {
            item.subnet = Some([1, i as u8]);
        }
        assert!(!sample.complete(), "too few reachable floodfills");
        sample.entries.values_mut().nth(3).unwrap().floodfill = true;
        assert!(sample.complete());
        assert_eq!(sample.into_routers().len(), FIRST_HOPS);
    }

    #[test]
    fn bootstrap_cache_excludes_stale_future_and_unverified_routers() {
        assert!(recent(1_000_000, 1000 + MAX_HINT_AGE));
        assert!(!recent(1_000_000, 1001 + MAX_HINT_AGE));
        assert!(recent(1_060_000, 1000));
        assert!(!recent(1_061_000, 1000));
        assert!(restore(&[], 1000).is_none());
        assert!(restore(&[vec![0; 512]], 1000).is_none());
        assert!(restore(&[vec![0; MAX_CATALOG + 1]], 1000).is_none());
    }

    #[tokio::test]
    #[ignore = "contacts public I2P reseed servers via HTTPS"]
    async fn live_signed_reseed() {
        let (routers, bundles) = reseed().await;
        assert!(!routers.is_empty(), "no verified I2P reseed bundle");
        let usable = routers
            .iter()
            .filter(|raw| {
                RouterInfo::parse::<super::super::runtime::Runtime>(raw)
                    .is_ok_and(|info| first_hop(&info).is_some())
            })
            .count();
        assert!(usable > 0 && routers.len() <= MAX_ENTRIES);
        if !bundles.is_empty() {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs();
            assert!(restore(&bundles, now).is_some());
            let mut damaged = bundles;
            damaged[0][45] ^= 1;
            assert!(restore(&damaged, now).is_none());
            eprintln!("Signed catalog accepted and altered copy refused");
        }
        eprintln!("Usable NTCP2 IPv4 endpoints: {usable}");
        eprintln!("RouterInfo records from verified SU3: {}", routers.len());
    }
}
