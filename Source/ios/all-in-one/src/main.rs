//! The wallet process with its helpers built in: on a computer, the test of
//! the way the wallet runs on iOS. It takes the arguments and the standard
//! input and output of `fly-paycore-host`.
#![forbid(unsafe_code)]
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(fly_all_in_one::host(args, Box::new(std::io::stdin()), Box::new(std::io::stdout())))
}
