//! `moat-webtunnel` fetches WebTunnel bridges from the Tor Project and
//! prints one bridge per line for the UI.
//!
//! `moat-webtunnel cdn <state> <seconds>`: through the domain-fronted CDN,
//! by the meek transport of the bridge program next to this one; the
//! provider sees a CDN, not the service. `moat-webtunnel tor <state>
//! <bridges> <seconds> [country]`: through a Tor that works with the given
//! bridges; there the service sees a Tor exit, so the country found the
//! first way is named.
use fly_chain_tips::moat::{self, Bridges, MoatError};
use fly_paycore_chain_pipe::HelperStop;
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
    if HelperStop::stopped() { return None; }
    let mut socket = HelperStop::watch(TcpStream::connect_timeout(&meek.at, within).ok()?).ok()?;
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
        if HelperStop::stopped() { return Err(MoatError::Late); }
        let left = deadline.checked_duration_since(Instant::now()).ok_or(MoatError::Late)?;
        let fronts = u32::try_from(moat::FRONTS.len().saturating_sub(tried)).unwrap_or(1).max(1);
        let left = left.checked_div(fronts).unwrap_or(left);
        let own = Instant::now().checked_add(left).unwrap_or(deadline).min(deadline);
        let Some(socket) = through_meek(&meek, front, left) else { continue };
        let again = || through_meek(&meek, front, own.checked_duration_since(Instant::now()).unwrap_or_default());
        match moat::webtunnel(socket, None, again, left) {
            Ok(bridges) => return Ok(bridges),
            Err(error) => last = error,
        }
    }
    Err(last)
}

fn by_tor(state: &Path, bridges_file: &Path, country: Option<&str>, within: Duration) -> Result<Bridges, MoatError> {
    let deadline = Instant::now().checked_add(within).ok_or(MoatError::Late)?;
    let mut text = String::new();
    std::fs::File::open(bridges_file).and_then(|f| f.take(60_001).read_to_string(&mut text)).map_err(|_| MoatError::Connect)?;
    let chosen = fly_chain_tor::TorBridges::parse(&text).map_err(|_| MoatError::Connect)?;
    let boot = deadline.checked_duration_since(Instant::now()).ok_or(MoatError::Late)?;
    let tor = fly_chain_tor::Tor::start_through_cancellable(
        state, boot.min(Duration::from_secs(280)), &chosen, &fly_chain_tor::own_program(), HelperStop::callback(),
    )
        .map_err(|_| MoatError::Connect)?;
    let open = || {
        let left = deadline.checked_duration_since(Instant::now())?;
        let socket = tor.stream_cancellable(moat::HOST, 443, left.min(Duration::from_secs(60)), HelperStop::callback()).ok()?;
        HelperStop::watch(socket).ok()
    };
    let socket = open().ok_or(MoatError::Connect)?;
    let left = deadline.checked_duration_since(Instant::now()).ok_or(MoatError::Late)?;
    moat::webtunnel(socket, country, open, left)
}

/// `moat-webtunnel …`: the lines on standard output, then `country=xx` when
/// the service said it. Exit 0 with at least one line.
pub fn run(args: &[String]) -> std::process::ExitCode {
    std::process::ExitCode::from(run_to(args, &mut std::io::stdout().lock()))
}

/// [`run`] writing to `out`; its exit code. Also run inside the
/// wallet's program, where no program may start another (iOS).
pub fn run_to(args: &[String], out: &mut dyn Write) -> u8 {
    let seconds = |text: &str| text.parse::<u64>().ok().filter(|s| (10..=600).contains(s)).map(Duration::from_secs);
    let got = match args {
        [_, way, state, secs] if way == "cdn" => match seconds(secs) {
            Some(within) => by_cdn(state.as_ref(), within),
            None => return 2,
        },
        [_, way, state, bridges, secs, rest @ ..] if way == "tor" && rest.len() <= 1 => match seconds(secs) {
            Some(within) => by_tor(state.as_ref(), bridges.as_ref(), rest.first().map(String::as_str), within),
            None => return 2,
        },
        _ => return 2,
    };
    match got {
        Ok(bridges) if !bridges.lines.is_empty() => {
            for line in &bridges.lines {
                if writeln!(out, "{line}").is_err() {
                    return 1;
                }
            }
            if let Some(country) = bridges.country {
                if writeln!(out, "country={country}").is_err() {
                    return 1;
                }
            }
            if out.flush().is_err() {
                return 1;
            }
            0
        }
        Ok(_) => {
            eprintln!("{}", MoatError::None);
            1
        }
        Err(error) => {
            eprintln!("{error}");
            1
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
}
