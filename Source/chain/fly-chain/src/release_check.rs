//! Account-independent version lookup. Through Tor the fixed GitHub name is
//! resolved by Tor; on the direct route by this computer, public addresses only.
use fly_chain_tips::{ask::release::HOST, Asker};
use fly_chain_tor::{own_program, Tor, TorBridges};
use std::{
    fs::File,
    io::{ErrorKind, Read},
    net::ToSocketAddrs,
    path::Path,
    time::Duration,
};

pub(super) mod update;

fn read_bridges(bridges_file: &Path) -> Option<TorBridges> {
    let mut bridges = String::new();
    match File::open(bridges_file) {
        Ok(file) => {
            file.take(60_001).read_to_string(&mut bridges).ok()?;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    TorBridges::parse(&bridges).ok()
}

pub(super) fn latest(state: &Path, bridges_file: &Path) -> Option<String> {
    let chosen = read_bridges(bridges_file)?;
    let tor = Tor::start_through(state, Duration::from_secs(75), &chosen, &own_program()).ok()?;
    // 0.5.3: a stream paired to this process, not a listener another
    // program on this computer could reach first
    let stream = tor.stream(HOST, 443, Duration::from_secs(15)).ok()?;
    Asker::new()
        .ok()?
        .latest_release_on(stream, Duration::from_secs(12))
        .ok()
}

/// The words after the command: `<state> <bridges>` asks through Tor, a
/// fourth word that is exactly `direct` asks without it. Anything else is
/// refused, so a mistyped word never turns a Tor request into a direct one.
pub(super) fn chosen_route(args: &[String]) -> Option<(&str, &str, bool)> {
    match args {
        [_, state, bridges] => Some((state, bridges, false)),
        [_, state, bridges, word] if word == "direct" => Some((state, bridges, true)),
        _ => None,
    }
}

/// The same question for a user who chose the direct connection: no Tor is
/// started, and GitHub sees this computer's address.
pub(super) fn latest_direct() -> Option<String> {
    let addresses: Vec<_> = (HOST, 443)
        .to_socket_addrs()
        .ok()?
        .filter(|address| fly_chain_tor::public(address.ip()))
        .collect();
    Asker::new()
        .ok()?
        .latest_release_at(&addresses, Duration::from_secs(12))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::chosen_route;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn only_the_exact_word_asks_directly() {
        let tor = words(&["latest-stable-release", "state", "bridges"]);
        assert_eq!(chosen_route(&tor), Some(("state", "bridges", false)));
        let direct = words(&["latest-stable-release", "state", "bridges", "direct"]);
        assert_eq!(chosen_route(&direct), Some(("state", "bridges", true)));
        for other in ["Direct", "direct ", "tor", ""] {
            let odd = words(&["latest-stable-release", "state", "bridges", other]);
            assert_eq!(chosen_route(&odd), None);
        }
        assert_eq!(chosen_route(&words(&["latest-stable-release", "state"])), None);
        let long = words(&["latest-stable-release", "state", "bridges", "direct", "x"]);
        assert_eq!(chosen_route(&long), None);
    }
}
