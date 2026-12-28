//! The C interface of GrinSight for iPhone: the display rules of
//! `apple/core-ffi` and, in the same library, the wallet process with its
//! helpers on threads of the program (ADR-073, ADR-074).
//!
//! The wallet is spoken to over a pair of descriptors, line by line, exactly
//! as its process on a computer: there is one protocol and no second way in.
//!
//! All `unsafe` of the package is in this file. A panic ends the thread it
//! happened on; it never crosses into Swift, and nothing of it is logged.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    missing_docs
)]

mod helpers;

// the functions Swift calls for the rules are part of this library
pub use grinsight_core_ffi::{gs_free, gs_ui_call};

use fly_paycore_pipe_link::Embedded;
use std::io::{Read, Write};
use std::panic::catch_unwind;
use std::sync::{Mutex, Once, PoisonError};
use std::thread::JoinHandle;

/// Longest list of arguments: paths and a few names.
const MAX_ARGUMENTS: usize = 256 * 1024;

/// What came of a start; the numbers are those of `include/grinsight_ios.h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
enum Started {
    Yes = 0,
    BadArguments = 1,
    StillEnding = 2,
    No = 3,
}

/// The thread of the wallet started last.
struct Slot(Mutex<Option<JoinHandle<()>>>);

static HOST: Slot = Slot(Mutex::new(None));

impl Slot {
    fn running(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).as_ref().is_some_and(|thread| !thread.is_finished())
    }

    /// One wallet at a time: a second one would find the profile taken, and a
    /// thread cannot be ended from outside.
    fn start(&self, entry: Embedded, arguments: &[u8], input: Box<dyn Read + Send>, output: Box<dyn Write + Send>) -> Started {
        if arguments.is_empty() || arguments.len() > MAX_ARGUMENTS { return Started::BadArguments; }
        let Ok(arguments) = serde_json::from_slice::<Vec<String>>(arguments) else { return Started::BadArguments };
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.as_ref().is_some_and(|thread| !thread.is_finished()) { return Started::StillEnding; }
        // a finished thread that panicked has nothing more to say
        if let Some(ended) = slot.take() { let _ = ended.join(); }
        // the wallet ends when its input does, as the process
        let spawned = std::thread::Builder::new().name("grinsight-host".into()).spawn(move || { let _ = entry(arguments, input, output); });
        match spawned {
            Ok(thread) => {
                *slot = Some(thread);
                Started::Yes
            }
            Err(_) => Started::No,
        }
    }
}

fn prepare() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // The words of a panic can hold what the wallet was working on.
        std::panic::set_hook(Box::new(|_| {}));
        #[cfg(unix)]
        // SAFETY: a plain call with constant arguments. A program written in
        // Rust starts this way; without it a helper that writes to a wallet
        // already gone would end the whole program.
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN); }
        fly_all_in_one::install();
        grinsight_core_ffi::use_built_in(Box::new(helpers::Threads));
    });
}

/// See `include/grinsight_ios.h`.
#[no_mangle]
pub extern "C" fn gs_prepare() { let _ = catch_unwind(prepare); }

/// See `include/grinsight_ios.h`.
///
/// # Safety
/// `arguments` points to `length` readable bytes that nobody writes during the
/// call, or is null. `input` and `output` are open descriptors that belong to
/// nobody else from here on, or negative.
#[cfg(unix)]
#[no_mangle]
pub unsafe extern "C" fn gs_host_start(arguments: *const u8, length: usize, input: i32, output: i32) -> i32 {
    use std::fs::File;
    use std::os::fd::FromRawFd;
    let own = |descriptor: i32| {
        // SAFETY: the caller gave this descriptor away, and it is not negative.
        (descriptor >= 0).then(|| unsafe { File::from_raw_fd(descriptor) })
    };
    // taken first, so that both are closed whatever comes next
    let (input, output) = (own(input), own(output));
    let arguments: &[u8] = if arguments.is_null() || length > MAX_ARGUMENTS {
        &[]
    } else {
        // SAFETY: the pointer is not null, and the caller vouches for `length`
        // readable bytes that stay unchanged until this returns.
        unsafe { std::slice::from_raw_parts(arguments, length) }
    };
    let (Some(input), Some(output)) = (input, output) else { return Started::No as i32 };
    catch_unwind(std::panic::AssertUnwindSafe(|| {
        prepare();
        HOST.start(fly_all_in_one::host, arguments, Box::new(input), Box::new(output))
    }))
    .unwrap_or(Started::No) as i32
}

/// See `include/grinsight_ios.h`.
#[no_mangle]
pub extern "C" fn gs_host_running() -> i32 { i32::from(HOST.running()) }

