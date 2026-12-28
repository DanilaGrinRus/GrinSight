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

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => ExitCode::from(fly_mailbox_nostr::helper::serve_mailbox(false, std::io::stdin().lock(), std::io::stdout().lock())),
        [mode] if mode == "serve-without-tor" => ExitCode::from(fly_mailbox_nostr::helper::serve_mailbox(true, std::io::stdin().lock(), std::io::stdout().lock())),
        [mode, scratch, bridge_file, seconds] if mode == "measure-tor-relays" || mode == "measure-direct-relays" =>
            ExitCode::from(fly_mailbox_nostr::probe::measure(Path::new(scratch), Path::new(bridge_file), seconds,
                mode == "measure-direct-relays", std::io::stdin().lock(), std::io::stdout().lock())),
        [mode, scratch, bridge_file, seconds] if mode == "probe-relays" || mode == "probe-relays-fast" =>
            ExitCode::from(fly_mailbox_nostr::probe::run(Path::new(scratch), Path::new(bridge_file), seconds, if mode == "probe-relays-fast" { fly_mailbox_nostr::probe::Policy::Quick } else { fly_mailbox_nostr::probe::Policy::Full }, std::io::stdin().lock(), std::io::stdout().lock())),
        _ => ExitCode::from(2),
    }
}
