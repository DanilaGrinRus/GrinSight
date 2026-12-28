//! One-shot, identity-free certificate-verified WSS reachability: the
//! `probe-relay` and `probe-relays` commands of the transport program.
//! In the library, so that the wallet's program runs them where no
//! program may start another (iOS).
use fly_nostr::nostr::tor_transport;
use ::nostr::prelude::Url;
use fly_paycore_mailbox_pipe::HelperStop;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

const MAX_ENDPOINT: usize = 512;
const MAX_RELAYS: usize = crate::MAX_RELAYS * 2;
const MAX_RELAY_INPUT: usize = MAX_RELAYS * (MAX_ENDPOINT + 2);
const MAX_BRIDGE_INPUT: usize = 60_000;
const MAX_SECONDS: u64 = 300;

fn read_text(input: impl Read, max_bytes: usize) -> Option<String> {
    let limit = u64::try_from(max_bytes).ok()?.checked_add(1)?;
    let mut text = String::new();
    input.take(limit).read_to_string(&mut text).ok()?;
    (text.len() <= max_bytes).then_some(text)
}

fn relay_urls(text: &str, timeout: Duration) -> Option<Vec<(u16, Url)>> {
    let mut urls = Vec::new();
    for (index, endpoint) in text.lines().map(str::trim).filter(|line| !line.is_empty()).enumerate() {
        if index >= MAX_RELAYS { return None; }
        let authority = endpoint.strip_prefix("wss://")?.split('/').next()?;
        if endpoint.len() > MAX_ENDPOINT || authority.contains('@')
            || endpoint.bytes().any(|byte| byte.is_ascii_control() || matches!(byte, b' ' | b'\\'))
        {
            return None;
        }
        let url = Url::parse(endpoint).ok()?;
        tor_transport::destination(&url, timeout).ok()?;
        if !urls.iter().any(|(_, seen)| seen == &url) {
            urls.push((1u16.checked_shl(u32::try_from(index).ok()?)?, url));
        }
    }
    (!urls.is_empty()).then_some(urls)
}

// Keep one pinned future across polls. Dropping it cancels bootstrap or
// drops the JoinSet and aborts pending connection attempts and retries.
pub(crate) async fn while_active<F: std::future::Future>(stop: Option<HelperStop>, work: F) -> Option<F::Output> {
    let Some(stop) = stop else { return Some(work.await) };
    let mut work = std::pin::pin!(work);
    while !stop.cancelled() {
        if let Ok(result) = tokio::time::timeout(Duration::from_millis(25), work.as_mut()).await {
            return (!stop.cancelled()).then_some(result);
        }
    }
    None
}

async fn reach_relays(scratch: &Path, bridges: &str, urls: Vec<(u16, Url)>, timeout: Duration, policy: Policy) -> Result<u16, fly_tor::TorError> {
    let deadline = tokio::time::Instant::now() + timeout;
    let tor = fly_tor::SharedTor::bootstrap_through(scratch, timeout, bridges).await?;
    let mut attempts = tokio::task::JoinSet::new();
    for (bit, url) in urls {
        let tor = tor.clone();
        attempts.spawn(async move {
            let result = probe_with_retry(deadline, Duration::from_secs(2), |within| {
                tor_transport::probe_relay_checked(&tor, &url, within)
            }).await;
            (bit, result)
        });
    }
    Ok(collect(attempts, deadline, policy).await)
}

#[derive(Clone, Copy, PartialEq)]
/// How many answers to wait for within the probe deadline.
pub enum Policy {
    /// Wait for all relays.
    Full,
    /// Allow a short grace period after two successes.
    Quick,
}

