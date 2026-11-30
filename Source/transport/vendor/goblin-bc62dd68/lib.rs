//! Build wrapper for the unmodified Goblin codecs listed in ../../nostr/NOTICE.

pub mod protocol;
pub mod sanitize;
pub mod wrapv3;

// The upstream sources refer to the modules by their original paths.
pub mod nostr {
    pub use crate::{protocol, sanitize};
}
