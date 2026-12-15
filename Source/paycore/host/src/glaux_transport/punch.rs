//! Asking a contact, over the signal channel, to punch through both NATs.
//!
//! The wallet's outside UDP address comes from STUN and is refreshed every
//! minute. To reach a contact that no TCP address answers, a worker leaves
//! an offer here (session number and that address); the wallet sends it
//! over Nostr and puts the contact's answer back here. Nothing here holds a
//! key: the worker only learns where to send the already sealed frame.

use super::udp::{self, Hub, Session, SessionId};
use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How long an offer waits for the contact's answer over Nostr.
const ANSWER_WAIT: Duration = Duration::from_secs(45);
/// How long both sides probe before giving up.
pub(crate) const PUNCH_WAIT: Duration = Duration::from_secs(12);
const REFRESH: Duration = Duration::from_secs(60);

/// One message of the signal channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Signal {
    /// "Punch with me": from the side that has a frame to deliver.
    Offer { to: [u8; 32], session: SessionId, outside: SocketAddr },
    /// "Here I am": the contact's reply to an offer.
    Answer { to: [u8; 32], session: SessionId, outside: SocketAddr },
}

pub(crate) struct Punch {
    hub: Hub,
    outside: Arc<Mutex<Option<SocketAddr>>>,
    outbox: Mutex<Vec<Signal>>,
    answers: Mutex<BTreeMap<SessionId, SocketAddr>>,
    /// Offers waiting for an answer, and to whom they went.
    offered: Mutex<BTreeMap<SessionId, [u8; 32]>>,
    ready: AtomicBool,
    closing: Arc<AtomicBool>,
    refresher: Mutex<Option<JoinHandle<()>>>,
}

impl Punch {
    pub(crate) fn open(port: u16, servers: Vec<String>) -> io::Result<Arc<Self>> {
        let punch = Arc::new(Self {
            hub: Hub::open(port)?,
            outside: Arc::new(Mutex::new(None)),
            outbox: Mutex::new(Vec::new()),
            answers: Mutex::new(BTreeMap::new()),
            offered: Mutex::new(BTreeMap::new()),
            ready: AtomicBool::new(false),
            closing: Arc::new(AtomicBool::new(false)),
            refresher: Mutex::new(None),
        });
        if !servers.is_empty() {
            let weak = Arc::downgrade(&punch);
            let closing = Arc::clone(&punch.closing);
            let worker = thread::Builder::new().name("glauxmail-stun".into()).spawn(move || {
                while !closing.load(Ordering::Acquire) {
                    let Some(punch) = weak.upgrade() else { return };
                    let found = punch.hub.outside(&servers).filter(|a| udp::usable_outside(*a));
                    if closing.load(Ordering::Acquire) {
                        return;
                    }
                    if let Ok(mut outside) = punch.outside.lock() {
                        *outside = found;
                    }
                    drop(punch);
                    if closing.load(Ordering::Acquire) {
                        return;
                    }
                    thread::park_timeout(REFRESH);
                }
            })?;
            if let Ok(mut slot) = punch.refresher.lock() {
                *slot = Some(worker);
            }
        }
        Ok(punch)
    }

