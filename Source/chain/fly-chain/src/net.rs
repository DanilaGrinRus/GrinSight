//! How this program reaches the network.
//!
//! A wallet uses one immutable route per chain process. In native builds
//! the Tor route resolves names and opens streams via the same Tor client.
//! Direct sockets are used only for the authorized direct route and for
//! explicitly invoked standalone chain diagnostics.
use fly_paycore_chain_pipe::HelperStop;
use std::io;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;
use std::time::Duration;

/// The most addresses taken for one name.
const MAX_FOUND: usize = 8;

/// All network operations in a chain process use this selected route.
#[derive(Clone)]
pub(crate) enum Route {
    Native,
    Tor(Arc<TorRoute>),
    #[cfg(feature = "test-net")]
    Loopback,
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "network route timed out")
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() { Err(timeout()) } else { Ok(left) }
}

impl Route {
    pub(crate) fn is_tor(&self) -> bool {
        matches!(self, Self::Tor(_))
    }

    /// Data on an established link shows that this client is working.
    /// Timeouts on newly dialled peers must not tear it down: every open
    /// link runs inside it and would be closed with it.
    pub(crate) fn link_progress(&self) {
        let Self::Tor(route) = self else { return };
        let Ok(mut state) = route.state.try_lock() else { return };
        if let TorState::Ready { last_data, failures, .. } = &mut *state {
            *last_data = Some(Instant::now());
            *failures = 0;
        }
    }

    /// Start the shared route without waiting on the chain event loop.
    /// DNS and peer deadlines measure a usable route, not Tor bootstrap.
    pub(crate) fn prepare_peers(&self) -> bool {
        let Self::Tor(route) = self else { return true };
        let Ok(mut state) = route.state.try_lock() else { return false };
        matches!(state.prepare(|| route.start()), Ok(Some(_)))
    }

