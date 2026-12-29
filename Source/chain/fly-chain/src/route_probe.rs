//! A reachability probe checks a Grin endpoint by reading an actual header.
//! It passes through one selected Tor client and starts no wallet or chain.
use crate::{accept, net::Route};
use fly_chain_headers::Net;
use fly_paycore_chain_pipe::HelperStop;
use fly_chain_tips::{Asker, Source};
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

const BRIDGES_MAX: u64 = 60_000;

enum Candidate {
    ForeignApi(Source),
    Peer(String),
}

impl Candidate {
    fn configured(address: String) -> Option<Self> {
        if address.contains("://") {
            Source::own(&address).map(Self::ForeignApi)
        } else {
            Some(Self::Peer(address))
        }
    }
}

fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

fn candidates(net: Net, configured: Vec<String>, sources: Vec<Source>) -> Vec<Candidate> {
    if !configured.is_empty() {
        return configured.into_iter().filter_map(Candidate::configured).collect();
    }
    // A node's HTTPS gateway can refuse a Tor exit while native Grin P2P
    // remains available. Use only the seed names already used by this chain.
    let seeds: &[&str] = match net {
        Net::Main => crate::node::MAIN_SEEDS,
        Net::Test => crate::node::TEST_SEEDS,
        Net::Automated => &[],
    };
    sources.into_iter().map(Candidate::ForeignApi)
        .chain(seeds.iter().map(|&name| Candidate::Peer(name.to_string())))
        .collect()
}

/// Check whether a known node can return a tip and its corresponding header
/// over the exact Tor bridge selection in `bridges`. A configured HTTPS
/// address uses the foreign API. A bare peer address uses a Grin handshake
/// and GetHeaders reply. The bridge file must exist, even when empty.
/// The CLI distinguishes a broken Android bridge program from a timeout.
pub fn probe_node_checked(net: Net, directory: &Path, bridges: &Path, peers: Vec<String>, within: Duration) -> Result<bool, fly_chain_tor::BridgeError> {
    if net == Net::Automated || within.is_zero() || within > Duration::from_secs(300) || peers.len() > 32 {
        return Ok(false);
    }
    let Ok(file) = std::fs::File::open(bridges) else { return Ok(false) };
    let mut chosen = String::new();
    if file.take(BRIDGES_MAX.saturating_add(1)).read_to_string(&mut chosen).is_err()
        || u64::try_from(chosen.len()).map_or(true, |length| length > BRIDGES_MAX)
    {
        return Ok(false);
    }
    let Some(deadline) = Instant::now().checked_add(within) else { return Ok(false) };
    let Ok(parsed) = fly_chain_tor::TorBridges::parse(&chosen) else { return Ok(false) };
    parsed.check_installed_program()?;
    // for the window that started this probe: a percentage and a coarse reason, nothing else
    fly_chain_tor::report_progress(|percent, reason| eprintln!("tor {percent} {reason}"));
    let setup = accept::Setup::of(net, directory);
    let candidates = candidates(net, peers, setup.sources);
    if candidates.is_empty() { return Ok(false); }
    let route = match Route::probe_tor(directory.to_owned(), parsed, remaining(deadline)) {
        Ok(route) => route,
        Err(error) => {
            eprintln!("probe-node: Tor bootstrap failed ({error})");
            return Ok(false);
        }
    };
    let asker = setup.asker.map(|asker| route.asker(asker));
    let ready = any_ready(candidates, deadline, move |candidate| {
        // A freshly built circuit may lose its first endpoint connection.
        // These probes only read public headers and repeat at most once.
        probe_with_retry(deadline, Duration::from_secs(2), |end| match &candidate {
                Candidate::ForeignApi(source) => asker.as_ref().is_some_and(|asker| coherent_header(asker, source, end)),
                Candidate::Peer(peer) => peer_header(net, &route, peer, end),
            })
    });
    if !ready {
        eprintln!("probe-node: Tor ready, no Grin endpoint returned a matching header");
    }
    Ok(ready)
}

fn probe_with_retry(deadline: Instant, pause: Duration, mut probe: impl FnMut(Instant) -> bool) -> bool {
    let now = Instant::now();
    let left = deadline.saturating_duration_since(now);
    if left.is_zero() || HelperStop::stopped() { return false; }
    let first = now.checked_add(fly_chain_tor::first_attempt(left, pause)).unwrap_or(deadline);
    if probe(first) { return Instant::now() < deadline; }
    if remaining(deadline) <= pause { return false; }
    let Some(resume) = Instant::now().checked_add(pause) else { return false };
    while !remaining(resume).is_zero() {
        if HelperStop::stopped() { return false; }
        std::thread::sleep(remaining(resume).min(Duration::from_millis(25)));
    }
    !HelperStop::stopped() && Instant::now() < deadline && probe(deadline) && Instant::now() < deadline
}

