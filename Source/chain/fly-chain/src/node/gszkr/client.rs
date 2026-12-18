//! Explicit GSZKR endpoints, no discovery on Grin sockets and no implicit DNS.
use super::{
    wire::{self, Offer, Traffic},
    VerifiedPair,
};
use crate::net::Route;
use serde_json::Value;
use std::{
    io,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc,
    },
    thread,
    time::Instant,
};

pub(super) fn permitted(route: &Route) -> bool {
    !cfg!(any(target_os = "android", target_os = "ios")) && !route.is_tor()
}

fn seed(raw: &str) -> bool {
    let Some((host, port)) = raw.strip_prefix("dns:").and_then(|s| s.rsplit_once(':')) else {
        return false;
    };
    raw.len() <= 255
        && host.contains('.')
        && !host.ends_with('.')
        && !matches!(
            host.rsplit('.')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str(),
            "onion" | "local" | "localhost" | "i2p" | "internal" | "arpa"
        )
        && host
            .rsplit('.')
            .next()
            .is_some_and(|t| t.bytes().all(|b| b.is_ascii_alphabetic()))
        && host.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && port.parse::<u16>().is_ok_and(|p| p >= 1024)
}

fn expand(sources: &[String], mut resolve: impl FnMut(&str) -> Vec<SocketAddr>) -> Vec<String> {
    let mut out: Vec<_> = sources
        .iter()
        .filter(|s| !seed(s))
        .take(8)
        .cloned()
        .collect();
    for raw in sources.iter().filter(|s| seed(s)).take(8) {
        if out.len() == 8 {
            break;
        }
        let Some((host, port)) = raw[4..].rsplit_once(':') else {
            continue;
        };
        for addr in resolve(&format!("{host}.:{port}")) {
            let ip = addr.ip().to_canonical();
            let name = SocketAddr::new(ip, addr.port()).to_string();
            if !matches!(ip, std::net::IpAddr::V6(v6) if !(0x2000..=0x3fff).contains(&v6.segments()[0]))
                && fly_chain_tor::public(ip)
                && addr.port().to_string() == port
                && !out.contains(&name)
            {
                out.push(name);
                if out.len() == 8 {
                    break;
                }
            }
        }
    }
    out
}

// Bound system resolver work across sessions and never issue a direct
// lookup on Tor. Only explicit dns: entries can reach this function.
fn discover(sources: &[String], route: &Route, stop: Arc<AtomicBool>) -> Vec<String> {
    let names: Vec<_> = sources.iter().filter(|s| seed(s)).cloned().collect();
    if names.is_empty() || !matches!(route, Route::Native) {
        return expand(sources, |_| Vec::new());
    }
    let start = Instant::now();
    let until = start
        .checked_add(std::time::Duration::from_secs(5))
        .unwrap_or(start);
    let (send, results) = std::sync::mpsc::channel();
    let cancel = stop.clone();
    let count = names.len();
    let mut found = Vec::new();
    if super::super::parallel_dns::start(names, move |name| {
        if cancel.load(Ordering::Acquire) || Instant::now() >= until {
            return false;
        }
        let Some((host, port)) = name[4..].rsplit_once(':') else {
            return false;
        };
        let target = format!("{host}.:{port}");
        let addrs = Route::Native.lookup(&target, None);
        send.send((target, addrs)).is_ok()
    }) {
        while found.len() < count && !stop.load(Ordering::Acquire) && Instant::now() < until {
            match results.recv_timeout(std::time::Duration::from_millis(50)) {
                Ok(row) => found.push(row),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(_) => {}
            }
        }
    }
    expand(sources, |name| {
        found
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    })
}

fn endpoint(s: &str) -> Option<SocketAddr> {
    let addr = s.parse::<SocketAddr>().ok()?;
    let ip = addr.ip().to_canonical();
    if addr.port() < 1024
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip == std::net::Ipv4Addr::BROADCAST
    {
        return None;
    }
    Some(addr)
}
fn onion(s: &str) -> Option<(&str, u16)> {
    let (name, port) = s.rsplit_once(':')?;
    let port = port.parse::<u16>().ok().filter(|p| *p >= 1024)?;
    fly_chain_tor::onion_name(name)?;
    Some((name, port))
}

pub(super) struct Config {
    pub sources: Vec<String>,
    pub listen: Option<SocketAddr>,
}

pub(super) fn parse(data: &Value, route: &Route) -> Option<Config> {
    let sources = data["sources"].as_array()?;
    if sources.len() > 8 {
        return None;
    }
    let listen = match data["mode"].as_str()? {
        "share" if permitted(route) => Some(endpoint(data["listen"].as_str()?)?),
        "receive" if !sources.is_empty() && data["listen"].as_str().unwrap_or("").is_empty() => {
            None
        }
        _ => return None,
    };
    let mut valid = Vec::new();
    for source in sources {
        let s = source.as_str()?.trim();
        if s.len() > 255
            || !(endpoint(s).is_some_and(|addr| route.allowed(addr.ip().to_canonical()))
                || matches!(route, Route::Native) && seed(s)
                || route.is_tor() && onion(s).is_some())
        {
            return None;
        }
        if !valid.iter().any(|old| old == s) {
            valid.push(s.to_owned())
        }
    }
    Some(Config {
        sources: valid,
        listen,
    })
}

