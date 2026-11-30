use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr};
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(10);
const ATTEMPTS_PER_GROUP: usize = 24;
const MAX_GROUPS: usize = 256;

pub(super) fn group(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64))),
        v4 => v4,
    }
}

#[derive(Default)]
pub(super) struct Admission {
    attempts: BTreeMap<IpAddr, VecDeque<Instant>>,
}
impl Admission {
    pub(super) fn allow(&mut self, group: IpAddr, at: Instant) -> bool {
        self.attempts.retain(|_, queue| {
            while queue
                .front()
                .is_some_and(|old| at.saturating_duration_since(*old) >= WINDOW)
            {
                queue.pop_front();
            }
            !queue.is_empty()
        });
        if self.attempts.len() >= MAX_GROUPS && !self.attempts.contains_key(&group) {
            return false;
        }
        let queue = self.attempts.entry(group).or_default();
        if queue.len() >= ATTEMPTS_PER_GROUP {
            return false;
        }
        queue.push_back(at);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    #[test]
    fn same_network_counts_together_and_quota_recovers_over_the_window() -> Result<(), &'static str>
    {
        let a = group(IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, 1)));
        let b = group(IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 7, 0, 0, 2)));
        let other = group(IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 3, 0, 0, 0, 1)));
        assert_eq!(a, b);
        assert_ne!(a, other);
        let v4 = Ipv4Addr::LOCALHOST;
        assert_eq!(group(IpAddr::V6(v4.to_ipv6_mapped())), IpAddr::V4(v4));
        let mut budget = Admission::default();
        let at = Instant::now();
        for _ in 0..ATTEMPTS_PER_GROUP {
            assert!(budget.allow(a, at));
        }
        assert!(!budget.allow(b, at));
        assert!(budget.allow(other, at));
        assert!(budget.allow(b, at.checked_add(WINDOW).ok_or("clock range")?));
        Ok(())
    }
}
