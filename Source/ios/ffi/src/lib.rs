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
    use serde_json::{json, Value};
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

    /// What the window says to the wallet and hears from it.
    struct Talk { requests: std::io::PipeWriter, answers: BufReader<std::io::PipeReader>, next: u64 }

    impl Talk {
        /// Starts the wallet with the arguments the window would give it.
        fn start(args: &[Value]) -> Result<Self, Box<dyn std::error::Error>> {
            let ((theirs_in, ours_out), (ours_in, theirs_out)) = (std::io::pipe()?, std::io::pipe()?);
            assert_eq!(HOST.start(fly_all_in_one::host, &serde_json::to_vec(args)?, Box::new(theirs_in), Box::new(theirs_out)), Started::Yes);
            assert_eq!(gs_host_running(), 1);
            let mut talk = Self { requests: ours_out, answers: BufReader::new(ours_in), next: 0 };
            if args.last().is_some_and(|arg| arg == "--device-key-stdin") {
                writeln!(talk.requests, r#"{{"jsonrpc":"2.0","method":"host.device_key","params":{{"key":"{}"}}}}"#, "07".repeat(32))?;
            }
            Ok(talk)
        }

        fn ask(&mut self, method: &str, params: Value) -> Result<Value, Box<dyn std::error::Error>> {
            self.next += 1;
            writeln!(self.requests, "{}", json!({"jsonrpc":"2.0", "id":self.next, "method":method, "params":params}))?;
            loop {
                let mut line = String::new();
                if self.answers.read_line(&mut line)? == 0 { return Err("the wallet ended without an answer".into()); }
                let said: Value = serde_json::from_str(&line)?;
                if said["id"] == self.next { return Ok(if said["error"].is_null() { said["result"].clone() } else { json!({"error": said["error"]["data"]["name"], "code": said["error"]["code"]}) }); }
            }
        }

        fn end(self) {
            drop(self.requests);
            assert!(ended(&HOST));
        }
    }

    /// A rule of the window, over the same call Swift makes.
    fn rule(name: &str, args: Value) -> Result<Value, Box<dyn std::error::Error>> {
        let said: Value = serde_json::from_slice(&grinsight_core_ffi::call(json!({"call":name, "args":args}).to_string().as_bytes()))?;
        if said["ok"].is_null() { Err(said.to_string().into()) } else { Ok(said["ok"].clone()) }
    }

    /// The first start on a phone and the second one, as `AppModel` goes
    /// through them: the place, the arguments, the wallet, its words, the
    /// password. No program file exists anywhere here. The route is never
    /// chosen, so nothing goes to the network.
    #[test]
    fn a_wallet_is_made_and_opened_with_the_arguments_of_the_window() -> Res {
        gs_prepare();
        let root = tempfile::tempdir()?;
        let folder = root.path().join("GrinSight");
        std::fs::create_dir(&folder)?;
        let place = rule("place.container", json!({"folder": folder, "programs": folder.join("built-in")}))?;
        let first = place["first"].clone();
        assert_eq!(rule("place.wallets", json!({"first": first}))?["wallets"], json!([]));
        let launch = || -> Result<Vec<Value>, Box<dyn std::error::Error>> {
            let mut args = rule("place.launch", json!({"first": first, "number": 1, "base": place["base"]}))?["args"].as_array().cloned().ok_or("no arguments")?;
            assert_eq!(args.iter().filter(|arg| *arg == "--device-key-stdin").count(), 1);
            for flag in ["--chain", "--onion", "--transport"] {
                let at = args.iter().position(|arg| arg == flag).ok_or(flag)?;
                let program = args.get(at + 1).and_then(Value::as_str).ok_or(flag)?;
                assert!(fly_paycore_pipe_link::embedded(std::path::Path::new(program)).is_some(), "{program} is not built in");
            }
            // the guard of Windows is bound to its user, and the host says so
            if cfg!(windows) { args.retain(|arg| arg != "--device-key-stdin"); } else { args.sort_by_key(|arg| arg == "--device-key-stdin"); }
            Ok(args)
        };
        let password = "a throwaway password";

        let mut wallet = Talk::start(&launch()?)?;
        let status = wallet.ask("host.status", json!({}))?;
        assert_eq!((status["profile"].as_str(), status["guard_binding"].as_str()), (Some("none"), Some(if cfg!(windows) { "os_user" } else { "device" })), "{status}");
        for helper in ["chain", "transport", "onion"] { assert_eq!(status[helper]["configured"], true, "{helper}: {status}"); }
        let made = wallet.ask("host.profile.create", json!({"password": password, "network": "test", "require_backup_confirmation": true, "word_count": 12}))?;
        let words: Vec<String> = made["mnemonic"].as_str().ok_or("no words")?.split(' ').map(str::to_owned).collect();
        // it opens at once, and shows no address until the words are written down
        assert!(wallet.ask("host.unlock", json!({"password": password, "setup_pending": false}))?["error"].is_null());
        assert_eq!(wallet.ask("host.status", json!({}))?["words_due"], true);
        assert_eq!(wallet.ask("paycore.address", json!({}))?["code"], -32026);
        assert_eq!(wallet.ask("host.profile.resume_backup", json!({"password": password}))?["mnemonic"], made["mnemonic"]);
        let numbered = format!("1 {} 5 {} 12 {}", words[0], words[4], words[11]);
        assert!(wallet.ask("host.profile.complete_backup", json!({"password": password, "words": numbered}))?["code"].is_null());
        assert_ne!(wallet.ask("host.status", json!({}))?["words_due"], true);
        assert!(wallet.ask("paycore.address", json!({}))?["code"].is_null());
        assert!(wallet.ask("host.lock", json!({}))?["error"].is_null());
        for _ in 0..2 {
            assert!(wallet.ask("host.unlock", json!({"password": password, "setup_pending": false}))?["error"].is_null());
            let open = wallet.ask("host.status", json!({}))?;
            assert_eq!((open["profile"].as_str(), open["connection"]["way"].as_str()), (Some("unlocked"), Some("pending")), "{open}");
            assert!(wallet.ask("host.lock", json!({}))?["error"].is_null());
        }
        wallet.end();

        // the program was closed and is started again, five times
        assert_eq!(rule("place.wallets", json!({"first": first}))?["wallets"][0]["network"], "test");
        for _ in 0..5 {
            let mut wallet = Talk::start(&launch()?)?;
            assert_eq!(wallet.ask("host.status", json!({}))?["profile"], "locked");
            assert!(wallet.ask("host.unlock", json!({"password": password, "setup_pending": false}))?["error"].is_null());
            // the window is gone while the wallet is open: it locks itself
            wallet.end();
        }
        // everything it wrote lies in the folder it was given
        let beside: Vec<_> = std::fs::read_dir(root.path())?.map(|entry| entry.map(|entry| entry.file_name())).collect::<Result<_, _>>()?;
        assert_eq!(beside, ["GrinSight"]);
        assert!(folder.join("guard").is_dir() && folder.join("profile").join("profile.json").is_file());
        assert!(!folder.join("built-in").exists(), "only a name");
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