type RangePoint = crate::node::range_history::Candidate;
type Delivery = (VerifiedPair, Option<RangePoint>, Option<&'static str>);

pub(super) fn verification(error: io::Error) -> &'static str {
    if error.kind() == io::ErrorKind::WouldBlock {
        "clock"
    } else {
        // Map only known verifier diagnostics to fixed labels. Never copy a
        // peer-provided string into a wallet error or a log.
        let message = error.to_string();
        if message.starts_with("M3 and M5") {
            "boundary"
        } else if message.starts_with("M3") || message == "M5.1 invalid M3" {
            "proof_m3"
        } else if message.starts_with("M5") {
            "proof_m5"
        } else {
            "invalid"
        }
    }
}

fn fetch_error(e: io::Error, old: bool, conflict: bool) -> &'static str {
    match e.kind() {
        io::ErrorKind::InvalidData => match e.to_string().as_str() {
            "GSZKR wrong network" => "wrong_network",
            "GSZKR unknown M3 program" | "GSZKR unknown M5 program" => "program",
            "GSZKR file SHA-256 mismatch" => "digest",
            "GSZKR incompatible M6" => "m6_rejected",
            "GSZKR unsupported boundary" => "boundary",
            _ => "framing",
        },
        io::ErrorKind::UnexpectedEof | io::ErrorKind::Unsupported => "framing",
        io::ErrorKind::NotFound if conflict => "conflict",
        io::ErrorKind::NotFound if old => "old",
        _ => "no_source",
    }
}

pub(super) fn authenticate(
    candidate: wire::Candidate,
    now: u64,
) -> Result<(VerifiedPair, RangePoint), &'static str> {
    let (pair, range) = super::verify_bundle(
        &candidate.m3,
        &candidate.m5,
        &candidate.m51,
        &candidate.m6,
        now,
    )?;
    // Decoding required the exact prefix, reply type, count and EOF. Rebuild
    // the remaining fields, including the version-specific identifier.
    if Offer::from_pair(&pair, candidate.offer.version).map_err(verification)? != candidate.offer {
        return Err("metadata");
    }
    Ok((pair, range))
}

pub(super) enum Source {
    Disk(PathBuf),
    Remote {
        sources: Vec<String>,
        route: Route,
        minimum: (u64, u64),
        range_base: Option<Box<VerifiedPair>>,
        have_complete: bool,
        traffic: Traffic,
    },
}

pub(super) struct Job {
    stop: Arc<AtomicBool>,
    received: Arc<AtomicU8>,
    join: thread::JoinHandle<Result<Delivery, &'static str>>,
    pub disk: bool,
}