/// See `include/grinsight_ios.h`.
#[no_mangle]
pub extern "C" fn gs_network_ready() {
    #[cfg(target_os = "ios")]
    fly_all_in_one::ios_network_ready();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::time::{Duration, Instant};

    type Res = Result<(), Box<dyn std::error::Error>>;

    fn ended(slot: &Slot) -> bool {
        let began = Instant::now();
        while slot.running() {
            if began.elapsed() > Duration::from_secs(60) { return false; }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    fn echo(args: Vec<String>, input: Box<dyn Read + Send>, mut output: Box<dyn Write + Send>) -> u8 {
        for line in BufReader::new(input).lines().map_while(Result::ok) {
            assert!(line != "panic", "asked for by the test");
            if writeln!(output, "{} {line}", args.join(",")).is_err() { return 1; }
        }
        0
    }

    #[test]
    fn one_wallet_at_a_time_and_a_new_one_after_it_has_ended() -> Res {
        let slot = Slot(Mutex::new(None));
        for round in 0..100 {
            let ((theirs_in, mut ours_out), (ours_in, theirs_out)) = (std::io::pipe()?, std::io::pipe()?);
            assert_eq!(slot.start(echo, br#"["a","b"]"#, Box::new(theirs_in), Box::new(theirs_out)), Started::Yes, "{round}");
            assert_eq!(slot.start(echo, b"[]", Box::new(std::io::empty()), Box::new(std::io::sink())), Started::StillEnding);
            writeln!(ours_out, "hello")?;
            let mut answers = BufReader::new(ours_in);
            let mut line = String::new();
            answers.read_line(&mut line)?;
            assert_eq!(line, "a,b hello\n");
            drop(ours_out);
            line.clear();
            assert_eq!(answers.read_line(&mut line)?, 0, "the output ends with the wallet");
            assert!(ended(&slot));
        }
        for bad in [&b""[..], b"{}", b"[1]", b"\xff"] {
            assert_eq!(slot.start(echo, bad, Box::new(std::io::empty()), Box::new(std::io::sink())), Started::BadArguments);
        }
        assert!(!slot.running());
        Ok(())
    }

    #[test]
    fn a_panic_ends_the_wallet_and_the_next_one_starts() -> Res {
        gs_prepare();
        let slot = Slot(Mutex::new(None));
        let (ours_in, theirs_out) = std::io::pipe()?;
        assert_eq!(slot.start(echo, b"[]", Box::new(&b"panic\n"[..]), Box::new(theirs_out)), Started::Yes);
        assert_eq!(BufReader::new(ours_in).lines().count(), 0, "its end is seen, and no answer");
        assert!(ended(&slot));
        assert_eq!(slot.start(echo, b"[]", Box::new(std::io::empty()), Box::new(std::io::sink())), Started::Yes);
        assert!(ended(&slot));
        Ok(())
    }

    /// The real wallet with its helpers, started, asked and ended a few times
    /// in one program: nothing of one run is left for the next.
    #[test]
    fn the_real_wallet_answers_and_lets_the_profile_go() -> Res {
        gs_prepare();
        let root = tempfile::tempdir()?;
        let text = |name: &str| root.path().join(name).to_string_lossy().into_owned();
        let args = serde_json::to_vec(&["--profile", &text("profile"), "--guard-dir", &text("guard"), "--chain", &text("grinsight-chain"),
            "--onion", &text("grinsight-onion"), "--transport", &text("grinsight-mailbox"), "--relay", "wss://relay.invalid"])?;
        for round in 0..5 {
            let ((theirs_in, mut ours_out), (ours_in, theirs_out)) = (std::io::pipe()?, std::io::pipe()?);
            assert_eq!(HOST.start(fly_all_in_one::host, &args, Box::new(theirs_in), Box::new(theirs_out)), Started::Yes);
            assert_eq!(gs_host_running(), 1);
            writeln!(ours_out, r#"{{"jsonrpc":"2.0","id":{round},"method":"host.status","params":{{}}}}"#)?;
            let mut answers = BufReader::new(ours_in);
            let answer = loop {
                let mut line = String::new();
                assert!(answers.read_line(&mut line)? > 0, "the wallet ended without an answer");
                let said: serde_json::Value = serde_json::from_str(&line)?;
                if said.get("id").is_some() { break said; }
            };
            assert_eq!(answer.pointer("/result/profile").and_then(serde_json::Value::as_str), Some("none"), "{answer}");
            drop(ours_out);
            assert!(ended(&HOST));
        }
        Ok(())
    }

    /// The names and the numbers of the header are those of this file.
    #[test]
    fn the_header_names_what_is_exported() {
        let header = include_str!("../include/grinsight_ios.h");
        for name in ["void gs_prepare(void)", "int32_t gs_host_start(const uint8_t", "int32_t gs_host_running(void)", "void gs_network_ready(void)"] {
            assert!(header.contains(name), "{name}");
        }
        for (name, value) in [("GS_HOST_STARTED", Started::Yes), ("GS_HOST_BAD_ARGUMENTS", Started::BadArguments), ("GS_HOST_STILL_ENDING", Started::StillEnding), ("GS_HOST_NOT_STARTED", Started::No)] {
            assert!(header.contains(&format!("{name} = {}", value as i32)), "{name}");
        }
    }

    /// A panic must unwind to end its thread only, and what is not for a
    /// phone must not be in the library.
    #[test]
    fn a_panic_unwinds_and_neither_exchange_nor_window_is_linked() {
        let manifest = include_str!("../../Cargo.toml");
        assert!(manifest.contains("[profile.release]") && !manifest.contains("panic ="));
        let lock = include_str!("../../Cargo.lock");
        assert!(lock.contains("name = \"fly-paycore-host\""));
        for name in ["fly-exchange-orkoswap", "fly-ui", "slint", "winit"] {
            assert!(!lock.contains(&format!("name = \"{name}\"\n")) && !lock.contains(&format!("name = \"{name}\"\r\n")), "{name}");
        }
    }
}
