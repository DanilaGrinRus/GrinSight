//! Where a wallet may ask for a newer point of the chain.
//!
//! The chain worker decides for itself; this is the same rule for the windows,
//! so that a slip of the pen is told at once.
use std::net::SocketAddr;

/// One address of this device, of the home network or of the internet, or one
/// public name; a port from 1024. No lists, no `http://`, no onion names.
pub fn source(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    if let Ok(addr) = text.parse::<SocketAddr>() {
        let ip = addr.ip();
        let single = match addr {
            SocketAddr::V4(v4) => !v4.ip().is_broadcast(),
            SocketAddr::V6(v6) => v6.scope_id() == 0,
        };
        return single && addr.port() >= 1024 && addr.to_string() == text && ip == ip.to_canonical() && !ip.is_unspecified() && !ip.is_multicast();
    }
    let Some((name, port)) = text.rsplit_once(':') else { return false };
    let label = |part: &str| {
        (1..=63).contains(&part.len()) && !part.starts_with('-') && !part.ends_with('-')
            && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    let last = name.rsplit('.').next().unwrap_or_default();
    port.parse::<u16>().is_ok_and(|number| number >= 1024 && number.to_string() == port)
        && name.len() <= 253 && name.contains('.') && name.split('.').all(label)
        && last != "onion" && last.bytes().any(|byte| byte.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::source;

    // the same lists as in the chain worker: node/base/exchange/tests.rs
    #[test]
    fn a_source_is_one_address_or_one_public_name() {
        for good in ["127.0.0.1:1024", "[::1]:65535", "192.168.1.5:2000", "8.8.8.8:19451", "[2001:db8::7]:19451",
            "points.example.org:19451", "Points.Example.ORG:19451", "xn--e1afmkfd.xn--p1ai:2000"] {
            assert!(source(good), "{good}");
        }
        for bad in ["", "127.0.0.1", "127.0.0.1:0", "127.0.0.1:1023", "127.0.0.1:65536", "0.0.0.0:2000", "[::]:2000",
            "224.0.0.1:2000", "255.255.255.255:2000", "[ff02::1]:2000", "[fe80::1%3]:2000", "[::ffff:127.0.0.1]:2000",
            "localhost:2000", "127.1:2000", " 127.0.0.1:2000", "127.0.0.1:2000,127.0.0.1:2001", "http://127.0.0.1:2000",
            "127.0.0.1:02000", "points.example.org", "points.example.org:80", "points.example.org:+2000", "points..org:2000",
            "-a.org:2000", "a_b.org:2000", "user@a.org:2000", "a.org/x:2000", "invalid.onion:2000", "точка.рф:2000"] {
            assert!(!source(bad), "{bad}");
        }
    }
}
