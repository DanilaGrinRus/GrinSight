//! 0.5.3B: a name of Nostr (NIP-05, as Goblin's names are): `alice` on the
//! default authority, or `alice@domain`, looked up at
//! `https://domain/.well-known/nostr.json?name=alice` over a stream the
//! caller opened (through Tor). TLS is checked against the compiled-in
//! authorities. The answer gives the key the name stands for, and the relays
//! it says that key reads.
//!
//! A name is only a way to find a key: whoever holds the domain can point it
//! elsewhere tomorrow. The wallet keeps the key, not the name.
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Instant;

/// Goblin's authority: where a bare name is looked up.
pub const DEFAULT_DOMAIN: &str = "goblin.st";
/// The largest answer read.
const MOST: usize = 64 * 1024;
/// The most relays taken from an answer.
const MOST_RELAYS: usize = 8;

/// Why a name gave no key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nip05Error {
    /// Not a name: `alice` or `alice@domain`.
    Name,
    /// TLS or the stream failed.
    Connect,
    /// It took too long.
    Late,
    /// The answer is not one of a name service.
    Answer,
    /// The service does not know the name.
    Unknown,
}

impl std::fmt::Display for Nip05Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Nip05Error::Name => "not a name: alice or alice@domain",
            Nip05Error::Connect => "the name service could not be reached",
            Nip05Error::Late => "the name service did not answer in time",
            Nip05Error::Answer => "the name service gave an answer that could not be read",
            Nip05Error::Unknown => "the name service does not know this name",
        })
    }
}

/// A name, split.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    /// The part before `@`, lower case.
    pub local: String,
    /// The name service's domain.
    pub domain: String,
}

impl Name {
    /// `alice`, `@alice`, `alice@domain` or `_@domain`; lower case kept.
    pub fn parse(text: &str) -> Result<Self, Nip05Error> {
        let text = text.trim().trim_start_matches('@').to_ascii_lowercase();
        let (local, domain) = match text.split_once('@') {
            Some((local, domain)) => (local.to_owned(), domain.to_owned()),
            None => (text.clone(), DEFAULT_DOMAIN.to_owned()),
        };
        let local_good = !local.is_empty() && local.len() <= 64
            && local.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'));
        let labels: Vec<&str> = domain.split('.').collect();
        let domain_good = domain.len() <= 253 && labels.len() >= 2
            && labels.iter().all(|label| !label.is_empty() && label.len() <= 63
                && !label.starts_with('-') && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
            && domain.parse::<std::net::IpAddr>().is_err();
        if local_good && domain_good { Ok(Name { local, domain }) } else { Err(Nip05Error::Name) }
    }

    /// As it is shown: the bare name on the default authority, else `name@domain`.
    pub fn shown(&self) -> String {
        if self.domain == DEFAULT_DOMAIN { self.local.clone() } else { format!("{}@{}", self.local, self.domain) }
    }
}

/// What a name stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The key, 64 hex digits, lower case.
    pub key: String,
    /// The relays the service says the key reads (`wss://` only).
    pub relays: Vec<String>,
}

fn config() -> Result<Arc<ClientConfig>, Nip05Error> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| Nip05Error::Connect)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Ask `name`'s service over `socket` (a stream to `name.domain`:443).
pub fn lookup(socket: TcpStream, name: &Name, deadline: Instant) -> Result<Found, Nip05Error> {
    let socket = crate::deadline::Socket(socket, deadline);
    let failure = |error| if crate::deadline::late(&error) { Nip05Error::Late } else { Nip05Error::Connect };
    let server = ServerName::try_from(name.domain.clone()).map_err(|_| Nip05Error::Name)?;
    let connection = ClientConnection::new(config()?, server).map_err(|_| Nip05Error::Connect)?;
    let mut tls = StreamOwned::new(connection, socket);
    // HTTP/1.0: the answer ends with the connection, never in chunks
    let request = format!(
        "GET /.well-known/nostr.json?name={} HTTP/1.0\r\nHost: {}\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
        name.local, name.domain
    );
    tls.write_all(request.as_bytes()).map_err(failure)?;
    tls.flush().map_err(failure)?;
    let mut answer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if Instant::now() >= deadline { return Err(Nip05Error::Late); }
        match tls.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                answer.extend_from_slice(chunk.get(..n).unwrap_or_default());
                if answer.len() > MOST {
                    return Err(Nip05Error::Answer);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(failure(e)),
        }
    }
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n").ok_or(Nip05Error::Answer)?;
    let head = std::str::from_utf8(answer.get(..end).ok_or(Nip05Error::Answer)?).map_err(|_| Nip05Error::Answer)?;
    match head.split_whitespace().nth(1) {
        Some("200") => read(answer.get(end.saturating_add(4)..).unwrap_or_default(), name),
        Some("404") => Err(Nip05Error::Unknown),
        _ => Err(Nip05Error::Answer),
    }
}

