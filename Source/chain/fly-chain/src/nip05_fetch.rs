//! `nip05 <name> <state> <bridges-file> <seconds>` resolves a Nostr name
//! through a dedicated Tor client using the configured bridges.
//! Print `key=<hex>` followed by `relay=<wss://…>` lines on success.
//! Report failures on standard error.
use fly_chain_tips::nip05::{self, Name, Nip05Error};
use fly_paycore_chain_pipe::HelperStop;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

fn ask(text: &str, state: &Path, bridges_file: &Path, within: Duration) -> Result<nip05::Found, Nip05Error> {
    let name = Name::parse(text)?;
    let deadline = Instant::now().checked_add(within).ok_or(Nip05Error::Late)?;
    let mut bridges = String::new();
    if bridges_file.as_os_str() != "-" {
        std::fs::File::open(bridges_file).and_then(|f| f.take(60_001).read_to_string(&mut bridges)).map_err(|_| Nip05Error::Connect)?;
    }
    let chosen = if bridges.trim().is_empty() { fly_chain_tor::TorBridges::none() }
        else { fly_chain_tor::TorBridges::parse(&bridges).map_err(|_| Nip05Error::Connect)? };
    let boot = deadline.checked_duration_since(Instant::now()).ok_or(Nip05Error::Late)?;
    let tor = fly_chain_tor::Tor::start_through_cancellable(
        state, boot.min(Duration::from_secs(280)), &chosen, &fly_chain_tor::own_program(), HelperStop::callback(),
    )
        .map_err(|_| Nip05Error::Connect)?;
    let left = deadline.checked_duration_since(Instant::now()).ok_or(Nip05Error::Late)?;
    let socket = tor.stream_cancellable(&name.domain, 443, left.min(Duration::from_secs(60)), HelperStop::callback())
        .map_err(|_| Nip05Error::Connect)?;
    let socket = HelperStop::watch(socket).map_err(|_| Nip05Error::Connect)?;
    nip05::lookup(socket, &name, deadline)
}

/// Resolve one NIP-05 name through Tor and write the key and relay hints to the caller.
pub fn run(args: &[String], source: impl Read, mut output: impl Write) -> u8 {
    let [_, name, state, bridges, secs] = args else { return 2 };
    let Some(within) = secs.parse::<u64>().ok().filter(|s| (10..=600).contains(s)).map(Duration::from_secs) else {
        return 2;
    };
    // The wallet uses stdin so a contact's name never appears on a command line.
    let mut input = String::new();
    let name = if name == "-" {
        if source.take(321).read_to_string(&mut input).is_err() || input.len() > 320 {
            return 2;
        }
        input.as_str()
    } else { name.as_str() };
    match ask(name, state.as_ref(), bridges.as_ref(), within) {
        Ok(found) => {
            if writeln!(output, "key={}", found.key).is_err() { return 1; }
            for relay in &found.relays {
                if writeln!(output, "relay={relay}").is_err() { return 1; }
            }
            if output.flush().is_ok() { 0 } else { 1 }
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}
