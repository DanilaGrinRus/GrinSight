//! Finding an address a contact can reach without the owner typing one: a
//! public address of this computer, a port opened on the home router (UPnP
//! or NAT-PMP), a public IPv6 address, and, failing all of them, the address
//! inside the local network.
//!
//! Everything here talks only to the local network: the router that answers
//! the UPnP search or the gateway asked by NAT-PMP. Nothing is sent outside.
#![allow(clippy::disallowed_methods, reason = "sockets of its own: their deadlines are those of the real network")]

use std::io::{self, Read, Write};
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How long a router keeps a port open before the wallet renews it.
const LEASE: u32 = 7200;
/// How often the wallet looks again, so a new address or router is noticed.
const RECHECK: Duration = Duration::from_secs(15 * 60);
const SSDP: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 1900);
const SEARCH_WAIT: Duration = Duration::from_millis(2500);
const HTTP_BUDGET: Duration = Duration::from_secs(4);
const CLEANUP_BUDGET: Duration = Duration::from_secs(1);
const IO_POLL: Duration = Duration::from_millis(100);
const MAX_HTTP: u64 = 131_072;
const NATPMP_PORT: u16 = 5351;
const DESCRIPTION: &str = "GrinSight GlauxMail";
/// Tests never open a port on the real router of the computer they run on.
const ASK_ROUTER: bool = !cfg!(test);

/// The kind of address written into a new invitation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    /// This computer has a public IPv4 address of its own.
    Public,
    /// The router forwards a port to this computer.
    Router,
    /// A public IPv6 address. The router may still block calls from outside.
    Ipv6,
    /// Only the address inside the local network.
    Local,
}

impl Way {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Way::Public => "public",
            Way::Router => "router",
            Way::Ipv6 => "ipv6",
            Way::Local => "local",
        }
    }
}

/// What the search has found so far.
#[derive(Clone, Debug, Default)]
pub(crate) struct Found {
    pub(crate) endpoint: Option<(SocketAddr, Way)>,
    /// A public IPv6 address besides an IPv4 one, for contacts that have it.
    pub(crate) also: Vec<SocketAddr>,
    pub(crate) searching: bool,
    /// The router gave an address that is itself behind the provider's NAT.
    pub(crate) carrier_nat: bool,
}

/// A port opened on the router, to renew and to close.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Opened {
    Upnp { control: String, service: String, external: u16, lease: u32 },
    NatPmp { gateway: Ipv4Addr, external: u16 },
}

/// A running search that keeps the router's port open until dropped.
pub(crate) struct Reach {
    found: Arc<Mutex<Found>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Reach {
    #[cfg(test)]
    pub(super) fn fixture(primary: SocketAddr, other: SocketAddr) -> Self {
        Self {
            found: Arc::new(Mutex::new(Found {
                endpoint: Some((primary, Way::Local)), also: vec![other], ..Found::default()
            })),
            stop: Arc::new(AtomicBool::new(false)),
            worker: None,
        }
    }

    pub(crate) fn start(port: u16) -> Self {
        let found = Arc::new(Mutex::new(Found { searching: true, ..Found::default() }));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, halt) = (Arc::clone(&found), Arc::clone(&stop));
        let worker = thread::Builder::new()
            .name("glauxmail-reach".into())
            .spawn(move || keep_reachable(port, &shared, &halt))
            .ok();
        if worker.is_none() {
            if let Ok(mut found) = found.lock() {
                found.searching = false;
            }
        }
        Self { found, stop, worker }
    }

    pub(crate) fn found(&self) -> Found {
        self.found.lock().map(|f| f.clone()).unwrap_or_default()
    }
}

impl Drop for Reach {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            // The worker closes the router port before it ends; that takes
            // at most a few seconds and must finish before the listener goes.
            let _ = worker.join();
        }
    }
}

fn sleep_unless(stop: &AtomicBool, time: Duration) -> bool {
    let Some(end) = Instant::now().checked_add(time) else { return false };
    while Instant::now() < end {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        thread::sleep(Duration::from_millis(200));
    }
    !stop.load(Ordering::Acquire)
}

fn keep_reachable(port: u16, found: &Mutex<Found>, stop: &AtomicBool) {
    let mut opened: Option<Opened> = None;
    loop {
        let (next, carrier_nat) = search(port, &mut opened, stop);
        if stop.load(Ordering::Acquire) {
            break;
        }
        if let Ok(mut f) = found.lock() {
            let also = match next {
                Some((_, Way::Public | Way::Router)) => public_v6_address(port).into_iter().collect(),
                _ => Vec::new(),
            };
            *f = Found { endpoint: next, also, searching: false, carrier_nat };
        }
        // Renew the router port at half its lease, and look again from time
        // to time in case the address or the router changed.
        let renew = match &opened {
            Some(Opened::Upnp { lease: 0, .. }) | None => RECHECK,
            Some(_) => Duration::from_secs(u64::from(LEASE.checked_div(2).unwrap_or(LEASE))).min(RECHECK),
        };
        if !sleep_unless(stop, renew) {
            break;
        }
    }
    if let Some(opened) = opened {
        close(&opened, port);
    }
}

