//! The transport process of GrinSight.
//!
//! Started by the wallet's process for Tor, or with an explicit launch
//! grant for a non-Tor route. It reads one start-up message from stdin (the profile's
//! transport identity, contacts, relay and data directory), brings up Tor,
//! and then answers the calls of the `Mailbox` port until its input is
//! closed. It holds no wallet key and takes no part in deciding payments.
//!
//! Standard output carries the protocol and nothing else; nothing is logged.
#![forbid(unsafe_code)]

use fly_mailbox_nostr::{from_config, relays_of, Connecting, Connector, SharedNote, TOR_CONNECT, DIRECT_CONNECT};
use fly_nostr::nostr::contact_session::{ContactSession, SessionError};
use ::nostr::prelude::{Keys, PublicKey};
use fly_paycore_mailbox_pipe::{serve, Config};
use std::net::SocketAddr;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

#[path = "fly-mailbox/probe.rs"]
mod probe;

#[derive(Clone)]
enum Route {
    Tor(fly_tor::SharedTor),
    Direct,
    Socks5(SocketAddr),
}
struct RelayConnector {
    route: Route,
    relays: Vec<String>,
}
impl Connector for RelayConnector {
    fn relays(&self) -> usize { self.relays.len() }
    fn timeout(&self) -> Duration {
        match self.route { Route::Tor(_) => TOR_CONNECT, _ => DIRECT_CONNECT }
    }
    fn name(&self, relay: usize) -> String {
        format!("relay {}", relay.saturating_add(1))
    }
    fn connect(&mut self, keys: &Keys, contact: PublicKey, index: usize, note: SharedNote) -> Connecting {
        let Some(url) = self.relays.get(index).cloned() else {
            return Box::pin(async { Err(SessionError::InvalidInput) });
        };
        let (route, timeout, keys) = (self.route.clone(), self.timeout(), keys.clone());
        Box::pin(async move {
            match route {
                Route::Tor(tor) => ContactSession::connect_noted(tor, keys, contact, &url, timeout, &note).await,
                Route::Direct => ContactSession::connect_direct_chat(keys, contact, &url, timeout, &note).await,
                Route::Socks5(proxy) => ContactSession::connect_proxy_chat(keys, contact, &url, timeout, &note, proxy).await,
            }
        })
    }
}

fn serve_mailbox(without_tor_granted: bool) -> ExitCode {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let outcome = serve(&mut stdin.lock(), &mut stdout.lock(), |config: Config| {
        let without_tor = config.direct_chat || !config.socks_proxy.is_empty();
        if without_tor != without_tor_granted || (config.payments_without_tor && !without_tor) {
            return Err("the transport route does not match the wallet's launch grant".to_string());
        }
        let start = Duration::from_secs(u64::from(config.start_timeout_secs));
        let relays = relays_of(&config)?;
        let tor_root = Path::new(&config.data_dir).to_path_buf();
        from_config(&config, |rt| {
            let route = match (config.direct_chat, config.socks_proxy.as_str()) {
                (true, "") => Route::Direct,
                (true, _) => return Err("ambiguous messenger route".to_string()),
                (false, "") => {
                    let tor = rt.block_on(fly_tor::SharedTor::bootstrap_through(&tor_root, start, &config.tor_bridges))
                        .map_err(|e| match e {
                            fly_tor::TorError::Bridges => "the Tor bridges cannot be used".to_string(),
                            _ => "Tor did not come up".to_string(),
                        })?;
                    Route::Tor(tor)
                }
                (false, addr) => Route::Socks5(addr.parse::<SocketAddr>()
                    .ok().filter(|a| a.port() != 0 && !a.ip().is_unspecified()).ok_or("invalid SOCKS5 proxy")?),
            };
            Ok(RelayConnector { route, relays })
        }).map(|mailbox| mailbox.defer_first_reply())
    });
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(2),
    }
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => serve_mailbox(false),
        [mode] if mode == "serve-without-tor" => serve_mailbox(true),
        [mode, scratch, bridge_file, seconds] if mode == "measure-tor-relays" || mode == "measure-direct-relays" =>
            probe::measure(Path::new(scratch), Path::new(bridge_file), seconds, mode == "measure-direct-relays"),
        [mode, scratch, bridge_file, seconds] if mode == "probe-relay" =>
            probe::run(Path::new(scratch), Path::new(bridge_file), seconds, probe::Policy::First),
        [mode, scratch, bridge_file, seconds] if mode == "probe-relays-fast" =>
            probe::run(Path::new(scratch), Path::new(bridge_file), seconds, probe::Policy::Quick),
        [mode, scratch, bridge_file, seconds] if mode == "probe-relays" =>
            probe::run(Path::new(scratch), Path::new(bridge_file), seconds, probe::Policy::Full),
        _ => ExitCode::from(2),
    }
}
