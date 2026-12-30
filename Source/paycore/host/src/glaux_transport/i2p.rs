//! GlauxMail over an embedded I2P router. The session stays outside the wallet pump.
//! Only an unconnected dial may fall back. A submitted frame always needs its
//! authenticated receipt, regardless of which path carried it.
use super::{admission, bad, sam, Connection, Link, Shared};
use std::io;
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

mod catalog;

pub(super) const FIRST: Duration = Duration::from_secs(15);
/// Streams of one destination served at once: one contact does not take every place.
const PER_CALLER: usize = 2;
pub(super) const FRAME: Duration = Duration::from_secs(45);
const RETRY: Duration = Duration::from_secs(5);
/// Pauses between cold starts where I2P does not come up: they double.
const COLD_FIRST: Duration = Duration::from_secs(15);
const COLD_LONGEST: Duration = Duration::from_secs(600);

#[derive(Default)]
enum State {
    #[default]
    Starting,
    Ready(Arc<sam::Session>),
    Unavailable,
    Error,
    KeyError,
}

#[derive(Default)]
pub(super) struct Router(Mutex<State>);

impl Router {
    pub(super) fn status(&self) -> (&'static str, String) {
        let Ok(guard) = self.0.lock() else {
            return ("error", String::new());
        };
        match &*guard {
            State::Ready(session) => ("ready", session.address().to_owned()),
            State::Starting => ("starting", String::new()),
            State::Unavailable => ("unavailable", String::new()),
            State::Error => ("error", String::new()),
            State::KeyError => ("key_error", String::new()),
        }
    }

    pub(super) fn session(&self) -> Option<Arc<sam::Session>> {
        match &*self.0.lock().ok()? {
            State::Ready(session) => Some(session.clone()),
            _ => None,
        }
    }

    fn set(&self, state: State) {
        if let Ok(mut guard) = self.0.lock() {
            *guard = state;
        }
    }

