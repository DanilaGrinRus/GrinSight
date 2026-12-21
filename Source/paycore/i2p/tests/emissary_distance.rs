//! Run the private routing metric regression with the application's locked
//! dependencies, without enabling the upstream router's development tools.
extern crate alloc;
pub use emissary_core::primitives;

#[path = "../../../vendor/emissary-core-0.4.0-p256/src/netdb/types.rs"]
pub mod types;
