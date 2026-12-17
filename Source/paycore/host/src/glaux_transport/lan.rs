//! Finding contacts inside the same local network.
//!
//! While the listener runs and the wallet finds its own address, it calls
//! out every half minute to a local multicast group: "a GlauxMail wallet
//! listens at this address and port". The call names nobody in the clear:
//! it carries a tag that only those who already know the wallet's contact
//! key can recognise, and it changes every five minutes. A contact who
//! recognises it checks the signature by that key, then tries this address
//! first. Nothing leaves the local network.

use super::crypto::{Contacts, GlauxIdentity};
use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "../../../../test-support/checked.rs"]
mod checked;

pub(super) const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 71, 88);
pub(super) const PORT: u16 = 41_871;
const MAGIC: &[u8; 4] = b"GXN1";
const DOMAIN: &[u8] = b"GrinSight GlauxMail nearby v1\0";
const BUCKET: u64 = 300;
const FRESH: u64 = 600;
pub(super) const EVERY: Duration = Duration::from_secs(30);
/// A contact not heard for this long is no longer taken as nearby.
pub(super) const FORGET: Duration = Duration::from_secs(180);
const SIZE: usize = 98;

pub(super) type Nearby = BTreeMap<[u8; 32], (SocketAddr, Instant)>;

fn tag(key: &[u8; 32], time: u64) -> Option<[u8; 16]> {
    let bucket = time.checked_div(BUCKET)?;
    let digest = Sha256::new()
        .chain_update(DOMAIN)
        .chain_update(key)
        .chain_update(bucket.to_be_bytes())
        .finalize();
    digest.get(..16)?.try_into().ok()
}

fn signed_part(tag: &[u8; 16], ip: Ipv4Addr, port: u16, time: u64) -> Vec<u8> {
    let mut bytes = DOMAIN.to_vec();
    bytes.extend_from_slice(tag);
    bytes.extend_from_slice(&ip.octets());
    bytes.extend_from_slice(&port.to_be_bytes());
    bytes.extend_from_slice(&time.to_be_bytes());
    bytes
}

/// The call this wallet sends out.
pub(super) fn beacon(me: &GlauxIdentity, ip: Ipv4Addr, port: u16, time: u64) -> Option<Vec<u8>> {
    let tag = tag(&me.key(), time)?;
    let signature = me.sign_invite(&signed_part(&tag, ip, port, time));
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&tag);
    bytes.extend_from_slice(&ip.octets());
    bytes.extend_from_slice(&port.to_be_bytes());
    bytes.extend_from_slice(&time.to_be_bytes());
    bytes.extend_from_slice(&signature);
    (bytes.len() == SIZE).then_some(bytes)
}

fn local_peer(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local()
}

/// A contact's call, if it is one: fresh, from the address it names, and
/// signed by that contact's key.
pub(super) fn read(
    bytes: &[u8],
    from: SocketAddr,
    contacts: &Contacts,
    now: u64,
) -> Option<([u8; 32], SocketAddr)> {
    let bytes: &[u8; SIZE] = bytes.try_into().ok()?;
    let (magic, rest) = bytes.split_first_chunk::<4>()?;
    let (heard, rest) = rest.split_first_chunk::<16>()?;
    let (ip, rest) = rest.split_first_chunk::<4>()?;
    let (port, rest) = rest.split_first_chunk::<2>()?;
    let (time, rest) = rest.split_first_chunk::<8>()?;
    let signature: &[u8; 64] = rest.try_into().ok()?;
    let ip = Ipv4Addr::from(*ip);
    let port = u16::from_be_bytes(*port);
    let time = u64::from_be_bytes(*time);
    if magic != MAGIC
        || port == 0
        || time.abs_diff(now) > FRESH
        || from.ip() != IpAddr::V4(ip)
        || !local_peer(ip)
    {
        return None;
    }
    let message = signed_part(heard, ip, port, time);
    let signature = Signature::from_bytes(signature);
    contacts.iter().find_map(|(key, contact)| {
        if contact.endpoint.is_none() { return None; }
        let known: &VerifyingKey = &contact.verify;
        (tag(key, time).as_ref() == Some(heard) && known.verify_strict(&message, &signature).is_ok())
            .then_some((*key, SocketAddr::from((ip, port))))
    })
}

/// The address this computer uses inside its network. Nothing is sent.
pub(super) fn own_address() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if local_peer(ip) => Some(ip),
        _ => None,
    }
}

