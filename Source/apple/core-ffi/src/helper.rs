//! One run of a helper program of the wallet: a question with an answer of a
//! few lines. The helper, a process of its own, is what touches the network.
//! Where no program may start another (iOS), the package that carries the
//! helpers names them through [`use_built_in`], and they run on threads.

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Whether it ended well, what it said, and why it did not.
pub(crate) type Reply = Result<(bool, String, String), &'static str>;

/// Folders only this user can read, as Tor wants for its own files.
pub(crate) fn private_dirs(path: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    temp.write_all(bytes)?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub(crate) fn command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

/// Drained while the program runs: a pipe can be smaller than an answer.
fn drain(pipe: impl Read + Send + 'static, limit: u64) -> io::Result<mpsc::Receiver<String>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new().name("helper-reader".into()).spawn(move || {
        let mut out = String::new();
        if pipe.take(limit.saturating_add(1)).read_to_string(&mut out).is_ok() && out.len() as u64 <= limit {
            let _ = sender.send(out);
        }
    })?;
    Ok(receiver)
}

/// The helpers built into this program, for a system where no program may
/// start another.
pub trait BuiltIn: Send + Sync {
    /// Whether the helper named by the last part of this path is here.
    fn knows(&self, program: &Path) -> bool;
    /// Starts it on a thread of its own, with the arguments, the input and
    /// the output its process would have.
    fn start(&self, program: &Path, args: Vec<String>, input: Box<dyn Read + Send>, output: Box<dyn Write + Send>) -> io::Result<Box<dyn Running>>;
}

/// A helper started by [`BuiltIn::start`]. Dropping it cancels its work.
pub trait Running: Send {
    /// Its exit code, once it has ended.
    fn ended(&mut self) -> Option<u8>;
}

static BUILT_IN: OnceLock<Box<dyn BuiltIn>> = OnceLock::new();

/// Names the helpers built into this program: once, before anything else.
/// `false` when they were named already.
pub fn use_built_in(helpers: Box<dyn BuiltIn>) -> bool { BUILT_IN.set(helpers).is_ok() }

fn built_in(program: &Path) -> Option<&'static dyn BuiltIn> {
    BUILT_IN.get().map(Box::as_ref).filter(|helpers| helpers.knows(program))
}

/// Whether this helper can be started: a file, or one built in.
pub(crate) fn present(program: &Path) -> bool { is_built_in(program) || program.is_file() }

pub(crate) fn is_built_in(program: &Path) -> bool { built_in(program).is_some() }

/// What a built-in helper writes, kept up to a limit.
struct Kept { said: Arc<Mutex<Vec<u8>>>, limit: usize }

impl Write for Kept {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut said = self.said.lock().map_err(|_| io::Error::other("kept output"))?;
        if said.len().saturating_add(bytes.len()) > self.limit { return Err(io::ErrorKind::FileTooLarge.into()); }
        said.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

fn texts(args: &[impl AsRef<OsStr>]) -> io::Result<Vec<String>> {
    args.iter().map(|arg| arg.as_ref().to_str().map(str::to_owned).ok_or_else(|| io::ErrorKind::InvalidInput.into())).collect()
}

/// A helper that reads one file and writes another: a process, or a thread.
pub(crate) enum Started { Process(Child), Thread(Box<dyn Running>) }

impl Started {
    pub(crate) fn files(program: &Path, args: &[&OsStr], input: &Path, output: &Path, told: Option<&Path>) -> io::Result<Self> {
        let (input, output) = (std::fs::File::open(input)?, std::fs::File::create(output)?);
        if let Some(helpers) = built_in(program) {
            return helpers.start(program, texts(args)?, Box::new(input), Box::new(output)).map(Self::Thread);
        }
        let told = match told { Some(path) => Stdio::from(std::fs::File::create(path)?), None => Stdio::null() };
        command(program).args(args).stdin(Stdio::from(input)).stdout(output).stderr(told).spawn().map(Self::Process)
    }

