//! Display-only progress of the sequential genesis verifier.
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const SAMPLE_INTERVAL: Duration = Duration::from_millis(500);
const WINDOW: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Checking,
    Migrating,
}

/// Locally observed work and an optional estimate, with no role in selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Progress {
    stage: Stage,
    verified: u64,
    target: Option<u64>,
    eta_minutes: Option<u64>,
}

/// Recent verified heights used to smooth the displayed speed.
#[derive(Default)]
pub(crate) struct Rate {
    samples: VecDeque<(Instant, u64)>,
}

impl Rate {
    fn minutes(&mut self, verified: u64, target: Option<u64>, now: Instant) -> Option<u64> {
        if self.samples.back().is_some_and(|(then, height)| {
            verified < *height || now.saturating_duration_since(*then) > WINDOW
        }) {
            self.samples.clear();
        }
        if self.samples.back().is_none_or(|(then, _)| now.saturating_duration_since(*then) >= SAMPLE_INTERVAL) {
            self.samples.push_back((now, verified));
        }
        while self.samples.front().is_some_and(|(then, _)| now.saturating_duration_since(*then) > WINDOW) {
            self.samples.pop_front();
        }
        let (then, height) = self.samples.front().copied()?;
        let remaining = target?.checked_sub(verified).filter(|n| *n > 0)?;
        let elapsed = now.saturating_duration_since(then).as_millis();
        let crossed = verified.checked_sub(height).filter(|n| *n > 0)?;
        if elapsed < SAMPLE_INTERVAL.as_millis() {
            return None;
        }
        let minutes = u128::from(remaining).checked_mul(elapsed)?
            .div_ceil(u128::from(crossed).saturating_mul(60_000));
        u64::try_from(minutes).ok()
    }
}

impl Progress {
    /// Name the height we have actually verified. The estimate may use a peer's
    /// explicit advertised height, but is omitted before that number is known.
    pub(crate) fn checking(verified: u64, target: Option<u64>, rate: &mut Rate, now: Instant) -> Self {
        let target = target.filter(|height| *height >= verified);
        Self { stage: Stage::Checking, verified, target, eta_minutes: rate.minutes(verified, target, now) }
    }

    /// A legacy journal has no row count in its file header. Estimate the total
    /// from its bytes and the fully verified frames read so far.
    pub(crate) fn migrating(verified: u64, read_bytes: u64, total_bytes: u64) -> Self {
        let target = if verified > 0 && read_bytes > 0 && read_bytes <= total_bytes {
            let estimate = u128::from(total_bytes)
                .saturating_mul(u128::from(verified))
                .div_ceil(u128::from(read_bytes));
            u64::try_from(estimate).ok()
        } else {
            None
        };
        Self { stage: Stage::Migrating, verified, target, eta_minutes: None }
    }

    pub(crate) fn json(self) -> Value {
        let stage = match self.stage {
            Stage::Checking => "checking",
            Stage::Migrating => "migrating",
        };
        json!({"stage":stage,"verified":self.verified,"target":self.target,"eta_minutes":self.eta_minutes})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_height_and_stalls_do_not_make_a_remaining_time() -> Result<(), String> {
        let now = Instant::now();
        let step = |seconds| now.checked_add(Duration::from_secs(seconds)).ok_or("instant");
        let mut rate = Rate::default();
        assert_eq!(Progress::checking(240, None, &mut rate, now).eta_minutes, None);
        assert_eq!(Progress::checking(360, Some(10_000), &mut rate, step(12)?).eta_minutes, Some(17));
        assert_eq!(Progress::checking(100, Some(600), &mut rate, step(13)?).eta_minutes, None);
        assert_eq!(Progress::checking(200, Some(600), &mut rate, step(14)?).eta_minutes, Some(1));
        assert_eq!(Progress::checking(200, Some(600), &mut rate, step(33)?).eta_minutes, None);
        assert_eq!(Progress::checking(200, Some(199), &mut rate, step(34)?).target, None);
        Ok(())
    }

    #[test]
    fn converting_uses_the_size_of_the_saved_journal() {
        assert_eq!(Progress::migrating(0, 400, 10_000).target, None);
        assert_eq!(Progress::migrating(10, 2_000, 10_000).target, Some(50));
        assert_eq!(Progress::migrating(100, 10_000, 10_000).json(),
            json!({"stage":"migrating","verified":100,"target":100,"eta_minutes":null}));
    }
}