    /// Reporting (including offline inspection) never starts a client.
    pub(crate) fn peer_wait(&self) -> Option<&'static str> {
        let Self::Tor(route) = self else { return None };
        if route.bridges.is_none() {
            return Some("no node is connected (invalid Tor bridge settings)");
        }
        let waiting = "no node is connected yet (waiting for Tor)";
        let Ok(state) = route.state.try_lock() else { return Some(waiting) };
        match &*state {
            TorState::Ready { .. } | TorState::Probe(_) => None,
            TorState::Idle | TorState::Starting => Some(waiting),
            TorState::Failed(..) => Some("no node is connected (Tor route unavailable)"),
        }
    }

    pub(crate) fn tor(directory: PathBuf, bridges: String, bootstrap_within: Duration) -> Self {
        Self::tor_state(directory, fly_chain_tor::TorBridges::parse(&bridges).ok(), bootstrap_within, TorState::Idle)
    }

    pub(crate) fn probe_tor(directory: PathBuf, bridges: fly_chain_tor::TorBridges, within: Duration) -> Result<Self, fly_chain_tor::TorError> {
        let tor = fly_chain_tor::Tor::start_through_cancellable(
            &directory, within, &bridges, &fly_chain_tor::own_program(), HelperStop::callback(),
        )?;
        Ok(Self::tor_state(directory, Some(bridges), within, TorState::Probe(Arc::new(tor))))
    }

    fn tor_state(directory: PathBuf, bridges: Option<fly_chain_tor::TorBridges>, bootstrap_within: Duration, state: TorState) -> Self {
        Self::Tor(Arc::new(TorRoute {
            directory,
            bridges,
            bootstrap_within,
            state: Mutex::new(state),
            changed: Condvar::new(),
        }))
    }

    /// Dedicated GSZKR destination, on the selected Tor route only.
    pub(crate) fn point_onion(&self, host: &str, port: u16, within: Duration, stop: &dyn Fn() -> bool) -> io::Result<TcpStream> {
        let Self::Tor(route) = self else { return Err(io::ErrorKind::PermissionDenied.into()) };
        let name = fly_chain_tor::onion_name(host).ok_or(io::ErrorKind::InvalidInput)?;
        route.stream(&name, port, within, Some(stop))
    }

    pub(crate) fn connect_onion(&self, host: &str, port: u16) -> io::Result<TcpStream> {
        let Self::Tor(route) = self else { return Err(io::ErrorKind::PermissionDenied.into()) };
        let name = fly_chain_tor::onion_name(host).ok_or(io::ErrorKind::InvalidInput)?;
        route.stream(&name, port, Duration::from_secs(45), None)
    }

    pub(crate) fn connect(&self, to: &SocketAddr, within: Duration) -> io::Result<TcpStream> {
        self.connect_cancellable(to, within, None)
    }

    pub(crate) fn connect_cancellable(&self, to: &SocketAddr, within: Duration, cancelled: Option<&dyn Fn() -> bool>) -> io::Result<TcpStream> {
        if cancelled.is_some_and(|check| check()) { return Err(io::ErrorKind::Interrupted.into()); }
        if to.ip().is_unspecified() { return Err(io::ErrorKind::InvalidInput.into()); }
        match self {
            Self::Native => connect(to, within),
            #[cfg(feature = "test-net")]
            Self::Loopback if to.ip().is_loopback() => connect(to, within),
            #[cfg(feature = "test-net")]
            Self::Loopback => Err(io::Error::new(io::ErrorKind::PermissionDenied, "test route outside loopback")),
            Self::Tor(route) => {
                let host = to.ip().to_string();
                route.stream(&host, to.port(), within, cancelled)
            }
        }
    }

    pub(crate) fn lookup(&self, text: &str, default_port: Option<u16>) -> Vec<SocketAddr> {
        self.lookup_within(text, default_port, Duration::from_secs(15))
    }

    pub(crate) fn lookup_within(&self, text: &str, default_port: Option<u16>, _within: Duration) -> Vec<SocketAddr> {
        if is_onion(text) { return Vec::new(); }
        if let Self::Native = self {
            return lookup(text, default_port);
        }
        if let Ok(address) = text.parse::<SocketAddr>() {
            return self.allowed(address.ip()).then_some(address).into_iter().collect();
        }
        let (host, Some(port)) = split(text, default_port) else { return Vec::new() };
        if let Ok(ip) = host.parse::<IpAddr>() {
            return self.allowed(ip).then_some(SocketAddr::new(ip, port)).into_iter().collect();
        }
        let ips = match self {
            Self::Native => Vec::new(),
            #[cfg(feature = "test-net")]
            Self::Loopback if host.eq_ignore_ascii_case("localhost") => vec![std::net::Ipv4Addr::LOCALHOST.into()],
            #[cfg(feature = "test-net")]
            Self::Loopback if host == format!("xt-cache-{port}.invalid") => {
                // Simulate losing DNS across wallet restarts with the same seed list.
                // No system resolver or network outside loopback is involved.
                use std::collections::BTreeSet;
                use std::sync::OnceLock;
                static RESOLVED: OnceLock<Mutex<BTreeSet<u16>>> = OnceLock::new();
                let first = RESOLVED.get_or_init(Mutex::default).lock().is_ok_and(|mut ports| ports.insert(port));
                if first { vec![std::net::Ipv4Addr::LOCALHOST.into()] } else { Vec::new() }
            }
            #[cfg(feature = "test-net")]
            Self::Loopback => Vec::new(),
            Self::Tor(route) => route.resolve(host, _within, None).unwrap_or_default(),
        };
        ips.into_iter().take(MAX_FOUND).map(|ip| SocketAddr::new(ip, port)).collect()
    }

    pub(crate) fn allowed(&self, ip: IpAddr) -> bool {
        match self {
            Self::Native => true,
            #[cfg(feature = "test-net")]
            Self::Loopback => ip.is_loopback(),
            Self::Tor(_) => fly_chain_tor::public(ip),
        }
    }

    /// The TLS peer proves the original host name whether or not a Tor stream
    /// terminated locally. Tor never uses the operating system's resolver.
    pub(crate) fn asker(&self, asker: fly_chain_tips::Asker) -> fly_chain_tips::Asker {
        if matches!(self, Self::Native) {
            return asker;
        }
        let route = self.clone();
        asker.with_connector(move |source, within| route.source(source, within, None))
    }

    pub(crate) fn source(&self, source: &fly_chain_tips::Source, within: Duration, cancelled: Option<&dyn Fn() -> bool>) -> io::Result<(TcpStream, SocketAddr)> {
        let deadline = Instant::now().checked_add(within).ok_or_else(timeout)?;
        if let Self::Tor(route) = self {
            let mut addresses = route.resolve(&source.host, remaining(deadline)?, cancelled)?;
            addresses.sort_by_key(IpAddr::is_ipv6);
            let mut error = io::Error::other("Tor resolved no public address");
            for address in addresses.into_iter().take(MAX_FOUND) {
                let to = SocketAddr::new(address, source.port);
                let left = remaining(deadline)?.min(Duration::from_secs(15));
                match self.connect_cancellable(&to, left, cancelled) {
                    Ok(stream) => return Ok((stream, to)),
                    Err(failed) => error = failed,
                }
            }
            return Err(error);
        }
        let resolved = if matches!(self, Self::Native) {
            // HTTPS sources have their own explicit owner policy.
            fly_chain_tips::ask::addresses(source)
        } else {
            self.lookup(&source.host, Some(source.port))
        };
        let address = resolved.into_iter().next()
            .ok_or_else(|| io::Error::other("route found no address"))?;
        self.connect_cancellable(&address, remaining(deadline)?, cancelled).map(|stream| (stream, address))
    }
}