/// One full look, best way first. Keeps or replaces the router port.
fn search(port: u16, opened: &mut Option<Opened>, stop: &AtomicBool) -> (Option<(SocketAddr, Way)>, bool) {
    let v4 = route_address(SocketAddr::from(([192, 0, 2, 1], 9)));
    let v6 = route_address(SocketAddr::from((Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), 9)));
    let local_v4 = match v4 {
        Some(IpAddr::V4(ip)) => Some(ip),
        _ => None,
    };
    if let Some(ip) = local_v4.filter(|ip| public_v4(*ip)) {
        if let Some(old) = opened.take() {
            close(&old, port);
        }
        return (Some((SocketAddr::from((ip, port)), Way::Public)), false);
    }
    let mut carrier_nat = false;
    if let Some(local) = local_v4.filter(|_| ASK_ROUTER) {
        if let Some((external, now)) = open_port(local, port, opened.take(), stop) {
            if public_v4(*external.ip()) {
                *opened = Some(now);
                return (Some((SocketAddr::V4(external), Way::Router)), false);
            }
            // A router behind the provider's own NAT: the port is useless.
            carrier_nat = true;
            close(&now, port);
        }
    }
    if let Some(IpAddr::V6(ip)) = v6.filter(|ip| matches!(ip, IpAddr::V6(v6) if public_v6(*v6))) {
        return (Some((SocketAddr::from((ip, port)), Way::Ipv6)), carrier_nat);
    }
    (local_v4.map(|ip| (SocketAddr::from((ip, port)), Way::Local)), carrier_nat)
}

fn public_v6_address(port: u16) -> Option<SocketAddr> {
    match route_address(SocketAddr::from((Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), 9)))? {
        IpAddr::V6(ip) if public_v6(ip) => Some(SocketAddr::from((ip, port))),
        _ => None,
    }
}

/// The address this computer would use to reach `probe`. Nothing is sent.
fn route_address(probe: SocketAddr) -> Option<IpAddr> {
    let any: SocketAddr = match probe {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let socket = UdpSocket::bind(any).ok()?;
    socket.connect(probe).ok()?;
    Some(socket.local_addr().ok()?.ip()).filter(|ip| !ip.is_unspecified())
}

pub(crate) fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..20).contains(&b)))
}

pub(crate) fn public_v6(ip: Ipv6Addr) -> bool {
    let [first, second, ..] = ip.segments();
    // Global unicast only; not documentation, Teredo or the old 6to4 relay.
    (first & 0xe000) == 0x2000
        && !(first == 0x2001 && second == 0x0db8)
        && !(first == 0x2001 && second == 0)
        && first != 0x2002
}

/// Only the local network may answer: a router never lives on the internet.
fn local_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        IpAddr::V6(_) => false,
    }
}

fn open_port(local: Ipv4Addr, port: u16, old: Option<Opened>, stop: &AtomicBool) -> Option<(SocketAddrV4, Opened)> {
    // Renew the port already opened, the same way it was opened.
    if let Some(old) = old {
        let renewed = match &old {
            Opened::Upnp { control, service, external, lease } =>
                match upnp_add(control, service, local, port, *external, *lease, stop) {
                    Ok(found) => return Some(found),
                    // A confirmed mapping was already rolled back. A conflict
                    // means the external port may now belong to someone else.
                    Err(AddError::RolledBack) => return None,
                    Err(AddError::Refused(code)) if code == "718" => return None,
                    Err(_) => None,
                },
            Opened::NatPmp { gateway, external } =>
                natpmp_map(*gateway, port, *external, stop),
        };
        if renewed.is_some() {
            return renewed;
        }
        close(&old, port);
    }
    if stop.load(Ordering::Acquire) {
        return None;
    }
    upnp(local, port, stop).or_else(|| natpmp_map(gateway(local)?, port, port, stop))
}

fn close(opened: &Opened, port: u16) {
    match opened {
        Opened::Upnp { control, service, external, .. } => {
            let args = format!(
                "<NewRemoteHost></NewRemoteHost><NewExternalPort>{external}</NewExternalPort><NewProtocol>TCP</NewProtocol>"
            );
            let _ = soap(control, service, "DeletePortMapping", &args, None);
        }
        Opened::NatPmp { gateway, .. } => {
            // Deletion is independent of the gateway's current public address.
            let _ = natpmp_delete(*gateway, port);
        }
    }
}

// ---- UPnP ----------------------------------------------------------------

fn upnp(local: Ipv4Addr, port: u16, stop: &AtomicBool) -> Option<(SocketAddrV4, Opened)> {
    for (responder, location) in ssdp_search(local, stop) {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        let Some((control, service)) = gateway_service(&location, responder, stop) else { continue };
        if let Some(found) = upnp_open(&control, &service, local, port, stop) {
            return Some(found);
        }
    }
    None
}

fn upnp_open(control: &str, service: &str, local: Ipv4Addr, port: u16, stop: &AtomicBool) -> Option<(SocketAddrV4, Opened)> {
    // The same number outside first; another one if that is taken.
    let mut tries = vec![port];
    tries.extend(random_port());
    tries.extend(random_port());
    for external in tries {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        let add = |lease| upnp_add(control, service, local, port, external, lease, stop);
        let result = match add(LEASE) {
            Err(AddError::Refused(code)) if code == ONLY_PERMANENT => add(0),
            other => other,
        };
        match result {
            Ok(found) => return Some(found),
            Err(AddError::Refused(code)) if code == "718" => continue,
            Err(_) => return None,
        }
    }
    None
}

/// UPnP error 725, OnlyPermanentLeasesSupported.
const ONLY_PERMANENT: &str = "725";

enum AddError {
    Refused(String),
    RolledBack,
}

