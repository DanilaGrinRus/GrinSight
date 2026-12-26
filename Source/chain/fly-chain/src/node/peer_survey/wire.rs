//! Dedicated, cancellable connections. A late reply can only complete
//! its original job. The normal sync adapter never sees a survey header.
use super::{Answer, Request, PARALLEL};
use crate::{net::Route, probe::Session};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Cancel {
    stopped: AtomicBool,
    socket: Mutex<Option<TcpStream>>,
}

impl Cancel {
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(socket) = self.socket.lock().unwrap_or_else(|e| e.into_inner()).take() {
            // The worker may be waiting in a read; on Windows a shutdown alone
            // can then leave the connection open until that read ends.
            crate::greeting::hang_up(&socket);
        }
    }
}

pub(super) struct Job {
    cancel: Arc<Cancel>,
    thread: Option<JoinHandle<Answer>>,
    pub(super) public: bool,
    pub(super) until: Instant,
}

impl Job {
    #[cfg(all(test, feature = "test-net"))]
    pub(super) fn start(
        route: Route,
        addr: SocketAddr,
        request: Arc<Request>,
        until: Instant,
    ) -> Option<Self> {
        Self::try_start(route, addr, request, until).ok()
    }

    // `Err(true)`: every worker is still taken and the address was not
    // tried. The caller keeps it for a later pass.
    pub(super) fn try_start(
        route: Route,
        addr: SocketAddr,
        request: Arc<Request>,
        until: Instant,
    ) -> Result<Self, bool> {
        if !route.allowed(addr.ip()) || Instant::now() >= until {
            return Err(false);
        }
        // Even across branch changes or a slow Tor bootstrap only PARALLEL
        // survey workers may still own resources.
        if ACTIVE.fetch_add(1, Ordering::Relaxed) >= PARALLEL {
            ACTIVE.fetch_sub(1, Ordering::Relaxed);
            return Err(true);
        }
        let permit = Permit;
        let cancel = Arc::new(Cancel::default());
        let token = cancel.clone();
        let thread = thread::Builder::new()
            .name("grin-peer-survey".into())
            .spawn(move || {
                let _permit = permit;
                let answer = probe(route, addr, &request, until, &token);
                token.stop();
                if Instant::now() >= until {
                    Answer::Timeout
                } else {
                    answer
                }
            })
            .map_err(|_| false)?;
        Ok(Self {
            cancel,
            thread: Some(thread),
            until,
            public: crate::bulk_peers::permitted(addr, false),
        })
    }

    pub(super) fn answer(&mut self, expired: bool) -> Option<Answer> {
        if self.thread.as_ref()?.is_finished() {
            return Some(self.thread.take()?.join().unwrap_or(Answer::Unavailable));
        }
        expired.then_some(Answer::Timeout)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.stop();
    }
}

fn probe(route: Route, addr: SocketAddr, req: &Request, until: Instant, cancel: &Cancel) -> Answer {
    let began = Instant::now();
    let stopped = || cancel.stopped.load(Ordering::Acquire) || Instant::now() >= until;
    let net = req.target.net;
    net.enter();
    let socket = match route.connect_cancellable(
        &addr,
        until.saturating_duration_since(began),
        Some(&stopped),
    ) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return Answer::Timeout,
        Err(_) => return Answer::Unavailable,
    };
    let Ok(handle) = socket.try_clone() else {
        return Answer::Unavailable;
    };
    *cancel.socket.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    if stopped() {
        return Answer::Timeout;
    }
    let tip = &req.target.tip;
    let Ok(mut peer) = Session::handshake_on(
        socket,
        addr,
        net.genesis_hash(),
        tip.pow.total_difficulty.to_num(),
        tip.height,
        began,
        until.saturating_duration_since(Instant::now()).min(crate::greeting::WITHIN),
    ) else {
        return Answer::Unavailable;
    };
    peer.reply_budget = 64 * 1024;
    if stopped() || peer.request_height().is_err() {
        return Answer::Unavailable;
    }
    let left = until.saturating_duration_since(Instant::now());
    match peer.request_headers_within(&req.locators().collect::<Vec<_>>(), left) {
        Ok(Some(batch)) => req.compare(
            &batch.headers,
            peer.remote_work,
            peer.advertised_height(),
            peer.work_changed,
        ),
        Ok(None) => Answer::Timeout,
        Err(_) => Answer::Unavailable,
    }
}