/// The key and relays of `name` in an answer of `/.well-known/nostr.json`.
pub fn read(body: &[u8], name: &Name) -> Result<Found, Nip05Error> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| Nip05Error::Answer)?;
    let names = value.get("names").and_then(serde_json::Value::as_object).ok_or(Nip05Error::Answer)?;
    // the name as asked; services answer in lower case
    let key = names.iter().find(|(local, _)| local.to_ascii_lowercase() == name.local)
        .and_then(|(_, key)| key.as_str()).ok_or(Nip05Error::Unknown)?.to_ascii_lowercase();
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Nip05Error::Answer);
    }
    let mut relays = Vec::new();
    let listed = value.get("relays").and_then(|r| r.get(&key)).and_then(serde_json::Value::as_array);
    for relay in listed.into_iter().flatten() {
        let Some(relay) = relay.as_str().map(str::trim) else { continue };
        let good = relay.starts_with("wss://") && relay.len() <= 200 && !relay.contains(char::is_whitespace)
            && relay.chars().all(|c| !c.is_control());
        if good && !relays.iter().any(|kept: &String| kept == relay) && relays.len() < MOST_RELAYS {
            relays.push(relay.to_owned());
        }
    }
    Ok(Found { key, relays })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_tls_handshake_uses_one_deadline() -> std::io::Result<()> {
        use std::time::Duration;
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let client = TcpStream::connect(listener.local_addr()?)?;
        let (mut peer, _) = listener.accept()?;
        // Partial TLS record. Keep the peer open so the handshake can
        // terminate only on the local deadline.
        peer.write_all(&[22, 3, 3, 0, 64])?;
        let name = Name { local: "alice".into(), domain: "example.org".into() };
        let deadline = Instant::now().checked_add(Duration::from_millis(100)).ok_or(std::io::ErrorKind::InvalidInput)?;
        assert_eq!(lookup(client, &name, deadline), Err(Nip05Error::Late));
        Ok(())
    }

    #[test]
    fn names_are_split_and_checked() {
        assert_eq!(Name::parse("Alice"), Ok(Name { local: "alice".into(), domain: DEFAULT_DOMAIN.into() }));
        assert_eq!(Name::parse(" @bob@example.org "), Ok(Name { local: "bob".into(), domain: "example.org".into() }));
        assert_eq!(Name::parse("_@example.org").map(|n| n.shown()), Ok("_@example.org".to_string()));
        assert_eq!(Name::parse("alice").map(|n| n.shown()), Ok("alice".to_string()));
        for bad in ["", "a b", "a@b", "a@127.0.0.1", "a@-x.org", "a@x..org", "a/b@x.org", "a@x.org/path", "a@@x.org"] {
            assert_eq!(Name::parse(bad), Err(Nip05Error::Name), "{bad}");
        }
    }

    #[test]
    fn the_key_and_its_relays_are_read() {
        let key = "ab".repeat(32);
        let name = Name::parse("alice").unwrap_or(Name { local: String::new(), domain: String::new() });
        let body = format!(r#"{{"names":{{"Alice":"{key}"}},"relays":{{"{key}":["wss://r.example","ws://plain","wss://r.example","wss://bad relay"]}}}}"#);
        assert_eq!(read(body.as_bytes(), &name), Ok(Found { key: key.clone(), relays: vec!["wss://r.example".into()] }));
        assert_eq!(read(br#"{"names":{}}"#, &name), Err(Nip05Error::Unknown));
        assert_eq!(read(br#"{"names":{"alice":"xyz"}}"#, &name), Err(Nip05Error::Answer));
        assert_eq!(read(b"not json", &name), Err(Nip05Error::Answer));
    }
}
