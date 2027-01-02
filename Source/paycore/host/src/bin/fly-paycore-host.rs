//! The wallet process of GrinSight. See the crate documentation.
#![forbid(unsafe_code)]
use std::process::ExitCode;

/// This process holds the keys: no freed block keeps what was in it.
#[global_allocator]
static MEMORY: fly_paycore_guard_os::memory::WipingAllocator = fly_paycore_guard_os::memory::WipingAllocator;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Ok(input) = fly_paycore_host::WipedInput::standard() else { return ExitCode::from(2) };
    let code = fly_paycore_host::run(
        fly_paycore_host::Setup::product(),
        &args,
        input,
        std::io::stdout(),
    );
    ExitCode::from(code)
}
