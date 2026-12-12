//! 0.5.3B: `nip05 <name> <state> <bridges-file> <seconds>`: the key a Nostr
//! name (NIP-05, as Goblin's) stands for, asked of its service through a Tor
//! of its own (through the bridges in the file, when it names any).
//! Standard output: `key=<hex>`, then `relay=<wss://…>` lines. Exit 0 when a
//! key came; else the reason on standard error.
use fly_chain_tips::nip05::{self, Name, Nip05Error};
use std::io::Read;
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
    let tor = fly_chain_tor::Tor::start_through(state, boot.min(Duration::from_secs(280)), &chosen, &fly_chain_tor::own_program())
        .map_err(|_| Nip05Error::Connect)?;
    let left = deadline.checked_duration_since(Instant::now()).ok_or(Nip05Error::Late)?;
    let socket = tor.stream(&name.domain, 443, left.min(Duration::from_secs(60))).map_err(|_| Nip05Error::Connect)?;
    nip05::lookup(socket, &name, deadline)
}

pub(crate) fn run(args: &[String]) -> std::process::ExitCode {
    let [_, name, state, bridges, secs] = args else { return std::process::ExitCode::from(2) };
    let Some(within) = secs.parse::<u64>().ok().filter(|s| (10..=600).contains(s)).map(Duration::from_secs) else {
        return std::process::ExitCode::from(2);
    };
    // The wallet uses stdin so a contact's name never appears on a command line.
    let mut input = String::new();
    let name = if name == "-" {
        if std::io::stdin().take(321).read_to_string(&mut input).is_err() || input.len() > 320 {
            return std::process::ExitCode::from(2);
        }
        input.as_str()
    } else { name.as_str() };
    match ask(name, state.as_ref(), bridges.as_ref(), within) {
        Ok(found) => {
            println!("key={}", found.key);
            for relay in &found.relays {
                println!("relay={relay}");
            }
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
