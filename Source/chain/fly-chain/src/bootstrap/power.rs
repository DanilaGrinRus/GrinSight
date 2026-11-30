//! The genesis worker asks Windows to stay awake only while it is doing work.

trait Request {
    fn set(&mut self, active: bool) -> bool;
}

struct Lease<R> {
    request: Option<R>,
    active: bool,
    started: bool,
}

impl<R: Request> Lease<R> {
    fn new() -> Self {
        Self {
            request: None,
            active: false,
            started: false,
        }
    }

    fn set(&mut self, active: bool, start: impl FnOnce() -> Option<R>) {
        if self.active == active {
            return;
        }
        self.active = active;
        if active && !self.started {
            self.started = true;
            self.request = start();
        }
        if self
            .request
            .as_mut()
            .is_some_and(|request| !request.set(active))
        {
            self.request = None;
        }
    }
}

pub(super) struct Awake(Lease<platform::PowerRequest>);

impl Default for Awake {
    fn default() -> Self {
        Self(Lease::new())
    }
}

impl Awake {
    pub(super) fn set(&mut self, active: bool) {
        self.0.set(active, platform::PowerRequest::start);
    }
}

#[cfg(not(windows))]
mod platform {
    pub(super) struct PowerRequest;

    impl PowerRequest {
        pub(super) fn start() -> Option<Self> {
            None
        }
    }

    impl super::Request for PowerRequest {
        fn set(&mut self, _active: bool) -> bool {
            false
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    // System PowerShell is a separate OS helper. A single thread owns the
    // request throughout and receives only a byte to hold or clear it, never
    // application data. If fly-chain exits unexpectedly, EOF clears the request.
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System.Runtime.InteropServices;
public static class GrinSightPower {
    [DllImport("kernel32.dll", ExactSpelling = true)]
    private static extern uint SetThreadExecutionState(uint flags);
    public static void ReadControl() {
        const uint Continuous = 0x80000000;
        const uint SystemRequired = 1;
        try {
            var input = System.Console.OpenStandardInput();
            for (int next; (next = input.ReadByte()) >= 0;) {
                if (next > 1) return;
                if (SetThreadExecutionState(Continuous | (next == 1 ? SystemRequired : 0u)) == 0)
                    throw new System.InvalidOperationException("Windows refused the power request");
            }
        } finally {
            SetThreadExecutionState(Continuous);
        }
    }
}
'@
[GrinSightPower]::ReadControl()
"#;

    pub(super) struct PowerRequest {
        child: Child,
        input: Option<ChildStdin>,
    }

    impl PowerRequest {
        pub(super) fn start() -> Option<Self> {
            let windows = PathBuf::from(std::env::var_os("SystemRoot")?);
            if !windows.is_absolute() {
                return None;
            }
            let mut command =
                Command::new(windows.join("System32/WindowsPowerShell/v1.0/powershell.exe"));
            command
                .env_clear()
                .env("SystemRoot", &windows)
                .env("WINDIR", &windows)
                .current_dir(windows.join("System32"));
            // The system compiler needs a writable scratch directory for Add-Type.
            let temp = std::env::temp_dir();
            command.env("TEMP", &temp).env("TMP", &temp);
            let mut child = command
                .args([
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    SCRIPT,
                ])
                .creation_flags(0x08000000) // CREATE_NO_WINDOW
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let input = child.stdin.take();
            Some(Self { child, input })
        }
    }

    impl super::Request for PowerRequest {
        fn set(&mut self, active: bool) -> bool {
            self.input
                .as_mut()
                .is_some_and(|input| input.write_all(&[u8::from(active)]).is_ok())
        }
    }

    impl Drop for PowerRequest {
        fn drop(&mut self) {
            drop(self.input.take());
            let since = Instant::now();
            while since.elapsed() < Duration::from_millis(300) {
                match self.child.try_wait() {
                    Ok(None) => thread::sleep(Duration::from_millis(10)),
                    Ok(Some(_)) | Err(_) => return,
                }
            }
            if self.child.kill().is_ok() {
                // The helper cannot keep a thread execution request after exit.
                let _ = self.child.wait();
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::super::Request;
        use super::*;

        #[test]
        #[ignore = "calls Windows sleep inhibition through the real system helper"]
        fn windows_helper_holds_clears_and_exits_on_eof() -> Result<(), Box<dyn std::error::Error>>
        {
            let mut request = PowerRequest::start().ok_or("start system PowerShell")?;
            assert!(request.set(true));
            assert!(request.set(false));
            drop(request.input.take());
            let since = Instant::now();
            while since.elapsed() < Duration::from_secs(10) {
                if let Some(status) = request.child.try_wait()? {
                    assert!(status.success());
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err("system PowerShell did not exit after EOF".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Lease, Request};
    use std::cell::RefCell;

    struct FakeRequest<'a>(&'a RefCell<Vec<&'static str>>);

    impl Request for FakeRequest<'_> {
        fn set(&mut self, active: bool) -> bool {
            self.0
                .borrow_mut()
                .push(if active { "hold" } else { "release" });
            true
        }
    }

    impl Drop for FakeRequest<'_> {
        fn drop(&mut self) {
            self.0.borrow_mut().push("drop");
        }
    }

    #[test]
    fn active_scope_releases_lease_on_pause_or_drop() {
        let events = RefCell::new(Vec::new());
        let start = || {
            events.borrow_mut().push("start");
            Some(FakeRequest(&events))
        };
        {
            let mut lease = Lease::new();
            lease.set(false, start);
            lease.set(true, start);
            lease.set(true, start);
            lease.set(false, start);
            lease.set(false, start);
            assert_eq!(*events.borrow(), ["start", "hold", "release"]);
            lease.set(true, start);
        }
        assert_eq!(
            *events.borrow(),
            ["start", "hold", "release", "hold", "drop"]
        );
    }
}
