//! GrinSight's Nostr delivery core: sessions with one contact over a relay
//! (`contact_session`), the Goblin message format (`protocol`, `wrapv3`),
//! checks of what a contact sent (`verified_unwrap`, `sanitize`) and the Tor
//! route to a relay (`tor_transport`). The mail and board processes build on
//! it; where messages are kept is theirs to decide.

#![forbid(unsafe_code)]
#[cfg(test)]
#[path = "../../../test-support/checked.rs"]
mod checked;


pub mod nostr {
    #[cfg(not(target_arch = "wasm32"))]
    pub mod tor_transport;
    #[cfg(not(target_arch = "wasm32"))]
    pub mod contact_session;
    #[cfg(not(target_arch = "wasm32"))]
    mod backlog;
    #[cfg(not(target_arch = "wasm32"))]
    pub mod device_time;
    pub mod verified_unwrap;
    pub mod protocol;
    pub mod sanitize;
    pub mod wrapv3;
}