/// The socket for calls: joined to the group when the port is free; when
/// another wallet on this computer holds it, this one only calls out.
pub(super) fn socket(port: u16) -> io::Result<(UdpSocket, bool)> {
    let interface = own_address().unwrap_or(Ipv4Addr::UNSPECIFIED);
    let (socket, hearing) = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)) {
        Ok(socket) => (socket, true),
        Err(_) => (UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?, false),
    };
    if hearing && socket.join_multicast_v4(&GROUP, &interface).is_err() {
        return Ok((socket, false));
    }
    socket.set_multicast_ttl_v4(1)?;
    socket.set_read_timeout(Some(Duration::from_millis(400)))?;
    Ok((socket, hearing))
}

pub(super) fn target(port: u16) -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(GROUP, port))
}

#[cfg(test)]
mod tests {
    use super::checked::{Checked, TestResult};
    use super::super::{contacts, GlauxPeer};
    use super::*;

    fn people() -> TestResult<(GlauxIdentity, GlauxIdentity, GlauxIdentity)> {
        Ok((
            GlauxIdentity::from_profile_root(&[31; 32]).checked()?,
            GlauxIdentity::from_profile_root(&[32; 32]).checked()?,
            GlauxIdentity::from_profile_root(&[33; 32]).checked()?,
        ))
    }

    fn known(me: &GlauxIdentity, who: &GlauxIdentity) -> TestResult<Contacts> {
        let peer = GlauxPeer {
            key: who.key(),
            recipient: who.recipient(),
            endpoint: Some(SocketAddr::from(([203, 0, 113, 5], 4000))),
            i2p: None,
            also: Vec::new(),
            signal: None,
        };
        contacts(me, vec![peer]).map_err(|e| e.as_str().into())
    }

    #[test]
    fn a_contact_recognises_the_call_and_nobody_else_does() -> TestResult {
        let (alice, bob, carol) = people()?;
        let ip = Ipv4Addr::new(192, 168, 1, 20);
        let from = SocketAddr::from((ip, 50_000));
        let now = 1_800_000_000;
        let call = beacon(&bob, ip, 41_000, now).checked()?;
        assert_eq!(call.len(), SIZE);
        let alice_knows_bob = known(&alice, &bob)?;
        assert_eq!(
            read(&call, from, &alice_knows_bob, now.saturating_add(20)),
            Some((bob.key(), SocketAddr::from((ip, 41_000))))
        );
        // A new I2P-only invitation must not learn a route from an old beacon.
        let mut private = alice_knows_bob;
        let contact = private.get_mut(&bob.key()).checked()?;
        contact.endpoint = None;
        contact.i2p = Some(format!("{}.b32.i2p", "a".repeat(52)));
        assert_eq!(read(&call, from, &private, now), None);
        // Someone who does not know Bob learns nothing.
        assert_eq!(read(&call, from, &known(&alice, &carol)?, now), None);
        // The key is not in the call.
        assert!(!call.windows(32).any(|w| w == bob.key()));
        Ok(())
    }

    #[test]
    fn stale_moved_or_altered_calls_are_ignored() -> TestResult {
        let (alice, bob, _) = people()?;
        let ip = Ipv4Addr::new(192, 168, 1, 20);
        let now = 1_800_000_000;
        let call = beacon(&bob, ip, 41_000, now).checked()?;
        let book = known(&alice, &bob)?;
        let from = SocketAddr::from((ip, 50_000));
        assert_eq!(read(&call, from, &book, now.saturating_add(FRESH).saturating_add(1)), None);
        assert_eq!(read(&call, SocketAddr::from(([192, 168, 1, 99], 50_000)), &book, now), None);
        let mut altered = call.clone();
        if let Some(port) = altered.get_mut(24) {
            *port ^= 1;
        }
        assert_eq!(read(&altered, from, &book, now), None);
        let outside = beacon(&bob, Ipv4Addr::new(8, 8, 8, 8), 41_000, now).checked()?;
        assert_eq!(read(&outside, SocketAddr::from(([8, 8, 8, 8], 1)), &book, now), None);
        assert_eq!(read(call.get(..50).checked()?, from, &book, now), None);
        Ok(())
    }

    #[test]
    fn the_tag_changes_every_few_minutes() -> TestResult {
        let (_, bob, _) = people()?;
        let now = 1_800_000_000;
        assert_ne!(tag(&bob.key(), now), tag(&bob.key(), now.saturating_add(BUCKET)));
        assert_ne!(beacon(&bob, Ipv4Addr::new(10, 0, 0, 2), 1, now), None);
        Ok(())
    }
}