enum TorState {
    Idle,
    Starting,
    Ready { tor: Arc<fly_chain_tor::Tor>, failures: u8, last_data: Option<Instant> },
    // One short-lived probe shares its bootstrapped client between candidates.
    // An endpoint timeout must not restart Tor underneath another candidate.
    Probe(Arc<fly_chain_tor::Tor>),
    Failed(Instant, fly_chain_tor::TorError),
}

impl TorState {
    /// Called under the route lock by both the scheduler and blocking clients.
    fn prepare(&mut self, start: impl FnOnce() -> io::Result<()>) -> io::Result<Option<&Arc<fly_chain_tor::Tor>>> {
        match self {
            Self::Ready { tor, .. } | Self::Probe(tor) => return Ok(Some(tor)),
            Self::Failed(at, error) if at.elapsed() < TOR_RESTART_DELAY => return Err(io::Error::other(*error)),
            Self::Idle | Self::Failed(..) => {
                start()?;
                *self = Self::Starting;
            }
            Self::Starting => {}
        }
        Ok(None)
    }
}

pub(crate) struct TorRoute {
    directory: PathBuf,
    bridges: Option<fly_chain_tor::TorBridges>,
    bootstrap_within: Duration,
    state: Mutex<TorState>,
    changed: Condvar,
}

// Both the shared sync client and the payments-only client use this
// policy. A refusal by one destination is not a local Tor outage.
pub(crate) const TOR_RESTART_DELAY: Duration = Duration::from_secs(15);

pub(crate) fn restart_error(failures: &mut u8, error: Option<fly_chain_tor::TorError>) -> Option<fly_chain_tor::TorError> {
    match error {
        None => *failures = 0,
        Some(error) if error.can_restart_client() => {
            *failures = failures.saturating_add(1);
            if *failures >= 3 {
                *failures = 0;
                return Some(error);
            }
        }
        _ => {}
    }
    None
}

fn sync_restart_error(failures: &mut u8, error: Option<fly_chain_tor::TorError>, last_data: Option<Instant>, now: Instant) -> Option<fly_chain_tor::TorError> {
    if last_data.is_some_and(|at| now.saturating_duration_since(at) < TOR_RESTART_DELAY) {
        *failures = 0;
        return None;
    }
    restart_error(failures, error)
}

impl TorRoute {
    fn stream(self: &Arc<Self>, host: &str, port: u16, within: Duration, cancelled: Option<&dyn Fn() -> bool>) -> io::Result<TcpStream> {
        fly_chain_tor::destination(host, port).map_err(io::Error::other)?;
        let deadline = Instant::now().checked_add(within).ok_or_else(timeout)?;
        let tor = self.client(deadline, cancelled)?;
        let stopped = || HelperStop::stopped() || cancelled.is_some_and(|check| check());
        let cancel = if HelperStop::current().is_some() { Some(&stopped as &dyn Fn() -> bool) } else { cancelled };
        let result = tor.stream_cancellable(host, port, remaining(deadline)?, cancel);
        // A missing optional service is not evidence that the Tor route failed.
        if !is_onion(host) {
            self.record_result(&tor, result.as_ref().err().copied());
        }
        HelperStop::watch(result.map_err(io::Error::other)?)
    }

