//! The wallet process and its helpers in one program.
//!
//! iOS lets no program start another, so there the wallet process and the
//! helpers it starts (chain, transport, onion service, board) run on
//! threads of the one program and talk over pipes in memory, in the same
//! words as between processes. [`install`] registers them; after it,
//! starting a helper by its program name starts the built-in one.
//!
//! No bridge transport is built in: Tor works directly and through plain
//! bridges only. The exchange module is not here either.
#![forbid(unsafe_code)]

#[cfg(target_os = "ios")]
pub use fly_chain::node::ios_network_ready;

use fly_paycore_pipe_link::Embedded;

/// The helpers built in, by the program names the wallet process starts:
/// those of a build from the sources (`fly-…`) and of the product
/// (`grinsight-…`).
pub fn helpers() -> Vec<(&'static str, Embedded)> {
    let chain: Embedded = fly_chain::embedded;
    let mailbox: Embedded = fly_mailbox_nostr::helper::embedded;
    let onion: Embedded = fly_onion::embedded;
    let board: Embedded = fly_board_nostr::embedded;
    vec![
        ("fly-chain", chain),
        ("grinsight-chain", chain),
        ("fly-mailbox", mailbox),
        ("grinsight-mailbox", mailbox),
        ("fly-onion", onion),
        ("grinsight-onion", onion),
        ("fly-board", board),
        ("grinsight-board", board),
    ]
}

/// Registers the built-in helpers, once per program; false when they were
/// already registered.
pub fn install() -> bool {
    fly_paycore_pipe_link::embed(helpers())
}

/// The wallet process with the helpers built in. It returns when its input
/// ends, with the profile locked, and gives its exit code.
pub fn host(args: Vec<String>, input: Box<dyn std::io::Read + Send>, output: Box<dyn std::io::Write + Send>) -> u8 {
    install();
    fly_paycore_host::embedded(args, input, output)
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_helper_is_found_by_its_program_name() {
        super::install();
        for name in ["fly-chain", "fly-mailbox", "fly-onion", "fly-board", "grinsight-chain", "grinsight-mailbox", "grinsight-onion", "grinsight-board"] {
            assert!(fly_paycore_pipe_link::embedded(std::path::Path::new(name)).is_some(), "{name}");
        }
        // as the wallet process names them: with a folder and, on Windows, .exe
        assert!(fly_paycore_pipe_link::embedded(std::path::Path::new("/app/bin/fly-chain.exe")).is_some());
        for name in ["fly-exchange", "grinsight-exchange"] {
            assert!(fly_paycore_pipe_link::embedded(std::path::Path::new(name)).is_none());
        }
    }
}