const GRACE: Duration = Duration::from_secs(4);
type Attempts = tokio::task::JoinSet<(u16, Result<(), &'static str>)>;

async fn collect(mut attempts: Attempts, mut deadline: tokio::time::Instant, policy: Policy) -> u16 {
    let mut mask = 0u16;
    let mut failures = std::collections::BTreeSet::new();
    while let Ok(Some(result)) = tokio::time::timeout_at(deadline, attempts.join_next()).await {
        match result {
            Ok((bit, Ok(()))) => mask |= bit,
            Ok((_, Err(reason))) => { failures.insert(reason); }
            Err(_) => { failures.insert("relay task interrupted"); }
        }
        // Allow other handshakes to finish. Never extend the original budget.
        if policy == Policy::Quick && mask.count_ones() == 2 {
            deadline = deadline.min(tokio::time::Instant::now() + GRACE);
        }
    }
    if mask == 0 {
        if !attempts.is_empty() { failures.insert("endpoint deadline"); }
        eprintln!("probe-relays: Tor ready, no WSS relay answered ({})", failures.into_iter().collect::<Vec<_>>().join(", "));
    }
    // Dropping the set cancels any unfinished probes. Only real replies count.
    mask
}

/// Only the TLS/WebSocket handshake is retried, on the same Tor client.
async fn probe_with_retry<F: std::future::Future<Output = Result<(), &'static str>>>(
    deadline: tokio::time::Instant, pause: Duration, mut probe: impl FnMut(Duration) -> F,
) -> Result<(), &'static str> {
    let remaining = || deadline.saturating_duration_since(tokio::time::Instant::now());
    let first = fly_tor::first_attempt(remaining(), pause);
    if first.is_zero() { return Err("endpoint deadline"); }
    let first_result = tokio::time::timeout(first, probe(first)).await.unwrap_or(Err("endpoint deadline"));
    if remaining().is_zero() { return Err("endpoint deadline"); }
    if first_result.is_ok() || remaining() <= pause { return first_result; }
    tokio::time::sleep(pause).await;
    let second = remaining();
    if second.is_zero() { return Err("endpoint deadline"); }
    let result = tokio::time::timeout_at(deadline, probe(second)).await.unwrap_or(Err("endpoint deadline"));
    if remaining().is_zero() { Err("endpoint deadline") } else { result }
}

fn configuration(scratch: &Path, bridge_file: &Path, seconds: &OsStr, input: impl Read)
    -> Option<(String, Vec<(u16, Url)>, Duration)>
{
    let seconds = seconds.to_str()?.parse::<u64>().ok()?;
    if !(1..=MAX_SECONDS).contains(&seconds) || !scratch.is_absolute() || !bridge_file.is_absolute() {
        return None;
    }
    let timeout = Duration::from_secs(seconds);
    let relays = relay_urls(&read_text(input, MAX_RELAY_INPUT)?, timeout)?;
    if !std::fs::symlink_metadata(bridge_file).ok()?.is_file() {
        return None;
    }
    let bridges = File::open(bridge_file).ok()?;
    Some((read_text(bridges, MAX_BRIDGE_INPUT)?, relays, timeout))
}

/// An explicit measurement never switches routes. Return only bit numbers
/// and WSS handshake times, keeping automatic-check receipts unchanged.
pub fn measure(scratch: &Path, bridge_file: &Path, seconds: &OsStr, direct: bool, input: impl Read, mut output: impl Write) -> u8 {
    let Some((bridges, urls, timeout)) = configuration(scratch, bridge_file, seconds, input) else {
        return 2;
    };
    if direct && !bridges.is_empty() { return 2; }
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() else {
        return 2;
    };
    runtime.block_on(while_active(HelperStop::current(), async {
        let tor = if direct { None } else {
            let Ok(client) = fly_tor::SharedTor::bootstrap_through(scratch, timeout, &bridges).await else {
                return 1;
            };
            Some(client)
        };
        let mut tasks = tokio::task::JoinSet::new();
        for (bit, url) in urls {
            let client = tor.clone();
            tasks.spawn(async move {
                let started = std::time::Instant::now();
                let budget = Duration::from_secs(25);
                let ok = match client {
                    Some(client) => tor_transport::probe_relay(&client, &url, budget).await,
                    None => fly_nostr::nostr::contact_session::measure_direct_wss(&url, budget).await,
                };
                (bit, if ok { started.elapsed().as_millis().max(1) } else { 0 })
            });
        }
        while let Some(result) = tasks.join_next().await {
            if let Ok((bit, ms)) = result {
                if writeln!(output, "{bit} {ms}").is_err() { return 1; }
            }
        }
        if output.flush().is_ok() { 0 } else { 1 }
    })).unwrap_or(1)
}

