//! `moat-bridges` asks the Tor Project which ways to Tor work where the user
//! is, and prints them with their bridges for the window.
//!
//! `moat-bridges cdn <state> <seconds>`: through the domain-fronted CDN,
//! by the meek transport of the bridge program next to this one; the
//! provider sees a CDN, not the service; if that fails, a public copy of the
//! list (ADR-085). `moat-bridges tor <state>
//! <bridges> <seconds> [country]`: through a Tor that works with the given
//! bridges; there the service sees a Tor exit, so the country found the
//! first way is named.
use fly_chain_tips::moat::{self, Bridges, MoatError};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The bridge program in managed mode with only the meek transport; its
/// SOCKS port on this computer.
struct Meek {
    child: Child,
    at: SocketAddr,
}

impl Drop for Meek {
    fn drop(&mut self) {
        // stdin closed is the program's sign to end; killed as well
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_meek(state: &Path, deadline: Instant) -> Option<Meek> {
    let program = fly_chain_tor::own_program();
    if !program.is_file() {
        return None;
    }
    let pt_state = state.join("moat-pt");
    std::fs::create_dir_all(&pt_state).ok()?;
    let mut command = Command::new(&program);
    command
        .env("TOR_PT_MANAGED_TRANSPORT_VER", "1")
        .env("TOR_PT_CLIENT_TRANSPORTS", "meek_lite")
        .env("TOR_PT_STATE_LOCATION", &pt_state)
        .env("TOR_PT_EXIT_ON_STDIN_CLOSE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let (send, got) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok).take(32) {
            let done = line.starts_with("CMETHODS DONE") || line.starts_with("CMETHOD-ERROR") || line.starts_with("ENV-ERROR");
            if send.send(line).is_err() || done {
                break;
            }
        }
    });
    let mut at = None;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok(line) = got.recv_timeout(left) else { break };
        // CMETHOD meek_lite socks5 127.0.0.1:PORT
        let words: Vec<&str> = line.split_whitespace().collect();
        if let ["CMETHOD", "meek_lite", "socks5", address] = words.as_slice() {
            at = address.parse::<SocketAddr>().ok().filter(|a| a.ip() == std::net::IpAddr::from(Ipv4Addr::LOCALHOST));
        }
        if line.starts_with("CMETHODS DONE") || line.starts_with("CMETHOD-ERROR") || line.starts_with("ENV-ERROR") {
            break;
        }
    }
    match at {
        Some(at) => Some(Meek { child, at }),
        None => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

/// The meek arguments as SOCKS5 credentials (pt-spec): `url=…;front=…`.
fn credentials(front: &str) -> Vec<u8> {
    format!("url={};front={front}", moat::REFLECTOR).into_bytes()
}

/// A stream to the service through the meek SOCKS port and `front`.
fn through_meek(meek: &Meek, front: &str, within: Duration) -> Option<TcpStream> {
    let mut socket = TcpStream::connect_timeout(&meek.at, within).ok()?;
    socket.set_read_timeout(Some(within)).ok()?;
    socket.set_write_timeout(Some(within)).ok()?;
    // greeting: username and password only
    socket.write_all(&[5, 1, 2]).ok()?;
    let mut reply = [0u8; 2];
    socket.read_exact(&mut reply).ok()?;
    if reply != [5, 2] {
        return None;
    }
    let args = credentials(front);
    // the arguments in the username; a password of one NUL when they fit
    let (user, pass) = if args.len() <= 255 { (args.as_slice(), &[0u8][..]) } else { args.split_at(255) };
    let mut auth = vec![1u8, u8::try_from(user.len()).ok()?];
    auth.extend_from_slice(user);
    auth.push(u8::try_from(pass.len()).ok()?);
    auth.extend_from_slice(pass);
    socket.write_all(&auth).ok()?;
    socket.read_exact(&mut reply).ok()?;
    if reply != [1, 0] {
        return None;
    }
    let host = moat::HOST.as_bytes();
    let mut connect = vec![5u8, 1, 0, 3, u8::try_from(host.len()).ok()?];
    connect.extend_from_slice(host);
    connect.extend_from_slice(&443u16.to_be_bytes());
    socket.write_all(&connect).ok()?;
    let mut head = [0u8; 4];
    socket.read_exact(&mut head).ok()?;
    if head[1] != 0 {
        return None;
    }
    let rest = match head[3] {
        1 => 4 + 2,
        4 => 16 + 2,
        3 => {
            let mut len = [0u8; 1];
            socket.read_exact(&mut len).ok()?;
            usize::from(len[0]) + 2
        }
        _ => return None,
    };
    let mut skip = vec![0u8; rest];
    socket.read_exact(&mut skip).ok()?;
    Some(socket)
}

fn by_cdn(state: &Path, within: Duration) -> Result<Bridges, MoatError> {
    let deadline = Instant::now().checked_add(within).ok_or(MoatError::Late)?;
    let start_within = Instant::now().checked_add(Duration::from_secs(20)).ok_or(MoatError::Late)?.min(deadline);
    let meek = start_meek(state, start_within).ok_or(MoatError::Connect)?;
    let mut last = MoatError::Connect;
    for (tried, front) in moat::FRONTS.into_iter().enumerate() {
        // One that never answers leaves the others their share of the time.
        let left = deadline.checked_duration_since(Instant::now()).ok_or(MoatError::Late)?;
        let fronts = u32::try_from(moat::FRONTS.len().saturating_sub(tried)).unwrap_or(1).max(1);
        let left = left.checked_div(fronts).unwrap_or(left);
        let own = Instant::now().checked_add(left).unwrap_or(deadline).min(deadline);
        let Some(socket) = through_meek(&meek, front, left) else { continue };
        let again = || through_meek(&meek, front, own.checked_duration_since(Instant::now()).unwrap_or_default());
        match moat::ask(socket, None, again, left) {
            Ok(bridges) => return Ok(bridges),
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// The public list from the first copy that gives it.
fn by_copies(within: Duration) -> Result<Bridges, MoatError> {
    in_turn(moat::COPIES, within, by_copy)
}

/// Asks the places one after another. One that never answers leaves the
/// others their share of the time.
fn in_turn<P: Copy>(places: &[P], within: Duration, ask: impl Fn(P, Duration) -> Result<Bridges, MoatError>) -> Result<Bridges, MoatError> {
    let deadline = Instant::now().checked_add(within).ok_or(MoatError::Late)?;
    let mut last = MoatError::Connect;
    for (tried, place) in places.iter().enumerate() {
        let left = deadline.checked_duration_since(Instant::now()).ok_or(MoatError::Late)?;
        let share = u32::try_from(places.len().saturating_sub(tried)).unwrap_or(1).max(1);
        match ask(*place, left.checked_div(share).unwrap_or(left)) {
            Ok(bridges) => return Ok(bridges),
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// One copy, reached as any web page is. The name is looked up aside: a
/// silent name server must not take the time of the other copies.
fn by_copy(copy: moat::Copy, within: Duration) -> Result<Bridges, MoatError> {
    use std::net::ToSocketAddrs;
    let deadline = Instant::now().checked_add(within).ok_or(MoatError::Late)?;
    let left = || deadline.checked_duration_since(Instant::now()).ok_or(MoatError::Late);
    let (send, found) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send((copy.host, 443).to_socket_addrs().map(|all| all.take(2).collect::<Vec<_>>()));
    });
    let addresses = found.recv_timeout(within).map_err(|_| MoatError::Late)?.map_err(|_| MoatError::Connect)?;
    let mut last = MoatError::Connect;
    for address in addresses {
        let Ok(socket) = TcpStream::connect_timeout(&address, left()?.min(Duration::from_secs(4))) else { continue };
        match moat::from_copy(copy, socket, left()?) {
            Ok(bridges) => return Ok(bridges),
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// Without Tor: the service through the CDN, and only when that failed the
/// public list, which is said with it. The reason told is the service's.
fn without_tor(state: &Path, within: Duration) -> Result<(Bridges, bool), MoatError> {
    let copies = Duration::from_secs(40).min(within.checked_div(3).unwrap_or_default());
    either(|| by_cdn(state, within.saturating_sub(copies)), || by_copies(copies))
}

fn either(service: impl FnOnce() -> Result<Bridges, MoatError>, site: impl FnOnce() -> Result<Bridges, MoatError>) -> Result<(Bridges, bool), MoatError> {
    service().map(|bridges| (bridges, false)).or_else(|why| site().map(|bridges| (bridges, true)).map_err(|_| why))
}

fn by_tor(state: &Path, bridges_file: &Path, country: Option<&str>, within: Duration) -> Result<Bridges, MoatError> {
    let deadline = Instant::now().checked_add(within).ok_or(MoatError::Late)?;
    let mut text = String::new();
    std::fs::File::open(bridges_file).and_then(|f| f.take(60_001).read_to_string(&mut text)).map_err(|_| MoatError::Connect)?;
    let chosen = fly_chain_tor::TorBridges::parse(&text).map_err(|_| MoatError::Connect)?;
    let boot = deadline.checked_duration_since(Instant::now()).ok_or(MoatError::Late)?;
    let tor = fly_chain_tor::Tor::start_through(state, boot.min(Duration::from_secs(280)), &chosen, &fly_chain_tor::own_program())
        .map_err(|_| MoatError::Connect)?;
    let open = || {
        let left = deadline.checked_duration_since(Instant::now())?;
        tor.stream(moat::HOST, 443, left.min(Duration::from_secs(60))).ok()
    };
    let socket = open().ok_or(MoatError::Connect)?;
    let left = deadline.checked_duration_since(Instant::now()).ok_or(MoatError::Late)?;
    moat::ask(socket, country, open, left)
}

/// What the window reads: `source=site` for the public list, `country=xx` when the service said it, then for every way, the best
/// first, `way=<kind>` and its bridges, one a line.
fn printed(bridges: &Bridges, site: bool) -> String {
    let mut text = String::from(if site { "source=site\n" } else { "" });
    if let Some(country) = &bridges.country {
        text.push_str(&format!("country={country}\n"));
    }
    for way in &bridges.ways {
        text.push_str(&format!("way={}\n", way.kind));
        for line in &way.lines {
            text.push_str(line);
            text.push('\n');
        }
    }
    text
}

/// `moat-bridges …`: see [`printed`]. Exit 0 with at least one bridge.
pub(crate) fn run(args: &[String]) -> std::process::ExitCode {
    let seconds = |text: &str| text.parse::<u64>().ok().filter(|s| (10..=600).contains(s)).map(Duration::from_secs);
    let got = match args {
        [_, way, state, secs] if way == "cdn" => match seconds(secs) {
            Some(within) => without_tor(state.as_ref(), within),
            None => return std::process::ExitCode::from(2),
        },
        [_, way, state, bridges, secs, rest @ ..] if way == "tor" && rest.len() <= 1 => match seconds(secs) {
            Some(within) => by_tor(state.as_ref(), bridges.as_ref(), rest.first().map(String::as_str), within).map(|bridges| (bridges, false)),
            None => return std::process::ExitCode::from(2),
        },
        _ => return std::process::ExitCode::from(2),
    };
    match got {
        Ok((bridges, site)) if !bridges.ways.is_empty() => {
            print!("{}", printed(&bridges, site));
            std::process::ExitCode::SUCCESS
        }
        Ok(_) => {
            eprintln!("{}", MoatError::None);
            std::process::ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_meek_arguments_fit_in_the_socks_username() {
        for front in moat::FRONTS {
            let args = credentials(front);
            assert!(args.len() <= 255);
            let text = String::from_utf8(args).unwrap_or_default();
            assert!(text.starts_with("url=https://") && text.ends_with(&format!(";front={front}")));
        }
    }

    #[test]
    fn the_copies_are_asked_in_turn_and_a_silent_one_leaves_time() {
        let list = || Bridges { ways: vec![moat::Way { kind: "obfs4", lines: vec!["obfs4 192.0.2.1:443 B".into()] }], country: None };
        let asked = std::cell::RefCell::new(Vec::new());
        let got = in_turn(&[1, 2, 3, 4], Duration::from_secs(40), |place, share| {
            asked.borrow_mut().push((place, share.as_secs().saturating_add(1)));
            if place == 3 { Ok(list()) } else { Err(MoatError::Connect) }
        });
        assert_eq!(got, Ok(list()));
        // the time is shared by those still to be asked
        assert_eq!(*asked.borrow(), [(1, 10), (2, 14), (3, 20)]);
        assert_eq!(in_turn(&[1, 2], Duration::from_secs(9), |place, _| Err(if place == 1 { MoatError::Late } else { MoatError::Answer })), Err(MoatError::Answer));
    }

    /// The copies as they are on the network, once the branch is published.
    #[test]
    #[ignore = "asks GitHub and jsDelivr"]
    fn every_copy_gives_the_list() {
        for copy in moat::COPIES {
            assert!(by_copy(*copy, Duration::from_secs(20)).is_ok_and(|list| !list.ways.is_empty()), "{}", copy.host);
        }
    }

    #[test]
    fn the_ways_are_printed_in_their_order() {
        let way = |kind, line: &str| moat::Way { kind, lines: vec![line.to_owned()] };
        let bridges = Bridges { ways: vec![way("snowflake", "snowflake 192.0.2.3:80 A"), way("obfs4", "obfs4 192.0.2.1:443 B")], country: Some("by".into()) };
        assert_eq!(printed(&bridges, false), "country=by\nway=snowflake\nsnowflake 192.0.2.3:80 A\nway=obfs4\nobfs4 192.0.2.1:443 B\n");
    }

    #[test]
    fn the_site_is_asked_only_when_the_service_failed_and_does_not_hide_why() {
        let bridges = || Bridges { ways: vec![moat::Way { kind: "obfs4", lines: vec!["obfs4 192.0.2.1:443 B".into()] }], country: None };
        let asked = std::cell::Cell::new(0);
        let site = |answer: Result<Bridges, MoatError>| { asked.set(asked.get() + 1); answer };
        assert_eq!(either(|| Ok(bridges()), || site(Err(MoatError::Late))), Ok((bridges(), false)));
        assert_eq!(asked.get(), 0);
        assert_eq!(either(|| Err(MoatError::Connect), || site(Ok(bridges()))), Ok((bridges(), true)));
        assert_eq!(either(|| Err(MoatError::Late), || site(Err(MoatError::Connect))), Err(MoatError::Late));
        assert_eq!(asked.get(), 2);
    }
}
