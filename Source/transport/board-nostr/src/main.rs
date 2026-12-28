//! The board helper of GrinSight: see the library.
#![forbid(unsafe_code)]
use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(feature = "loopback-test")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--check-test-route")) {
        println!("board-test-loopback-only");
        return ExitCode::SUCCESS;
    }
    if std::env::args_os().nth(1).is_some() {
        return ExitCode::from(2);
    }
    ExitCode::from(fly_board_nostr::serve(std::io::stdin().lock(), std::io::stdout().lock()))
}