fn upnp_add(
    control: &str, service: &str, local: Ipv4Addr, port: u16, external: u16, lease: u32,
    stop: &AtomicBool,
) -> Result<(SocketAddrV4, Opened), AddError> {
    let args = format!(
        "<NewRemoteHost></NewRemoteHost><NewExternalPort>{external}</NewExternalPort>\
<NewProtocol>TCP</NewProtocol><NewInternalPort>{port}</NewInternalPort>\
<NewInternalClient>{local}</NewInternalClient><NewEnabled>1</NewEnabled>\
<NewPortMappingDescription>{DESCRIPTION}</NewPortMappingDescription>\
<NewLeaseDuration>{lease}</NewLeaseDuration>"
    );
    soap(control, service, "AddPortMapping", &args, Some(stop))
        .map_err(|refused| AddError::Refused(refused.to_string()))?;
    // From this point we own the mapping, even if a later query is cancelled
    // or the gateway cannot supply its public IP. Includes permanent leases.
    let opened = Opened::Upnp {
        control: control.to_owned(),
        service: service.to_owned(),
        external,
        lease,
    };
    let ip = soap(control, service, "GetExternalIPAddress", "", Some(stop))
        .ok()
        .and_then(|reply| element(&reply, "NewExternalIPAddress")?.trim().parse().ok());
    match ip {
        Some(ip) if !stop.load(Ordering::Acquire) => Ok((SocketAddrV4::new(ip, external), opened)),
        _ => {
            close(&opened, port);
            Err(AddError::RolledBack)
        }
    }
}

/// Answers to the search that are tried, in all and from one device: each may take
/// seconds, and any device of the network can send as many as it likes.
const MAX_GATEWAYS: usize = 8;
const MAX_PER_DEVICE: usize = 2;

fn keep_gateway(found: &mut Vec<(Ipv4Addr, String)>, responder: Ipv4Addr, location: String) {
    let own = found.iter().filter(|(device, _)| *device == responder).count();
    if found.len() < MAX_GATEWAYS && own < MAX_PER_DEVICE && !found.iter().any(|(_, known)| *known == location) {
        found.push((responder, location));
    }
}

#[test]
fn one_device_cannot_fill_the_router_search() {
    let mut found = Vec::new();
    let device = |n| Ipv4Addr::new(192, 168, 0, n);
    for n in 0..100 { keep_gateway(&mut found, device(9), format!("http://192.168.0.9/{n}")); }
    assert_eq!(found.len(), MAX_PER_DEVICE);
    keep_gateway(&mut found, device(1), "http://192.168.0.1/".into());
    assert_eq!(found.last().map(|(ip, _)| *ip), Some(device(1)));
    for n in 10..100 { keep_gateway(&mut found, device(n), format!("http://192.168.0.{n}/")); }
    assert_eq!(found.len(), MAX_GATEWAYS);
}

fn ssdp_search(local: Ipv4Addr, stop: &AtomicBool) -> Vec<(Ipv4Addr, String)> {
    let mut found = Vec::new();
    let Ok(socket) = UdpSocket::bind((local, 0)) else { return found };
    if socket.set_write_timeout(Some(IO_POLL)).is_err() {
        return found;
    }
    let _ = socket.set_multicast_ttl_v4(2);
    for target in [
        "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
        "urn:schemas-upnp-org:device:InternetGatewayDevice:2",
    ] {
        let search = format!(
            "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {target}\r\n\r\n"
        );
        if stop.load(Ordering::Acquire) {
            return found;
        }
        let _ = socket.send_to(search.as_bytes(), SSDP);
    }
    let Some(end) = Instant::now().checked_add(SEARCH_WAIT) else { return found };
    let mut buffer = [0u8; 2048];
    while let Some(left) = end.checked_duration_since(Instant::now()).filter(|t| !t.is_zero()) {
        if stop.load(Ordering::Acquire) || socket.set_read_timeout(Some(left.min(Duration::from_millis(200)))).is_err() {
            break;
        }
        let (size, from) = match socket.recv_from(&mut buffer) {
            Ok(got) => got,
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => continue,
            Err(_) => break,
        };
        let IpAddr::V4(responder) = from.ip() else { continue };
        if !local_peer(from.ip()) {
            continue;
        }
        let Some(location) = buffer.get(..size).and_then(|got| ssdp_location(&String::from_utf8_lossy(got))) else { continue };
        keep_gateway(&mut found, responder, location);
    }
    found
}

fn ssdp_location(reply: &str) -> Option<String> {
    let mut lines = reply.lines();
    if !lines.next()?.starts_with("HTTP/1.1 200") {
        return None;
    }
    lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim().eq_ignore_ascii_case("location").then(|| value.trim().to_owned())
    })
}

/// The router's control address and service name for port forwarding.
/// The description must come from the host that answered the search.
fn gateway_service(location: &str, responder: Ipv4Addr, stop: &AtomicBool) -> Option<(String, String)> {
    let url = url::Url::parse(location).ok()?;
    if url.scheme() != "http" || url.host_str()?.parse::<Ipv4Addr>().ok()? != responder {
        return None;
    }
    let (status, body) = http(&url, "GET", &[], "", Some(stop), false).ok()?;
    if status != 200 {
        return None;
    }
    let (control, service) = control_url(&body)?;
    let control = url.join(&control).ok()?;
    if control.scheme() != "http" || control.host_str()?.parse::<Ipv4Addr>().ok()? != responder {
        return None;
    }
    Some((control.to_string(), service))
}

/// The first port-forwarding service in a device description.
fn control_url(description: &str) -> Option<(String, String)> {
    let mut rest = description;
    let mut best: Option<(String, String)> = None;
    while let Some((_, after)) = rest.split_once("<service>") {
        let (block, tail) = after.split_once("</service>")?;
        rest = tail;
        let (Some(kind), Some(control)) = (element(block, "serviceType"), element(block, "controlURL")) else {
            continue;
        };
        let kind = kind.trim();
        if kind.starts_with("urn:schemas-upnp-org:service:WANIPConnection:") {
            return Some((control.trim().to_owned(), kind.to_owned()));
        }
        if best.is_none() && kind.starts_with("urn:schemas-upnp-org:service:WANPPPConnection:") {
            best = Some((control.trim().to_owned(), kind.to_owned()));
        }
    }
    best
}

