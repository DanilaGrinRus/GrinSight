//! Android helper launcher. The parent must be able to abandon an incomplete
//! exec even when an ABI translator stalls the child after fork.
//! As with std::process::Child, only the owner may reap its children.
#![cfg(unix)]
#![deny(unsafe_op_in_unsafe_fn)]

use std::ffi::{CString, OsString};
use std::io::{self, PipeReader, PipeWriter, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

/// A single, unreaped direct child. Never signal a PID after reaping it.
pub struct Child(libc::pid_t);

impl Child {
    pub fn id(&self) -> u32 {
        self.0.unsigned_abs()
    }

    fn reap(&mut self, flags: libc::c_int) -> io::Result<Option<()>> {
        while self.0 > 0 {
            // SAFETY: a positive PID from our fork, no status pointer needed.
            let rc = unsafe { libc::waitpid(self.0, std::ptr::null_mut(), flags) };
            if rc == 0 {
                return Ok(None);
            }
            if rc > 0 {
                self.0 = 0;
                break;
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ECHILD) {
                self.0 = 0;
            }
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
        Ok(Some(()))
    }

    pub fn try_wait(&mut self) -> io::Result<Option<()>> {
        self.reap(libc::WNOHANG)
    }

    pub fn wait(&mut self) -> io::Result<()> {
        self.reap(0).map(|_| ())
    }

    pub fn kill(&mut self) -> io::Result<()> {
        if self.try_wait()?.is_none() {
            // SAFETY: the child has not been reaped, so the PID cannot be reused.
            if unsafe { libc::kill(self.0, libc::SIGKILL) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if self.0 > 0 && self.kill().is_ok() {
            let _ = self.wait();
        }
    }
}

fn strings(items: impl Iterator<Item = OsString>) -> io::Result<Vec<CString>> {
    items.map(|v| CString::new(v.as_bytes()).map_err(io::Error::from)).collect()
}

fn pointers(values: &[CString]) -> Vec<*const libc::c_char> {
    values.iter().map(|s| s.as_ptr()).chain(std::iter::once(std::ptr::null())).collect()
}

fn await_exec(mut pipe: PipeReader, until: Instant) -> io::Result<()> {
    let mut poll = libc::pollfd { fd: pipe.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    loop {
        let remaining = until.saturating_duration_since(Instant::now());
        let ms = i32::try_from(remaining.as_millis()).unwrap_or(i32::MAX);
        // SAFETY: one writable pollfd, backed by the reader owned here.
        let result = unsafe { libc::poll(&mut poll, 1, ms) };
        if result == 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if result < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        // A successful exec closes the CLOEXEC writer. A setup failure sends
        // a marker first. Early process death is also caught by HELLO/READY.
        return match pipe.read(&mut [0])? {
            0 => Ok(()),
            _ => Err(io::Error::other("helper exec failed")),
        };
    }
}

/// Start the exact executable, without a shell or PATH lookup. Only named
/// log variables are forwarded. The caller owns the remaining READY budget.
pub fn spawn(
    program: &Path,
    args: &[&str],
    pass: &[&str],
    budget: Duration,
) -> io::Result<(Child, PipeWriter, PipeReader)> {
    if !program.is_absolute() || budget.is_zero() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let until = Instant::now() + budget.min(Duration::from_secs(2));
    let path = CString::new(program.as_os_str().as_bytes())?;
    let arguments = strings(std::iter::once(program.as_os_str().to_owned())
        .chain(args.iter().map(OsString::from)))?;
    let environment = strings(pass.iter().filter_map(|name| {
        let value = std::env::var_os(name)?;
        let mut pair = OsString::from(name);
        pair.push("=");
        pair.push(value);
        Some(pair)
    }))?;
    let argv = pointers(&arguments);
    let envp = pointers(&environment);
    let (input, writer) = io::pipe()?;
    let (reader, output) = io::pipe()?;
    let null = std::fs::OpenOptions::new().write(true).open("/dev/null")?;
    let (ack, failure) = io::pipe()?;
    let stdin = input.as_raw_fd();
    let stdout = output.as_raw_fd();
    let stderr = null.as_raw_fd();
    let status = failure.as_raw_fd();
    if [stdin, stdout, stderr, status].iter().any(|fd| *fd < 3) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let path_ptr = path.as_ptr();
    let args_ptr = argv.as_ptr();
    let env_ptr = envp.as_ptr();
    #[cfg(test)]
    let stall = args == ["simulate-stalled-exec"];
    // SAFETY: all descriptors, C strings and null-terminated pointer arrays
    // are prepared and kept alive above. In the child use only async-signal-
    // safe calls, no logging, allocation, destructors or return to Rust.
    let pid = unsafe {
        let pid = libc::fork();
        if pid == 0 {
            #[cfg(test)]
            if stall {
                loop { libc::pause(); }
            }
            if libc::dup2(stdin, 0) == 0 && libc::dup2(stdout, 1) == 1
                && libc::dup2(stderr, 2) == 2
            {
                libc::execve(path_ptr, args_ptr, env_ptr);
            }
            libc::write(status, b"!".as_ptr().cast(), 1);
            libc::_exit(127);
        }
        pid
    };
    if pid < 0 {
        return Err(io::Error::last_os_error());
    }
    let child = Child(pid);
    drop(failure);
    await_exec(ack, until)?;
    Ok((child, writer, reader))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn incomplete_exec_is_bounded_and_does_not_hold_the_next_pipe() -> io::Result<()> {
        let start = Instant::now();
        let result = spawn(Path::new("/missing-helper"), &["simulate-stalled-exec"], &[], Duration::from_millis(150));
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::TimedOut));
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(spawn(Path::new("/missing-helper"), &[], &[], Duration::from_secs(1)).is_err());
        let cat = if cfg!(target_os = "android") { "/system/bin/cat" } else { "/bin/cat" };
        let (mut child, mut input, mut output) = spawn(Path::new(cat), &[], &[], Duration::from_secs(2))?;
        input.write_all(b"ping")?;
        drop(input);
        let mut reply = Vec::new();
        output.read_to_end(&mut reply)?;
        assert_eq!(reply, b"ping");
        child.wait()?;
        assert!(child.try_wait()?.is_some());
        child.kill()?;
        Ok(())
    }
}
