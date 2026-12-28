//! Cancellation of one in-process helper: a question of the window, or a
//! helper of the wallet that is still starting (a process would be killed).
//! Operating-system child processes have no helper scope.
use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};

#[derive(Default)]
struct State {
    cancelled: AtomicBool,
    // Each worker makes sequential requests. Replace the previous socket
    // when going from a tip to a header or retrying the same endpoint.
    sockets: Mutex<HashMap<ThreadId, TcpStream>>,
}

/// A private cancellation domain for a helper and its endpoint workers.
#[derive(Clone, Default)]
pub struct HelperStop(Arc<State>);

thread_local! {
    static CURRENT: RefCell<Option<HelperStop>> = const { RefCell::new(None) };
}

struct Scope(Option<HelperStop>);
impl Drop for Scope {
    fn drop(&mut self) {
        if let Some(token) = CURRENT.replace(self.0.take()) {
            if let Ok(mut sockets) = token.0.sockets.lock() {
                sockets.remove(&thread::current().id());
            }
        }
    }
}

impl HelperStop {
    /// Bind the token to this synchronous helper entry point. Async workers
    /// and additional OS threads must capture it explicitly.
    pub fn run<T>(&self, work: impl FnOnce() -> T) -> T {
        let _scope = Scope(CURRENT.replace(Some(self.clone())));
        work()
    }

    /// Capture the token before spawning or entering a runtime.
    pub fn current() -> Option<Self> {
        CURRENT.with_borrow(Clone::clone)
    }

    /// Whether cancellation has been requested.
    pub fn cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    /// Whether the current synchronous helper has been cancelled.
    pub fn stopped() -> bool {
        CURRENT.with_borrow(|slot| slot.as_ref().is_some_and(Self::cancelled))
    }

    /// Optional callback for the synchronous Tor API. Its runtime polls
    /// the root future on this calling thread, including the stop check.
    pub fn callback() -> Option<&'static dyn Fn() -> bool> {
        static CHECK: fn() -> bool = HelperStop::stopped;
        if CURRENT.with_borrow(Option::is_some) { Some(&CHECK) } else { None }
    }

    /// Observe cancellation while waiting for blocking TLS, SOCKS or P2P I/O.
    /// A concurrent stop either finds this socket or rejects admission.
    pub fn watch(socket: TcpStream) -> io::Result<TcpStream> {
        if let Some(token) = Self::current() {
            let mut sockets = token.0.sockets.lock().map_err(|_| io::Error::other("helper sockets"))?;
            if token.cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            sockets.insert(thread::current().id(), socket.try_clone()?);
        }
        Ok(socket)
    }

    /// Idempotent. Only sockets from this one probe may be interrupted.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        if let Ok(mut sockets) = self.0.sockets.lock() {
            for (_, socket) in sockets.drain() {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn stop_rejects_new_io_without_canceling_another_call() -> io::Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let dial = TcpStream::connect(listener.local_addr()?)?;
        let other = dial.try_clone()?;
        let token = HelperStop::default();
        token.cancel();
        token.run(|| assert_eq!(HelperStop::watch(dial).err().map(|e| e.kind()), Some(io::ErrorKind::Interrupted)));
        HelperStop::default().run(|| HelperStop::watch(other))?;
        assert!(!HelperStop::stopped());
        Ok(())
    }

    // Embedded helpers run on iOS. A Winsock shutdown can leave an
    // already posted blocking recv pending until its socket timeout.
    #[cfg(unix)]
    #[test]
    fn a_stop_interrupts_a_blocked_read_and_does_not_reach_the_next_helper() -> io::Result<()> {
        use std::io::Read;
        use std::time::Duration;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let dial = TcpStream::connect(listener.local_addr()?)?;
        let (_silent, _) = listener.accept()?;
        let token = HelperStop::default();
        let worker = token.clone();
        let (ready, wait) = std::sync::mpsc::channel();
        let handle = thread::spawn(move || worker.run(|| -> io::Result<()> {
            let mut socket = HelperStop::watch(dial)?;
            socket.set_read_timeout(Some(Duration::from_secs(3)))?;
            ready.send(()).map_err(io::Error::other)?;
            let result = socket.read(&mut [0]);
            assert!(matches!(result, Ok(0)) || result.is_err_and(|e| e.kind() == io::ErrorKind::ConnectionReset));
            assert!(HelperStop::stopped());
            Ok(())
        }));
        wait.recv_timeout(Duration::from_secs(2)).map_err(io::Error::other)?;
        token.cancel();
        token.cancel();
        handle.join().map_err(|_| io::Error::other("helper worker"))??;
        assert!(!HelperStop::stopped());
        HelperStop::default().run(|| assert!(!HelperStop::stopped()));
        Ok(())
    }
}
