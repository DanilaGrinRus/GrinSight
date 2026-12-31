//! Native Tor-only WebSocket transport for the Nostr SDK.
//! The caller owns and shares one bootstrapped Fly Tor client. This module
//! doesn't implement contact trust, retry queues, onion hosting or PWA.
use std::{fmt, pin::Pin, task::{Context, Poll}, time::Duration};
use async_wsocket::Message;
use fly_tor::SharedTor;
use futures_util::{Sink, StreamExt};
use nostr_sdk::client::Client;
use ::nostr::prelude::{Keys, Url};
use futures_util::future::BoxFuture as BoxedFuture;
use nostr_sdk::{error::Error as TransportError, transport::websocket::{WebSocketSink, WebSocketStream, WebSocketTransport}};
use tokio_tungstenite::{client_async_tls_with_config, tungstenite::{protocol::{Message as WireMessage, WebSocketConfig}, Error as WireError}};
use tokio_util::compat::FuturesAsyncReadCompatExt;

// The same as the clients let through on any route. A larger message is an error of
// the connection: one oversized event of a stranger would end it at every reading,
// and hide what lies behind that event.
const MAX_MESSAGE: usize = 1 << 20;
const MAX_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone)]
pub struct TorWebSocketTransport { tor: SharedTor }

impl TorWebSocketTransport {
    /// Install the caller's isolated Tor transport without adding a signer.
    pub fn new(tor: SharedTor) -> Self { Self { tor } }
}

impl fmt::Debug for TorWebSocketTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("TorWebSocketTransport { redacted }") }
}

fn error() -> TransportError {
    TransportError::transport(std::io::Error::new(std::io::ErrorKind::Other, "Tor WebSocket transport failed"))
}

#[derive(Debug)]
struct Stage(&'static str);

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.0) }
}

impl std::error::Error for Stage {}

fn stage_error(stage: &'static str) -> TransportError {
    TransportError::transport(Stage(stage))
}

// The SDK wraps a transport error again. Only read our own static label,
// never the relay's response body or the underlying error text.
pub(super) fn connection_stage(error: &TransportError) -> Option<&'static str> {
    let mut cause = error as &dyn std::error::Error;
    for _ in 0..4 {
        cause = cause.source()?;
        if let Some(stage) = cause.downcast_ref::<Stage>() {
            return Some(stage.0);
        }
    }
    None
}

fn handshake_error(err: WireError) -> &'static str {
    match err {
        WireError::Io(ref io) if io.kind() == std::io::ErrorKind::UnexpectedEof => "WSS connection ended during handshake",
        WireError::Io(ref io) if io.kind() == std::io::ErrorKind::ConnectionReset => "WSS connection reset during handshake",
        // tokio-tungstenite also wraps rustls failures as io::Error.
        WireError::Io(ref io) if io.kind() == std::io::ErrorKind::InvalidData => "invalid TLS or WSS handshake data",
        WireError::Io(_) => "WSS I/O failed during handshake",
        WireError::Tls(_) => "WSS TLS validation or handshake failed",
        WireError::Http(ref response) if response.status().is_client_error() => "WSS relay rejected handshake (4xx)",
        WireError::Http(ref response) if response.status().as_u16() == 503 => "WSS relay unavailable (HTTP 503)",
        WireError::Http(ref response) if response.status().is_server_error() => "WSS relay failed handshake (5xx)",
        WireError::Http(_) => "WSS relay rejected handshake",
        WireError::Protocol(_) => "WSS protocol handshake failed",
        _ => "WSS handshake failed",
    }
}

/// Validate the relay destination without resolving its name or opening a socket.
pub fn destination(url: &Url, timeout: Duration) -> Result<(&str, u16), TransportError> {
    if timeout.is_zero() || timeout > MAX_TIMEOUT || url.scheme() != "wss"
        || !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() || url.query().is_some()
    { return Err(error()); }
    let host = url.host_str().ok_or_else(error)?;
    // Never resolve locally; reject numeric IP destinations and URL edge cases.
    if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') || host.len() > 253 {
        return Err(error());
    }
    let port = url.port_or_known_default().filter(|p| *p != 0).ok_or_else(error)?;
    Ok((host, port))
}