/// The text of the first `<name>` element, with or without a namespace.
fn element<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = xml;
    while let Some((_, after)) = rest.split_once('<') {
        rest = after;
        let (tag, text) = after.split_once('>')?;
        let local = tag.rsplit_once(':').map_or(tag, |(_, local)| local);
        if local == name && !tag.starts_with('/') && !tag.contains(' ') {
            return text.split_once("</").map(|(inner, _)| inner);
        }
    }
    None
}

fn soap(control: &str, service: &str, action: &str, args: &str, stop: Option<&AtomicBool>) -> io::Result<String> {
    let url = url::Url::parse(control).map_err(|_| bad())?;
    let body = format!(
        "<?xml version=\"1.0\"?>\r\n<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>\
<u:{action} xmlns:u=\"{service}\">{args}</u:{action}></s:Body></s:Envelope>\r\n"
    );
    let action_header = format!("\"{service}#{action}\"");
    let (status, reply) = http(
        &url,
        "POST",
        &[("Content-Type", "text/xml; charset=\"utf-8\""), ("SOAPAction", &action_header)],
        &body,
        stop,
        action == "AddPortMapping",
    )?;
    if status == 200 {
        Ok(reply)
    } else {
        Err(io::Error::other(element(&reply, "errorCode").unwrap_or("").trim().to_owned()))
    }
}

fn remaining(end: Instant) -> io::Result<Duration> {
    end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}

/// One deadline covers connect, write and the entire reply. Only deletion is
/// allowed without a cancellation token and has its own short budget.
fn http(
    url: &url::Url, method: &str, headers: &[(&str, &str)], body: &str,
    stop: Option<&AtomicBool>, creating: bool,
) -> io::Result<(u16, String)> {
    let cancelled = || stop.is_some_and(|s| s.load(Ordering::Acquire));
    if cancelled() {
        return Err(io::ErrorKind::ConnectionAborted.into());
    }
    let budget = if stop.is_some() { HTTP_BUDGET } else { CLEANUP_BUDGET };
    let end = Instant::now().checked_add(budget).ok_or_else(bad)?;
    let ip: Ipv4Addr = url.host_str().and_then(|h| h.parse().ok()).ok_or_else(bad)?;
    if !local_peer(IpAddr::V4(ip)) {
        return Err(bad());
    }
    let address = SocketAddr::from((ip, url.port().unwrap_or(80)));
    let mut stream = TcpStream::connect_timeout(&address, remaining(end)?.min(CLEANUP_BUDGET))?;
    let mut path = url.path().to_owned();
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\n",
        address,
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    let mut pending = request.as_bytes();
    while !pending.is_empty() {
        if cancelled() {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        stream.set_write_timeout(Some(remaining(end)?.min(IO_POLL)))?;
        let sent = stream.write(pending)?;
        if sent == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        pending = pending.get(sent..).ok_or_else(bad)?;
    }
    // A submitted AddPortMapping may already have succeeded. Give its
    // confirmation a short grace period so cancellation can undo the rule.
    let mut end = end;
    let mut reply = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        if cancelled() {
            if !creating {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            end = end.min(Instant::now().checked_add(CLEANUP_BUDGET).ok_or_else(bad)?);
        }
        stream.set_read_timeout(Some(remaining(end)?.min(IO_POLL)))?;
        match stream.read(&mut buffer) {
            Ok(0) => return parse_http(&reply),
            Ok(n) => {
                let start = reply.len().saturating_sub(3);
                reply.extend_from_slice(buffer.get(..n).ok_or_else(bad)?);
                if u64::try_from(reply.len()).map_or(true, |size| size > MAX_HTTP) {
                    return Err(bad());
                }
                // Successful add/delete actions have no output parameters.
                if (creating || stop.is_none())
                    && reply.get(start..).is_some_and(|b| b.windows(4).any(|w| w == b"\r\n\r\n"))
                    && reply.split(|b| *b == b'\n').next()
                        .is_some_and(|l| l.starts_with(b"HTTP/1.1 200 ") || l.starts_with(b"HTTP/1.0 200 "))
                {
                    return Ok((200, String::new()));
                }
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(e),
        }
    }
}

fn parse_http(reply: &[u8]) -> io::Result<(u16, String)> {
    let split = reply.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(bad)?;
    let head = std::str::from_utf8(reply.get(..split).ok_or_else(bad)?).map_err(|_| bad())?;
    let body = reply.get(split.checked_add(4).ok_or_else(bad)?..).ok_or_else(bad)?;
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(bad)?;
    let chunked = lines.any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("transfer-encoding") && value.to_ascii_lowercase().contains("chunked")
        })
    });
    let body = if chunked { dechunk(body).ok_or_else(bad)? } else { body.to_vec() };
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

fn dechunk(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = body.windows(2).position(|w| w == b"\r\n")?;
        let size_text = std::str::from_utf8(body.get(..line_end)?).ok()?;
        // Hexadecimal digits only: `from_str_radix` alone would take a sign.
        // Padding after the size is what some old gateways send; it is let through.
        let digits = size_text.split(';').next()?.trim_end_matches([' ', '\t']);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let size = usize::from_str_radix(digits, 16).ok()?;
        body = body.get(line_end.checked_add(2)?..)?;
        if size == 0 {
            // No trailer fields: the reply ends with the last chunk.
            return (body == b"\r\n").then_some(out);
        }
        out.extend_from_slice(body.get(..size)?);
        if body.get(size..size.checked_add(2)?)? != b"\r\n" {
            return None;
        }
        body = body.get(size.checked_add(2)?..)?;
    }
}

// ---- NAT-PMP --------------------------------------------------------------

