//! The onion service of GrinSight (see `service.rs`) as a library: the
//! program `fly-onion` runs [`serve`], and so does the wallet's own program
//! where no program may start another (iOS).
#![forbid(unsafe_code)]
#[path = "service.rs"]
mod service;
pub use service::serve;

/// [`serve`] in the form a built-in helper takes (`fly_paycore_pipe_link::Embedded`).
pub fn embedded(_args: Vec<String>, input: Box<dyn std::io::Read + Send>, output: Box<dyn std::io::Write + Send>) -> u8 {
    serve(input, output)
}
