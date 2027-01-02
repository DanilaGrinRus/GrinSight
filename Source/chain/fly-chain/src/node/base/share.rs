//! The node's side of the exchange, on Mainnet only: asking the source the
//! owner named and those named in the program (ADR-099), on any device and over
//! the chosen route, and giving out the point in force, on a computer and the
//! direct route only. Nothing is given out until the owner says so.
use super::{
    exchange::{Client, News, Served, Server, Source},
    NotTaken,
};
use crate::{
    files::{read_whole, store},
    node::{network_unix, Node},
};
use fly_chain_headers::{hash_bytes, Net};
use grin_util::ToHex;
use serde_json::{json, Value};
use std::{
    fs, io,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::Path,
    time::{Duration, Instant, SystemTime},
};

const SETTING: &str = "point-source-v1.txt";
/// There is such a file: those named in the program are not asked.
const LIST_OFF: &str = "points-listed-off-v1.txt";
/// The page of the owner has to ask again within this time.
const LEASE: Duration = Duration::from_secs(10);

/// Sharing with the local network lives as long as its page is open.
struct Lease(Instant, SystemTime);

impl Lease {
    fn new() -> Self {
        Self(Instant::now(), SystemTime::now())
    }
    fn alive(&self) -> bool {
        self.0.elapsed() < LEASE && self.1.elapsed().is_ok_and(|past| past < LEASE)
    }
}

enum Mode {
    Share,
    Lan(Lease),
}

pub(in crate::node) struct Exchange {
    client: Client,
    /// Named in the program; empty on another network.
    listed: Vec<Source>,
    list_on: bool,
    server: Option<(Server, Mode)>,
    /// SHA-256 of the file now given out.
    given: Option<[u8; 32]>,
    /// The file last looked at for giving out, and when.
    looked: Option<([u8; 32], Instant)>,
    /// Bytes of servers that are closed already.
    sent: u64,
    phase: &'static str,
}

/// The saved source, if it is still one that can be named.
fn saved(root: &Path) -> Option<Source> {
    let bytes = read_whole(&root.join(SETTING), 300).ok()??;
    Source::read(std::str::from_utf8(&bytes).ok()?)
}

fn save(root: &Path, source: Option<&Source>) -> io::Result<()> {
    match source {
        Some(source) => store(root, SETTING, source.text().as_bytes(), true),
        None => match fs::remove_file(root.join(SETTING)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
    }
}

/// What cannot be looked at counts as switched off.
fn list_on(root: &Path) -> bool {
    matches!(fs::symlink_metadata(root.join(LIST_OFF)), Err(error) if error.kind() == io::ErrorKind::NotFound)
}

fn save_list(root: &Path, on: bool) -> io::Result<()> {
    if !on {
        return store(root, LIST_OFF, b"off", true);
    }
    match fs::remove_file(root.join(LIST_OFF)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// An address of this computer the owner typed in, port 1024 or higher.
fn listen(text: &str) -> Option<SocketAddr> {
    let addr: SocketAddr = text.parse().ok()?;
    let ip = addr.ip();
    (addr.port() >= 1024 && !ip.is_unspecified() && !ip.is_multicast()).then_some(addr)
}

/// The address the system would use. No datagram is sent.
fn own_ip() -> io::Result<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9))?;
    match socket.local_addr()?.ip() {
        IpAddr::V4(ip) if ip.is_private() => Ok(ip),
        _ => Err(io::ErrorKind::AddrNotAvailable.into()),
    }
}

fn neighbour(own: SocketAddr, from: SocketAddr) -> bool {
    match (own.ip(), from.ip()) {
        (IpAddr::V4(a), IpAddr::V4(b)) => a.is_private() && b.is_private() && a.octets()[..3] == b.octets()[..3],
        _ => false,
    }
}

impl Exchange {
    pub(in crate::node) fn open(root: &Path, allowed: bool) -> Self {
        let mut client = Client::default();
        client.set(saved(root).filter(|_| allowed));
        let (listed, list_on) = (if allowed { Source::listed() } else { Vec::new() }, list_on(root));
        if list_on {
            client.set_list(listed.clone());
        }
        Self { client, listed, list_on, server: None, given: None, looked: None, sent: 0, phase: "idle" }
    }

    fn close(&mut self) {
        if let Some((server, _)) = self.server.take() {
            self.sent = self.sent.saturating_add(server.sent());
        }
        self.given = None;
        self.looked = None;
    }

    fn sent(&self) -> u64 {
        self.sent.saturating_add(self.server.as_ref().map_or(0, |(server, _)| server.sent()))
    }
}

impl Node {
    pub(in crate::node) fn sharing_allowed(net: Net, route: &crate::net::Route) -> bool {
        net == Net::Main && !cfg!(any(target_os = "android", target_os = "ios")) && !route.is_tor()
    }

