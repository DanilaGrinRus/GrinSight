//! A reachability probe authenticates a Grin node and reads an actual header.
//! It passes through one selected Tor client and starts no wallet or chain.
use crate::{accept, net::Route};
use fly_chain_headers::Net;
use fly_chain_tips::{Asker, Source};
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

const BRIDGES_MAX: u64 = 60_000;

fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

/// Check whether a known node can return a tip and its corresponding header
/// over the exact Tor bridge selection in `bridges`. If `peers` are given,
/// require a Grin handshake and GetHeaders reply from a configured peer.
/// The bridge file must exist, even when empty.
pub fn probe_node(net: Net, directory: &Path, bridges: &Path, peers: Vec<String>, within: Duration) -> bool {
    if net == Net::Automated || within.is_zero() || within > Duration::from_secs(180) || peers.len() > 32 {
        return false;
    }
    let Ok(file) = std::fs::File::open(bridges) else { return false };
    let mut chosen = String::new();
    if file.take(BRIDGES_MAX.saturating_add(1)).read_to_string(&mut chosen).is_err()
        || u64::try_from(chosen.len()).map_or(true, |length| length > BRIDGES_MAX)
        || fly_chain_tor::TorBridges::parse(&chosen).is_err()
    {
        return false;
    }
    let Some(deadline) = Instant::now().checked_add(within) else { return false };
    let route = Route::tor(directory.to_owned(), chosen);
    if !peers.is_empty() {
        return any_ready(peers, deadline, move |peer| peer_header(net, &route, &peer, deadline));
    }
    let setup = accept::Setup::of(net, directory);
    let Some(asker) = setup.asker.map(|asker| route.asker(asker)) else { return false };
    any_ready(setup.sources, deadline, move |source| coherent_header(&asker, &source, deadline))
}

fn any_ready<T: Send + 'static>(candidates: Vec<T>, deadline: Instant, probe: impl Fn(T) -> bool + Clone + Send + 'static) -> bool {
    let (passed, result) = std::sync::mpsc::sync_channel(1);
    for candidate in candidates {
        let (probe, passed) = (probe.clone(), passed.clone());
        let _ = std::thread::Builder::new().name("fly-chain-probe-node".into()).spawn(move || {
            if probe(candidate) {
                let _ = passed.try_send(());
            }
        });
    }
    drop(passed);
    result.recv_timeout(remaining(deadline)).is_ok() && Instant::now() <= deadline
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
        if within.is_zero() {
            return false;
        }
        let Ok(mut session) = Session::connect_within(route, addr, genesis, 1, 0, within) else { continue };
        if session.request_headers(&[genesis]).ok().flatten().is_some_and(|batch| {
            batch.headers.first().is_some_and(|header| header.height == 1 && header.prev_hash == Hash::from_vec(&genesis))
        }) {
            return true;
        }
    }
    false
}

fn coherent_header(asker: &Asker, source: &Source, deadline: Instant) -> bool {
    let within = remaining(deadline);
    let Ok(answer) = asker.ask(source, within) else { return false };
    let within = remaining(deadline);
    asker.ask_header_at(source, &[], answer.said.height, within)
        .is_ok_and(|header| header == answer.said)
}
