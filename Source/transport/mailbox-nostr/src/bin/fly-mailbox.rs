//! The transport process of GrinSight.
//!
//! Started by the wallet's process with nothing on the command line. It
//! reads one start-up message from its standard input (the profile's
//! transport identity, contacts, relay and data directory), brings up Tor,
//! and then answers the six calls of the `Mailbox` port until its input is
//! closed. It holds no wallet key and takes no part in deciding payments.
//!
//! Standard output carries the protocol and nothing else; nothing is logged.
#![forbid(unsafe_code)]

use fly_mailbox_nostr::{from_config, relays_of, Connecting, Connector, SharedNote, TOR_CONNECT, DIRECT_CONNECT, MAX_RELAYS};
use fly_nostr_research::nostr::contact_session::{ContactSession, SessionError};
use nostr_sdk::{Keys, PublicKey};
use fly_paycore_mailbox_pipe::{serve, Config};
use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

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

fn main() -> ExitCode {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let outcome = serve(&mut stdin.lock(), &mut stdout.lock(), |config: Config| {
        let start = Duration::from_secs(u64::from(config.start_timeout_secs));
        let relays = relays_of(&config);
        if relays.is_empty() || relays.len() > MAX_RELAYS {
            return Err("choose one to five relays".to_string());
        }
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
        })
    });
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(2),
    }
}