    /// The point in force of a wallet that is at the tip of the network now.
    fn may_share(&self) -> bool {
        Self::sharing_allowed(self.chain.net(), &self.route)
            && self.at_tip()
            && self.gpu_basis_ready()
            && self.fresh_selection(Instant::now())
                .is_some_and(|tip| tip.height == self.chain.tip().height && tip.hash == self.chain.tip().hash)
    }

    pub(in crate::node) fn tend_exchange(&mut self, now: Instant) {
        let force = self.active_boundary().map(|point| point.header().total_difficulty().to_num());
        let held = self.gpu_point.digests();
        let point = self.active_boundary().map(|point| point.header().height);
        let tip = self.tip_state_current().then(|| self.chain.tip().height);
        if let News::File(offer, file) = self.exchange.client.tick(&self.route, now, force, held, tip, point) {
            let described = Some((offer.height, offer.hash, offer.work));
            let result = self.gpu_point.offer(&file, described, &self.chain, network_unix());
            if let Err(NotTaken::Storage(error)) = &result {
                fly_debug_log::dlog!(Chain, Info, "point from the source not stored: {}", error.kind());
            }
            let verdict = match &result {
                Ok(place) => place.name(),
                Err(why) => why.name(),
            };
            // a full disk is no fault of the file: it may be read again
            let refused = matches!(&result, Err(why) if !matches!(why, NotTaken::Storage(_)));
            self.exchange.client.judged(offer.sha256, verdict, refused, now);
            self.ranges.follow_point(self.gpu_point.boundary(&self.chain));
        }
        self.tend_server();
    }

    fn tend_server(&mut self) {
        let expired = matches!(&self.exchange.server, Some((server, Mode::Lan(lease)))
            if !lease.alive() || !own_ip().is_ok_and(|ip| server.address().ip() == ip));
        if expired {
            self.exchange.close();
            self.exchange.phase = "lan_expired";
        }
        if self.exchange.server.is_none() {
            return;
        }
        let wanted = self.may_share().then(|| self.active_boundary().map(|point| point.digest())).flatten();
        if wanted == self.exchange.given {
            return;
        }
        // A file that cannot be given out is not read again at every turn.
        let now = Instant::now();
        if let (Some(wanted), Some((looked, at))) = (wanted, self.exchange.looked) {
            if wanted == looked && now.saturating_duration_since(at) < Duration::from_secs(60) {
                return;
            }
        }
        self.exchange.looked = wanted.map(|wanted| (wanted, now));
        let served = wanted.and_then(|_| {
            let header = self.active_boundary()?.header();
            let file = self.gpu_point.file().ok()??;
            Served::new(header.height, hash_bytes(header), header.total_difficulty().to_num(), file).ok()
        });
        self.exchange.given = served.as_ref().and(wanted);
        if let Some((server, _)) = &self.exchange.server {
            server.put(served);
        }
    }

