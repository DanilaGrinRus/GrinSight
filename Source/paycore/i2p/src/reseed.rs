//! HTTPS bootstrap only. I2P names and destinations never enter the resolver.
//! See https://i2p.net/en/docs/specs/updates/#su3-reseed-file-specification
//! Server list adapted from emissary-util 0.4.0 (MIT, see certificates.rs).
//! Only public-WebPKI HTTPS endpoints are included. No redirect or proxy support.

#[path = "certificates.rs"]
mod certificates;

use futures::{stream, StreamExt};
use futures_rustls::{
    pki_types::ServerName,
    rustls::{crypto::ring, ClientConfig, RootCertStore},
    TlsConnector,
};
use rand::seq::SliceRandom;
use rsa::{BigUint, Pkcs1v15Sign, RsaPublicKey};
use sha2::{Digest, Sha512};
use std::{
    collections::BTreeMap,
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

/// Return even a partial set on timeout. Dropping this future cancels outstanding
/// downloads. The router validates each RouterInfo's own signature and network.
pub(crate) async fn reseed() -> Vec<Vec<u8>> {
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let Ok(builder) = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
    else {
        return Vec::new();
    };
    let config = builder.with_root_certificates(roots).with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let mut hosts = SERVERS.to_vec();
    hosts.shuffle(&mut rand::rng());
    let mut deadline = Instant::now() + Duration::from_secs(40);
    let mut requests = stream::iter(hosts.into_iter().take(8))
        .map(|host| timeout(Duration::from_secs(12), fetch(host, &connector)))
        .buffer_unordered(2);
    let mut found = BTreeMap::new();
    while let Ok(Some(result)) = timeout_at(deadline, requests.next()).await {
        let Ok(Some(body)) = result else { continue };
        let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            break;
        };
        if let Some(entries) = verify_reseed(&body, now.as_secs()).and_then(unzip) {
            found.extend(entries);
            if found.len() >= 100 {
                deadline = deadline.min(Instant::now() + Duration::from_secs(4));
            }
            if found.len() >= TARGET {
                break;
            }
        }
    }
    found.into_values().collect()
}

// Limit OS resolver calls across restarts. A queued job checks whether
// its receiver still exists. An in-progress libc lookup cannot be stopped,
// but owns no sockets or router and holds its permit until it returns.
static RESOLVERS: Semaphore = Semaphore::const_new(2);

