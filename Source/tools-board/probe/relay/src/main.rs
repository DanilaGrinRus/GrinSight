include!("../../../../transport/tls_provider.rs");

use fly_tor::SharedTor;
use futures_util::{SinkExt, StreamExt};
use nostr::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    io::{BufRead, Write},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::{
    rustls::{self, pki_types::ServerName, ClientConfig, RootCertStore},
    TlsConnector,
};
use tokio_tungstenite::{
    client_async_tls_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
};
use tokio_util::compat::FuturesAsyncReadCompatExt;

type ErrBox = Box<dyn std::error::Error + Send + Sync>;
type R<T> = Result<T, ErrBox>;
const RELAYS: &[&str] = &[
    "relay.floonet.dev",
    "relay.damus.io",
    "nos.lol",
    "relay.primal.net",
    "relay.nostr.band",
    "relay.snort.social",
    "nostr.mom",
];
const LIMIT: usize = 1024 * 1024;
const CONNECT: Duration = Duration::from_secs(35);

#[derive(Deserialize)]
struct Call {
    id: u64,
    relay: String,
    op: String,
    #[serde(default)]
    data: Value,
}
fn tag(name: &str, value: &str) -> R<Tag> {
    Ok(Tag::parse([name, value])?)
}

async fn bundle() -> R<Value> {
    let owners = [Keys::generate(), Keys::generate()];
    let owner = &owners[0];
    let sender = Keys::generate();
    let board = Keys::generate();
    let now = Timestamp::now();
    let expires = (now.as_secs() + 48 * 3600).to_string();
    let d = format!(
        "grinsight-board-test-{}",
        Keys::generate().public_key().to_hex()
    );
    let board_ref = format!("30078:{}:{}", board.public_key().to_hex(), d);
    let descriptor = EventBuilder::new(Kind::Custom(30078), "Synthetic relay measurement")
        .tags([
            tag("d", &d)?,
            tag("t", "grinsight-test")?,
            tag("expiration", &expires)?,
        ])
        .sign_with_keys(&board)?;
    let mut listings = Vec::new();
    for (index, listing_key) in owners.iter().enumerate() {
        let mut tags = vec![
            tag("d", &Keys::generate().public_key().to_hex())?,
            tag("t", "grinsight-test")?,
            tag("title", "test listing, please ignore")?,
            tag("published_at", &now.as_secs().to_string())?,
            tag("expiration", &expires)?,
        ];
        if index == 1 {
            tags.push(tag("a", &board_ref)?);
        }
        let ordered: Vec<_> = tags.iter().map(|t| t.as_slice().to_vec()).collect();
        let pk = listing_key.public_key().to_hex();
        let text = "test listing, please ignore";
        let template = fly_board_pow::EventTemplate {
            pubkey: &pk,
            created_at: now.as_secs(),
            kind: 30402,
            tags: &ordered,
            content: text,
        };
        let solution =
            fly_board_pow::mine(&template, 16, 0, &std::sync::atomic::AtomicBool::new(false))?;
        tags.push(Tag::parse(fly_board_pow::nonce_tag(solution.nonce, 16))?);
        let event = EventBuilder::new(Kind::Custom(30402), text)
            .tags(tags)
            .custom_created_at(now)
            .sign_with_keys(listing_key)?;
        event.verify()?;
        if event.id.to_bytes() != solution.id {
            return Err("proof mismatch".into());
        }
        listings.push(event);
    }
    let rumor =
        EventBuilder::private_msg_rumor(owner.public_key(), "grinsight-test, synthetic delivery")
            .build(sender.public_key());
    let gift = EventBuilder::gift_wrap(
        &sender,
        &owner.public_key(),
        rumor,
        [tag("expiration", &expires)?, tag("t", "grinsight-test")?],
    )
    .await?;
    let unwrapped = UnwrappedGift::from_gift_wrap(owner, &gift).await?;
    if unwrapped.rumor.kind != Kind::PrivateDirectMessage
        || unwrapped.rumor.content != "grinsight-test, synthetic delivery"
        || unwrapped.sender != sender.public_key()
    {
        return Err("gift verification failed".into());
    }
    // These signed requests can be kept until +24 h. No private key has to survive the process.
    let deletion = |keys: &Keys, events: &[Event]| -> R<Event> {
        let mut tags = vec![tag("t", "grinsight-test")?];
        for event in events {
            tags.push(tag("e", &event.id.to_hex())?);
            let id = event.tags.identifier().ok_or("missing d")?;
            tags.push(tag(
                "a",
                &format!("{}:{}:{}", event.kind.as_u16(), event.pubkey.to_hex(), id),
            )?);
        }
        Ok(
            EventBuilder::new(Kind::EventDeletion, "grinsight-test cleanup")
                .tags(tags)
                .custom_created_at(Timestamp::from(now.as_secs() + 86400))
                .sign_with_keys(keys)?,
        )
    };
    Ok(
        json!({"descriptor":descriptor,"board_ref":board_ref,"owner":owner.public_key().to_hex(),
        "listings":listings,"gift":gift,"delete_listings":[deletion(&owners[0],&listings[..1])?,deletion(&owners[1],&listings[1..])?],
        "delete_descriptor":deletion(&board,std::slice::from_ref(&descriptor))?}),
    )
}