    fn configure(&mut self, data: &Value) -> Result<(), &'static str> {
        if let Some(source) = data.get("receive_from") {
            let text = source.as_str().ok_or("configuration")?.trim();
            let source = if text.is_empty() {
                None
            } else if self.chain.net() != Net::Main {
                return Err("configuration");
            } else {
                Some(Source::read(text).ok_or("point_source")?)
            };
            save(&self.profile_root, source.as_ref()).map_err(|_| "storage")?;
            self.exchange.client.set(source);
        }
        if let Some(on) = data.get("receive_listed") {
            let on = on.as_bool().ok_or("configuration")?;
            if self.exchange.listed.is_empty() {
                return Err("configuration");
            }
            // what is under way ends first, whatever the disk says
            self.exchange.list_on = on;
            self.exchange.client.set_list(if on { self.exchange.listed.clone() } else { Vec::new() });
            save_list(&self.profile_root, on).map_err(|_| "storage")?;
        }
        if let Some(address) = data.get("keep_lan").and_then(Value::as_str) {
            if let Some((server, Mode::Lan(lease))) = &mut self.exchange.server {
                if lease.alive() && server.address().to_string() == address {
                    *lease = Lease::new();
                }
            }
        }
        let Some(mode) = data.get("mode") else { return Ok(()) };
        if data.get("sources").is_some_and(|list| !list.as_array().is_some_and(Vec::is_empty)) {
            return Err("configuration");
        }
        self.exchange.close();
        self.exchange.phase = "idle";
        let (addr, allowed, mode): (_, fn(SocketAddr, SocketAddr) -> bool, _) = match mode.as_str() {
            Some("local") => return Ok(()),
            // what is given out follows by itself, once the wallet is at the tip
            _ if !Self::sharing_allowed(self.chain.net(), &self.route) => return Err("configuration"),
            Some("share") => {
                let text = data.get("listen").and_then(Value::as_str).ok_or("configuration")?;
                (listen(text).ok_or("configuration")?, |_, _| true, Mode::Share)
            }
            Some("lan") if !self.may_share() => return Err("sharing_waits"),
            Some("lan") => {
                let ip = own_ip().map_err(|_| "lan_failed")?;
                (SocketAddr::from((ip, 0)), neighbour, Mode::Lan(Lease::new()))
            }
            _ => return Err("configuration"),
        };
        let lan = matches!(mode, Mode::Lan(_));
        let server = Server::open(addr, allowed).map_err(|_| if lan { "lan_failed" } else { "network" })?;
        self.exchange.phase = if lan { "lan_live" } else { "sharing" };
        self.exchange.server = Some((server, mode));
        self.tend_server();
        Ok(())
    }

    /// The GSZKR tab: changes what the request names, then tells how things are.
    pub(in crate::node) fn point_panel(&mut self, data: &Value) -> String {
        let error = self.configure(data).err();
        if let Some(error) = error.filter(|_| self.exchange.server.is_none()) {
            // told until the next choice, not only in this answer
            self.exchange.phase = error;
        } else if error.is_none() && self.exchange.server.is_none() && data.get("receive_from").is_some() {
            self.exchange.phase = "idle";
        }
        let sharing = &self.exchange;
        let lan = matches!(sharing.server, Some((_, Mode::Lan(_))));
        let point = self.active_boundary();
        json!({
            "mode": match &sharing.server { None => "local", Some((_, Mode::Share)) => "share", Some(_) => "lan" },
            "main": self.chain.net() == Net::Main,
            "tor": self.route.is_tor(),
            "can_share": Self::sharing_allowed(self.chain.net(), &self.route),
            "can_lan": sharing.server.is_none() && self.may_share(),
            "lan_address": sharing.server.as_ref().filter(|_| lan).map(|(server, _)| server.address().to_string()),
            "serving": sharing.given.is_some(),
            "height": point.map(|point| point.header().height),
            "hash": point.map(|point| hash_bytes(point.header()).to_hex()),
            "source": if point.is_some() { "local" } else { "none" },
            "phase": match &sharing.server {
                _ if error.is_some() => error.unwrap_or_default(),
                Some(_) if sharing.given.is_none() => "sharing_waits",
                _ => sharing.phase,
            },
            "can_receive": self.chain.net() == Net::Main,
            "receive_from": sharing.client.source().map(Source::text),
            "receive_phase": sharing.client.phase,
            // null: the program names nobody, there is nothing to switch
            "receive_listed": (!sharing.listed.is_empty()).then_some(sharing.list_on),
            "point": self.gpu_point.report(&self.chain, network_unix()),
            "archive": self.kernel_status().archive_height,
            "tip": self.chain.tip().height,
            "ready": self.may_share(),
            "sent": sharing.sent(),
            "received": sharing.client.received(),
        }).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_named_source_is_kept_and_taken_away() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        assert_eq!(saved(root.path()), None);
        save(root.path(), None)?;
        for text in ["127.0.0.1:19451", "192.168.0.2:19451", "points.example.org:19451"] {
            let source = Source::read(text);
            save(root.path(), source.as_ref())?;
            assert!(source.is_some() && saved(root.path()) == source);
            assert_eq!(Exchange::open(root.path(), true).client.source(), source.as_ref());
        }
        // another network: the setting stays and is not used
        assert_eq!(Exchange::open(root.path(), false).client.source(), None);
        for bad in ["0.0.0.0:19451", "127.0.0.1:80", "\u{feff}127.0.0.1:19451", "x"] {
            fs::write(root.path().join(SETTING), bad)?;
            assert_eq!(saved(root.path()), None, "{bad}");
        }
        save(root.path(), None)?;
        assert!(!root.path().join(SETTING).exists());
        Ok(())
    }

    #[test]
    fn the_list_is_asked_until_it_is_switched_off_and_that_is_kept() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        assert!(list_on(root.path()) && Exchange::open(root.path(), true).list_on, "on without any setting");
        save_list(root.path(), true)?;
        save_list(root.path(), false)?;
        assert!(!list_on(root.path()) && !Exchange::open(root.path(), true).list_on);
        // the owner's own source is another setting
        assert_eq!(saved(root.path()), None);
        fs::write(root.path().join(LIST_OFF), b"")?;
        assert!(!list_on(root.path()));
        save_list(root.path(), true)?;
        assert!(list_on(root.path()));
        assert!(Exchange::open(root.path(), false).listed.is_empty(), "another network has no list");
        Ok(())
    }

    #[test]
    fn a_listening_address_is_one_exact_address() {
        assert!(listen("192.168.0.2:19451").is_some() && listen("[::1]:1024").is_some());
        for bad in ["0.0.0.0:19451", "[::]:19451", "224.0.0.1:19451", "192.168.0.2:80", "name:19451", ""] {
            assert!(listen(bad).is_none(), "{bad}");
        }
        let at = |text: &str| text.parse::<SocketAddr>().expect("an address");
        assert!(neighbour(at("192.168.1.5:2000"), at("192.168.1.77:9")));
        for (own, from) in [("192.168.1.5:2000", "192.168.2.77:9"), ("8.8.8.8:2000", "8.8.8.9:9"), ("192.168.1.5:2000", "[::1]:9")] {
            assert!(!neighbour(at(own), at(from)));
        }
    }
}
