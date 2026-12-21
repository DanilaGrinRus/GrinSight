//! Reach public chat relays through the wallet's Tor client. Never submit an EVENT or AUTH.
#![cfg(not(target_arch = "wasm32"))]
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

use fly_tor::SharedTor;
use futures_util::{future::join_all, SinkExt, StreamExt};
use ::nostr::prelude::{Keys, RelayMessage};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio_tungstenite::{
    client_async_tls_with_config,
    tungstenite::{protocol::WebSocketConfig, Error, Message},
};
use tokio_util::compat::FuturesAsyncReadCompatExt;

const RELAYS: [&str; 3] = ["relay.floonet.dev", "relay.damus.io", "nos.lol"];

// Separate opt-in, never a fallback from the Tor test.
#[tokio::test]
#[ignore = "direct public read exposes the test host IP to relays"]
async fn direct_read_only_control() {
    assert_eq!(std::env::var("GRINSIGHT_ALLOW_DIRECT_RELAY_CONTROL").as_deref(), Ok("1"));
    let checks = RELAYS.map(|host| async move {
        let started = Instant::now();
        let reply = match tokio::time::timeout(
            Duration::from_secs(60), tokio::net::TcpStream::connect((host, 443)),
        ).await {
            Ok(Ok(stream)) => read_subscription(stream, host, started).await,
            _ => Err("direct connection failed".into()),
        };
        println!("relay={host} direct={reply:?} published=0");
        reply.is_ok()
    });
    assert!(join_all(checks).await.into_iter().all(|ok| ok));
}

#[tokio::test]
#[ignore = "opt-in public network read over Tor"]
async fn packaged_relay_answers_read_only_subscription_over_tor() -> TestResult {
    let root = PathBuf::from(
        std::env::var_os("GRINSIGHT_RELAY_PROBE_SCRATCH")
            .checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "fresh private directory required")))?,
    );
    assert!(root.is_absolute() && root.read_dir().checked()?.next().is_none());
    let started = Instant::now();
    let tor = SharedTor::bootstrap(&root, Duration::from_secs(180))
        .await
        .checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "Tor bootstrap")))?;
    println!("tor_bootstrap_ms={}", started.elapsed().as_millis());
    let checks = RELAYS.map(|host| {
        let tor = &tor;
        async move {
            let reply = probe(tor, host).await;
            let outcome = reply.as_ref().err().map(String::as_str).unwrap_or("EOSE");
            println!("relay={host} read_ok={} published=0 outcome={outcome}", reply.is_ok());
            reply.is_ok()
        }
    });
    assert!(join_all(checks).await.into_iter().all(|ok| ok));
    Ok(())
}

async fn probe(tor: &SharedTor, host: &str) -> Result<(), String> {
    let started = Instant::now();
    let stream = tor
        .connect_domain(host, 443, Duration::from_secs(60))
        .await
        .map_err(|err| format!("Tor connection: {err:?}"))?;
    println!("relay={host} tor_connected_ms={}", started.elapsed().as_millis());
    read_subscription(stream.compat(), host, started).await
}

async fn read_subscription<S>(stream: S, host: &str, started: Instant) -> Result<(), String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let deadline = Duration::from_secs(60);
    let limits = WebSocketConfig::default()
        .max_message_size(Some(256 << 10))
        .max_frame_size(Some(256 << 10));
    let (mut ws, response) = tokio::time::timeout(
        deadline,
        client_async_tls_with_config(
            format!("wss://{host}/"),
            stream,
            Some(limits),
            None,
        ),
    )
    .await
    .map_err(|_| "WSS deadline")?
    .map_err(|err| match err {
        Error::Http(response) => format!("WebSocket upgrade HTTP {}", response.status().as_u16()),
        Error::Tls(_) => "TLS handshake failed".into(),
        _ => "WebSocket handshake failed".into(),
    })?;
    println!(
        "relay={host} wss_status={} elapsed_ms={}",
        response.status().as_u16(),
        started.elapsed().as_millis()
    );
    let target = Keys::generate().public_key().to_hex();
    let subscription = "grinsight-read-check";
    let req = format!(r#"["REQ","{subscription}",{{"ids":["{target}"],"limit":1}}]"#);
    tokio::time::timeout(deadline, ws.send(Message::Text(req.into()))).await.map_err(|_| "REQ deadline")?.map_err(|_| "REQ write")?;
    tokio::time::timeout(deadline, async {
        while let Some(frame) = ws.next().await {
            match frame.map_err(|_| "WebSocket frame failed")? {
                Message::Text(text) => match RelayMessage::from_json(text.as_str()) {
                    Ok(RelayMessage::EndOfStoredEvents(id)) if id.as_str() == subscription => {
                        return Ok(())
                    }
                    Ok(RelayMessage::Closed {
                        subscription_id, ..
                    }) if subscription_id.as_str() == subscription => {
                        return Err("relay closed the read-only subscription")
                    }
                    Ok(RelayMessage::Auth { .. }) => println!("relay={host} authentication_challenge=true"),
                    _ => {}
                },
                Message::Close(_) => break,
                _ => {}
            }
        }
        Err("socket closed before EOSE")
    })
    .await
    .map_err(|_| "EOSE deadline")??;
    println!(
        "relay={host} matching_eose=true elapsed_ms={} published=0",
        started.elapsed().as_millis()
    );
    tokio::time::timeout(deadline, ws.send(Message::Text(
        format!(r#"["CLOSE","{subscription}"]"#).into(),
    )))
    .await
    .map_err(|_| "CLOSE deadline")?.map_err(|_| "CLOSE write")?;
    Ok(())
}
