//! One-shot, identity-free certificate-verified WSS reachability.
use fly_nostr_research::nostr::tor_transport;
use nostr_sdk::Url;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

const MAX_ENDPOINT: usize = 512;
const MAX_RELAYS: usize = fly_mailbox_nostr::MAX_RELAYS * 2;
const MAX_RELAY_INPUT: usize = MAX_RELAYS * (MAX_ENDPOINT + 2);
const MAX_BRIDGE_INPUT: usize = 60_000;
const MAX_SECONDS: u64 = 180;

fn read_text(input: impl Read, max_bytes: usize) -> Option<String> {
    let limit = u64::try_from(max_bytes).ok()?.checked_add(1)?;
    let mut text = String::new();
    input.take(limit).read_to_string(&mut text).ok()?;
    (text.len() <= max_bytes).then_some(text)
}

fn relay_urls(text: &str, timeout: Duration) -> Option<Vec<Url>> {
    let mut urls = Vec::new();
    for endpoint in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let authority = endpoint.strip_prefix("wss://")?.split('/').next()?;
        if endpoint.len() > MAX_ENDPOINT || authority.contains('@')
            || endpoint.bytes().any(|byte| byte.is_ascii_control() || matches!(byte, b' ' | b'\\'))
        {
            return None;
        }
        let url = Url::parse(endpoint).ok()?;
        tor_transport::destination(&url, timeout).ok()?;
        if !urls.contains(&url) {
            urls.push(url);
            if urls.len() > MAX_RELAYS {
                return None;
            }
        }
    }
    (!urls.is_empty()).then_some(urls)
}

async fn reach_one(scratch: &Path, bridges: &str, urls: Vec<Url>, timeout: Duration) -> bool {
    let Ok(tor) = fly_tor::SharedTor::bootstrap_through(scratch, timeout, bridges).await else {
        return false;
    };
    let mut attempts = tokio::task::JoinSet::new();
    for url in urls {
        let tor = tor.clone();
        attempts.spawn(async move {
            // The outer deadline covers bootstrap and the parallel relay checks.
            // A bridge may need longer than a routine mailbox reconnect.
            tor_transport::probe_relay(&tor, &url, timeout).await
        });
    }
    while let Some(result) = attempts.join_next().await {
        if matches!(result, Ok(true)) {
            return true;
        }
    }
    false
}

fn configuration(scratch: &Path, bridge_file: &Path, seconds: &OsStr, input: impl Read)
    -> Option<(String, Vec<Url>, Duration)>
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

pub(super) fn run(scratch: &Path, bridge_file: &Path, seconds: &OsStr) -> ExitCode {
    let Some((bridges, relays, timeout)) = configuration(scratch, bridge_file, seconds, std::io::stdin().lock()) else {
        return ExitCode::from(2);
    };
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() else {
        return ExitCode::from(2);
    };
    let reached = runtime.block_on(async {
        matches!(tokio::time::timeout(timeout, reach_one(scratch, &bridges, relays, timeout)).await, Ok(true))
    });
    if reached && std::io::stdout().lock().write_all(b"relay-ready\n").is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(unique.map(|urls| urls.len()), Some(2));
        assert_eq!(read_text("four".as_bytes(), 4).as_deref(), Some("four"));
        assert!(read_text("five!".as_bytes(), 4).is_none());
    }
}