/// The default gateway: from the routing table where it can be read, else the
/// usual first address of the local network.
fn gateway(local: Ipv4Addr) -> Option<Ipv4Addr> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if let Ok(table) = std::fs::read_to_string("/proc/net/route") {
        if let Some(found) = route_gateway(&table) {
            return Some(found);
        }
    }
    let [a, b, c, _] = local.octets();
    local.is_private().then_some(Ipv4Addr::new(a, b, c, 1)).filter(|g| *g != local)
}

#[cfg_attr(not(any(target_os = "linux", target_os = "android", test)), allow(dead_code))]
fn route_gateway(table: &str) -> Option<Ipv4Addr> {
    table.lines().skip(1).find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.get(1) != Some(&"00000000") {
            return None;
        }
        let raw = u32::from_str_radix(fields.get(2)?, 16).ok()?;
        let ip = Ipv4Addr::from(raw.to_le_bytes());
        (!ip.is_unspecified() && local_peer(IpAddr::V4(ip))).then_some(ip)
    })
}

fn natpmp_map(gateway: Ipv4Addr, port: u16, external: u16, stop: &AtomicBool) -> Option<(SocketAddrV4, Opened)> {
    if stop.load(Ordering::Acquire) || !local_peer(IpAddr::V4(gateway)) {
        return None;
    }
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((gateway, NATPMP_PORT)).ok()?;
    socket.set_write_timeout(Some(IO_POLL)).ok()?;
    let ip = natpmp_ask(&socket, &[0, 0], 12, stop).and_then(|r| natpmp_address(&r))?;
    let mut request = vec![0, 2, 0, 0];
    request.extend_from_slice(&port.to_be_bytes());
    request.extend_from_slice(&external.to_be_bytes());
    request.extend_from_slice(&LEASE.to_be_bytes());
    let (given, _) = natpmp_ask(&socket, &request, 16, stop).and_then(|r| natpmp_mapping(&r, port))?;
    Some((SocketAddrV4::new(ip, given), Opened::NatPmp { gateway, external: given }))
}

fn natpmp_delete(gateway: Ipv4Addr, port: u16) -> io::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_write_timeout(Some(IO_POLL))?;
    let [hi, lo] = port.to_be_bytes();
    socket.send_to(&[0, 2, 0, 0, hi, lo, 0, 0, 0, 0, 0, 0], (gateway, NATPMP_PORT))?;
    Ok(())
}

fn natpmp_ask(socket: &UdpSocket, request: &[u8], size: usize, stop: &AtomicBool) -> Option<Vec<u8>> {
    let mut wait = Duration::from_millis(250);
    for _ in 0..4 {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        socket.send(request).ok()?;
        let end = Instant::now().checked_add(wait)?;
        let mut reply = vec![0u8; size];
        while let Ok(left) = remaining(end) {
            if stop.load(Ordering::Acquire) && size == 12 {
                return None;
            }
            socket.set_read_timeout(Some(left.min(IO_POLL))).ok()?;
            match socket.recv(&mut reply) {
                Ok(got) if got == size && reply.get(1) == Some(&request.get(1)?.checked_add(128)?) => return Some(reply),
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                _ => break,
            }
            if stop.load(Ordering::Acquire) {
                return None;
            }
        }
        wait = wait.saturating_mul(2);
    }
    None
}

fn natpmp_address(reply: &[u8]) -> Option<Ipv4Addr> {
    let [0, 128, 0, 0, _, _, _, _, a, b, c, d] = *reply else { return None };
    Some(Ipv4Addr::new(a, b, c, d))
}

fn natpmp_mapping(reply: &[u8], port: u16) -> Option<(u16, u32)> {
    let [0, 130, 0, 0, _, _, _, _, i0, i1, e0, e1, l0, l1, l2, l3] = *reply else { return None };
    let internal = u16::from_be_bytes([i0, i1]);
    let external = u16::from_be_bytes([e0, e1]);
    let lease = u32::from_be_bytes([l0, l1, l2, l3]);
    (internal == port && external != 0).then_some((external, lease))
}

/// A port number from 20000 to 59999, or none without randomness.
pub(crate) fn random_port() -> Option<u16> {
    let mut seed = [0u8; 2];
    getrandom::getrandom(&mut seed).ok()?;
    u16::from_le_bytes(seed).checked_rem(40_000)?.checked_add(20_000)
}

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "unexpected router reply")
}

#[cfg(test)]
mod tests {
    use crate::checked::{Checked, TestResult};
    use super::*;
    use std::net::TcpListener;

    fn ip4(text: &str) -> TestResult<Ipv4Addr> {
        text.parse().checked()
    }

    #[test]
    fn only_world_addresses_count_as_public() -> TestResult {
        for ip in ["8.8.8.8", "1.1.1.1", "185.10.20.30"] {
            assert!(public_v4(ip4(ip)?), "{ip}");
        }
        for ip in ["10.0.0.5", "192.168.1.2", "172.16.0.1", "100.64.3.4", "100.127.0.1",
                   "127.0.0.1", "169.254.1.1", "0.0.0.0", "255.255.255.255", "192.0.2.1", "198.18.0.1", "240.0.0.1"] {
            assert!(!public_v4(ip4(ip)?), "{ip}");
        }
        assert!(public_v6("2a01:4f8::1".parse().checked()?));
        for ip in ["2001:db8::1", "fd00::1", "fe80::1", "::1", "2001::1", "2002::1"] {
            assert!(!public_v6(ip.parse().checked()?), "{ip}");
        }
        Ok(())
    }

    #[test]
    fn a_search_reply_gives_its_location() {
        let reply = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=120\r\nlocation: http://192.168.1.1:5000/rootDesc.xml\r\nST: x\r\n\r\n";
        assert_eq!(ssdp_location(reply).as_deref(), Some("http://192.168.1.1:5000/rootDesc.xml"));
        assert_eq!(ssdp_location("NOTIFY * HTTP/1.1\r\nLocation: http://x/\r\n\r\n"), None);
    }