    fn resolve(self: &Arc<Self>, host: &str, within: Duration, cancelled: Option<&dyn Fn() -> bool>) -> io::Result<Vec<IpAddr>> {
        let host = fly_chain_tor::destination(host, 1).map_err(io::Error::other)?;
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(vec![ip]);
        }
        let deadline = Instant::now().checked_add(within).ok_or_else(timeout)?;
        let tor = self.client(deadline, cancelled)?;
        let stopped = || HelperStop::stopped() || cancelled.is_some_and(|check| check());
        let cancel = if HelperStop::current().is_some() { Some(&stopped as &dyn Fn() -> bool) } else { cancelled };
        let result = tor.resolve_cancellable(&host, remaining(deadline)?, cancel);
        self.record_result(&tor, result.as_ref().err().copied());
        result.map_err(io::Error::other)
    }

    fn record_result(&self, used: &Arc<fly_chain_tor::Tor>, error: Option<fly_chain_tor::TorError>) {
        let Ok(mut state) = self.state.lock() else { return };
        if let TorState::Ready { tor, failures, last_data } = &mut *state {
            if !Arc::ptr_eq(used, tor) { return; }
            if let Some(error) = sync_restart_error(failures, error, *last_data, Instant::now()) {
                *state = TorState::Failed(Instant::now(), error);
            }
        }
    }

    fn client(self: &Arc<Self>, deadline: Instant, cancelled: Option<&dyn Fn() -> bool>) -> io::Result<Arc<fly_chain_tor::Tor>> {
        let bad = |_| io::Error::other("Tor route unavailable");
        let mut state = self.state.lock().map_err(bad)?;
        loop {
            if cancelled.is_some_and(|check| check()) { return Err(io::ErrorKind::Interrupted.into()); }
            if let Some(tor) = state.prepare(|| self.start())? {
                return Ok(tor.clone());
            }
            let wait = remaining(deadline)?;
            let wait = if cancelled.is_some() { wait.min(Duration::from_millis(25)) } else { wait };
            state = self.changed.wait_timeout(state, wait)
                .map_err(|_| io::Error::other("Tor route unavailable"))?.0;
        }
    }

    fn start(self: &Arc<Self>) -> io::Result<()> {
        if self.bridges.is_none() {
            return Err(io::Error::other("invalid Tor bridge settings"));
        }
        let route = self.clone();
        std::thread::Builder::new().name("fly-chain-route-tor".into()).spawn(move || {
            let tor = route.bridges.as_ref().ok_or(fly_chain_tor::TorError::Bridges).and_then(|bridges| {
                fly_chain_tor::Tor::start_through(&route.directory, bridges.bootstrap_timeout(route.bootstrap_within), bridges, &fly_chain_tor::own_program())
            });
            if let Ok(mut state) = route.state.lock() {
                *state = match tor {
                    Ok(tor) => TorState::Ready { tor: Arc::new(tor), failures: 0, last_data: None },
                    Err(error) => TorState::Failed(Instant::now(), error),
                };
                route.changed.notify_all();
            }
        }).map(|_| ())
    }
}

/// A connection to `to`, waited for no longer than `within`.
pub fn connect(to: &SocketAddr, within: Duration) -> io::Result<TcpStream> {
    TcpStream::connect_timeout(to, within)
}


/// Addresses of `text`, which is `host:port` or `host`; a name without a
/// port gets `default_port`. Nothing if there are none.
pub fn lookup(text: &str, default_port: Option<u16>) -> Vec<SocketAddr> {
    use std::net::ToSocketAddrs;
    if is_onion(text) { return Vec::new(); }
    let found = match (text.to_socket_addrs(), default_port) {
        (Ok(addrs), _) => addrs.collect(),
        (Err(_), Some(port)) => (text, port).to_socket_addrs().map(Iterator::collect).unwrap_or_default(),
        (Err(_), None) => Vec::new(),
    };
    let mut found: Vec<SocketAddr> = found;
    filter_peer_addresses(text, default_port, &mut found);
    found.truncate(MAX_FOUND);
    found
}


// Use a literal address for a home node. DNS discovery is public even
// when a name came from a manual peer list.
fn filter_peer_addresses(text: &str, port: Option<u16>, found: &mut Vec<SocketAddr>) {
    let literal = text.parse::<SocketAddr>().map(|addr| addr.ip())
        .or_else(|_| split(text, port).0.parse::<IpAddr>());
    found.retain(|addr| match literal {
        Ok(ip) => ip == addr.ip(),
        Err(_) => fly_chain_tor::public(addr.ip()),
    });
}

