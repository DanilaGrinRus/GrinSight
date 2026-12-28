//! The transport helper's service as a function of the library;
//! the program `fly-mailbox` and, where no program may start another
//! (iOS), the wallet's own program run it.
use crate::{from_config, relays_of, Connecting, Connector, SharedNote, TOR_CONNECT, DIRECT_CONNECT};
use fly_nostr::nostr::contact_session::{ContactSession, SessionError};
use ::nostr::prelude::{Keys, PublicKey};
use fly_paycore_mailbox_pipe::{serve, Config, HelperStop};
use std::net::SocketAddr;
use std::path::Path;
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

/// The transport helper as the wallet's process starts it (`fly-mailbox`,
/// or `fly-mailbox serve-without-tor` with the grant for a route without
/// Tor): the configuration, then the calls of the mailbox port until
/// `input` closes. Its exit code: 0, or 2 when it could not serve. A
/// function, so that a program that may not start others (iOS) runs it on
/// a thread of its own.
pub fn serve_mailbox(without_tor_granted: bool, mut input: impl std::io::Read, mut output: impl std::io::Write) -> u8 {
    // set only inside another program, where nothing could kill this start
    let stop = HelperStop::current();
    let outcome = serve(&mut input, &mut output, |config: Config| {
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
                    let tor = rt.block_on(crate::probe::while_active(stop, fly_tor::SharedTor::bootstrap_through(&tor_root, start, &config.tor_bridges)))
                        .ok_or("the transport was asked to stop")?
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
        Ok(()) => 0,
        Err(_) => 2,
    }
}


/// The transport program built in, in the form a built-in helper takes
/// (`fly_paycore_pipe_link::Embedded`), with the program's commands:
/// [`serve_mailbox`] (`serve-without-tor` grants a route without Tor) and
/// the probes `probe-relays` and `probe-relays-fast` (`crate::probe`).
pub fn embedded(args: Vec<String>, input: Box<dyn std::io::Read + Send>, output: Box<dyn std::io::Write + Send>) -> u8 {
    match args.as_slice() {
        [] => serve_mailbox(false, input, output),
        [mode] if mode == "serve-without-tor" => serve_mailbox(true, input, output),
        [mode, scratch, bridge_file, seconds] if mode == "measure-tor-relays" || mode == "measure-direct-relays" => crate::probe::measure(
            Path::new(scratch), Path::new(bridge_file), std::ffi::OsStr::new(seconds), mode == "measure-direct-relays", input, output,
        ),
        [mode, scratch, bridge_file, seconds] if mode == "probe-relays" || mode == "probe-relays-fast" => crate::probe::run(
            Path::new(scratch), Path::new(bridge_file), std::ffi::OsStr::new(seconds), match mode.as_str() { "probe-relays-fast" => crate::probe::Policy::Quick, _ => crate::probe::Policy::Full }, input, output,
        ),
        _ => 2,
    }
}