    #[test]
    fn the_ip_connection_service_wins_over_ppp() {
        let xml = "<root><device><serviceList>\
<service><serviceType>urn:schemas-upnp-org:service:Layer3Forwarding:1</serviceType><controlURL>/l3</controlURL></service>\
<service><serviceType>urn:schemas-upnp-org:service:WANPPPConnection:1</serviceType><controlURL>/ppp</controlURL></service>\
<service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:2</serviceType><controlURL>/ctl/IPConn</controlURL></service>\
</serviceList></device></root>";
        assert_eq!(control_url(xml), Some(("/ctl/IPConn".into(), "urn:schemas-upnp-org:service:WANIPConnection:2".into())));
        let ppp_only = "<service><serviceType>urn:schemas-upnp-org:service:WANPPPConnection:1</serviceType><controlURL>/ppp</controlURL></service>";
        assert_eq!(control_url(ppp_only).map(|c| c.0), Some("/ppp".into()));
        assert_eq!(control_url("<root/>"), None);
    }

    #[test]
    fn elements_are_found_with_or_without_a_prefix() {
        assert_eq!(element("<m:NewExternalIPAddress>1.2.3.4</m:NewExternalIPAddress>", "NewExternalIPAddress"), Some("1.2.3.4"));
        assert_eq!(element("<a><errorCode>718</errorCode></a>", "errorCode"), Some("718"));
        assert_eq!(element("<x>NewExternalIPAddress</x>", "NewExternalIPAddress"), None);
    }

    #[test]
    fn chunked_and_plain_replies_are_read() -> TestResult {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
        assert_eq!(parse_http(plain).checked()?, (200, "ok".into()));
        let chunked = b"HTTP/1.1 500 Internal\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nabcd\r\n3;x=y\r\nefg\r\n0\r\n\r\n";
        assert_eq!(parse_http(chunked).checked()?, (500, "abcdefg".into()));
        assert!(parse_http(b"garbage").is_err());
        Ok(())
    }

    #[test]
    fn natpmp_replies_are_checked() {
        assert_eq!(natpmp_address(&[0, 128, 0, 0, 0, 0, 0, 9, 5, 6, 7, 8]), Some(Ipv4Addr::new(5, 6, 7, 8)));
        assert_eq!(natpmp_address(&[0, 128, 0, 3, 0, 0, 0, 9, 5, 6, 7, 8]), None);
        let mut map = vec![0, 130, 0, 0, 0, 0, 0, 1];
        map.extend_from_slice(&3418u16.to_be_bytes());
        map.extend_from_slice(&40000u16.to_be_bytes());
        map.extend_from_slice(&7200u32.to_be_bytes());
        assert_eq!(natpmp_mapping(&map, 3418), Some((40000, 7200)));
        assert_eq!(natpmp_mapping(&map, 3419), None);
    }

    #[test]
    fn the_default_route_names_the_gateway() {
        let table = "Iface\tDestination\tGateway \tFlags\n\
eth0\t0000A8C0\t00000000\t0001\n\
eth0\t00000000\t0101A8C0\t0003\n";
        assert_eq!(route_gateway(table), Some(Ipv4Addr::new(192, 168, 1, 1)));
    }

    #[test]
    fn random_ports_stay_in_their_range() {
        for _ in 0..200 {
            assert!(random_port().is_some_and(|port| (20_000..60_000).contains(&port)));
        }
    }

    #[test]
    fn the_router_is_asked_only_inside_the_local_network() {
        assert!(gateway_service("http://8.8.8.8/desc.xml", Ipv4Addr::new(8, 8, 8, 8), &AtomicBool::new(false)).is_none());
        assert!(gateway_service("https://192.168.1.1/desc.xml", Ipv4Addr::new(192, 168, 1, 1), &AtomicBool::new(false)).is_none());
        // The description must come from the host that answered.
        assert!(gateway_service("http://192.168.1.9/desc.xml", Ipv4Addr::new(192, 168, 1, 1), &AtomicBool::new(false)).is_none());
    }

    fn reply_for(text: &str, taken: u16) -> (u16, String) {
        if text.starts_with("GET") {
            (200, "<root><service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>/ctl</controlURL></service></root>".into())
        } else if text.contains("#AddPortMapping") && text.contains(&format!("<NewExternalPort>{taken}<")) {
            (500, "<s:Fault><detail><UPnPError><errorCode>718</errorCode></UPnPError></detail></s:Fault>".into())
        } else if taken == 725 && text.contains("#AddPortMapping") && !text.contains("<NewLeaseDuration>0<") {
            (500, "<s:Fault><detail><UPnPError><errorCode>725</errorCode></UPnPError></detail></s:Fault>".into())
        } else if text.contains("#AddPortMapping") || text.contains("#DeletePortMapping") {
            (200, "<ok/>".into())
        } else {
            (200, "<u:r><NewExternalIPAddress>203.0.113.7</NewExternalIPAddress></u:r>".into())
        }
    }

    fn whole_request(stream: &mut TcpStream) -> String {
        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
        while let Ok(n) = stream.read(&mut buf) {
            let Some(got) = buf.get(..n).filter(|got| !got.is_empty()) else { break };
            data.extend_from_slice(got);
            let text = String::from_utf8_lossy(&data);
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let length = head.lines().find_map(|l| l.strip_prefix("Content-Length: "))
                    .and_then(|n| n.trim().parse::<usize>().ok()).unwrap_or(0);
                if body.len() >= length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&data).into_owned()
    }

