//! The country an address is registered in, from a list inside the program.
//! Nothing is asked of the network. The list, its source and its licence:
//! `data/LICENSE-countries.md`. It is a rough answer: a range may be used far
//! from where it is registered.
use std::collections::BTreeMap;
use std::net::IpAddr;

static LIST: &[u8] = include_bytes!("../data/countries.bin");

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    fn number(&mut self) -> Option<u64> {
        let (mut value, mut shift) = (0u64, 0u32);
        loop {
            let byte = *self.take(1)?.first()?;
            value |= u64::from(byte & 127).checked_shl(shift)?;
            if byte < 128 { return Some(value); }
            shift = shift.checked_add(7)?;
        }
    }
}

/// The day the list was made, as `2026-12-02`.
pub(crate) fn dated() -> Option<&'static str> {
    std::str::from_utf8(LIST.strip_prefix(b"GSGEO1\n")?.get(..10)?).ok()
}

/// An address that belongs to a place on the internet, as opposed to one of a
/// home network, of this computer or of no one.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.is_broadcast() || ip.is_documentation()
            || ip.is_multicast() || (ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]))),
        IpAddr::V6(ip) => !(ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || (ip.segments()[0] & 0xfe00) == 0xfc00 || (ip.segments()[0] & 0xffc0) == 0xfe80),
    }
}

/// What is known of one address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// Registered in this country.
    Country([u8; 2]),
    /// A home network or this computer.
    Local,
    /// The list does not say.
    Unknown,
}

/// One walk through the list answers for all addresses at once.
pub(crate) fn places(asked: &[IpAddr]) -> BTreeMap<IpAddr, Place> {
    let mut found: BTreeMap<IpAddr, Place> = asked.iter().map(|&ip| {
        let plain = ip.to_canonical();
        (ip, if public(plain) { Place::Unknown } else { Place::Local })
    }).collect();
    let _ = search(&mut found);
    found
}

fn search(found: &mut BTreeMap<IpAddr, Place>) -> Option<()> {
    let mut list = Reader(LIST.strip_prefix(b"GSGEO1\n")?.get(10..)?);
    let count = usize::from(*list.take(1)?.first()?);
    let codes = list.take(count.checked_mul(2)?)?;
    for four in [true, false] {
        let mut wanted: Vec<(u64, IpAddr)> = found.iter().filter(|(_, place)| **place == Place::Unknown).filter_map(|(&ip, _)| match ip.to_canonical() {
            IpAddr::V4(v4) if four => Some((u64::from(u32::from(v4)), ip)),
            IpAddr::V6(v6) if !four => Some((u64::try_from(u128::from(v6) >> 64).ok()?, ip)),
            _ => None,
        }).collect();
        wanted.sort_unstable();
        let mut wanted = wanted.into_iter().peekable();
        let ranges = list.number()?;
        let size = usize::try_from(list.number()?).ok()?;
        let mut table = Reader(list.take(size)?);
        let mut at = 0u64;
        for _ in 0..ranges {
            if wanted.peek().is_none() { break; }
            let first = at.checked_add(table.number()?)?;
            let last = first.checked_add(table.number()?)?;
            let code = usize::try_from(table.number()?).ok()?.checked_mul(2)?;
            while let Some(&(key, ip)) = wanted.peek().filter(|(key, _)| *key <= last) {
                if key >= first {
                    if let Some(&[a, b]) = codes.get(code..code.checked_add(2)?) { found.insert(ip, Place::Country([a, b])); }
                }
                wanted.next();
            }
            at = last.saturating_add(1);
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_addresses_and_those_without_a_place() -> Result<(), Box<dyn std::error::Error>> {
        let asked: Vec<IpAddr> = ["8.8.8.8", "193.0.6.139", "77.88.8.8", "2001:4860:4860::8888", "::ffff:8.8.8.8", "192.168.1.5", "127.0.0.1", "100.64.3.4", "::1", "fd00::7", "fe80::1", "192.0.2.17", "240.0.0.1"]
            .into_iter().map(str::parse).collect::<Result<_, _>>()?;
        let found = places(&asked);
        let of = |ip: &str| ip.parse().ok().and_then(|ip: IpAddr| found.get(&ip).copied());
        for (ip, code) in [("8.8.8.8", *b"US"), ("193.0.6.139", *b"NL"), ("77.88.8.8", *b"RU"), ("2001:4860:4860::8888", *b"US"), ("::ffff:8.8.8.8", *b"US")] {
            assert_eq!(of(ip), Some(Place::Country(code)), "{ip}");
        }
        for ip in ["192.168.1.5", "127.0.0.1", "100.64.3.4", "::1", "fd00::7", "fe80::1", "192.0.2.17"] { assert_eq!(of(ip), Some(Place::Local), "{ip}"); }
        assert_eq!(of("240.0.0.1"), Some(Place::Unknown));
        assert!(places(&[]).is_empty());
        assert_eq!(dated(), Some("2026-12-02"));
        Ok(())
    }

    #[test]
    fn the_whole_list_is_read_to_its_end() {
        let mut list = Reader(LIST.strip_prefix(b"GSGEO1\n").and_then(|l| l.get(10..)).unwrap_or_default());
        let count = list.take(1).and_then(|b| b.first()).map_or(0, |n| usize::from(*n));
        assert!(count > 200 && list.take(count.saturating_mul(2)).is_some());
        for _ in 0..2 {
            let ranges = list.number();
            let size = list.number().and_then(|n| usize::try_from(n).ok());
            let mut table = Reader(size.and_then(|n| list.take(n)).unwrap_or_default());
            let mut read = 0u64;
            while !table.0.is_empty() {
                assert!(table.number().is_some() && table.number().is_some());
                assert!(table.number().and_then(|n| usize::try_from(n).ok()).is_some_and(|n| n < count));
                read = read.saturating_add(1);
            }
            assert_eq!(Some(read), ranges);
        }
        assert!(list.0.is_empty());
    }
}
