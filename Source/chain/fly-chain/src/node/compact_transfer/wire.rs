//! GSCP/1 is a separate, explicitly configured TCP service. One request,
//! a manifest and a bounded stream of canonical parts per connection.
//! No path, peer list, wallet history or user data is accepted on the wire.
use crate::net::Route;
use fly_chain_headers::{write_header, Net};
use fly_chain_state::compact::MAX_BYTES;
use grin_core::core::BlockHeader;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub(super) const PART: usize = 256 * 1024;
const SLICE: usize = 16 * 1024;
const MAX_UPLOAD: usize = 128 * 1024 * 1024;
const ATTEMPT: Duration = Duration::from_secs(90);
const WAIT: Duration = Duration::from_secs(4);

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn check(stop: &AtomicBool, start: Instant) -> io::Result<()> {
    if stop.load(Ordering::Acquire) || start.elapsed() >= ATTEMPT {
        return Err(io::ErrorKind::ConnectionAborted.into());
    }
    Ok(())
}

pub(super) fn context(net: Net, header: &BlockHeader) -> io::Result<Vec<u8>> {
    let mut out = b"GSCP".to_vec();
    out.extend_from_slice(&[1, net.tag()]);
    out.extend_from_slice(&Sha256::digest(write_header(header).ok_or_else(invalid)?));
    Ok(out)
}

fn configure(socket: &TcpStream) -> io::Result<()> {
    socket.set_read_timeout(Some(WAIT))?;
    socket.set_write_timeout(Some(WAIT))?;
    Ok(())
}

fn read(
    socket: &mut TcpStream,
    mut bytes: &mut [u8],
    stop: &AtomicBool,
    start: Instant,
) -> io::Result<()> {
    while !bytes.is_empty() {
        check(stop, start)?;
        let n = socket.read(bytes)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        bytes = bytes.get_mut(n..).ok_or_else(invalid)?;
    }
    Ok(())
}

fn send(socket: &mut TcpStream, bytes: &[u8], stop: &AtomicBool, start: Instant) -> io::Result<()> {
    for mut chunk in bytes.chunks(SLICE) {
        while !chunk.is_empty() {
            check(stop, start)?;
            let n = socket.write(chunk)?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            chunk = chunk.get(n..).ok_or_else(invalid)?;
        }
    }
    Ok(())
}

pub(super) struct Bundle {
    manifest: Vec<u8>,
    id: [u8; 32],
    payload: Vec<u8>,
}

impl Bundle {
    pub(super) fn new(context: &[u8], payload: Vec<u8>) -> io::Result<Self> {
        if payload.is_empty() || payload.len() > MAX_BYTES {
            return Err(invalid());
        }
        let mut manifest = context.to_vec();
        manifest.extend_from_slice(
            &u32::try_from(payload.len())
                .map_err(|_| invalid())?
                .to_be_bytes(),
        );
        for chunk in payload.chunks(PART) {
            manifest.extend_from_slice(&Sha256::digest(chunk));
        }
        Ok(Self {
            id: Sha256::digest(&manifest).into(),
            manifest,
            payload,
        })
    }

    fn respond(
        &self,
        mut socket: TcpStream,
        stop: &AtomicBool,
        budget: &mut usize,
    ) -> io::Result<()> {
        let start = Instant::now();
        configure(&socket)?;
        let mut request = [0; 74];
        read(&mut socket, &mut request, stop, start)?;
        let (context, tail) = request.split_first_chunk::<38>().ok_or_else(invalid)?;
        if !self.manifest.starts_with(context) {
            return Err(invalid());
        }
        let (offset, id) = tail.split_first_chunk::<4>().ok_or_else(invalid)?;
        let index = usize::try_from(u32::from_be_bytes(*offset)).map_err(|_| invalid())?;
        if (index == 0 && id != [0; 32]) || (index > 0 && id != self.id) {
            return Err(invalid());
        }
        let bytes = self
            .payload
            .get(index.checked_mul(PART).ok_or_else(invalid)?..)
            .filter(|rest| !rest.is_empty())
            .ok_or_else(invalid)?;
        *budget = budget
            .checked_sub(self.manifest.len().saturating_add(bytes.len()))
            .ok_or_else(invalid)?;
        send(&mut socket, &self.manifest, stop, start)?;
        send(&mut socket, bytes, stop, start)
    }
}

