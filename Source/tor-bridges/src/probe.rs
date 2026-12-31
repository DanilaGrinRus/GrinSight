//! Timing and redacted bootstrap diagnosis for the route probes.
use std::time::Duration;

/// Budget the first application handshake after Tor is up. Preserve one
/// retry (up to 30 seconds) when it would have at least five seconds to run.
pub fn first_attempt(remaining: Duration, pause: Duration) -> Duration {
    let reserved = remaining.saturating_sub(pause).checked_div(3).unwrap_or_default().min(Duration::from_secs(30));
    if reserved >= Duration::from_secs(5) {
        remaining.saturating_sub(reserved).saturating_sub(pause)
    } else {
        remaining
    }
}

/// Only Arti's coarse progress and diagnosis; never print bridge, relay
/// identity, hostname, filesystem path, or Arti's detailed message.
#[allow(clippy::cast_possible_truncation, clippy::arithmetic_side_effects)] // percentage is clamped to 0..=100.
pub fn bootstrap_progress(status: &arti_client::status::BootstrapStatus) -> (u8, &'static str) {
    use arti_client::status::BlockageKind;
    let blockage = match status.blocked().map(|reason| reason.kind()) {
        None => "undetermined",
        Some(BlockageKind::Offline) => "offline",
        Some(BlockageKind::Filtering) => "filtering",
        Some(BlockageKind::ClockSkewed) => "clock",
        Some(BlockageKind::CantReachTor) => "tor-unreachable",
        Some(BlockageKind::CantBootstrap) => "directory",
        Some(_) => "other",
    };
    ((100.0 * status.as_frac().clamp(0.0, 1.0)).round() as u8, blockage)
}

static REPORT: std::sync::OnceLock<fn(u8, &'static str)> = std::sync::OnceLock::new();

/// Whoever started this process wants to follow how Tor comes up: `report` is
/// told every new percentage and diagnosis. Set once, by the probe command.
pub fn report_progress(report: fn(u8, &'static str)) {
    let _ = REPORT.set(report);
}

/// As [`bootstrap_progress`], for a reader who waits for Tor: a directory kept
/// from the last time loads at once, with no connection made yet, so 100 is said
/// only when Tor can carry traffic.
pub fn waiting_progress(status: &arti_client::status::BootstrapStatus) -> (u8, &'static str) {
    let (percent, blockage) = bootstrap_progress(status);
    if status.ready_for_traffic() { (100, "undetermined") } else { (percent.min(99), blockage) }
}

/// Who is told, if anybody.
pub fn reporter() -> Option<fn(u8, &'static str)> {
    REPORT.get().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_first_handshake_leaves_a_usable_retry_without_splitting_a_short_budget() {
        for (remaining, first) in [(0, 0), (9, 9), (17, 10), (32, 20), (150, 118)] {
            assert_eq!(first_attempt(Duration::from_secs(remaining), Duration::from_secs(2)), Duration::from_secs(first));
        }
    }
}