/// The probe: the relays one a line on `input`; on `output` `relay-mask
/// <bits>` (`all`) or `relay-ready`. Its exit code: 0, 1 when no relay
/// answered (one relay asked for), 2 for wrong input, 3 when the bridge
/// program failed.
pub fn run(scratch: &Path, bridge_file: &Path, seconds: &OsStr, policy: Policy, input: impl Read, mut output: impl Write) -> u8 {
    let Some((bridges, relays, timeout)) = configuration(scratch, bridge_file, seconds, input) else {
        return 2;
    };
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() else {
        return 2;
    };
    let Some(outcome) = runtime.block_on(while_active(
        HelperStop::current(), reach_relays(scratch, &bridges, relays, timeout, policy),
    )) else { return 1 };
    let result = match outcome {
        Ok(result) => result,
        Err(error) => {
            eprintln!("probe-relays: {error}");
            if error == fly_tor::TorError::BridgeProgramStartup { return 3; }
            0
        }
    };
    if writeln!(output, "relay-mask {result}").and_then(|()| output.flush()).is_ok() {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn stopping_a_relay_probe_drops_pending_io_before_the_next_retry() {
        let stop = HelperStop::default();
        let other = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            other.cancel();
        });
        let began = tokio::time::Instant::now();
        let result = while_active(Some(stop), tokio::time::sleep(Duration::from_secs(60))).await;
        assert_eq!(result, None);
        assert!(began.elapsed() < Duration::from_millis(100));
    }

    #[tokio::test(start_paused = true)]
    async fn quick_check_needs_two_answers_and_keeps_late_receipts_in_grace() {
        for (policy, initial, budget, expected, seconds) in [
            (Policy::Quick, 2, 120, 7, 4),
            (Policy::Quick, 2, 1, 3, 1),
            (Policy::Quick, 0, 12, 0, 12),
            (Policy::Quick, 1, 12, 1, 12),
            (Policy::Full, 2, 20, 15, 20),
        ] {
            let start = tokio::time::Instant::now();
            let mut jobs = Attempts::new();
            jobs.spawn(std::future::pending());
            for bit in 0..initial {
                jobs.spawn(async move { (1 << bit, Ok(())) });
            }
            if initial == 2 {
                for (bit, delay) in [(4, 2), (8, 9)] {
                    jobs.spawn(async move {
                        tokio::time::sleep(Duration::from_secs(delay)).await;
                        (bit, Ok(()))
                    });
                }
            }
            assert_eq!(collect(jobs, start + Duration::from_secs(budget), policy).await, expected);
            assert_eq!(start.elapsed(), Duration::from_secs(seconds));
        }
    }

    #[tokio::test]
    async fn a_relay_can_recover_once_and_cannot_extend_the_probe_budget() {
        for (budget, succeeds_on, expected_calls, expected) in [
            (Duration::from_secs(5), 2, 2, true),
            (Duration::from_secs(5), 1, 1, true),
            (Duration::from_secs(5), 3, 2, false),
            (Duration::ZERO, 1, 0, false),
        ] {
            let mut calls = 0;
            let end = tokio::time::Instant::now() + budget;
            let ready = probe_with_retry(end, Duration::ZERO, |within| {
                assert!(!within.is_zero() && within <= budget);
                calls += 1;
                std::future::ready(if calls == succeeds_on { Ok(()) } else { Err("test refusal") })
            }).await;
            assert_eq!((calls, ready.is_ok()), (expected_calls, expected));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_upgrade_is_cancelled_and_retried_on_the_same_route() {
        let began = tokio::time::Instant::now();
        let mut calls = 0;
        let result = probe_with_retry(began + Duration::from_secs(32), Duration::from_secs(2), |within| {
            calls += 1;
            let call = calls;
            async move {
                if call == 1 {
                    assert_eq!(within, Duration::from_secs(20));
                    std::future::pending().await
                } else {
                    assert_eq!(within, Duration::from_secs(10));
                    Ok(())
                }
            }
        }).await;
        assert_eq!((calls, result, began.elapsed()), (2, Ok(()), Duration::from_secs(22)));
    }

    #[tokio::test(start_paused = true)]
    async fn two_stalled_upgrades_stop_at_the_original_deadline() {
        let began = tokio::time::Instant::now();
        let budget = Duration::from_secs(32);
        let mut calls = 0;
        let result = probe_with_retry(began + budget, Duration::from_secs(2), |_| {
            calls += 1;
            std::future::pending()
        }).await;
        assert_eq!((calls, result, began.elapsed()), (2, Err("endpoint deadline"), budget));
    }

    #[test]
    fn bound_relay_input_and_refuse_unsafe_destinations_before_bootstrap() {
        let timeout = Duration::from_secs(10);
        for invalid in [
            "",
            "ws://relay.invalid",
            "wss://127.0.0.1",
            "wss://[::1]",
            "wss://@relay.invalid",
            "wss://user:password@relay.invalid",
            "wss://relay.invalid/?token=opaque",
            "wss://relay.invalid/#fragment",
            "wss://relay.invalid:0",
            "wss://relay.invalid/a b",
            "wss://relay.invalid/a\tb",
            "wss://relay.invalid/a\\b",
        ] {
            assert!(relay_urls(invalid, timeout).is_none(), "{invalid:?}");
        }
        let eleven = (0..11).map(|i| format!("wss://r{i}.invalid\n")).collect::<String>();
        assert!(relay_urls(&eleven, timeout).is_none());
        let unique = relay_urls("wss://relay.invalid\nwss://relay.invalid/\nwss://second.invalid\n", timeout);
        assert_eq!(unique.map(|urls| urls.into_iter().map(|(bit, _)| bit).collect::<Vec<_>>()), Some(vec![1, 4]));
        assert_eq!(read_text("four".as_bytes(), 4).as_deref(), Some("four"));
        assert!(read_text("five!".as_bytes(), 4).is_none());
    }
}
