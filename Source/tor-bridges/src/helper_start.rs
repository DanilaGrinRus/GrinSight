use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Android translates some foreign ABIs. A present ELF can still crash in
/// the Go runtime before Lyrebird even reads its transport configuration.
#[cfg(target_os = "android")]
pub(super) fn installed() -> bool {
    // The installed APK is immutable for this process. A later user retry
    // can recover after a transient spawn failure or Android killing the child.
    static READY: Mutex<bool> = Mutex::new(false);
    once_working(&READY, || {
        let mut command = Command::new(super::own_program());
        command.env_clear().arg("-version");
        exits_successfully(command, Duration::from_secs(5))
    })
}

fn once_working(cache: &Mutex<bool>, check: impl FnOnce() -> bool) -> bool {
    let Ok(mut ready) = cache.lock() else {
        return false;
    };
    if !*ready {
        *ready = check();
    }
    *ready
}

fn exits_successfully(mut command: Command, budget: Duration) -> bool {
    let end = Instant::now() + budget;
    let Ok(mut child) = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < end => {
                std::thread::sleep(
                    end.saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(25)),
                );
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_process() {
        match std::env::var("GRINSIGHT_PT_START_TEST").as_deref() {
            Ok("failed") => std::process::exit(139),
            Ok("stalled") => std::thread::sleep(Duration::from_secs(20)),
            _ => {}
        }
    }

    #[test]
    fn child_completion_is_checked_and_a_stalled_child_is_reaped() -> std::io::Result<()> {
        for (mode, timeout, expected) in [
            ("ok", Duration::from_secs(5), true),
            ("failed", Duration::from_secs(5), false),
            ("stalled", Duration::from_millis(100), false),
        ] {
            let mut command = Command::new(std::env::current_exe()?);
            command
                .args(["--exact", "helper_start::tests::fixture_process"])
                .env("GRINSIGHT_PT_START_TEST", mode);
            assert_eq!(exits_successfully(command, timeout), expected);
        }
        Ok(())
    }

    #[test]
    fn a_success_is_reused_and_a_temporary_failure_can_be_retried() {
        let cache = Mutex::new(false);
        let mut calls = 0;
        for expected in [false, true, true] {
            assert_eq!(
                once_working(&cache, || {
                    calls += 1;
                    calls == 2
                }),
                expected
            );
        }
        assert_eq!(calls, 2);
    }
}