    /// Its exit code once it has ended; `Some(None)`: it was ended from outside.
    pub(crate) fn ended(&mut self) -> io::Result<Option<Option<i32>>> {
        Ok(match self {
            Self::Process(child) => child.try_wait()?.map(|status| status.code()),
            Self::Thread(thread) => thread.ended().map(|code| Some(i32::from(code))),
        })
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        // a thread is cancelled by its own drop
        if let Self::Process(child) = self {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

fn reply_built_in(helpers: &dyn BuiltIn, program: &Path, args: Vec<String>, within: Duration, cancelled: &dyn Fn() -> bool) -> Reply {
    let began = Instant::now();
    let said = Arc::new(Mutex::new(Vec::new()));
    let mut thread = helpers.start(program, args, Box::new(io::empty()), Box::new(Kept { said: said.clone(), limit: 64 * 1024 }))
        .map_err(|_| "could not start helper")?;
    loop {
        if cancelled() { return Err("cancelled"); }
        if began.elapsed() >= within { return Err("no answer in time"); }
        if let Some(code) = thread.ended() {
            let text = said.lock().map_err(|_| "invalid output")?.clone();
            return Ok((code == 0, String::from_utf8(text).map_err(|_| "invalid output")?, String::new()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Runs `program` and waits no longer than `within`, or until `cancelled`.
pub(crate) fn reply(program: &Path, args: &[impl AsRef<OsStr>], within: Duration, cancelled: &dyn Fn() -> bool) -> Reply {
    let began = Instant::now();
    if cancelled() { return Err("cancelled"); }
    if let Some(helpers) = built_in(program) {
        return reply_built_in(helpers, program, texts(args).map_err(|_| "could not start helper")?, within, cancelled);
    }
    let mut child = command(program).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|_| "could not start helper")?;
    let reply = (|| {
        let out = drain(child.stdout.take().ok_or("no output")?, 64 * 1024).map_err(|_| "no output")?;
        let err = drain(child.stderr.take().ok_or("no diagnostics")?, 4096).map_err(|_| "no diagnostics")?;
        loop {
            if cancelled() { return Err("cancelled"); }
            if began.elapsed() >= within { return Err("no answer in time"); }
            if let Some(status) = child.try_wait().map_err(|_| "helper failed")? {
                let wait = || within.saturating_sub(began.elapsed()).min(Duration::from_secs(2));
                let text = out.recv_timeout(wait()).map_err(|_| "invalid output")?;
                return Ok((status.success(), text, err.recv_timeout(wait()).unwrap_or_default()));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    })();
    if reply.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    reply
}

/// The helpers of the tests of this package: known by the names of the
/// product, they repeat their arguments and their input. The wallet process is
/// no helper: `fly_all_in_one::install` does not name it either.
#[cfg(test)]
pub(crate) mod fake {
    use super::*;

    struct Echo;
    struct Ended(u8);

    impl Running for Ended {
        fn ended(&mut self) -> Option<u8> { Some(self.0) }
    }

    impl BuiltIn for Echo {
        fn knows(&self, program: &Path) -> bool {
            program.parent() == Some(folder().as_path())
                && program.file_name().and_then(OsStr::to_str).is_some_and(|name| ["grinsight-chain", "grinsight-mailbox", "grinsight-onion", "grinsight-board"].contains(&name))
        }
        fn start(&self, _: &Path, args: Vec<String>, mut input: Box<dyn Read + Send>, mut output: Box<dyn Write + Send>) -> io::Result<Box<dyn Running>> {
            let mut said = String::new();
            input.read_to_string(&mut said)?;
            write!(output, "{}|{said}", args.join(" "))?;
            Ok(Box::new(Ended(if args.is_empty() { 3 } else { 0 })))
        }
    }

    /// A folder that is not there: only the names count.
    fn folder() -> std::path::PathBuf { std::env::temp_dir().join("grinsight-built-in-for-tests") }

    pub(crate) fn install() -> std::path::PathBuf {
        let _ = use_built_in(Box::new(Echo));
        folder()
    }

    #[test]
    fn a_built_in_helper_is_asked_as_its_program_is() -> Result<(), Box<dyn std::error::Error>> {
        let program = install().join("grinsight-chain");
        assert!(present(&program) && !present(&install().join("other")) && !present(Path::new("grinsight-chain")));
        assert_eq!(reply(&program, &["probe", "5"], Duration::from_secs(5), &|| false), Ok((true, "probe 5|".into(), String::new())));
        assert_eq!(reply(&program, &["probe"], Duration::from_secs(5), &|| true), Err("cancelled"));
        let dir = tempfile::tempdir()?;
        let (input, output) = (dir.path().join("in"), dir.path().join("out"));
        std::fs::write(&input, "peers")?;
        let mut started = Started::files(&program, &[OsStr::new("probe-node")], &input, &output, None)?;
        assert_eq!(started.ended()?, Some(Some(0)));
        assert_eq!(std::fs::read_to_string(&output)?, "probe-node|peers");
        assert_eq!(Started::files(&program, &[], &input, &output, None)?.ended()?, Some(Some(3)), "the code of a bridge program that failed");
        Ok(())
    }

    #[test]
    fn an_answer_too_long_is_an_error_and_not_a_part_of_it() {
        let said = Arc::new(Mutex::new(Vec::new()));
        let mut kept = Kept { said: said.clone(), limit: 4 };
        assert!(kept.write_all(b"four").is_ok() && kept.write_all(b"!").is_err());
        assert_eq!(said.lock().map(|said| said.clone()).unwrap_or_default(), b"four");
    }
}
