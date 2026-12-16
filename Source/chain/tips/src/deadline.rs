//! Bound each socket operation inside rustls, including handshake retries.
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub(crate) struct Socket(pub(crate) TcpStream, pub(crate) Instant);

/// Winsock counts whole milliseconds and may start in a partial tick.
/// Reserve one tick for OS scheduling only. The monotonic deadline for
/// accepting a response never moves.
pub(crate) fn socket_wait(left: Duration) -> Duration {
    #[cfg(windows)]
    let left = Duration::from_millis(
        u64::try_from(left.as_nanos().div_ceil(1_000_000))
            .unwrap_or(u64::MAX)
            .saturating_add(1),
    );
    left
}

impl Socket {
    fn left(&self) -> io::Result<Duration> {
        self.1.checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .map(socket_wait)
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.set_read_timeout(Some(self.left()?))?;
        self.0.read(buf)
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.set_write_timeout(Some(self.left()?))?;
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.left()?;
        self.0.flush()
    }
}

pub(crate) fn late(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)
}
