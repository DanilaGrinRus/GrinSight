//! BUD-01 retrieval, BUD-02 upload and BUD-11 per-object authorization.
use super::{Photo, SharedTor, MAX_PHOTO_BYTES};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ::nostr::prelude::FinalizeEvent as _;
use ::nostr::prelude::{EventBuilder, Keys, Kind, Tag, Timestamp};
use serde::Deserialize;
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    net::{lookup_host, TcpStream},
    time::timeout,
};
use tokio_rustls::{
    rustls::{crypto::ring, pki_types::ServerName, ClientConfig, RootCertStore},
    TlsConnector,
};
use tokio_util::compat::FuturesAsyncReadCompatExt;

mod response;
use response::Reply;

// A verified PUT includes a second HTTP request. Leave five seconds for
// the pipe to report the result within its 45-second call timeout.
const UPLOAD_BUDGET: Duration = Duration::from_secs(40);
const BUDGET: Duration = Duration::from_secs(30);
const DIAL: Duration = Duration::from_secs(12);
const PORT: u16 = 443;
const DESCRIPTOR_LIMIT: usize = 8 * 1024;

#[derive(Deserialize)]
struct Descriptor {
    url: String,
    sha256: String,
    size: usize,
    #[serde(rename = "type")]
    media_type: String,
}

fn matches_descriptor(body: &[u8], photo: &Photo, size: usize) -> Option<()> {
    let receipt: Descriptor = serde_json::from_slice(body).ok()?;
    // A CDN hostname in the response is never used to open a connection.
    let (_, path) = receipt.url.strip_prefix("https://")?.split_once('/')?;
    let hash = path
        .strip_suffix(".jpg")
        .or_else(|| path.strip_suffix(".jpeg"))?;
    (hash == photo.sha256
        && receipt.sha256 == photo.sha256
        && receipt.size == size
        && receipt.media_type.eq_ignore_ascii_case("image/jpeg"))
    .then_some(())
}

fn authorization(photo: &Photo) -> Option<String> {
    let now = Timestamp::now().as_secs();
    let expiration = now.checked_add(90)?.to_string();
    let event = EventBuilder::new(Kind::BlossomAuth, "Upload one public JPEG")
        .custom_created_at(Timestamp::from_secs(now.saturating_sub(2)))
        .tags([
            Tag::parse(["t", "upload"]).ok()?,
            Tag::parse(["x", &photo.sha256]).ok()?,
            Tag::parse(["server", &photo.host]).ok()?,
            Tag::parse(["expiration", &expiration]).ok()?,
        ])
        .finalize(&Keys::generate())
        .ok()?;
    let mut wire = serde_json::to_vec(&event).ok()?;
    // Some Blossom servers still require whole base64 quanta. Outside the
    // signed JSON object, whitespace has no effect on Nostr verification.
    // Keep BUD-11's unpadded URL-safe encoding for every server.
    while !wire.len().is_multiple_of(3) {
        wire.push(b' ');
    }
    Some(URL_SAFE_NO_PAD.encode(wire))
}

pub(super) async fn put(tor: Option<&SharedTor>, photo: &Photo, data: &[u8]) -> Option<()> {
    timeout(UPLOAD_BUDGET, async {
        let receipt = exchange(tor, photo, Some(data)).await?;
        matches_descriptor(&receipt, photo, data.len())?;
        // Validate the public address we advertise, never the receipt URL.
        let available = exchange(tor, photo, None).await?;
        (available == data).then_some(())
    })
    .await
    .ok()?
}

pub(super) async fn get(tor: Option<&SharedTor>, photo: &Photo) -> Option<Vec<u8>> {
    timeout(BUDGET, exchange(tor, photo, None)).await.ok()?
}

// Direct connections use only the already-checked numeric result. There is
// no second resolver call between validating an address and opening a socket.
fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            a != 0
                && a < 224
                && !v4.is_private()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_documentation()
                && !matches!(
                    (a, b, c),
                    (100, 64..=127, _) | (192, 0, 0) | (192, 88, 99) | (198, 18..=19, _)
                )
        }
        IpAddr::V6(v6) => {
            let [a, b, ..] = v6.segments();
            // Global unicast only, excluding special use, documentation,
            // transition services, and embedded v4 addresses.
            (0x2000..=0x3fff).contains(&a)
                && !matches!(
                    (a, b),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0x0fff)
                )
        }
    }
}