#[test]
fn named_peers_and_seeds_are_public_but_literal_home_nodes_still_work() {
    let local = SocketAddr::from(([127, 0, 0, 1], 3414));
    let public = SocketAddr::from(([8, 8, 8, 8], 3414));
    for name in ["manual.local", "GRINCOIN.ORG.:3414", "manual.example:3414"] {
        let mut addresses = vec![local, public];
        filter_peer_addresses(name, Some(3414), &mut addresses);
        assert_eq!(addresses, [public]);
    }
    assert_eq!(lookup("127.0.0.1", Some(3414)), [local]);
    assert_eq!(lookup("127.0.0.1:3414", None), [local]);
    assert_eq!(lookup("[::1]:3414", None), [SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 3414))]);
}

/// Never send onion names to a DNS resolver.
pub(crate) fn is_onion(text: &str) -> bool {
    let host = text.split(':').next().unwrap_or("").trim().trim_end_matches('.');
    host.to_ascii_lowercase().ends_with(".onion")
}

fn split(text: &str, default_port: Option<u16>) -> (&str, Option<u16>) {
    match text.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && !host.contains(':') => match port.parse::<u16>() {
            Ok(port) => (host, Some(port)),
            Err(_) => (text, None),
        },
        _ => (text, default_port),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name with a port keeps it, a name without one gets the given one,
    /// and what is neither is not guessed at.
    #[test]
    fn a_name_and_its_port_are_taken_apart() {
        assert_eq!(split("seed.example:3414", Some(1)), ("seed.example", Some(3414)));
        assert_eq!(split("seed.example", Some(3414)), ("seed.example", Some(3414)));
        assert_eq!(split("seed.example", None), ("seed.example", None));
        assert_eq!(split("seed.example:port", Some(3414)), ("seed.example:port", None));
        assert_eq!(split("seed.example:70000", Some(3414)), ("seed.example:70000", None));
        assert_eq!(split(":3414", Some(1)), (":3414", Some(1)));
        // an IPv6 address written without brackets is not a name with a port
        assert_eq!(split("2001:db8::1", Some(3414)), ("2001:db8::1", Some(3414)));
    }

    /// On a computer an address written out comes back as it is.
    #[test]
    fn an_address_written_out_is_itself() {
        assert_eq!(lookup("127.0.0.1:3414", None), vec!["127.0.0.1:3414".parse::<SocketAddr>().unwrap_or_else(|_| unreachable!())]);
        assert_eq!(lookup("127.0.0.1", Some(13414)), vec!["127.0.0.1:13414".parse::<SocketAddr>().unwrap_or_else(|_| unreachable!())]);
        assert!(lookup("127.0.0.1", None).is_empty());
    }

    #[test]
    fn peer_scheduling_waits_for_one_bootstrap_and_respects_the_restart_delay() -> io::Result<()> {
        let mut state = TorState::Idle;
        let mut starts = 0usize;
        for _ in 0..600 {
            assert!(state.prepare(|| {
                starts = starts.saturating_add(1);
                Ok(())
            })?.is_none());
        }
        assert_eq!(starts, 1);
        assert!(matches!(state, TorState::Starting));

        let now = Instant::now();
        state = TorState::Failed(now, fly_chain_tor::TorError::Bootstrap);
        assert!(state.prepare(|| unreachable!()).is_err());
        let old = now.checked_sub(TOR_RESTART_DELAY).ok_or_else(|| io::Error::other("test clock"))?;
        state = TorState::Failed(old, fly_chain_tor::TorError::Bootstrap);
        assert!(state.prepare(|| Ok(()))?.is_none());
        assert!(matches!(state, TorState::Starting));
        Ok(())
    }

    #[test]
    fn peer_bootstrap_never_waits_on_the_event_loop_or_changes_route() -> Result<(), Box<dyn std::error::Error>> {
        assert!(Route::Native.prepare_peers());
        assert!(Route::Native.peer_wait().is_none());
        #[cfg(feature = "test-net")]
        assert!(Route::Loopback.prepare_peers());

        let root = tempfile::tempdir()?;
        let selected = Route::tor_state(root.path().into(), Some(Default::default()),
            Duration::from_secs(180), TorState::Starting);
        let Route::Tor(route) = &selected else { return Err("expected Tor".into()) };
        let guard = route.state.lock().map_err(|_| "Tor state poisoned")?;
        assert!(!selected.prepare_peers());
        assert!(selected.peer_wait().is_some());
        drop(guard);
        assert!(!selected.prepare_peers());
        assert_eq!(selected.peer_wait(), Some("no node is connected yet (waiting for Tor)"));

        let invalid = Route::tor_state(root.path().into(), None, Duration::from_secs(180), TorState::Idle);
        assert!(!invalid.prepare_peers());
        assert_eq!(invalid.peer_wait(), Some("no node is connected (invalid Tor bridge settings)"));
        assert!(!root.path().join(fly_chain_tor::DIR).exists());
        Ok(())
    }

    #[test]
    fn sender_shutdown_cancels_wait_for_shared_tor_bootstrap_without_resetting_it() -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = tempfile::tempdir()?;
        let selected = Route::tor_state(root.path().into(), None, Duration::from_secs(60), TorState::Starting);
        let Route::Tor(route) = selected else { return Err("expected Tor".into()) };
        let cancelled = Arc::new(AtomicBool::new(false));
        let closed = cancelled.clone();
        let (started, waiting) = std::sync::mpsc::sync_channel(1);
        let (finished, done) = std::sync::mpsc::sync_channel(1);
        let worker_route = route.clone();
        let handle = std::thread::spawn(move || {
            let result = worker_route.client(Instant::now() + Duration::from_secs(60), Some(&|| {
                let _ = started.try_send(());
                closed.load(Ordering::Acquire)
            }));
            let _ = finished.send(result.err().map(|error| error.kind()));
        });
        waiting.recv_timeout(Duration::from_secs(3))?;
        cancelled.store(true, Ordering::Release);
        assert_eq!(done.recv_timeout(Duration::from_secs(1))?, Some(io::ErrorKind::Interrupted));
        handle.join().map_err(|_| "worker panicked")?;
        assert!(matches!(*route.state.lock().map_err(|_| "Tor state poisoned")?, TorState::Starting));
        Ok(())
    }

    #[test]
    fn failed_new_dials_preserve_active_pibd_but_not_a_stalled_route() {
        let mut failures = 2;
        let now = Instant::now();
        let late = Some(fly_chain_tor::TorError::Late);
        for _ in 0..5 {
            assert_eq!(sync_restart_error(&mut failures, late, Some(now), now), None);
        }
        let stalled = now + TOR_RESTART_DELAY;
        for expected in [None, None, late] {
            assert_eq!(sync_restart_error(&mut failures, late, Some(now), stalled), expected);
        }
    }

    /// Idle links answer a ping every ten seconds, dead referrals time out
    /// after eight. The client goes only once the links are silent too.
    #[test]
    fn answers_to_pings_outweigh_dead_referrals_until_they_stop() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let late = Some(fly_chain_tor::TorError::Late);
        let mut failures = 0;
        for (dial, pong) in [(8, 0), (16, 10), (24, 20), (32, 30), (34, 30)] {
            assert_eq!(sync_restart_error(&mut failures, late, Some(at(pong)), at(dial)), None);
        }
        for (dial, expected) in [(45, None), (53, None), (61, late)] {
            assert_eq!(sync_restart_error(&mut failures, late, Some(at(30)), at(dial)), expected);
        }
    }

    #[test]
    fn a_tor_route_never_uses_a_direct_connection_after_refusal() -> Result<(), Box<dyn std::error::Error>> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let local = listener.local_addr()?;
        let temp = tempfile::tempdir()?;
        let wait = Duration::from_secs(1);
        let route = Route::tor(temp.path().into(), "not a bridge line".into(), wait);
        assert!(route.lookup("localhost", Some(local.port())).is_empty());
        assert!(route.lookup(&local.to_string(), None).is_empty());
        assert!(route.connect(&local, wait).is_err());
        assert!(route.connect(&SocketAddr::from(([9, 9, 9, 9], 3414)), wait).is_err());
        assert!(!temp.path().join(fly_chain_tor::DIR).exists());

        let source = fly_chain_tips::Source::own(&format!("https://localhost:{}", local.port()))
            .ok_or_else(|| io::Error::other("invalid local test source"))?;
        let asker = route.asker(fly_chain_tips::Asker::new().map_err(|error| io::Error::other(error.to_string()))?);
        // Even an explicitly supplied address never bypasses the route.
        assert!(asker.ask_at(&source, &[local], wait).is_err());
        assert!(asker.ask_header_at(&source, &[local], 1, wait).is_err());
        assert_eq!(listener.accept().err().map(|err| err.kind()), Some(io::ErrorKind::WouldBlock));
        Ok(())
    }
}
