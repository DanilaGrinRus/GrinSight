//! What the askers of this crate share: the certificate authorities, TLS
//! with nothing chosen beyond them, and an answer read until its connection
//! closes. Each caller keeps its own limits and its own errors.
use rustls::{ClientConfig, RootCertStore};
use std::io::{self, Read};
use std::sync::Arc;
use std::time::Instant;

/// The certificate authorities compiled into the program.
pub(crate) fn roots() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots
}

/// TLS against the compiled-in authorities and nothing else chosen: the
/// protocol versions rustls offers by default, no ALPN, no client
/// certificate. Nothing if the provider cannot offer those versions.
pub(crate) fn plain() -> Option<Arc<ClientConfig>> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(roots())
        .with_no_client_auth();
    Some(Arc::new(config))
}

/// Why an answer was not read to the end of its connection.
pub(crate) enum Cut {
    /// The deadline passed between two reads.
    Late,
    /// The stream failed; the caller tells late from broken.
    Stream(io::Error),
    /// More than the caller reads.
    Long,
    /// No end of the header, or a header that is not text.
    Shape,
}

/// An HTTP/1.0 answer that ends with the connection, at most `most` bytes
/// of it: the second word of its first line, if there is one, and what
/// follows the header.
pub(crate) fn to_close(mut stream: impl Read, most: usize, deadline: Instant) -> Result<(Option<String>, Vec<u8>), Cut> {
    let mut answer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if Instant::now() >= deadline { return Err(Cut::Late); }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                answer.extend_from_slice(chunk.get(..n).unwrap_or_default());
                if answer.len() > most {
                    return Err(Cut::Long);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(Cut::Stream(e)),
        }
    }
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n").ok_or(Cut::Shape)?;
    let head = std::str::from_utf8(answer.get(..end).ok_or(Cut::Shape)?).map_err(|_| Cut::Shape)?;
    let status = head.split_whitespace().nth(1).map(str::to_owned);
    Ok((status, answer.get(end.saturating_add(4)..).unwrap_or_default().to_vec()))
}