pub(super) fn serve(listener: TcpListener, bundle: Bundle, stop: &AtomicBool) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let mut budget = MAX_UPLOAD;
    let mut attempts = 0usize;
    while budget > 0 && attempts < 64 && !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                attempts = attempts.saturating_add(1);
                if stream.set_nonblocking(false).is_ok() {
                    let _ = bundle.respond(stream, stop, &mut budget);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50))
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[derive(Default)]
struct Pending {
    bytes: Vec<u8>,
    id: Option<[u8; 32]>,
}

impl Pending {
    fn receive(
        &mut self,
        mut socket: TcpStream,
        context: &[u8],
        stop: &AtomicBool,
        start: Instant,
    ) -> io::Result<()> {
        configure(&socket)?;
        let next = self.bytes.len() / PART;
        let mut request = context.to_vec();
        request.extend_from_slice(&u32::try_from(next).map_err(|_| invalid())?.to_be_bytes());
        request.extend_from_slice(&self.id.unwrap_or_default());
        send(&mut socket, &request, stop, start)?;
        let mut meta = [0; 42];
        read(&mut socket, &mut meta, stop, start)?;
        let raw = meta.strip_prefix(context).ok_or_else(invalid)?;
        let len = usize::try_from(u32::from_be_bytes(raw.try_into().map_err(|_| invalid())?))
            .map_err(|_| invalid())?;
        if len == 0 || len > MAX_BYTES || self.bytes.len() >= len {
            return Err(invalid());
        }
        let mut digests = vec![0u8; len.div_ceil(PART).saturating_mul(32)];
        read(&mut socket, &mut digests, stop, start)?;
        let id: [u8; 32] = Sha256::new()
            .chain_update(meta)
            .chain_update(&digests)
            .finalize()
            .into();
        if self.id.is_some_and(|old| old != id) {
            return Err(invalid());
        }
        self.bytes
            .try_reserve_exact(len.saturating_sub(self.bytes.len()))
            .map_err(|_| invalid())?;
        let mut scratch = vec![0u8; PART];
        for digest in digests.as_chunks::<32>().0.iter().skip(next) {
            let chunk = scratch
                .get_mut(..PART.min(len.saturating_sub(self.bytes.len())))
                .ok_or_else(invalid)?;
            read(&mut socket, chunk, stop, start)?;
            let digest_here: [u8; 32] = Sha256::digest(&*chunk).into();
            if &digest_here != digest {
                return Err(invalid());
            }
            // Commit only complete verified chunks. A failed final EOF
            // check must permit another source to retry the final part.
            if self.bytes.len().saturating_add(chunk.len()) == len && socket.read(&mut [0])? != 0 {
                return Err(invalid());
            }
            self.id = Some(id);
            self.bytes.extend_from_slice(chunk);
        }
        if self.bytes.len() != len {
            return Err(invalid());
        }
        check(stop, start)
    }
}

pub(super) fn fetch(
    route: &Route,
    sources: &[SocketAddr],
    context: &[u8],
    stop: &AtomicBool,
) -> io::Result<Vec<u8>> {
    let mut pending = Pending::default();
    let start = Instant::now();
    for source in sources.iter().take(8) {
        check(stop, start)?;
        if !route.allowed(source.ip().to_canonical()) {
            continue;
        }
        let Ok(socket) =
            route.connect_cancellable(source, WAIT, Some(&|| stop.load(Ordering::Acquire)))
        else {
            continue;
        };
        if pending.receive(socket, context, stop, start).is_ok() {
            return Ok(pending.bytes);
        }
    }
    Err(io::ErrorKind::NotConnected.into())
}

#[cfg(test)]
mod tests;