async fn direct(host: &str) -> Option<TcpStream> {
    let name = format!("{host}.");
    let candidates = lookup_host((name.as_str(), PORT)).await.ok()?;
    for addr in candidates.filter(|addr| public_ip(addr.ip())).take(4) {
        if let Ok(Ok(stream)) = timeout(Duration::from_secs(3), TcpStream::connect(addr)).await {
            return Some(stream);
        }
    }
    None
}

// The second origin, TLS name and path are local constants or derived
// from the signed digest. Never dial a URL supplied by a remote server.
fn cdn(photo: &Photo) -> Option<(&'static str, String)> {
    let hash = &photo.sha256;
    match photo.host.as_str() {
        "blossom.nostr.build" => Some(("image.nostr.build", format!("/resp/orig/{hash}.jpg"))),
        "blossom.primal.net" => Some((
            "r2a.primal.net",
            format!(
                "/uploads2/{}/{}/{}/{hash}.jpg",
                hash.get(..1)?,
                hash.get(1..3)?,
                hash.get(3..5)?
            ),
        )),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum Request<'a> {
    Upload(&'a [u8]),
    Download,
    Cdn(&'static str, &'a str),
}

impl Request<'_> {
    fn host(self, photo: &Photo) -> &str {
        match self {
            Self::Cdn(host, _) => host,
            _ => &photo.host,
        }
    }
}

async fn exchange(
    tor: Option<&SharedTor>,
    photo: &Photo,
    upload: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let request = upload.map_or(Request::Download, Request::Upload);
    match send(tor, photo, request).await? {
        Reply::Body(data) => Some(data),
        Reply::Cdn if upload.is_none() => {
            let (host, path) = cdn(photo)?;
            match send(tor, photo, Request::Cdn(host, &path)).await? {
                Reply::Body(data) => Some(data),
                Reply::Cdn => None,
            }
        }
        Reply::Cdn => None,
    }
}

async fn send(tor: Option<&SharedTor>, photo: &Photo, request: Request<'_>) -> Option<Reply> {
    let host = request.host(photo);
    match tor {
        Some(client) => {
            // The board supplies an isolated client per photo. Reuse that
            // isolation for the read-back without local DNS or a fallback.
            let socket = client.connect_domain(host, PORT, DIAL).await.ok()?;
            tls(socket.compat(), photo, request).await
        }
        None => tls(direct(host).await?, photo, request).await,
    }
}

async fn tls<S: AsyncRead + AsyncWrite + Unpin>(
    socket: S,
    photo: &Photo,
    request: Request<'_>,
) -> Option<Reply> {
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from(request.host(photo).to_owned()).ok()?;
    let stream = TlsConnector::from(Arc::new(config))
        .connect(name, socket)
        .await
        .ok()?;
    transact(stream, photo, request).await
}

async fn transact<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    photo: &Photo,
    request: Request<'_>,
) -> Option<Reply> {
    let host = request.host(photo);
    let hash = &photo.sha256;
    let fixed = format!("Host: {host}\r\nConnection: close\r\nAccept-Encoding: identity\r\n");
    let mut allowed = None;
    let (headers, limit) = if let Request::Upload(body) = request {
        let auth = authorization(photo)?;
        let size = body.len();
        (
            format!(
                "PUT /upload HTTP/1.1\r\n{fixed}Accept: application/json\r\n\
                  Content-Type: image/jpeg\r\nContent-Length: {size}\r\n\
                  X-SHA-256: {hash}\r\nAuthorization: Nostr {auth}\r\n\r\n"
            ),
            DESCRIPTOR_LIMIT,
        )
    } else {
        let path = if let Request::Cdn(_, path) = request {
            path.to_owned()
        } else {
            allowed = cdn(photo).map(|(host, path)| format!("https://{host}{path}"));
            format!("/{hash}.jpg")
        };
        (
            format!("GET {path} HTTP/1.1\r\n{fixed}Accept: image/jpeg\r\n\r\n"),
            MAX_PHOTO_BYTES,
        )
    };
    stream.write_all(headers.as_bytes()).await.ok()?;
    if let Request::Upload(body) = request {
        stream.write_all(body).await.ok()?;
    }
    stream.flush().await.ok()?;
    response::read(
        stream,
        limit,
        matches!(request, Request::Upload(_)),
        allowed.as_deref(),
    )
    .await
}

#[cfg(test)]
mod tests;