fn any_ready<T: Send + 'static>(candidates: Vec<T>, deadline: Instant, probe: impl Fn(T) -> bool + Clone + Send + 'static) -> bool {
    let (passed, result) = std::sync::mpsc::sync_channel(1);
    // Endpoint workers have their own scope so the first valid header can
    // stop the losing probes without cancelling the receipt to the UI.
    let endpoints = HelperStop::default();
    for candidate in candidates {
        if HelperStop::stopped() { break; }
        let worker = endpoints.clone();
        let (probe, passed) = (probe.clone(), passed.clone());
        let _ = std::thread::Builder::new().name("fly-chain-probe-node".into()).spawn(move || {
            if worker.run(|| !worker.cancelled() && probe(candidate)) {
                let _ = passed.try_send(());
            }
        });
    }
    drop(passed);
    let ready = loop {
        if HelperStop::stopped() || remaining(deadline).is_zero() { break false; }
        match result.recv_timeout(remaining(deadline).min(Duration::from_millis(25))) {
            Ok(()) => break true,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break false,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    endpoints.cancel();
    ready && !HelperStop::stopped() && Instant::now() <= deadline
}

fn peer_header(net: Net, route: &Route, peer: &str, deadline: Instant) -> bool {
    use crate::probe::Session;
    use grin_core::core::hash::Hash;
    let port = match net {
        Net::Main => grin_p2p::types::MAINNET_PEER_PORT,
        Net::Test => grin_p2p::types::TESTNET_PEER_PORT,
        Net::Automated => return false,
    };
    net.enter();
    let genesis = net.genesis_hash();
    for addr in route.lookup_within(peer, Some(port), remaining(deadline)) {
        let within = remaining(deadline);
        if within.is_zero() || HelperStop::stopped() {
            return false;
        }
        let Ok(mut session) = Session::connect_within(route, addr, genesis, 1, 0, within) else { continue };
        if session.request_headers_within(&[genesis], remaining(deadline)).ok().flatten().is_some_and(|batch| {
            batch.headers.first().is_some_and(|header| header.height == 1 && header.prev_hash == Hash::from_vec(&genesis))
        }) {
            return true;
        }
    }
    false
}

fn coherent_header(asker: &Asker, source: &Source, deadline: Instant) -> bool {
    let within = remaining(deadline);
    if HelperStop::stopped() { return false; }
    let Ok(answer) = asker.ask(source, within) else { return false };
    if HelperStop::stopped() { return false; }
    let within = remaining(deadline);
    asker.ask_header_at(source, &[], answer.said.height, within)
        .is_ok_and(|header| header == answer.said)
}

#[cfg(test)]
mod tests {
    use super::{Candidate, Source};

    #[test]
    fn default_probe_uses_chain_seeds_only_for_its_network_and_never_adds_them_to_own_peers() {
        use fly_chain_headers::Net;
        for (net, seeds) in [(Net::Main, crate::node::MAIN_SEEDS), (Net::Test, crate::node::TEST_SEEDS)] {
            let source = Source::own("https://node.example").into_iter().collect::<Vec<_>>();
            let defaults = super::candidates(net, Vec::new(), source.clone());
            assert!(matches!(defaults.first(), Some(Candidate::ForeignApi(_))));
            let names = defaults.iter().filter_map(|c| match c { Candidate::Peer(name) => Some(name.as_str()), _ => None }).collect::<Vec<_>>();
            assert_eq!(names, seeds);
            let custom = super::candidates(net, vec!["own.example:3400".into()], source.clone());
            assert!(matches!(custom.as_slice(), [Candidate::Peer(name)] if name == "own.example:3400"));
            assert!(super::candidates(net, vec!["http://invalid.example".into()], source).is_empty());
        }
    }

    #[test]
    fn cancellation_blocks_an_endpoint_retry_and_a_new_worker() {
        use std::time::{Duration, Instant};
        let token = super::HelperStop::default();
        let end = Instant::now() + Duration::from_secs(10);
        let mut attempts = 0;
        token.run(|| {
            assert!(!super::probe_with_retry(end, Duration::ZERO, |_| {
                attempts += 1;
                token.cancel();
                false
            }));
            assert!(!super::any_ready(vec![()], end, |_| true));
        });
        assert_eq!(attempts, 1);
    }

    #[test]
    fn a_bootstrapped_probe_reserves_time_for_a_second_header_check() {
        use std::time::{Duration, Instant};
        for (budget, first_ok, calls, expected) in [
            (Duration::from_secs(30), false, 2, true),
            (Duration::ZERO, false, 0, false),
            (Duration::from_secs(30), true, 1, true),
        ] {
            let mut attempts = 0;
            let overall = Instant::now() + budget;
            let result = super::probe_with_retry(overall, Duration::ZERO, |end| {
                attempts += 1;
                if attempts == 1 { assert!(end < overall); } else { assert_eq!(end, overall); }
                first_ok || attempts == 2
            });
            assert_eq!((attempts, result), (calls, expected));
        }
    }

    #[test]
    fn configured_foreign_api_and_p2p_candidates_keep_their_protocols() {
        for (address, host, port, path) in [
            ("https://node.example", "node.example", 443, "/v2/foreign"),
            ("https://node.example:13413/grin/v2", "node.example", 13413, "/grin/v2"),
        ] {
            assert!(matches!(Candidate::configured(address.into()), Some(Candidate::ForeignApi(Source {
                host: got_host, port: got_port, path: got_path, ..
            })) if got_host == host && got_port == port && got_path == path));
        }
        assert!(matches!(Candidate::configured("node.example:13414".into()), Some(Candidate::Peer(peer)) if peer == "node.example:13414"));
        assert!(Candidate::configured("http://node.example".into()).is_none());
        assert!(Candidate::configured("https://node.example/path?query".into()).is_none());
    }
}
