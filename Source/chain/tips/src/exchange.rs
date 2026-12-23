//! One question over HTTPS whose answer ends with the connection, as the
//! bridge service and the name services are asked. The caller names the
//! most it will read; there is no limit by default.
use crate::deadline::{late, Socket};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Instant;

/// Why there is no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fault {
    /// TLS or the stream failed.
    Connect,
    /// It took too long.
    Late,
    /// The answer is larger than the caller reads.
    Large,
}

fn failure(error: io::Error) -> Fault {
    if late(&error) { Fault::Late } else { Fault::Connect }
}

fn config() -> Result<Arc<ClientConfig>, Fault> {
    let provider = Arc::new(crate::tls::tls_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| Fault::Connect)?
        .with_root_certificates(crate::tls::roots())
        .with_no_client_auth();
    config.resumption = rustls::client::Resumption::disabled();
    Ok(Arc::new(config))
}

/// Send `request` to `server` over `socket`; the whole answer with its
/// head, at most `most` bytes.
pub(crate) fn exchange(
    socket: TcpStream,
    server: ServerName<'static>,
    request: &[u8],
    most: usize,
    deadline: Instant,
) -> Result<Vec<u8>, Fault> {
    let connection = ClientConnection::new(config()?, server).map_err(|_| Fault::Connect)?;
    let mut tls = StreamOwned::new(connection, Socket(socket, deadline));
    tls.write_all(request).map_err(failure)?;
    tls.flush().map_err(failure)?;
    read_answer(tls, most, deadline)
}

/// Read to the end of the connection. A peer that closes without a TLS
/// farewell ends the answer too.
fn read_answer(mut stream: impl Read, most: usize, deadline: Instant) -> Result<Vec<u8>, Fault> {
    let mut answer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if Instant::now() >= deadline { return Err(Fault::Late); }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                answer.extend_from_slice(chunk.get(..n).unwrap_or_default());
                if answer.len() > most {
                    return Err(Fault::Large);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(failure(e)),
        }
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct Fails(io::ErrorKind);
    impl Read for Fails {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(self.0.into())
        }
    }

    #[test]
    fn an_answer_is_read_to_its_end_and_never_past_the_limit() -> io::Result<()> {
        let deadline = Instant::now().checked_add(Duration::from_secs(60)).ok_or(io::ErrorKind::InvalidInput)?;
        // the limits of the bridge service and of the name services
        for (most, over) in [(256 * 1024, 256 * 1024 + 1), (64 * 1024, 64 * 1024 + 1)] {
            let exact = read_answer(io::repeat(7).take(most), usize::try_from(most).map_err(io::Error::other)?, deadline);
            assert_eq!(exact.map(|answer| u64::try_from(answer.len()).ok()), Ok(Some(most)));
            let large = read_answer(io::repeat(7).take(over), usize::try_from(most).map_err(io::Error::other)?, deadline);
            assert_eq!(large, Err(Fault::Large));
        }
        // an answer without an end stops at the limit
        assert_eq!(read_answer(io::repeat(7), 64 * 1024, deadline), Err(Fault::Large));
        let cut = b"kept".as_slice().chain(Fails(io::ErrorKind::UnexpectedEof));
        assert_eq!(read_answer(cut, 4, deadline), Ok(b"kept".to_vec()));
        Ok(())
    }

    #[test]
    fn a_stream_failure_and_a_late_answer_are_told_apart() -> io::Result<()> {
        let now = Instant::now();
        let deadline = now.checked_add(Duration::from_secs(60)).ok_or(io::ErrorKind::InvalidInput)?;
        assert_eq!(read_answer(Fails(io::ErrorKind::TimedOut), 4, deadline), Err(Fault::Late));
        assert_eq!(read_answer(Fails(io::ErrorKind::ConnectionReset), 4, deadline), Err(Fault::Connect));
        // the deadline is looked at before the stream is
        assert_eq!(read_answer(b"ready".as_slice(), 16, now), Err(Fault::Late));
        Ok(())
    }
}