fn body(raw: &[u8]) -> R<(&[u8], bool, u16)> {
    let mut headers = [httparse::EMPTY_HEADER; 80];
    let mut response = httparse::Response::new(&mut headers);
    let n = match response.parse(raw)? {
        httparse::Status::Complete(n) => n,
        _ => return Err("incomplete HTTP headers".into()),
    };
    let chunked = response.headers.iter().any(|h| {
        h.name.eq_ignore_ascii_case("transfer-encoding") && h.value.eq_ignore_ascii_case(b"chunked")
    });
    Ok((&raw[n..], chunked, response.code.ok_or("no HTTP status")?))
}
fn unchunk(mut input: &[u8]) -> R<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        let end = input
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("missing chunk size")?;
        let line = std::str::from_utf8(&input[..end])?
            .split(';')
            .next()
            .ok_or("missing chunk")?;
        let n = usize::from_str_radix(line, 16)?;
        input = &input[end + 2..];
        if n == 0 {
            return Ok(bytes);
        }
        if n > input.len().saturating_sub(2) || &input[n..n + 2] != b"\r\n" {
            return Err("invalid chunk".into());
        }
        bytes.extend_from_slice(&input[..n]);
        input = &input[n + 2..];
    }
}
fn complete_http_message(raw: &[u8]) -> R<bool> {
    let mut headers = [httparse::EMPTY_HEADER; 80];
    let mut response = httparse::Response::new(&mut headers);
    let httparse::Status::Complete(n) = response.parse(raw)? else {
        return Ok(false);
    };
    let data = &raw[n..];
    if response.headers.iter().any(|h| {
        h.name.eq_ignore_ascii_case("transfer-encoding") && h.value.eq_ignore_ascii_case(b"chunked")
    }) {
        return Ok(unchunk(data).is_ok());
    }
    if let Some(header) = response
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("content-length"))
    {
        let length = std::str::from_utf8(header.value)?.trim().parse::<usize>()?;
        if length > LIMIT {
            return Err("advertised body exceeds bound".into());
        }
        return Ok(data.len() >= length);
    }
    Ok(false)
}
async fn nip11(tor: &SharedTor, host: &str) -> R<Value> {
    let stream = tor.connect_domain(host, 443, CONNECT).await?.compat();
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let config = ClientConfig::builder_with_provider(Arc::new(tls_provider()))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut tls = TlsConnector::from(Arc::new(config))
        .connect(ServerName::try_from(host.to_owned())?, stream)
        .await?;
    tls.write_all(format!("GET / HTTP/1.1\r\nHost: {host}\r\nAccept: application/nostr+json\r\nAccept-Encoding: identity\r\nConnection: close\r\nUser-Agent: GrinSight/0.4.9-probe\r\n\r\n").as_bytes()).await?;
    tls.flush().await?;
    let mut raw = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        match tls.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && !raw.is_empty() => break,
            Err(e) => return Err(e.into()),
        }
        if raw.len() > LIMIT {
            return Err("HTTP response exceeds limit".into());
        }
        if complete_http_message(&raw)? {
            break;
        }
    }
    let (data, chunked, status) = body(&raw)?;
    let bytes = if chunked {
        unchunk(data)?
    } else {
        data.to_vec()
    };
    Ok(
        json!({"http_status":status,"bytes":bytes.len(),"document":serde_json::from_slice::<Value>(&bytes).ok(),
        "non_json":if serde_json::from_slice::<Value>(&bytes).is_err(){Some(String::from_utf8_lossy(&bytes).into_owned())}else{None}}),
    )
}

