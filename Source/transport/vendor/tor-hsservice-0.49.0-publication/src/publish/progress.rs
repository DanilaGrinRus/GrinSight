//! Bound the wait for notification, never the work to publish a descriptor.
use std::sync::Arc;
use std::time::Duration;

/// In-flight reports belong to one upload of one descriptor.
#[derive(Clone, Debug, Default)]
pub(super) struct Batch(Arc<()>);

impl Batch {
    /// A replaced batch can still finish its network work.
    pub(super) fn accepts(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Report early only with independent acknowledgements from a strict majority.
pub(super) fn majority(confirmed: usize, assigned: usize) -> bool {
    assigned != 0 && confirmed > assigned / 2 && confirmed <= assigned
}

/// Until completion, require a majority for each relevant period.
pub(super) fn reachable(periods: impl Iterator<Item = (usize, usize)>) -> bool {
    let mut count = 0;
    for (confirmed, assigned) in periods {
        if !majority(confirmed, assigned) {
            return false;
        }
        count += 1;
    }
    count >= 2
}

/// None is a no-op. A clean ring needs neither a timer nor a new upload.
pub(super) fn delay(dirty: bool, limit: Duration, since: Option<Duration>) -> Option<Duration> {
    dirty.then(|| limit.saturating_sub(since.unwrap_or(limit)))
}

/// Replacing a subset of the ring must not forget the rest or count a relay twice.
pub(super) fn retain_clean<R, K: Eq>(
    prior: &mut Vec<R>,
    new: &[R],
    key: impl Fn(&R) -> &K,
    clean: impl Fn(&R) -> bool,
) {
    prior.retain(|r| clean(r) && !new.iter().any(|next| key(next) == key(r)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_reply_from_previous_descriptor_is_ignored() {
        let old = Batch::default();
        let outstanding = old.clone();
        assert!(old.accepts(&outstanding));
        assert!(!Batch::default().accepts(&outstanding));
    }

    #[test]
    fn both_periods_need_confirmations() {
        assert!(!reachable([(8, 8)].into_iter()));
        assert!(!reachable([(8, 8), (0, 0)].into_iter()));
        assert!(!reachable([(8, 8), (4, 8)].into_iter()));
        assert!(!reachable([(5, 8), (5, 10)].into_iter()));
        assert!(reachable([(5, 8), (5, 8)].into_iter()));
        assert!(reachable([(2, 3), (3, 4)].into_iter()));
    }

    #[test]
    fn changes_during_cooldown_do_not_add_another_minute() {
        let limit = Duration::from_secs(60);
        assert_eq!(delay(true, limit, None), Some(Duration::ZERO));
        assert_eq!(delay(true, limit, Some(Duration::ZERO)), Some(limit));
        assert_eq!(delay(true, limit, Some(Duration::from_secs(51))), Some(Duration::from_secs(9)));
        assert_eq!(delay(true, limit, Some(Duration::from_secs(61))), Some(Duration::ZERO));
    }

    #[test]
    fn a_clean_ring_never_starts_or_delays_an_upload() {
        let limit = Duration::from_secs(60);
        for elapsed in [1, 45, 61] {
            assert_eq!(delay(false, limit, Some(Duration::from_secs(elapsed))), None);
        }
    }

    #[test]
    fn changing_one_directory_keeps_other_current_confirmations() {
        let mut old = vec![(1, true), (2, true), (3, false), (4, true)];
        let new = [(2, false), (5, true)];
        retain_clean(&mut old, &new, |r| &r.0, |r| r.1 && r.0 != 4);
        old.extend(new);
        assert_eq!(old, [(1, true), (2, false), (5, true)]);
    }
}
