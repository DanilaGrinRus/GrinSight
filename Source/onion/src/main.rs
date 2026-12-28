//! The onion service of GrinSight: see the library.
#![forbid(unsafe_code)]
use std::process::ExitCode;

fn main() -> ExitCode {
    ExitCode::from(fly_onion::serve(std::io::stdin().lock(), std::io::stdout().lock()))
}
