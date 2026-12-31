use super::*;
use std::error::Error;
use std::fs;

// These offline helpers use only the recipe, command and previous calls made
// in this test's directory. All network addresses in the test are synthetic.
#[cfg(windows)]
fn write_helper(dir: &Path) -> io::Result<PathBuf> {
    let path = dir.join("probe.cmd");
    let script = r#"@echo off
setlocal
set "routefile=%~3"
if "%~1"=="probe-node" set "routefile=%~4"
set "route="
findstr /L /C:"url=https://example.invalid/unsupported " "%routefile%" >nul && exit /b 3
findstr /L /C:"url=https://example.invalid/fading " "%routefile%" >nul && set "route=fading"
findstr /L /C:"url=https://example.invalid/relay-lost " "%routefile%" >nul && set "route=relay-lost"
findstr /L /C:"url=https://example.invalid/stable " "%routefile%" >nul && set "route=stable"
if not defined route exit /b 2
set "trace=%~dp0%route%-%~1"
if exist "%trace%" goto second
echo first>>"%trace%"
if "%~1"=="probe-node" (echo node-ready) else (echo relay-mask 3)
exit /b 0
:second
echo second>>"%trace%"
if "%~1"=="probe-node" (
    if "%route%"=="fading" exit /b 1
    echo node-ready
) else (
    if "%route%"=="relay-lost" exit /b 1
    echo relay-mask 6
)
exit /b 0
"#;
    fs::write(&path, script.replace('\n', "\r\n"))?;
    Ok(path)
}

#[cfg(unix)]
fn write_helper(dir: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("probe.sh");
    fs::write(&path, r#"#!/bin/sh
routefile=$3
if [ "$1" = probe-node ]; then routefile=$4; fi
if grep -Fq 'url=https://example.invalid/unsupported ' "$routefile"; then exit 3; fi
if grep -Fq 'url=https://example.invalid/fading ' "$routefile"; then route=fading
elif grep -Fq 'url=https://example.invalid/relay-lost ' "$routefile"; then route=relay-lost
elif grep -Fq 'url=https://example.invalid/stable ' "$routefile"; then route=stable
else exit 2; fi
trace="$(dirname "$0")/$route-$1"
if [ -f "$trace" ]; then
    echo second >> "$trace"
    if [ "$1" = probe-node ]; then
        [ "$route" != fading ] || exit 1
        echo node-ready
    else
        [ "$route" != relay-lost ] || exit 1
        echo 'relay-mask 6'
    fi
else
    echo first >> "$trace"
    if [ "$1" = probe-node ]; then echo node-ready; else echo 'relay-mask 3'; fi
fi
"#)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

fn targets(scratch: &Path) -> io::Result<Targets> {
    let helper = write_helper(scratch)?;
    Ok(Targets {
        chain: helper.clone(), transport: Some(helper), scratch: scratch.to_path_buf(),
        network: "test", relays: vec!["wss://first.invalid".into(), "wss://second.invalid".into(), "wss://third.invalid".into()],
        peers: "192.0.2.1:13414".into(), nostr: true, quick_relays: false, webtunnel_route: None, allow_bridge_download: false,
    })
}

fn probe_route(targets: &Targets, route: &str) -> Result<Probe, Box<dyn Error>> {
    let line = format!("webtunnel [2001:db8::1]:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 url=https://example.invalid/{route} ver=0.0.1");
    let bridges = tor::file_text(Mode::WebTunnel, &line).map_err(|_| "invalid test recipe")?;
    let attempt = Attempt { seconds: 45, ..Attempt::saved(Mode::WebTunnel) };
    Ok(start_probe(targets.clone(), attempt, bridges.into())?)
}

#[test]
fn missing_helper_and_no_download_permission_finish_without_waiting_for_tor() -> Result<(), Box<dyn Error>> {
    let scratch = tempfile::tempdir()?;
    let mut targets = targets(scratch.path())?;
    targets.chain = scratch.path().join("unavailable");
    let probe = probe_route(&targets, "stable")?;
    assert_eq!(probe.reply.recv_timeout(Duration::from_secs(5))?, Err(ProbeStart));
    let attempt = Attempt { seconds: 180, ..Attempt::saved(Mode::WebTunnel) };
    let empty = start_probe_with(targets, attempt, Arc::from(""), true)?;
    assert_eq!(empty.reply.recv_timeout(Duration::from_secs(5))?, Err(ProbeError::Download));
    Ok(())
}

#[test]
fn unusable_bridge_program_reports_an_error_before_confirmation() -> Result<(), Box<dyn Error>> {
    let scratch = tempfile::tempdir()?;
    let probe = probe_route(&targets(scratch.path())?, "unsupported")?;
    // The worker includes process startup in the first sample. A shorter
    // independent timeout races that startup on a busy Windows test runner.
    // A timed-out sample returns Ok(empty), which must still fail this test.
    let first_sample = Duration::from_secs(probe.attempt.seconds).saturating_add(RECEIPT_GRACE);
    assert_eq!(probe.reply.recv_timeout(first_sample)?, Err(BridgeProgramFailed));
    assert!(!probe.confirming.load(Ordering::Acquire));
    Ok(())
}

#[test]
fn webtunnel_runs_fresh_helpers_after_failure_and_on_a_changed_bridge() -> Result<(), Box<dyn Error>> {
    let scratch = tempfile::tempdir()?;
    let targets = targets(scratch.path())?;
    for route in ["fading", "relay-lost", "stable"] {
        let probe = probe_route(&targets, route)?;
        let evidence = probe.reply.recv_timeout(Duration::from_secs(55))?.map_err(|_| "bridge program unavailable")?;
        for command in ["probe-node", "probe-relays"] {
            let trace = fs::read_to_string(scratch.path().join(format!("{route}-{command}")))?;
            assert_eq!(trace.lines().collect::<Vec<_>>(), ["first", "second"], "{route} {command}");
        }
        assert_eq!(evidence.node, route != "fading", "{route}");
        if route == "stable" {
            assert_eq!(answering_relays(&targets.relays, evidence.mask), ["wss://second.invalid"]);
        } else {
            assert_eq!(evidence.mask, 0, "{route}");
        }
    }
    Ok(())
}

#[test]
fn cancelling_webtunnel_between_samples_stops_both_helpers() -> Result<(), Box<dyn Error>> {
    let scratch = tempfile::tempdir()?;
    let probe = probe_route(&targets(scratch.path())?, "stable")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while !probe.confirming.load(Ordering::Acquire) {
        if Instant::now() >= deadline {
            return Err("first probe did not reach the confirmation stage".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    probe.cancelled.store(true, Ordering::Release);
    assert_eq!(probe.reply.recv_timeout(Duration::from_secs(3))?, Ok(Evidence::default()));
    for command in ["probe-node", "probe-relays"] {
        let trace = fs::read_to_string(scratch.path().join(format!("stable-{command}")))?;
        assert_eq!(trace.lines().collect::<Vec<_>>(), ["first"], "{command}");
    }
    Ok(())
}