    fn listen(&self, shared: &Arc<Shared>, port: u16, dir: PathBuf) {
        // Each incoming stream being served, and whether a current contact's address opened it.
        let mut serving: Vec<(bool, String, JoinHandle<()>)> = Vec::new();
        let stop = &shared.closing;
        let mut first_start = true;
        let mut cold = COLD_FIRST;
        while !stop.load(Ordering::Acquire) {
            // Verify local storage before DNS, reseed or creating a new identity.
            // A damaged key must never be replaced by a new address.
            let Ok(saved) = sam::load(&dir, &shared.me.storage_key) else {
                self.set(State::KeyError);
                break;
            };
            self.set(State::Starting);
            let mut embedded = None;
            let mut downloaded = None;
            // A poor first sample can stall a new destination just as long
            // as a saved one. Never keep retrying with the short deadline.
            let first_attempt = std::mem::take(&mut first_start) && port == 0;
            let open = || -> io::Result<sam::Session> {
                let channel = match port {
                    0 => {
                        let catalog = if first_attempt && saved.is_some() {
                            catalog::load(&dir, &shared.me.storage_key).unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        // Count bootstrap time against the TTL, including slow
                        // downloads. A later successful ACCEPT cannot renew it.
                        let started = std::time::SystemTime::now();
                        let engine = embedded.insert(fly_i2p::Router::start_with_catalog(stop, catalog)?);
                        let reused = engine.from_cache();
                        let bundles = engine.take_downloaded();
                        if !bundles.is_empty() {
                            downloaded = Some((started, bundles));
                        }
                        fly_debug_log::dlog!(Host, Debug, "GlauxMail I2P catalog: reused={}", reused);
                        sam::Channel::Embedded(engine.channel())
                    }
                    #[cfg(any(test, feature = "test-chain"))]
                    port => sam::Channel::Fixture(port),
                    #[cfg(not(any(test, feature = "test-chain")))]
                    _ => return Err(io::ErrorKind::InvalidInput.into()),
                };
                #[cfg(any(test, feature = "test-chain"))]
                let start = Instant::now();
                let session =
                    sam::Session::open(channel, saved, &dir, &shared.me.storage_key, stop, first_attempt);
                #[cfg(any(test, feature = "test-chain"))]
                if let Some(router) = &embedded {
                    let (built, failed) = router.channel().tunnel_counts();
                    eprintln!(
                        "I2P session initial={first_attempt} ms={} tunnels={built} failed={failed} error={:?}",
                        start.elapsed().as_millis(),
                        session.as_ref().err().map(io::Error::kind)
                    );
                }
                session
            };
            match open() {
                Ok(session) => {
                    let session = Arc::new(session);
                    let mut lost_listener = false;
                    while !stop.load(Ordering::Acquire) && session.alive() {
                        serving.retain(|(_, _, job)| !job.is_finished());
                        if serving.len() >= admission::MAX_ACTIVE {
                            thread::park_timeout(Duration::from_millis(100));
                            continue;
                        }
                        // SESSION CREATE alone is insufficient. Report ready only
                        // once the bridge has acknowledged STREAM ACCEPT.
                        let stream = session.accept(|| {
                            lost_listener = false;
                            self.set(State::Ready(session.clone()));
                            if let Some((at, bundles)) = downloaded.take() {
                                // This cache is disposable. It cannot be needed to open the wallet.
                                let saved = catalog::save(&dir, &shared.me.storage_key, at, bundles);
                                fly_debug_log::dlog!(Host, Debug, "GlauxMail I2P catalog: saved={}", saved.is_ok());
                            }
                        });
                        let Ok((stream, caller)) = stream else {
                            // A dropped STREAM ACCEPT is not a lost session.
                            // Retry on the same ID before considering a cold start.
                            self.set(State::Unavailable);
                            if lost_listener || !session.alive() {
                                break;
                            }
                            lost_listener = true;
                            thread::park_timeout(Duration::from_millis(500));
                            continue;
                        };
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        // The wait above has no limit: streams that ended
                        // during it hold no place.
                        serving.retain(|(_, _, job)| !job.is_finished());
                        // As for TCP: the last place is only for a current
                        // contact. Streams from other destinations, which can
                        // stay silent until the first-frame limit, never hold it.
                        let contact = shared.peers.read().is_ok_and(|peers| {
                            peers.values().any(|peer| peer.i2p.as_deref() == Some(caller.as_str()))
                        });
                        let others = serving.iter().filter(|(contact, ..)| !contact).count();
                        let same = serving.iter().filter(|(_, from, _)| *from == caller).count();
                        if same >= PER_CALLER || !contact && others >= admission::GENERAL_SLOTS {
                            drop(stream);
                            continue;
                        }
                        let state = shared.clone();
                        if let Ok(job) =
                            thread::Builder::new()
                                .name("glaux-i2p-in".into())
                                .spawn(move || {
                                    let _ = receive(&state, stream);
                                })
                        {
                            serving.push((contact, caller, job));
                        }
                    }
                    self.set(State::Unavailable);
                    session.close();
                    // The old engine can retain the destination while draining
                    // STREAM for up to a minute. Never re-register in it.
                }
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    self.set(State::KeyError);
                    break;
                }
                Err(error) => {
                    // A timed-out SESSION CREATE can keep its destination
                    // registered inside SAM. Reusing that router causes a loop
                    // of rejected sessions after a cold restart.
                    embedded = None;
                    self.set(match error.kind() {
                        io::ErrorKind::InvalidData => State::Error,
                        _ => State::Unavailable,
                    });
                }
            }
            let failed_open = embedded.is_none();
            cold = if failed_open { cold.saturating_mul(2).min(COLD_LONGEST) } else { COLD_FIRST };
            drop(embedded);
            if !stop.load(Ordering::Acquire) {
                thread::park_timeout(if port == 0 && failed_open && !first_attempt {
                    cold
                } else {
                    RETRY
                });
            }
        }
        for (.., job) in serving {
            let _ = job.join();
        }
    }

    pub(super) fn start(
        shared: Arc<Shared>,
        port: u16,
        dir: PathBuf,
    ) -> io::Result<JoinHandle<()>> {
        thread::Builder::new()
            .name("glaux-i2p".into())
            .spawn(move || {
                if let Some(router) = &shared.router {
                    router.listen(&shared, port, dir);
                }
            })
    }
}

pub(super) fn stream(socket: TcpStream, stop: Arc<AtomicBool>) -> io::Result<Connection> {
    socket.set_nonblocking(false)?;
    socket.set_nodelay(true)?;
    Ok(Connection {
        link: Link::I2p(socket, stop),
        deadline: Instant::now().checked_add(FRAME).ok_or_else(bad)?,
    })
}

fn receive(shared: &Shared, socket: TcpStream) -> io::Result<()> {
    let mut path = stream(socket, shared.closing.clone())?;
    path.deadline = Instant::now().checked_add(FIRST).ok_or_else(bad)?;
    let frame = path.frame()?;
    path.deadline = Instant::now().checked_add(FRAME).ok_or_else(bad)?;
    shared.accept_frame(&mut path, &frame, |_| Ok(()))
}
