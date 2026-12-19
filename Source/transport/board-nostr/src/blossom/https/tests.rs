use super::*;
use base64::Engine;
use ::nostr::prelude::Event;
use tokio::io::{duplex, AsyncReadExt};

const IMAGE: &[u8] = &[0xff, 0xd8, 0xff, 1, 0xff, 0xd9];

fn photo() -> Photo {
    Photo {
        host: "photos.example.org".into(),
        sha256: super::super::digest(IMAGE),
    }
}

#[tokio::test(start_paused = true)]
async fn upload_budget_covers_slow_put_and_readback() {
    let result = timeout(UPLOAD_BUDGET, async {
        tokio::time::sleep(Duration::from_millis(18_470)).await;
        tokio::time::sleep(Duration::from_millis(18_470)).await;
    }).await;
    assert!(result.is_ok());
    assert!(UPLOAD_BUDGET < Duration::from_secs(45));
}

fn error() -> std::io::Error {
    std::io::Error::other("invalid Blossom fixture")
}

#[test]
fn direct_connections_require_public_addresses() -> Result<(), std::net::AddrParseError> {
    for address in [
        "0.0.0.0",
        "10.1.1.1",
        "127.0.0.1",
        "172.16.1.2",
        "192.168.0.1",
        "192.0.0.7",
        "100.64.0.1",
        "169.254.2.3",
        "192.0.2.1",
        "198.18.0.1",
        "224.0.0.1",
        "240.0.0.1",
        "::",
        "::1",
        "::ffff:127.0.0.1",
        "fe80::1",
        "fc00::1",
        "2001:db8::1",
        "2002::1",
        "64:ff9b::a00:1",
        "3fff::1",
        "ff02::1",
    ] {
        assert!(!public_ip(address.parse()?), "{address}");
    }
    for address in ["8.8.8.8", "2606:4700:4700::1111"] {
        assert!(public_ip(address.parse()?));
    }
    Ok(())
}

fn token(text: &str) -> Result<Event, Box<dyn std::error::Error>> {
    assert!(!text.contains(['=', '+', '/']));
    let signed: Event = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(text)?)?;
    signed.verify()?;
    Ok(signed)
}

#[test]
fn upload_auth_is_both_unpadded_and_decodable_by_strict_base64_servers(
) -> Result<(), Box<dyn std::error::Error>> {
    for host in ["blossom.primal.net", "blossom.nostr.build"] {
        let photo = Photo {
            host: host.into(),
            ..photo()
        };
        let auth = authorization(&photo).ok_or_else(error)?;
        token(&auth)?;
        assert_eq!(
            base64::engine::general_purpose::STANDARD.decode(&auth)?,
            URL_SAFE_NO_PAD.decode(&auth)?
        );
    }
    Ok(())
}

#[tokio::test]
async fn one_pinned_read_only_hop_per_provider() -> Result<(), std::io::Error> {
    let hash = "0123456789abcdef".repeat(4);
    for (origin, status, cdn_host, path) in [
        (
            "blossom.nostr.build",
            307,
            "image.nostr.build",
            format!("/resp/orig/{hash}.jpg"),
        ),
        (
            "blossom.primal.net",
            302,
            "r2a.primal.net",
            format!("/uploads2/0/12/34/{hash}.jpg"),
        ),
    ] {
        let photo = Photo {
            host: origin.into(),
            sha256: hash.clone(),
        };
        let location = format!("https://{cdn_host}{path}");
        let wire = format!("HTTP/1.1 {status} Redirect\r\nLocation: {location}\r\n\r\n");
        let (client, mut server) = duplex(8192);
        server.write_all(wire.as_bytes()).await?;
        assert_eq!(
            transact(client, &photo, Request::Download).await,
            Some(Reply::Cdn)
        );

        let (host, path) = cdn(&photo).ok_or_else(error)?;
        let (client, mut server) = duplex(8192);
        server.write_all(wire.as_bytes()).await?;
        assert_eq!(
            transact(client, &photo, Request::Cdn(host, &path)).await,
            None
        );
        let mut sent = String::new();
        server.read_to_string(&mut sent).await?;
        assert!(sent.starts_with(&format!("GET {path} HTTP/1.1\r\nHost: {cdn_host}\r\n")));
        assert!(!sent.contains("Authorization"));

        let (client, mut server) = duplex(8192);
        server.write_all(wire.as_bytes()).await?;
        assert_eq!(transact(client, &photo, Request::Upload(IMAGE)).await, None);
        for bad in [
            format!("{location}?track=1"),
            format!("{location}\r\nlocation: {location}"),
            location.replace(cdn_host, "photos.example.org"),
            location.replace(&hash, &"a".repeat(64)),
            location.replace("https:", "http:"),
        ] {
            let invalid = wire.replace(&location, &bad);
            assert_eq!(
                response::read(invalid.as_bytes(), 1024, false, Some(&location)).await,
                None
            );
        }
    }
    assert_eq!(cdn(&photo()), None);
    Ok(())
}

