//! Embedded Tor client for the Nostr transport and its reachability probe.
//!
//! The caller supplies bridge lines and owns a stable application data
//! directory. Clones share one Tor client, with hostname resolution performed
//! by Tor. The Nostr transport verifies TLS on the resulting stream. This
//! crate is unsupported on browser targets.

#![forbid(unsafe_code)]
#[cfg(not(target_arch = "wasm32"))]
mod native;

#[cfg(not(target_arch = "wasm32"))]
pub use native::{SharedTor, TorError};
#[cfg(not(target_arch = "wasm32"))]
pub use fly_tor_bridges::probe::first_attempt;

#[cfg(test)]
#[path = "../../../test-support/checked.rs"]
mod checked;
