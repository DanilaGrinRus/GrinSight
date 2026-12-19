//! One listener with a revocable lease on a single verified generation.
use super::{
    wire::{self, Traffic},
    VerifiedPair,
};
use std::{
    io,
    net::{SocketAddr, TcpListener},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
};

use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

// No DNS or datagram. Only ask the OS which source address it would use.
fn own_ip() -> io::Result<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9))?;
    match socket.local_addr()?.ip() {
        IpAddr::V4(ip) if ip.is_private() => Ok(ip),
        _ => Err(io::ErrorKind::AddrNotAvailable.into()),
    }
}

const TTL: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub(super) struct Lan {
    pub(super) addr: SocketAddr,
    last: Arc<Mutex<(Instant, SystemTime)>>,
}

impl Lan {
    pub(super) fn new(addr: SocketAddr) -> Self {
        Self {
            addr,
            last: Arc::new(Mutex::new((Instant::now(), SystemTime::now()))),
        }
    }
    pub(super) fn allows(&self, addr: SocketAddr) -> bool {
        match (self.addr.ip(), addr.ip()) {
            (IpAddr::V4(a), IpAddr::V4(b)) => {
                a.is_private() && b.is_private() && a.octets()[..3] == b.octets()[..3]
            }
            _ => false,
        }
    }
    #[cfg(test)]
    pub(super) fn expire(&self) {
        self.last.lock().unwrap().0 = Instant::now() - TTL;
    }
    fn check(&self, renew: bool) -> bool {
        let Ok(mut last) = self.last.lock() else {
            return false;
        };
        if last.0.elapsed() >= TTL || !last.1.elapsed().is_ok_and(|d| d < TTL) {
            return false;
        }
        if renew {
            *last = (Instant::now(), SystemTime::now());
        }
        true
    }
    pub(super) fn alive(&self) -> bool {
        self.check(false)
    }
    pub(super) fn renew(&self, address: &str) -> bool {
        address == self.addr.to_string()
            && self.alive()
            && own_ip().is_ok_and(|ip| self.addr.ip() == ip)
            && self.check(true)
    }
}

pub(super) struct Server {
    pub(super) header: grin_core::core::BlockHeader,
    stop: Arc<AtomicBool>,
    worker: thread::JoinHandle<io::Result<()>>,
}

impl Server {
    pub(super) fn lan(
        pair: VerifiedPair,
        range: Option<Vec<u8>>,
        traffic: Traffic,
    ) -> io::Result<(Self, Lan)> {
        let listener = TcpListener::bind((own_ip()?, 0))?;
        let lease = Lan::new(listener.local_addr()?);
        if lease.addr.port() < 1024 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let worker = Self::scoped(listener, pair, range, traffic, Some(lease.clone()))?;
        Ok((worker, lease))
    }
    pub fn open(
        addr: SocketAddr,
        pair: VerifiedPair,
        range: Option<Vec<u8>>,
        traffic: Traffic,
    ) -> io::Result<Self> {
        Self::start(TcpListener::bind(addr)?, pair, range, traffic)
    }
    fn start(
        listener: TcpListener,
        pair: VerifiedPair,
        range: Option<Vec<u8>>,
        traffic: Traffic,
    ) -> io::Result<Self> {
        Self::scoped(listener, pair, range, traffic, None)
    }
    fn scoped(
        listener: TcpListener,
        pair: VerifiedPair,
        range: Option<Vec<u8>>,
        traffic: Traffic,
        lan: Option<Lan>,
    ) -> io::Result<Self> {
        let range = range
            .filter(|bytes| !bytes.is_empty() && pair.export_history().is_some())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "GSZKR incomplete set"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let halt = stop.clone();
        let header = pair.header().clone();
        let worker = thread::Builder::new()
            .name("gszkr-share".into())
            .spawn(move || {
                wire::serve_scoped(listener, &pair, &range, &halt, &traffic, lan.as_ref())
            })?;
        Ok(Self {
            header,
            stop,
            worker,
        })
    }
    pub fn finished(&self) -> bool {
        self.worker.is_finished()
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release)
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop()
    }
}

#[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
mod tests {
    use super::*;
    use crate::node::gszkr::{client, Session};
    use crate::node::zerorisk::{RELEASE_HISTORY, RELEASE_KERNELS, RELEASE_RECEIPT};
    use std::time::{Duration, Instant};