    /// A pretend router on this computer: describes itself, opens a port and
    /// tells its outside address; one port number is "taken".
    fn fake_router(taken: u16) -> TestResult<(String, Arc<Mutex<Vec<String>>>)> {
        fake_responder(move |text| reply_for(text, taken))
    }

    fn fake_responder(
        respond: impl Fn(&str) -> (u16, String) + Send + 'static,
    ) -> TestResult<(String, Arc<Mutex<Vec<String>>>)> {
        let listener = TcpListener::bind("127.0.0.1:0").checked()?;
        listener.set_nonblocking(true).checked()?;
        let port = listener.local_addr().checked()?.port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::downgrade(&seen);
        thread::spawn(move || {
            while log.strong_count() > 0 {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => return,
                };
                let Some(log) = log.upgrade() else { return };
                let _ = stream.set_nonblocking(false);
                let text = whole_request(&mut stream);
                let (status, body) = respond(&text);
                if let Ok(mut log) = log.lock() {
                    log.push(text);
                }
                let reply = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        Ok((format!("http://127.0.0.1:{port}/desc.xml"), seen))
    }

    #[test]
    fn failed_external_address_rolls_back_the_confirmed_permanent_mapping() -> TestResult {
        for reply in [(500, String::new()), (200, "<bad/>".to_owned())] {
            let (control, seen) = fake_responder(move |text| {
                if text.contains("#GetExternalIPAddress") { reply.clone() } else { reply_for(text, 725) }
            })?;
            assert!(upnp_open(&control, "test", Ipv4Addr::LOCALHOST, 3418, &AtomicBool::new(false)).is_none());
            let log = seen.lock().map_err(|_| "router log")?;
            assert_eq!(log.len(), 4);
            assert!(log.get(1).checked()?.contains("<NewLeaseDuration>0<"));
            let delete = log.last().checked()?;
            assert!(delete.contains("#DeletePortMapping"));
            assert!(delete.contains("<NewExternalPort>3418<"));
        }
        Ok(())
    }

    #[test]
    fn cancellation_after_add_only_permits_cleanup() -> TestResult {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let (control, seen) = fake_responder(move |text| {
            if text.contains("#AddPortMapping") {
                cancel.store(true, Ordering::Release);
            }
            reply_for(text, 0)
        })?;
        assert!(upnp_open(&control, "test", Ipv4Addr::LOCALHOST, 3418, &stop).is_none());
        assert!(upnp_open(&control, "test", Ipv4Addr::LOCALHOST, 3418, &stop).is_none());
        let log = seen.lock().map_err(|_| "router log")?;
        assert_eq!(log.len(), 2);
        assert!(log.first().checked()?.contains("#AddPortMapping"));
        assert!(log.last().checked()?.contains("#DeletePortMapping"));
        Ok(())
    }

    #[test]
    fn slowly_arriving_http_data_cannot_extend_the_cleanup_deadline() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").checked()?;
        let url = url::Url::parse(&format!("http://{}/ctl", listener.local_addr().checked()?)).checked()?;
        let thread = thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let _ = whole_request(&mut stream);
            for _ in 0..60 {
                if stream.write_all(b"x").is_err() { break; }
                thread::sleep(Duration::from_millis(50));
            }
        });
        let start = Instant::now();
        let result = http(&url, "POST", &[], "", None, false);
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::TimedOut));
        assert!(start.elapsed() < Duration::from_secs(2));
        thread.join().map_err(|_| "router thread")?;
        Ok(())
    }

    #[test]
    fn a_router_opens_the_port_and_a_taken_number_is_replaced() -> TestResult {
        let (location, seen) = fake_router(3418)?;
        let (control, service) = gateway_service(&location, Ipv4Addr::LOCALHOST, &AtomicBool::new(false)).checked()?;
        assert!(control.ends_with("/ctl"));
        let (external, opened) = upnp_open(&control, &service, Ipv4Addr::new(192, 168, 1, 20), 3418, &AtomicBool::new(false)).checked()?;
        assert_eq!(*external.ip(), Ipv4Addr::new(203, 0, 113, 7));
        assert_ne!(external.port(), 3418);
        assert!(matches!(opened, Opened::Upnp { lease: LEASE, .. }));
        close(&opened, 3418);
        let log = seen.lock().map_err(|_| "router log")?;
        assert!(log.iter().any(|r| r.contains("<NewInternalClient>192.168.1.20<")));
        assert!(log.last().checked()?.contains("#DeletePortMapping"));
        Ok(())
    }

    #[test]
    fn a_permanent_mapping_is_asked_only_of_a_router_that_keeps_no_other() -> TestResult {
        // This router refuses every limited lease with error 725.
        let (location, seen) = fake_router(725)?;
        let (control, service) = gateway_service(&location, Ipv4Addr::LOCALHOST, &AtomicBool::new(false)).checked()?;
        let (_, opened) = upnp_open(&control, &service, Ipv4Addr::new(192, 168, 1, 20), 3418, &AtomicBool::new(false)).checked()?;
        assert!(matches!(opened, Opened::Upnp { lease: 0, .. }));
        // The other router refuses a taken number with 718: no permanent request follows.
        let (location, seen_taken) = fake_router(3418)?;
        let (control, service) = gateway_service(&location, Ipv4Addr::LOCALHOST, &AtomicBool::new(false)).checked()?;
        upnp_open(&control, &service, Ipv4Addr::new(192, 168, 1, 20), 3418, &AtomicBool::new(false)).checked()?;
        assert!(seen.lock().map_err(|_| "router log")?.iter().any(|r| r.contains("<NewLeaseDuration>0<")));
        assert!(!seen_taken.lock().map_err(|_| "router log")?.iter().any(|r| r.contains("<NewLeaseDuration>0<")));
        Ok(())
    }

    // The chunked body of a gateway's reply is read strictly: a size of hexadecimal digits only,
    // CRLF after every chunk, and nothing after `0\r\n\r\n`. No input makes it panic.
    #[test]
    fn chunked_body_is_read_strictly() -> TestResult {
        let filler = "a".repeat(100_000);
        let taken: Vec<(&str, Vec<u8>, Vec<u8>)> = vec![
            ("standard", b"3\r\nabc\r\n0\r\n\r\n".to_vec(), b"abc".to_vec()),
            ("two chunks", b"4\r\nabcd\r\n3\r\nefg\r\n0\r\n\r\n".to_vec(), b"abcdefg".to_vec()),
            ("extension", b"3;name=value\r\nabc\r\n0;last\r\n\r\n".to_vec(), b"abc".to_vec()),
            ("padding after the size", b"3 \r\nabc\r\n0\r\n\r\n".to_vec(), b"abc".to_vec()),
            ("padding before the extension", b"3 ;x=y\r\nabc\r\n0\r\n\r\n".to_vec(), b"abc".to_vec()),
            ("upper and lower hexadecimal", b"A\r\n0123456789\r\na\r\n0123456789\r\n0\r\n\r\n".to_vec(), b"01234567890123456789".to_vec()),
            ("leading zeros", b"0003\r\nabc\r\n000\r\n\r\n".to_vec(), b"abc".to_vec()),
            ("empty body", b"0\r\n\r\n".to_vec(), Vec::new()),
            ("chunk holding CRLF", b"5\r\na\r\nbc\r\n0\r\n\r\n".to_vec(), b"a\r\nbc".to_vec()),
            ("large chunk", format!("186a0\r\n{filler}\r\n0\r\n\r\n").into_bytes(), filler.clone().into_bytes()),
        ];
        for (name, input, body) in &taken {
            assert_eq!(dechunk(input).as_ref(), Some(body), "{name}");
        }
        let refused: Vec<(&str, Vec<u8>)> = vec![
            ("plus sign", b"+3\r\nabc\r\n0\r\n\r\n".to_vec()),
            ("plus sign, two digits", [b"+1f\r\n".as_slice(), &[b'z'; 31], b"\r\n0\r\n\r\n"].concat()),
            ("0x prefix", b"0x3\r\nabc\r\n0\r\n\r\n".to_vec()),
            ("minus sign", b"-3\r\nabc\r\n0\r\n\r\n".to_vec()),
            ("spaces around the size", b"  3  \r\nabc\r\n0\r\n\r\n".to_vec()),
            ("space before the size", b" 3\r\nabc\r\n0\r\n\r\n".to_vec()),
            ("tabs around the size", b"\t3\t\r\nabc\r\n0\r\n\r\n".to_vec()),
            ("plus sign in the last chunk", b"3\r\nabc\r\n+0\r\n\r\n".to_vec()),
            ("empty size line", b"\r\nabc\r\n0\r\n\r\n".to_vec()),
            ("extension without a size", b";x=y\r\nabc\r\n0\r\n\r\n".to_vec()),
            ("size of usize::MAX", format!("{:x}\r\nabc\r\n0\r\n\r\n", usize::MAX).into_bytes()),
            ("size of usize::MAX - 1", format!("{:x}\r\nabc\r\n0\r\n\r\n", usize::MAX - 1).into_bytes()),
            ("size over usize", b"100000000000000000000\r\nabc\r\n0\r\n\r\n".to_vec()),
            ("size larger than the body", b"ff\r\nabc\r\n0\r\n\r\n".to_vec()),
            ("two other bytes after a chunk", b"3\r\nabcXX0\r\n\r\n".to_vec()),
            ("next size glued to a chunk", b"3\r\nabc0\r\n\r\n".to_vec()),
            ("LF CR after a chunk", b"3\r\nabc\n\r0\r\n\r\n".to_vec()),
            ("chunk is the last bytes", b"3\r\nabc".to_vec()),
            ("chunk then one byte", b"3\r\nabcX".to_vec()),
            ("no last chunk", b"3\r\nabc\r\n".to_vec()),
            ("last chunk without the final CRLF", b"3\r\nabc\r\n0\r\n".to_vec()),
            ("last chunk with half of the final CRLF", b"3\r\nabc\r\n0\r\n\r".to_vec()),
            ("bytes after the last chunk", b"3\r\nabc\r\n0\r\n\r\nTRAILING GARBAGE".to_vec()),
            ("a trailer field", b"3\r\nabc\r\n0\r\nX-Trailer: 1\r\n\r\n".to_vec()),
            ("a second body after the last chunk", b"3\r\nabc\r\n0\r\n\r\n3\r\nxyz\r\n0\r\n\r\n".to_vec()),
            ("bare LF", b"3\nabc\n0\n\n".to_vec()),
            ("empty", Vec::new()),
            ("size that is not UTF-8", vec![0xff, b'\r', b'\n']),
        ];
        for (name, input) in &refused {
            let outcome = std::panic::catch_unwind(|| dechunk(input)).map_err(|_| format!("panic: {name}"))?;
            assert_eq!(outcome, None, "{name}");
        }
        // through the caller: the reply as read from the socket
        let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        assert_eq!(parse_http(&[head.clone(), b"3\r\nabc\r\n0\r\n\r\n".to_vec()].concat()).checked()?, (200, "abc".into()));
        for body in [b"+3\r\nabc\r\n0\r\n\r\n".to_vec(), b"3\r\nabcXX0\r\n\r\n".to_vec(), b"3\r\nabc\r\n".to_vec(),
            b"3\r\nabc\r\n0\r\n\r\nmore".to_vec()] {
            assert_eq!(parse_http(&[head.clone(), body].concat()).map_err(|e| e.kind()), Err(io::ErrorKind::InvalidData));
        }
        Ok(())
    }
}
