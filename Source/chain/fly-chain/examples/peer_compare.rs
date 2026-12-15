//! Read-only live comparison, with a dedicated public chain cache and no wallet keys.
//! Run in a new lab directory. The Tor variant routes both sync and tip requests.
use fly_chain::{adapter::Event, start_wallet, Sending};
#[path = "peer_compare/driver.rs"]
mod driver;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    driver::run(std::env::args().skip(1), || true)
}