    const RAW: &[u8] = include_bytes!("../GrinSight-Mainnet-4149868.gsrpoint");

    #[test]
    fn incomplete_sets_cannot_start_a_listener() -> io::Result<()> {
        let pair = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, 2_000_000_000)?;
        for range in [None, Some(RAW.to_vec())] {
            assert!(Server::start(
                TcpListener::bind("127.0.0.1:0")?,
                pair.clone(),
                range,
                Traffic::default()
            )
            .is_err());
        }
        let full = VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_HISTORY, 2_000_000_000)?;
        assert!(Server::start(
            TcpListener::bind("127.0.0.1:0")?,
            full,
            None,
            Traffic::default()
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn lan_private_prefix_only_and_expiration_is_final() {
        let lan = Lan::new("192.168.17.5:50000".parse().unwrap());
        assert!(lan.allows("192.168.17.111:2048".parse().unwrap()));
        for bad in [
            "192.168.18.5:2048",
            "10.1.1.2:2048",
            "8.8.8.8:2048",
            "[::1]:2048",
            "127.0.0.1:2048",
        ] {
            assert!(!lan.allows(bad.parse().unwrap()));
        }
        assert!(!lan.renew("192.168.17.5:51000"));
        assert!(lan.check(true));
        lan.last.lock().unwrap().1 = SystemTime::now() - TTL;
        assert!(!lan.check(true));
        assert!(!lan.alive());
        let lan = Lan::new("10.1.1.2:40000".parse().unwrap());
        lan.last.lock().unwrap().0 = Instant::now() - TTL;
        assert!(!lan.check(true));
        assert!(!Lan::new("8.8.8.8:40000".parse().unwrap()).allows("8.8.8.7:1024".parse().unwrap()));
    }

    #[test]
    fn lan_rejects_outsiders_and_closes_without_heartbeat() -> io::Result<()> {
        use std::io::Read;
        let pair = VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_HISTORY, 2_000_000_000)?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let lease = Lan::new("192.168.1.8:50000".parse().unwrap());
        let server = Server::scoped(
            listener,
            pair,
            Some(RAW.to_vec()),
            Traffic::default(),
            Some(lease.clone()),
        )?;
        let mut socket = std::net::TcpStream::connect(addr)?;
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        let read = socket.read(&mut [0; 1]);
        assert!(
            matches!(read, Ok(0))
                || read.is_err_and(|e| e.kind() == io::ErrorKind::ConnectionReset)
        );
        drop(socket);
        assert!(!server.finished());
        lease.last.lock().unwrap().0 = Instant::now() - TTL;
        let end = Instant::now() + Duration::from_secs(2);
        while !server.finished() {
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(10));
        }
        assert!(std::net::TcpStream::connect(addr).is_err());
        Ok(())
    }

    #[test]
    fn live_worker_receives_after_dead_source_and_releases_port() -> io::Result<()> {
        let pair = VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_HISTORY, 2_000_000_000)?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let dead = TcpListener::bind("127.0.0.1:0")?;
        let first = dead.local_addr()?;
        let mut session = Session::default();
        session.listen = Some(addr);
        session.mode = Some("share");
        session.server = Some(Server::start(
            listener,
            pair.clone(),
            Some(RAW.to_vec()),
            session.traffic.clone(),
        )?);
        drop(dead);
        let traffic = Traffic::default();
        let job = client::Job::start(client::Source::Remote {
            route: crate::net::Route::Native,
            sources: vec![first.to_string(), addr.to_string()],
            range_base: None,
            have_complete: false,
            minimum: (4_144_219, 0),
            traffic: traffic.clone(),
        })?;
        let downloaded = job
            .finish()
            .ok_or_else(|| io::Error::other("cancelled"))?
            .map_err(io::Error::other)?;
        assert_eq!(downloaded.0.export_bytes(), pair.export_bytes());
        assert_eq!(downloaded.0.export_history(), pair.export_history());
        assert!(downloaded.1.is_some());
        assert_eq!(traffic.received(), session.traffic.sent());
        session.halt();
        assert!(session.listen.is_none() && session.server.is_none());
        let end = Instant::now() + Duration::from_secs(3);
        while session.retiring.as_ref().is_some_and(|s| !s.finished()) {
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(10));
        }
        let _same_port = TcpListener::bind(addr)?;
        Ok(())
    }
}
