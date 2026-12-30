use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr};
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(10);
const ATTEMPTS_PER_GROUP: usize = 24;
const MAX_GROUPS: usize = 256;
pub(super) const MAX_ACTIVE: usize = 8;
pub(super) const GENERAL_SLOTS: usize = 7;

pub(super) fn group(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64))),
        v4 => v4,
    }
}

#[derive(Default)]
pub(super) struct Admission {
    attempts: BTreeMap<IpAddr, VecDeque<Instant>>,
    known: VecDeque<(IpAddr, [u8; 32])>,
}
impl Admission {
    /// `announced`: a contact gave an address of this network as its own.
    pub(super) fn allow(&mut self, group: IpAddr, announced: bool, at: Instant) -> bool {
        self.attempts.retain(|_, queue| {
            while queue
                .front()
                .is_some_and(|old| at.saturating_duration_since(*old) >= WINDOW)
            {
                queue.pop_front();
            }
            !queue.is_empty()
        });
        // Strangers with many networks do not shut out one a contact came from.
        if self.attempts.len() >= MAX_GROUPS && !self.attempts.contains_key(&group)
            && !announced && !self.known.iter().any(|(ip, _)| *ip == group) {
            return false;
        }
        let queue = self.attempts.entry(group).or_default();
        if queue.len() >= ATTEMPTS_PER_GROUP {
            return false;
        }
        queue.push_back(at);
        true
    }

    pub(super) fn authenticated(&mut self, group: IpAddr, contact: [u8; 32]) {
        self.known.retain(|entry| *entry != (group, contact));
        if self.known.len() >= MAX_GROUPS {
            self.known.pop_front();
        }
        self.known.push_back((group, contact));
    }

    pub(super) fn has_slot(
        &self,
        incoming: IpAddr,
        active: impl Iterator<Item = IpAddr>,
        is_contact: impl Fn(&[u8; 32]) -> bool,
        announced: impl Fn(IpAddr) -> bool,
    ) -> bool {
        let known_group = |group| announced(group) || self.known.iter().any(|(ip, contact)| *ip == group && is_contact(contact));
        let mut count = 0usize;
        let mut known = known_group(incoming);
        for group in active {
            if group == incoming {
                return false;
            }
            count = count.saturating_add(1);
            known |= known_group(group);
        }
        count < MAX_ACTIVE && (count < GENERAL_SLOTS || known)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    #[test]
    fn only_an_authenticated_current_contact_group_can_use_the_reserved_slot() {
        let ip = |mark| IpAddr::V4(Ipv4Addr::new(192, 0, 2, mark));
        let mut admission = Admission::default();
        let seven = || (1..=7).map(ip);
        let key = [1; 32];
        let is_current = |contact: &[u8; 32]| *contact == key;
        let nobody = |_| false;
        assert!(!admission.has_slot(ip(8), seven(), is_current, nobody));
        // before a contact has been here: the address it gave in its invitation
        assert!(admission.has_slot(ip(8), seven(), is_current, |group| group == ip(8)));
        assert!(!admission.has_slot(ip(9), seven(), is_current, |group| group == ip(8)));
        admission.authenticated(ip(8), key);
        assert!(admission.has_slot(ip(8), seven(), is_current, nobody));
        assert!(!admission.has_slot(ip(8), seven(), |_| false, nobody));
        assert!(!admission.has_slot(ip(7), seven(), is_current, nobody));
        assert!(!admission.has_slot(ip(9), (1..=8).map(ip), is_current, nobody));
        // If a contact arrived earlier, one of seven active connections is
        // already using the reserved place. A seventh general place remains.
        assert!(admission.has_slot(ip(9), (2..=8).map(ip), is_current, nobody));
    }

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
            assert!(budget.allow(a, false, at));
        }
        assert!(!budget.allow(b, false, at));
        assert!(budget.allow(other, false, at));
        assert!(budget.allow(b, false, at.checked_add(WINDOW).ok_or("clock range")?));
        let mut crowded = Admission::default();
        for n in 0..MAX_GROUPS {
            assert!(crowded.allow(IpAddr::V6(Ipv6Addr::from((n as u128) << 64)), false, at));
        }
        assert!(!crowded.allow(other, false, at));
        assert!(crowded.allow(b, true, at), "a contact gave this network");
        crowded.authenticated(other, [1; 32]);
        assert!(crowded.allow(other, false, at), "a contact is let in");
        Ok(())
    }
}
