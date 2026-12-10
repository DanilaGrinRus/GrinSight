//! Account-independent version lookup. Tor resolves the fixed GitHub name.
use fly_chain_tips::{ask::release::HOST, Asker};
use fly_chain_tor::{own_program, Tor, TorBridges};
use std::{
    fs::File,
    io::{ErrorKind, Read},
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