/// Build the client with the Tor-only transport installed before any relay
/// is added. Keep SDK default builders away from network-capable app code.
pub(super) fn client(tor: SharedTor, keys: Keys, backlog: std::sync::Arc<super::backlog::Backlog>) -> Client {
    super::contact_session::session_builder(Some(keys))
        .websocket_transport(super::backlog::Paced { inner: TorWebSocketTransport { tor }, backlog }).build()
}

impl WebSocketTransport for TorWebSocketTransport {
    fn support_ping(&self) -> bool { true }
    fn connect<'a>(&'a self, url: &'a Url, _proxy: Option<std::net::SocketAddr>)
        -> BoxedFuture<'a, Result<(WebSocketSink, WebSocketStream), TransportError>> {
        // Any proxy suggested by the SDK is ignored. All relays
        // pass through our owned Arti client.
        Box::pin(async move { connect_relay(&self.tor, url, MAX_TIMEOUT).await.map_err(stage_error) })
    }
}

/// Require a certificate-verified WebSocket upgrade through the supplied Tor
/// client. The probe sends no Nostr events, subscriptions or identity.
pub async fn probe_relay(tor: &SharedTor, url: &Url, timeout: Duration) -> bool {
    probe_relay_checked(tor, url, timeout).await.is_ok()
}

/// Only a fixed failure stage is exposed to the one-shot diagnostic.
pub async fn probe_relay_checked(tor: &SharedTor, url: &Url, timeout: Duration) -> Result<(), &'static str> {
    connect_relay(tor, url, timeout).await.map(|_| ())
}

async fn connect_relay(tor: &SharedTor, url: &Url, timeout: Duration)
    -> Result<(WebSocketSink, WebSocketStream), &'static str> {
    let (host, port) = destination(url, timeout).map_err(|_| "invalid WSS destination")?;
    let connect = async {
        let stream = tor.connect_domain(host, port, timeout).await
            .map_err(fly_tor::TorError::connection_stage)?;
        let config = WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE)).max_write_buffer_size(MAX_MESSAGE * 2);
        // Rustls verifies the certificate and name using webpki roots.
        // The WebSocket upgrade uses this already-connected Tor stream.
        let (ws, _) = client_async_tls_with_config(url.as_str(), stream.compat(), Some(config), None)
            .await.map_err(handshake_error)?;
        let (sink, stream) = ws.split();
        let sink: WebSocketSink = Box::pin(TorSink(sink));
        let stream: WebSocketStream = Box::pin(stream.map(|item| item.map_err(|_| error()).and_then(from_wire)));
        Ok((sink, stream))
    };
    tokio::time::timeout(timeout, connect).await.map_err(|_| "Tor WebSocket connection timed out")?
}

fn from_wire(message: WireMessage) -> Result<Message, TransportError> {
    Ok(match message {
        WireMessage::Text(value) => Message::Text(value.to_string()),
        WireMessage::Binary(value) => Message::Binary(value.to_vec()),
        WireMessage::Ping(value) => Message::Ping(value.to_vec()),
        WireMessage::Pong(value) => Message::Pong(value.to_vec()),
        WireMessage::Close(value) => Message::Close(value.map(|v| async_wsocket::message::CloseFrame { code: v.code.into(), reason: v.reason.to_string() })),
        WireMessage::Frame(_) => return Err(error()),
    })
}

struct TorSink<S>(S);
impl<S> Sink<Message> for TorSink<S>
where S: Sink<WireMessage, Error = WireError> + Unpin {
    type Error = TransportError;
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.0).poll_ready(cx).map_err(|_| error())
    }
    fn start_send(mut self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
        if item.len() > MAX_MESSAGE { return Err(error()); }
        Pin::new(&mut self.0).start_send(item.into()).map_err(|_| error())
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.0).poll_flush(cx).map_err(|_| error())
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.0).poll_close(cx).map_err(|_| error())
    }
}