#[tokio::test]
async fn put_scopes_an_ephemeral_signature_to_one_host_and_one_photo(
) -> Result<(), Box<dyn std::error::Error>> {
    let photo = photo();
    let receipt = serde_json::json!({
        "sha256":photo.sha256, "url":photo.url(), "size":IMAGE.len(),
        "type":"image/jpeg", "uploaded":1_780_000_000
    });
    let json = receipt.to_string();
    let answer = format!(
        "HTTP/1.1 201 Created\r\nContent-Length: {}\r\n\
                          Content-Type: application/json; charset=UTF-8\r\n\r\n{json}",
        json.len()
    );
    // In-memory duplex streams only. Do not dial even a local server here.
    let (client, mut server) = duplex(8192);
    server.write_all(answer.as_bytes()).await?;
    let Some(Reply::Body(body)) = transact(client, &photo, Request::Upload(IMAGE)).await else {
        return Err(error().into());
    };
    assert_eq!(body, json.as_bytes());
    assert!(matches_descriptor(&body, &photo, IMAGE.len()).is_some());
    assert!(matches_descriptor(&body, &photo, 100).is_none());
    let mut wrong = photo.clone();
    wrong.sha256 = "01".repeat(32);
    assert!(matches_descriptor(&body, &wrong, IMAGE.len()).is_none());

    let mut sent = Vec::new();
    server.read_to_end(&mut sent).await?;
    let header = std::str::from_utf8(sent.strip_suffix(IMAGE).ok_or_else(error)?)?;
    assert!(header.starts_with("PUT /upload HTTP/1.1\r\nHost: photos.example.org\r\n"));
    assert!(header.ends_with("\r\n\r\n"));
    assert!(header.contains(&format!("X-SHA-256: {}\r\n", photo.sha256)));
    assert!(header.contains("Content-Length: 6\r\n"));
    let value = header
        .lines()
        .find_map(|s| s.strip_prefix("Authorization: Nostr "))
        .ok_or_else(error)?;
    let event = token(value)?;
    assert_eq!(event.kind, Kind::Custom(24242));
    assert_ne!(
        event.pubkey,
        token(&authorization(&photo).ok_or_else(error)?)?.pubkey
    );
    assert!(!event.content.is_empty());
    let expiry = event
        .created_at
        .as_secs()
        .checked_add(92)
        .ok_or_else(error)?;
    let tags = serde_json::to_value(event.tags)?;
    assert_eq!(
        tags,
        serde_json::json!([
            ["t", "upload"],
            ["x", photo.sha256],
            ["server", photo.host],
            ["expiration", expiry.to_string()],
        ])
    );
    Ok(())
}

#[tokio::test]
async fn get_uses_only_the_canonical_path_and_no_credential() -> Result<(), std::io::Error> {
    let photo = photo();
    let (client, mut server) = duplex(8192);
    server
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n")
        .await?;
    server.write_all(IMAGE).await?;
    server.write_all(b"\r\n0\r\n\r\n").await?;
    let Some(Reply::Body(data)) = transact(client, &photo, Request::Download).await else {
        return Err(error());
    };
    assert_eq!(data, IMAGE);
    let mut sent = String::new();
    server.read_to_string(&mut sent).await?;
    assert!(sent.starts_with(&format!(
        "GET /{}.jpg HTTP/1.1\r\nHost: {}\r\n",
        photo.sha256, photo.host
    )));
    assert!(!sent.contains("Authorization"));
    Ok(())
}

#[tokio::test]
async fn only_one_jpeg_content_type_is_allowed_on_download() -> Result<(), std::io::Error> {
    for headers in [
        "",
        "Content-Type: image/png\r\n",
        "Content-Type: text/html\r\n",
        "Content-Type: application/octet-stream\r\n",
        "Content-Type: image/jpeg\r\nContent-Type: image/jpeg\r\n",
        "Content-Type: image/jpeg\r\nContent-Type: image/webp\r\n",
    ] {
        let mut wire = format!(
            "HTTP/1.1 200 OK\r\n{headers}Content-Length: {}\r\n\r\n",
            IMAGE.len()
        )
        .into_bytes();
        wire.extend_from_slice(IMAGE);
        assert_eq!(
            response::read(wire.as_slice(), MAX_PHOTO_BYTES, false, None).await,
            None
        );
    }

    // Even if the server labels plain text as image/jpeg and the digest
    // matches the listing, the payload still has to pass the JPEG check.
    let wire = b"HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: 5\r\n\r\nhello";
    let Some(Reply::Body(bytes)) =
        response::read(wire.as_slice(), MAX_PHOTO_BYTES, false, None).await
    else {
        return Err(error());
    };
    assert!(!super::super::jpeg(&bytes));
    Ok(())
}

#[tokio::test]
async fn refuses_bad_framing_redirects_and_oversized_bodies() {
    for (status, headers, body) in [
        (
            "302 Found",
            "Location: https://other.example.org\r\nContent-Length: 0",
            "",
        ),
        ("206 Partial Content", "Content-Length: 3", "abc"),
        (
            "200 OK",
            "Content-Length: 3\r\nTransfer-Encoding: chunked",
            "abc",
        ),
        ("200 OK", "Content-Length: 3\r\nContent-Length: 3", "abc"),
        ("200 OK", "Content-Length: 4", "abcd"),
        ("200 OK", "Content-Length: 3", "ab"),
        (
            "200 OK",
            "Content-Length: 3\r\nContent-Encoding: gzip",
            "abc",
        ),
        (
            "200 OK",
            "Transfer-Encoding: chunked",
            "4\r\nabcd\r\n0\r\n\r\n",
        ),
        (
            "200 OK",
            "Transfer-Encoding: chunked",
            "2\r\nab\r\n2\r\ncd\r\n0\r\n\r\n",
        ),
        ("200 OK", "Transfer-Encoding: chunked", "2\r\nab\r\n"),
    ] {
        let wire =
            format!("HTTP/1.1 {status}\r\nContent-Type: image/jpeg\r\n{headers}\r\n\r\n{body}");
        assert!(response::read(wire.as_bytes(), 3, false, None)
            .await
            .is_none());
    }
    let padding = "X".repeat(16 * 1024);
    let wire = format!(
        "HTTP/1.1 200 OK\r\nX-Other: {padding}\r\nContent-Type: image/jpeg\r\nContent-Length: 3\r\n\r\nabc"
    );
    assert!(response::read(wire.as_bytes(), 3, false, None)
        .await
        .is_none());
}