impl Job {
    pub fn start(source: Source) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let received = Arc::new(AtomicU8::new(0));
        let halt = stop.clone();
        let progress = received.clone();
        let disk = matches!(source, Source::Disk(_));
        let join = thread::Builder::new()
            .name("gszkr-check".into())
            .spawn(move || {
                fly_chain_headers::Net::Main.enter();
                if let Source::Remote {
                    sources,
                    route,
                    minimum,
                    range_base,
                    have_complete,
                    traffic,
                } = source
                {
                    let mut old = false;
                    let mut conflict = false;
                    let mut rejected = None;
                    let begin = Instant::now();
                    let end = begin.checked_add(wire::ROUND).unwrap_or(begin);
                    let sources = discover(&sources, &route, halt.clone());
                    let dial = |name: &str, within| {
                        let cancelled = || halt.load(Ordering::Acquire);
                        if let Some((host, port)) = onion(name) {
                            route.point_onion(host, port, within, &cancelled)
                        } else {
                            let addr = endpoint(name).ok_or(io::ErrorKind::InvalidInput)?;
                            if !route.allowed(addr.ip().to_canonical()) {
                                return Err(io::ErrorKind::PermissionDenied.into());
                            }
                            route.connect_cancellable(&addr, within, Some(&cancelled))
                        }
                    };
                    // Equal-height recovery is allowed only for the authenticated
                    // local boundary. Missing M5.1 or M6 forces the entire transfer,
                    // even if this session has previously seen the same files.
                    let recover = range_base
                        .as_deref()
                        .is_some_and(|pair| !have_complete || pair.export_history().is_none());
                    let base_hash = range_base
                        .as_deref()
                        .map(|pair| fly_chain_headers::hash_bytes(pair.header()));
                    let found = wire::fetch_until(
                        end,
                        &sources,
                        dial,
                        |offer| {
                            if offer.height == minimum.0
                                && offer.work == minimum.1
                                && Some(offer.hash) == base_hash
                                && recover
                            {
                                return true;
                            }
                            if offer.height <= minimum.0 || offer.work <= minimum.1 {
                                old = true;
                                conflict |= offer.height > minimum.0 && offer.work <= minimum.1
                                    || offer.height == minimum.0
                                        && base_hash.is_some_and(|h| offer.hash != h);
                                false
                            } else {
                                true
                            }
                        },
                        &halt,
                        &traffic,
                        |origin, candidate, delay| {
                            use crate::schedule::quality::Outcome;
                            let files = candidate.fingerprint;
                            if !(recover && candidate.offer.height == minimum.0)
                                && traffic.recent(&files)
                            {
                                return None;
                            }
                            progress.store(1, Ordering::Release);
                            let bytes = candidate.payload_len();
                            let checked = authenticate(candidate, super::now());
                            if halt.load(Ordering::Acquire) || Instant::now() >= end {
                                return None;
                            }
                            match checked {
                                Ok(bundle) => {
                                    traffic.remember(&files);
                                    traffic.record(origin, Outcome::Valid { delay, bytes });
                                    Some(bundle)
                                }
                                Err(reason) => {
                                    if reason != "clock" {
                                        traffic.record(origin, Outcome::Invalid);
                                    }
                                    rejected.get_or_insert(reason);
                                    None
                                }
                            }
                        },
                    );
                    let (pair, range) = found
                        .map_err(|e| rejected.unwrap_or_else(|| fetch_error(e, old, conflict)))?;
                    Ok((pair, Some(range), None))
                } else if let Source::Disk(path) = source {
                    super::vault::restore(&path, super::now())
                        .map(|(pair, range)| (pair, range, None))
                        .map_err(|e| match e.kind() {
                            io::ErrorKind::WouldBlock => "clock",
                            _ => "storage",
                        })
                } else {
                    Err("configuration")
                }
            })?;
        Ok(Self {
            stop,
            received,
            join,
            disk,
        })
    }
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub fn finished(&self) -> bool {
        self.join.is_finished()
    }
    pub fn received(&self) -> bool {
        self.received.load(Ordering::Acquire) > 0
    }
    pub fn finish(self) -> Option<Result<Delivery, &'static str>> {
        let result = self.join.join().unwrap_or(Err("invalid"));
        (!self.stop.load(Ordering::Acquire)).then_some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn seed_filter() {
        for bad in [
            "dns:x.onion:3456",
            "dns:test.local:1234",
            "dns:127.0.0.1:1234",
            "dns:example.org:80",
            "dns:foo:2222",
        ] {
            assert!(!seed(bad));
        }
        let list = expand(&["dns:points.example:19451".into()], |name| {
            assert_eq!(name, "points.example.:19451");
            [
                "127.0.0.1:19451",
                "192.168.0.1:19451",
                "[::ffff:10.0.0.1]:19451",
                "8.8.8.8:19451",
                "8.8.8.8:19451",
                "1.1.1.1:19451",
            ]
            .map(|s| s.parse().unwrap())
            .to_vec()
        });
        assert_eq!(list, ["8.8.8.8:19451", "1.1.1.1:19451"]);
    }

    #[test]
    fn private_route_never_resolves_seeds_or_listens() {
        let dir = tempfile::tempdir().unwrap();
        let route = Route::tor(
            dir.path().to_owned(),
            String::new(),
            std::time::Duration::from_secs(2),
        );
        let seed = "dns:points.example:19451";
        assert!(parse(&json!({"mode":"receive","sources":[seed]}), &route).is_none());
        assert!(parse(
            &json!({"mode":"share","sources":[],"listen":"127.0.0.1:19451"}),
            &route
        )
        .is_none());
        let explicit = "127.0.0.1:19451";
        let stop = Arc::new(AtomicBool::new(false));
        assert_eq!(
            discover(&[seed.into(), explicit.into()], &route, stop),
            [explicit]
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn explicit_service_only() {
        let request = json!({"mode":"receive","sources":["127.0.0.1:19451"]});
        assert!(parse(&request, &Route::Native).is_some());
        for target in [
            "https://example.org",
            "peer.example.org:19451",
            "127.0.0.1:80",
            "0.0.0.0:1234",
            "[::]:1234",
            "[::ffff:0.0.0.0]:8080",
        ] {
            assert!(parse(
                &json!({"mode":"receive","sources":[target]}),
                &Route::Native
            )
            .is_none());
        }
        assert!(parse(
            &json!({"mode":"share","sources":[],"listen":"0.0.0.0:19451"}),
            &Route::Native
        )
        .is_none());
        assert!(parse(
            &json!({"mode":"receive","listen":"127.0.0.1:9141","sources":["127.0.0.1:9142"]}),
            &Route::Native
        )
        .is_none());
        assert!(
            parse(
                &json!({"mode":"share","sources":[],"listen":"127.0.0.1:19141"}),
                &Route::Native
            )
            .is_some()
                == permitted(&Route::Native)
        );
    }
}
