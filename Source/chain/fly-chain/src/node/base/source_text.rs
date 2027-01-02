//! How a source of points is written down. `build.rs` reads the list of the
//! program by the same rules, so nothing but `std` and `bulk_peers` is used.
use super::bulk_peers::permitted;
use std::net::SocketAddr;

pub(super) const LISTED: usize = 16;

/// An address of this device, of the home network or of the internet, or a
/// public name; port 1024 or higher. In lower case.
pub(super) fn source(text: &str) -> Option<String> {
    let text = text.to_ascii_lowercase();
    let fits = match text.parse::<SocketAddr>() {
        Ok(addr) => one_address(addr) && addr.to_string() == text,
        Err(_) => text.rsplit_once(':').is_some_and(|(name, port)| {
            public_name(name) && port.parse::<u16>().is_ok_and(|number| number >= 1024 && number.to_string() == port)
        }),
    };
    fits.then_some(text)
}

/// The list of the program: one source in a line, public ones only. An error
/// names the line.
pub(super) fn listed(text: &str) -> Result<Vec<String>, String> {
    let mut found: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let one = source(line).filter(|one| one.parse::<SocketAddr>().map_or(true, |addr| permitted(addr, false)))
            .ok_or_else(|| format!("no public source: {line}"))?;
        if found.contains(&one) {
            return Err(format!("named twice: {line}"));
        }
        found.push(one);
    }
    if found.len() > LISTED {
        return Err(format!("{} sources, {LISTED} are allowed", found.len()));
    }
    Ok(found)
}

fn one_address(addr: SocketAddr) -> bool {
    let ip = addr.ip();
    addr.port() >= 1024 && ip == ip.to_canonical() && !ip.is_unspecified() && !ip.is_multicast()
        && match addr {
            SocketAddr::V4(v4) => !v4.ip().is_broadcast(),
            SocketAddr::V6(v6) => v6.scope_id() == 0,
        }
}

fn public_name(name: &str) -> bool {
    let label = |part: &str| {
        (1..=63).contains(&part.len()) && !part.starts_with('-') && !part.ends_with('-')
            && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    let last = name.rsplit('.').next().unwrap_or_default();
    name.len() <= 253 && name.contains('.') && name.split('.').all(label)
        && last != "onion" && last.bytes().any(|byte| byte.is_ascii_alphabetic())
}