async fn relay(tor: &SharedTor, call: &Call, epoch: Instant) -> R<Value> {
    if !RELAYS.contains(&call.relay.as_str()) {
        return Err("unknown relay".into());
    }
    if call.op == "nip11" {
        return nip11(tor, &call.relay).await;
    }
    let generated = if call.op == "standard_gift" {
        let listing: Event = serde_json::from_value(call.data.clone())?;
        listing.verify()?;
        if listing.kind.as_u16() != 30402
            || listing.content != "test listing, please ignore"
            || !listing
                .tags
                .iter()
                .any(|t| t.as_slice() == ["t", "grinsight-test"])
            || fly_board_pow::leading_zero_bits(&listing.id.to_bytes()) < 16
        {
            return Err("gift requires a signed synthetic listing".into());
        }
        let sender = Keys::generate();
        let rumor =
            EventBuilder::private_msg_rumor(listing.pubkey, "grinsight-test, synthetic delivery")
                .build(sender.public_key());
        let gift = EventBuilder::gift_wrap(&sender, &listing.pubkey, rumor, []).await?;
        Some(json!(["EVENT", gift]))
    } else {
        None
    };
    let wire = generated.as_ref().unwrap_or(&call.data);
    let opcode = wire[0].as_str().ok_or("no opcode")?;
    if !matches!(opcode, "EVENT" | "COUNT" | "REQ") {
        return Err("unsupported request".into());
    }
    if opcode == "EVENT" {
        let ev: Event = serde_json::from_value(wire[1].clone())?;
        ev.verify()?;
        let marked = ev
            .tags
            .iter()
            .any(|t| t.as_slice() == ["t", "grinsight-test"]);
        if (!marked && generated.is_none()) || !matches!(ev.kind.as_u16(), 5 | 1059 | 30078 | 30402)
        {
            return Err("unmarked event".into());
        }
    }
    let started = Instant::now();
    let stream = tor
        .connect_domain(&call.relay, 443, CONNECT)
        .await?
        .compat();
    let config = WebSocketConfig::default()
        .max_message_size(Some(LIMIT))
        .max_frame_size(Some(LIMIT));
    let (mut ws, _) =
        client_async_tls_with_config(format!("wss://{}/", call.relay), stream, Some(config), None)
            .await?;
    ws.send(Message::text(wire.to_string())).await?;
    let mut frames = Vec::new();
    let mut nbytes = 0usize;
    let mut verified = 0usize;
    let mut grin = 0usize;
    let mut event_bytes = 0usize;
    let mut first = None;
    let mut seen = std::collections::HashSet::new();
    let stop = Instant::now() + Duration::from_secs(40);
    let why = loop {
        let until = tokio::time::Instant::from_std(stop);
        let msg = match tokio::time::timeout_at(until, ws.next()).await {
            Ok(Some(Ok(m))) => m,
            Ok(None) => break "closed",
            Ok(Some(Err(_))) => break "socket_error",
            Err(_) => break "timeout",
        };
        let txt = match msg {
            Message::Text(s) => s,
            Message::Close(_) => break "closed",
            Message::Ping(_) => {
                ws.flush().await?;
                continue;
            }
            _ => continue,
        };
        nbytes += txt.len();
        if nbytes > 32 * LIMIT || frames.len() >= 4096 {
            break "measurement_limit";
        }
        let value: Value = serde_json::from_str(&txt)?;
        let typ = value[0].as_str().unwrap_or("");
        let target = &wire[1];
        let correct = if opcode == "EVENT" {
            value[1] == target["id"]
        } else {
            &value[1] == target
        };
        let mut terminal = None;
        if correct {
            match typ {
                "OK" if opcode == "EVENT" => terminal = Some("OK"),
                "COUNT" if opcode == "COUNT" => terminal = Some("COUNT"),
                "CLOSED" => terminal = Some("CLOSED"),
                "EOSE" if opcode == "REQ" => terminal = Some("EOSE"),
                "EVENT" if opcode == "REQ" => {
                    if let Ok(ev) = serde_json::from_value::<Event>(value[2].clone()) {
                        let filter: Filter = serde_json::from_value(wire[2].clone())?;
                        if ev.verify().is_ok()
                            && filter.match_event(&ev, Default::default())
                            && seen.insert(ev.id)
                        {
                            verified += 1;
                            event_bytes += txt.len();
                            if ev.tags.iter().any(|t| t.as_slice() == ["t", "grin"]) {
                                grin += 1;
                            }
                            first.get_or_insert(epoch.elapsed().as_millis());
                            if call.op == "first" {
                                terminal = Some("first");
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        frames.push(value);
        if let Some(s) = terminal {
            break s;
        }
    };
    Ok(
        json!({"end":why,"frames":frames,"bytes":nbytes,"events":verified,"grin":grin,
        "verified_ids":seen.iter().map(|id| id.to_hex()).collect::<Vec<_>>(),"verified_event_frame_bytes":event_bytes,
        "generated_gift":generated.as_ref().map(|msg|&msg[1]),
        "first_from_start_ms":first,"elapsed_ms":started.elapsed().as_millis()}),
    )
}
fn out(value: Value) {
    let mut s = std::io::stdout().lock();
    let _ = writeln!(s, "{value}");
    let _ = s.flush();
}
#[tokio::main(flavor = "multi_thread", worker_threads = 3)]
async fn main() -> R<()> {
    let epoch = Instant::now();
    let _ = tls_provider().install_default();
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("prepare") {
        out(bundle().await?);
        return Ok(());
    }
    if args.len() == 3 && args[1] == "prepare-gift" {
        let recipient = PublicKey::from_hex(&args[2])?;
        let sender = Keys::generate();
        let rumor =
            EventBuilder::private_msg_rumor(recipient, "grinsight-test, synthetic delivery")
                .build(sender.public_key());
        let gift =
            EventBuilder::gift_wrap(&sender, &recipient, rumor, [tag("t", "grinsight-test")?])
                .await?;
        gift.verify()?;
        out(serde_json::to_value(gift)?);
        return Ok(());
    }
    if args.len() != 3 || args[1] != "serve" {
        return Err("usage: relay-probe prepare | serve ISOLATED_TOR_ROOT".into());
    }
    let tor = SharedTor::bootstrap(Path::new(&args[2]), Duration::from_secs(150)).await?;
    out(json!({"ready_ms":epoch.elapsed().as_millis()}));
    let permits = Arc::new(tokio::sync::Semaphore::new(12));
    let mut jobs = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.len() > 64 * 1024 {
            return Err("request too large".into());
        }
        let call: Call = serde_json::from_str(&line)?;
        let client = tor.clone();
        let cap = permits.clone().acquire_owned().await?;
        jobs.push(tokio::spawn(async move {
            let _lease = cap;
            let id = call.id;
            let result =
                match tokio::time::timeout(Duration::from_secs(85), relay(&client, &call, epoch))
                    .await
                {
                    Ok(Ok(v)) => v,
                    Ok(Err(e)) => json!({"error":e.to_string()}),
                    Err(_) => json!({"error":"operation_deadline"}),
                };
            out(json!({"id":id,"result":result}));
        }));
    }
    for job in jobs {
        job.await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_body_is_complete_before_a_keepalive_connection_closes() {
        let prefix = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n12";
        assert!(!complete_http_message(prefix).unwrap());
        assert!(complete_http_message(&[prefix.as_slice(), b"3"].concat()).unwrap());
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n";
        assert!(!complete_http_message(chunked).unwrap());
        let entire = [chunked.as_slice(), b"0\r\n\r\n"].concat();
        assert!(complete_http_message(&entire).unwrap());
        let (payload, chunks, status) = body(&entire).unwrap();
        assert_eq!((chunks, status), (true, 200));
        assert_eq!(unchunk(payload).unwrap(), b"abc");
        assert!(
            complete_http_message(b"HTTP/1.1 200 OK\r\nContent-Length: 9999999\r\n\r\n").is_err()
        );
    }

    #[tokio::test]
    async fn listings_use_separate_keys_and_cleanup_only_the_matching_owned_ids() {
        let bundle = bundle().await.unwrap();
        let listings = &bundle["listings"];
        assert_ne!(listings[0]["pubkey"], listings[1]["pubkey"]);
        for index in 0..2 {
            let e: Event = serde_json::from_value(listings[index].clone()).unwrap();
            let del: Event =
                serde_json::from_value(bundle["delete_listings"][index].clone()).unwrap();
            e.verify().unwrap();
            del.verify().unwrap();
            assert!(fly_board_pow::leading_zero_bits(&e.id.to_bytes()) >= 16);
            assert_eq!(del.created_at.as_secs(), e.created_at.as_secs() + 86400);
            assert_eq!(e.pubkey, del.pubkey);
            assert!(del
                .tags
                .iter()
                .any(|t| t.as_slice() == ["e", &e.id.to_hex()]));
        }
        assert_eq!(bundle["owner"], listings[0]["pubkey"]);
        assert!(listings[1]["tags"]
            .as_array()
            .unwrap()
            .contains(&json!(["a", bundle["board_ref"]])));
    }
}