    /// Stop: every open session ends at once.
    pub(crate) fn close(&self) {
        self.closing.store(true, Ordering::Release);
        self.hub.close_sessions();
        if let Some(worker) = self.refresher.lock().ok().and_then(|mut slot| slot.take()) {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }

    /// Stand in for STUN in tests run on one computer.
    #[cfg(test)]
    pub(crate) fn set_outside(&self, outside: SocketAddr) {
        if let Ok(mut slot) = self.outside.lock() {
            *slot = Some(outside);
        }
    }

    /// This wallet's outside UDP address, if STUN gave one.
    pub(crate) fn outside(&self) -> Option<SocketAddr> {
        if self.closing.load(Ordering::Acquire) {
            return None;
        }
        self.outside.lock().ok().and_then(|o| *o)
    }

    /// Whether the signal channel can carry offers now.
    pub(crate) fn set_ready(&self, ready: bool) {
        self.ready.store(ready, Ordering::Release);
    }

    pub(crate) fn ready(&self) -> bool {
        self.ready.load(Ordering::Acquire) && self.outside().is_some()
    }

    /// Signals waiting to be sent.
    pub(crate) fn take_signals(&self) -> Vec<Signal> {
        self.outbox.lock().map(|mut o| std::mem::take(&mut *o)).unwrap_or_default()
    }

    /// A contact answered an offer; only the one it went to counts.
    pub(crate) fn answered(&self, from: [u8; 32], session: SessionId, outside: SocketAddr) {
        let asked = self.offered.lock().is_ok_and(|o| o.get(&session) == Some(&from));
        if asked && udp::usable_outside(outside) {
            if let Ok(mut answers) = self.answers.lock() {
                answers.insert(session, outside);
            }
        }
    }

    /// Offer a punch to `to`, wait for its answer and probe.
    #[cfg(test)]
    pub(crate) fn dial(&self, to: [u8; 32]) -> io::Result<Session> {
        self.dial_current(to, &AtomicBool::new(false))
    }

    pub(crate) fn dial_current(&self, to: [u8; 32], revoked: &AtomicBool) -> io::Result<Session> {
        let unavailable = || io::Error::new(io::ErrorKind::NotConnected, "no GlauxMail punch");
        if revoked.load(Ordering::Acquire) || !self.ready() || self.closing.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        let outside = self.outside().ok_or_else(unavailable)?;
        let session = udp::new_session().ok_or_else(unavailable)?;
        let mut path = self.hub.admit(session, None)?;
        self.offered.lock().map_err(|_| unavailable())?.insert(session, to);
        let result = self.await_answer(to, session, outside, &mut path, revoked);
        if let Ok(mut offered) = self.offered.lock() {
            offered.remove(&session);
        }
        if let Ok(mut outbox) = self.outbox.lock() {
            outbox.retain(|item| !matches!(item, Signal::Offer { session: id, .. } if *id == session));
        }
        if let Ok(mut answers) = self.answers.lock() {
            answers.remove(&session);
        }
        result.map(|()| path)
    }

    fn await_answer(
        &self, to: [u8; 32], session: SessionId, outside: SocketAddr,
        path: &mut Session, revoked: &AtomicBool,
    ) -> io::Result<()> {
        let unavailable = || io::Error::new(io::ErrorKind::NotConnected, "no GlauxMail punch");
        let cancelled = || revoked.load(Ordering::Acquire) || self.closing.load(Ordering::Acquire);
        {
            let mut outbox = self.outbox.lock().map_err(|_| unavailable())?;
            if cancelled() {
                return Err(unavailable());
            }
            outbox.push(Signal::Offer { to, session, outside });
        }
        let end = Instant::now().checked_add(ANSWER_WAIT).ok_or_else(unavailable)?;
        let peer = loop {
            if let Some(peer) = self.answers.lock().ok().and_then(|mut a| a.remove(&session)) {
                break peer;
            }
            if Instant::now() >= end || cancelled() {
                return Err(unavailable());
            }
            thread::sleep(Duration::from_millis(150));
        };
        if cancelled() {
            return Err(unavailable());
        }
        path.set_peer(peer);
        path.punch_current(Instant::now().checked_add(PUNCH_WAIT).ok_or_else(unavailable)?, revoked)
    }

    /// Answer a contact's offer: a session for its address and our own.
    pub(crate) fn accept(&self, to: [u8; 32], session: SessionId, peer: SocketAddr) -> io::Result<Session> {
        let unavailable = || io::Error::new(io::ErrorKind::NotConnected, "no GlauxMail punch");
        if !udp::usable_outside(peer) {
            return Err(unavailable());
        }
        let outside = self.outside().ok_or_else(unavailable)?;
        let path = self.hub.admit(session, Some(peer))?;
        self.outbox.lock().map_err(|_| unavailable())?.push(Signal::Answer { to, session, outside });
        Ok(path)
    }
}

impl Drop for Punch {
    fn drop(&mut self) {
        self.closing.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn force_outside(punch: &Punch) -> Result<(), String> {
        let port = punch.hub.port().ok_or("port")?;
        *punch.outside.lock().map_err(|_| "lock")? = Some(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        Ok(())
    }

    #[test]
    fn closing_interrupts_stun_without_contacting_the_next_server() -> io::Result<()> {
        let server = std::net::UdpSocket::bind("127.0.0.1:0")?;
        server.set_read_timeout(Some(Duration::from_secs(2)))?;
        let address = server.local_addr()?.to_string();
        let punch = Punch::open(0, vec![address.clone(), address])?;
        let mut buf = [0u8; 64];
        let _ = server.recv_from(&mut buf)?;
        let start = Instant::now();
        punch.close();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(!punch.ready());
        server.set_read_timeout(Some(Duration::from_millis(200)))?;
        assert!(server.recv_from(&mut buf).is_err());
        Ok(())
    }

    #[test]
    fn revocation_suppresses_offers_and_a_late_answer_cannot_start_probes() -> Result<(), String> {
        let punch = Punch::open(0, Vec::new()).map_err(|e| e.to_string())?;
        force_outside(&punch)?;
        punch.set_ready(true);
        let to = [8; 32];
        assert!(punch.dial_current(to, &AtomicBool::new(true)).is_err());
        assert!(punch.take_signals().is_empty());
        let revoked = Arc::new(AtomicBool::new(false));
        let client = punch.clone();
        let signal = revoked.clone();
        let worker = thread::spawn(move || client.dial_current(to, &signal).map(drop));
        let start = Instant::now();
        let session = loop {
            if let Some(Signal::Offer { session, .. }) = punch.take_signals().pop() {
                break session;
            }
            if start.elapsed() >= Duration::from_secs(2) {
                punch.close();
                return Err("missing offer".into());
            }
            thread::sleep(Duration::from_millis(5));
        };
        let server = std::net::UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        revoked.store(true, Ordering::Release);
        punch.answered(to, session, server.local_addr().map_err(|e| e.to_string())?);
        assert!(worker.join().map_err(|_| "dialer")?.is_err());
        server.set_nonblocking(true).map_err(|e| e.to_string())?;
        assert!(server.recv_from(&mut [0; 64]).is_err());
        assert_eq!(punch.hub.sessions(), 0);
        punch.close();
        Ok(())
    }

    #[test]
    fn an_offer_waits_for_the_answer_and_both_sides_punch() -> Result<(), String> {
        let a = Punch::open(0, Vec::new()).map_err(|e| e.to_string())?;
        let b = Punch::open(0, Vec::new()).map_err(|e| e.to_string())?;
        // On one computer the "outside" addresses are the loopback ones;
        // the test lets them through, the product never does.
        force_outside(&a)?;
        force_outside(&b)?;
        a.set_ready(true);
        b.set_ready(true);
        let (alice, bob) = ([1u8; 32], [2u8; 32]);
        let dialer = {
            let a = Arc::clone(&a);
            thread::spawn(move || a.dial(bob).map(drop))
        };
        let offer = loop {
            if let Some(signal) = a.take_signals().pop() {
                break signal;
            }
            thread::sleep(Duration::from_millis(20));
        };
        let Signal::Offer { to, session, outside } = offer else { return Err("not an offer".into()) };
        assert_eq!(to, bob);
        let mut answering = b.accept(alice, session, outside).map_err(|e| e.to_string())?;
        let Some(Signal::Answer { session: back, outside: there, .. }) = b.take_signals().pop() else {
            return Err("no answer".into());
        };
        assert_eq!(back, session);
        // An answer from someone else is not taken.
        a.answered(alice, back, there);
        a.answered(bob, back, there);
        let deadline = Instant::now().checked_add(PUNCH_WAIT).ok_or("time")?;
        answering.punch(deadline).map_err(|e| e.to_string())?;
        dialer.join().map_err(|_| "dialer")?.map_err(|e| e.to_string())?;
        a.close();
        b.close();
        Ok(())
    }
}
