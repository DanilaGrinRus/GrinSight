//! One run of a helper program of the wallet: a question with an answer of a
//! few lines. The helper, a process of its own, is what touches the network.

use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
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
    use io::Write;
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

/// Runs `program` and waits no longer than `within`, or until `cancelled`.
pub(crate) fn reply(program: &Path, args: &[impl AsRef<OsStr>], within: Duration, cancelled: &dyn Fn() -> bool) -> Reply {
    let began = Instant::now();
    if cancelled() { return Err("cancelled"); }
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
