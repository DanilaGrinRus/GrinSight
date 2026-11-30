//! Addresses advertised over P2P can supply bulk data only. They never become seeds.
use std::net::{IpAddr, SocketAddr};

pub(crate) const LIMIT: usize = 16;

/// Replies contain literal sockets. Do not have a remote peer dial the user's LAN,
/// loopback services, mapped IPv4 or reserved addresses. Automated fixtures use loopback.
fn permitted(addr: SocketAddr, local_fixture: bool) -> bool {
    if addr.port() == 0 {
        return false;
    }
    if local_fixture && addr.ip().is_loopback() {
        return true;
    }
    match addr.ip() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 198 && (18..=19).contains(&b))
                || (a == 192 && ((b == 0 && c == 0) || (b == 88 && c == 99))))
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
                && a != 0x2002
                && !(a == 0x3fff && b <= 0x0fff)
        }
    }
}

pub(crate) fn candidates(
    addrs: impl IntoIterator<Item = SocketAddr>,
    local_fixture: bool,
) -> Vec<SocketAddr> {
    let mut accepted = Vec::new();
    for addr in addrs {
        if permitted(addr, local_fixture) && !accepted.contains(&addr) {
            accepted.push(addr);
            if accepted.len() == LIMIT {
                break;
            }
        }
    }
    accepted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertisements_are_bounded_deduplicated_and_public() {
        let private: Vec<_> = [
            "127.0.0.1:80",
            "192.168.1.1:3414",
            "100.64.1.1:3414",
            "[::ffff:127.0.0.1]:80",
            "[fd00::1]:3414",
            "224.0.0.1:3414",
            "8.8.8.8:0",
        ]
        .into_iter()
        .filter_map(|text| text.parse().ok())
        .collect();
        assert_eq!(private.len(), 7);
        assert!(candidates(private, false).is_empty());
        let public = (1..=32).map(|last| SocketAddr::from(([8, 8, 8, last], 3414)));
        let got = candidates(public.clone().chain(public), false);
        assert_eq!(got.len(), LIMIT);
        assert!(got.contains(&SocketAddr::from(([8, 8, 8, 16], 3414))));
    }
}