#[cfg(test)]
mod tests {
    use crate::checked::{Checked, TestFailure, TestResult};
    use super::*;
    #[test]
    fn destination_rejects_plaintext_credentials_ip_and_bad_timeouts() -> TestResult {
        let good = Url::parse("wss://relay.example/path").checked()?;
        assert_eq!(destination(&good, Duration::from_secs(5)).checked()?, ("relay.example", 443));
        for raw in ["ws://relay.example/", "wss://name:pass@relay.example/", "wss://127.0.0.1/", "wss://[::1]/", "wss://relay.example/#fragment", "wss://relay.example/?token=synthetic"] {
            assert!(destination(&Url::parse(raw).checked()?, Duration::from_secs(5)).is_err());
        }
        assert!(destination(&good, Duration::ZERO).is_err());
        assert!(destination(&good, Duration::from_secs(301)).is_err());
        Ok(())
    }
    #[test]
    fn diagnostics_distinguish_http_unavailability_from_invalid_data() -> TestResult {
        let response = tokio_tungstenite::tungstenite::http::Response::builder()
            .status(503).body(Some(b"private details".to_vec())).checked()?;
        assert_eq!(handshake_error(WireError::Http(Box::new(response))), "WSS relay unavailable (HTTP 503)");
        let wrapped = TransportError::transport(stage_error("WSS relay unavailable (HTTP 503)"));
        assert_eq!(connection_stage(&wrapped), Some("WSS relay unavailable (HTTP 503)"));
        assert_eq!(connection_stage(&TransportError::transport("untrusted response")), None);
        let invalid = std::io::Error::new(std::io::ErrorKind::InvalidData, "private details");
        assert_eq!(handshake_error(WireError::Io(invalid)), "invalid TLS or WSS handshake data");
        Ok(())
    }

    #[test]
    fn wire_conversion_roundtrips_and_redacts_errors() -> TestResult {
        assert_eq!(from_wire(WireMessage::Text("synthetic".into())).checked()?, Message::Text("synthetic".into()));
        assert_eq!(from_wire(WireMessage::Ping(vec![1, 2].into())).checked()?, Message::Ping(vec![1, 2]));
        assert_eq!(error().to_string(), "Tor WebSocket transport failed");
        let synthetic = WireError::Io(std::io::Error::new(std::io::ErrorKind::ConnectionReset, "secret-marker"));
        assert_eq!(handshake_error(synthetic).to_string(), "WSS connection reset during handshake");
        Ok(())
    }

    #[test]
    #[ignore = "opt-in network test; Tor guards see the client IP"]
    fn live_wss_handshake_through_tor_without_publishing() -> TestResult {
        assert_eq!(std::env::var("FLY_ALLOW_TOR_NOSTR_TEST").as_deref(), Ok("1"));
        let fly_root = std::path::PathBuf::from(std::env::var_os("FLY_ROOT").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "FLY_ROOT required")))?);
        let temp = std::fs::canonicalize(std::env::temp_dir()).checked()?;
        assert_eq!(temp, std::fs::canonicalize(fly_root.join(".tmp")).checked()?);
        let name = format!("fly-nostr-live-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).checked()?.as_nanos());
        let root = temp.join(name);
        std::fs::create_dir(&root).checked()?;
        let url = Url::parse(&std::env::var("FLY_TEST_NOSTR_RELAY").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "test relay required")))?).checked()?;
        assert!(destination(&url, Duration::from_secs(90)).is_ok());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().checked()?;
        runtime.block_on(async {
            let tor = SharedTor::bootstrap(&root, Duration::from_secs(120)).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "Tor bootstrap failed")))?;
            let transport = TorWebSocketTransport { tor };
            let (_sink, _stream) = tokio::time::timeout(Duration::from_secs(90), transport.connect(&url, None))
                .await.checked()?.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "Tor WSS handshake failed")))?;
            Ok(())
        })
    }
}