async fn bootstrap_addresses(host: &'static str) -> Option<Vec<SocketAddr>> {
    let permit = RESOLVERS.try_acquire().ok()?;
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

fn signer_key(id: &str, issued: u64, now: u64) -> Option<RsaPublicKey> {
    let &(_, start, end, modulus) = certificates::SIGNERS.iter().find(|row| row.0 == id)?;
    if !(start..=end).contains(&now) || !(start..=end).contains(&issued) {
        return None;
    }
    RsaPublicKey::new(
        BigUint::parse_bytes(modulus.as_bytes(), 16)?,
        BigUint::from(65_537_u32),
    )
    .ok()
}

/// Accept only format 0, RSA4096/SHA512, ZIP, reseed. Nothing enters the
/// ZIP parser before the full header, signer ID and contents authenticate.
fn verify_reseed(input: &[u8], now: u64) -> Option<&[u8]> {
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
    if issued > now.saturating_add(MAX_CLOCK_SKEW) || now.saturating_sub(issued) > MAX_AGE {
        return None;
    }
    let id = std::str::from_utf8(&input[signer..content]).ok()?;
    let key = signer_key(id, issued, now)?;
    let digest = Sha512::digest(&input[..signature]);
    valid_signature(&key, &digest, &input[signature..]).then_some(&input[content..signature])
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
    let mut archive = zip::ZipArchive::new(Cursor::new(content)).ok()?;
    if archive.len() > MAX_ENTRIES {
        return None;
    }
    let mut entries = BTreeMap::new();
    for index in 0..archive.len() {
        let file = archive.by_index(index).ok()?;
        let Some(hash) = router_name(file.name()).map(str::to_owned) else {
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
        assert!(bootstrap_addresses("localhost").await.is_none());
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
        let digest = BigUint::parse_bytes(
            concat!(
                "662813b406cfbf20de3010b682aa830352380eb93b0f0e270f2b9081bb16623a2408ca7cfd5a4161",
                "98b45fb947bac4398b25a56a7e0fb718dc2d02ecd9c68ab8",
            )
            .as_bytes(),
            16,
        )
        .unwrap()
        .to_bytes_be();
        let mut signature = BigUint::parse_bytes(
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
            )
            .as_bytes(),
            16,
        )
        .unwrap()
        .to_bytes_be();
        assert!(valid_signature(&key, &digest, &signature));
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

    #[test]
    fn in_memory_archive_has_strict_names_and_size_bounds() {
        use std::io::{Cursor, Write};
        let name = format!("routerInfo-{}=.dat", "A".repeat(43));
        assert!(router_name(&format!("../{name}")).is_none());
        let archive = |size| {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            zip.start_file(&name, zip::write::FileOptions::default())
                .unwrap();
            zip.write_all(&vec![1; size]).unwrap();
            zip.finish().unwrap().into_inner()
        };
        assert_eq!(unzip(&archive(500)).unwrap().len(), 1);
        assert!(unzip(&archive(MAX_ROUTER + 1)).is_none());
    }

    #[tokio::test]
    #[ignore = "contacts public I2P reseed servers via HTTPS"]
    async fn live_signed_reseed() {
        let routers = reseed().await;
        assert!(!routers.is_empty(), "no verified I2P reseed bundle");
        eprintln!("RouterInfo records from verified SU3: {}", routers.len());
    }

    // SECURITY PROBE (audit 16.12.2026): the validity of every pinned reseed signer on three dates.
    // `signer_key(id, issued, now)` is asked with a bundle issued one hour before `now`.
    #[test]
    fn sec_probe_reseed_signer_validity_by_date() {
        fn date(seconds: u64) -> String {
            // civil-from-days (proleptic Gregorian), UTC
            let days = (seconds / 86_400) as i64;
            let rest = seconds % 86_400;
            let z = days + 719_468;
            let era = z.div_euclid(146_097);
            let doe = z.rem_euclid(146_097);
            let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let day = doy - (153 * mp + 2) / 5 + 1;
            let month = if mp < 10 { mp + 3 } else { mp - 9 };
            let year = yoe + era * 400 + i64::from(month <= 2);
            format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60)
        }
        // 2026-12-16, 2027-01-01, 2027-07-01, 00:00:00 UTC, and two later dates
        let dates = [("2026-12-16", 1_797_379_200_u64), ("2027-01-01", 1_798_761_600), ("2027-07-01", 1_814_400_000),
            ("2028-07-01", 1_846_022_400), ("2031-01-01", 1_924_992_000)];
        for (label, at) in dates {
            assert_eq!(&date(at)[..10], label);
        }
        let mut alive = [0usize; 5];
        let mut rows: Vec<_> = certificates::SIGNERS.iter().collect();
        rows.sort_by_key(|row| row.2);
        for (id, start, end, _) in rows {
            let state: Vec<String> = dates.iter().enumerate().map(|(n, (label, at))| {
                let valid = signer_key(id, at - 3600, *at).is_some();
                if valid { alive[n] += 1; }
                format!("{label}={}", if valid { "valid" } else { "REFUSED" })
            }).collect();
            println!("PROBE reseed_signer id={id} not_before={} not_after={} {}", date(*start), date(*end), state.join(" "));
        }
        for (n, (label, _)) in dates.iter().enumerate() {
            println!("PROBE reseed_signers_valid on {label}: {} of {}", alive[n], certificates::SIGNERS.len());
        }
        println!("PROBE reseed_servers pinned_hosts={} tried_per_start=8", SERVERS.len());
        // the edge: a bundle signed before the end and read after it
        let (id, _, end, _) = certificates::SIGNERS.iter().min_by_key(|row| row.2).unwrap();
        println!("PROBE reseed_signer earliest_end id={id} issued_before_end_read_at_end={} read_one_second_after_end={}",
            signer_key(id, end - 3600, *end).is_some(), signer_key(id, end - 3600, end + 1).is_some());
        // what `verify_reseed` gives for a well-formed bundle of an expired signer (the signature is never reached)
        let now = end + 86_400;
        let version = format!("{:0<16}", now - 60);
        let mut file = vec![0_u8; 40 + 16 + id.len() + 4 + 512];
        file[..8].copy_from_slice(b"I2Psu3\0\0");
        file[9] = 6; file[10] = 2; file[13] = 16; file[15] = id.len() as u8; file[23] = 4; file[27] = 3;
        file[40..50].copy_from_slice(&version.as_bytes()[..10]);
        file[56..56 + id.len()].copy_from_slice(id.as_bytes());
        println!("PROBE reseed verify_reseed bundle_of_expired_signer -> accepted={} (reseed() then returns an empty list from this server)",
            verify_reseed(&file, now).is_some());
    }
}
