//! One-shot NTPv4 message with NTS extensions (RFC 8915 §5).
use super::N;
use aes_siv::{siv::Aes128Siv, KeyInit};
use ring::rand::{SecureRandom, SystemRandom};
use zeroize::Zeroizing;

const UNIQUE: u16 = 0x0104;
const COOKIE: u16 = 0x0204;
const AUTH: u16 = 0x0404;

fn extension(packet: &mut Vec<u8>, kind: u16, data: &[u8]) -> N<()> {
    let len = u16::try_from(data.len())
        .ok()
        .and_then(|n| n.checked_add(4))
        .ok_or("nts-length")?;
    if !len.is_multiple_of(4) || len < 16 {
        return Err("nts-length");
    }
    packet.extend(kind.to_be_bytes());
    packet.extend(len.to_be_bytes());
    packet.extend(data);
    Ok(())
}

fn seal(packet: &mut Vec<u8>, key: &[u8; 32], nonce: &[u8; 16]) -> N<()> {
    let mut siv = Aes128Siv::new_from_slice(key).map_err(|_| "nts-key")?;
    // RFC 5297: the nonce is the final associated data component.
    let tag = siv
        .encrypt([packet.as_slice(), nonce.as_slice()], &[])
        .map_err(|_| "nts-tag")?;
    let mut body = vec![0, 16, 0, 16];
    body.extend(nonce);
    body.extend(tag);
    extension(packet, AUTH, &body)
}

type Query = (Zeroizing<Vec<u8>>, [u8; 32], [u8; 8]);
pub(super) fn query(cookie: &[u8], key: &[u8; 32]) -> N<Query> {
    let (mut id, mut nonce, mut origin) = ([0; 32], [0; 16], [0; 8]);
    let rng = SystemRandom::new();
    for buf in [
        id.as_mut_slice(),
        nonce.as_mut_slice(),
        origin.as_mut_slice(),
    ] {
        rng.fill(buf).map_err(|_| "nts-random")?;
    }
    // Random transmit nonce for a one-shot request. Do not send the wallet clock.
    let mut packet = Zeroizing::new(vec![0x23, 0, 6, 0xec]);
    packet.resize(40, 0);
    packet.extend(origin);
    extension(&mut packet, UNIQUE, &id)?;
    extension(&mut packet, COOKIE, cookie)?;
    seal(&mut packet, key, &nonce)?;
    Ok((packet, id, origin))
}

fn lengths(data: &[u8]) -> N<(u16, u16)> {
    let [a, b, c, d, ..] = data else {
        return Err("nts-length");
    };
    Ok((u16::from_be_bytes([*a, *b]), u16::from_be_bytes([*c, *d])))
}

fn field(data: &[u8]) -> N<(u16, &[u8], &[u8])> {
    let (kind, n) = lengths(data)?;
    if !n.is_multiple_of(4) || n < 16 {
        return Err("nts-length");
    }
    let (raw, rest) = data.split_at_checked(usize::from(n)).ok_or("nts-length")?;
    Ok((kind, raw.get(4..).ok_or("nts-length")?, rest))
}

fn padded(data: &[u8], len: u16) -> N<(&[u8], &[u8])> {
    let (value, after) = data
        .split_at_checked(usize::from(len))
        .ok_or("nts-length")?;
    let (padding, rest) = after
        .split_at_checked(usize::from(len.wrapping_neg() % 4))
        .ok_or("nts-length")?;
    if padding.iter().any(|&b| b != 0) {
        return Err("nts-padding");
    }
    Ok((value, rest))
}

fn authenticate(key: &[u8; 32], prefix: &[u8], body: &[u8]) -> N<()> {
    let (n, c) = lengths(body)?;
    if !(1..=64).contains(&n) || c < 16 {
        return Err("nts-length");
    }
    let (nonce, more) = padded(body.get(4..).ok_or("nts-length")?, n)?;
    let (ciphertext, rest) = padded(more, c)?;
    if rest.iter().any(|&b| b != 0) {
        return Err("nts-padding");
    }
    let mut siv = Aes128Siv::new_from_slice(key).map_err(|_| "nts-key")?;
    let decoded = Zeroizing::new(
        siv.decrypt([prefix, nonce], ciphertext)
            .map_err(|_| "nts-auth")?,
    );
    let mut encrypted_fields = decoded.as_slice();
    while !encrypted_fields.is_empty() {
        let (kind, _, tail) = field(encrypted_fields)?;
        if kind != COOKIE {
            return Err("nts-encrypted-field");
        }
        encrypted_fields = tail;
    }
    Ok(())
}

pub(super) fn verify(packet: &[u8], key: &[u8; 32], id: &[u8; 32], origin: &[u8; 8]) -> N<u64> {
    let (header, fields) = packet.split_at_checked(48).ok_or("nts-length")?;
    let [flags, stratum, ..] = header else {
        return Err("nts-header");
    };
    if flags & 0x3f != 0x24 || flags >> 6 == 3 || !(1..=15).contains(stratum) {
        return Err("nts-state");
    }
    if header.get(24..32) != Some(origin.as_slice()) {
        return Err("nts-origin");
    }
    let (kind, uid, tail) = field(fields)?;
    if kind != UNIQUE || uid != id {
        return Err("nts-id");
    }
    let (kind, body, rest) = field(tail)?;
    if kind != AUTH || !rest.is_empty() {
        return Err("nts-fields");
    }
    let at = packet.len().checked_sub(tail.len()).ok_or("nts-length")?;
    authenticate(key, packet.get(..at).ok_or("nts-length")?, body)?;
    let raw = header
        .get(40..44)
        .ok_or("nts-length")?
        .try_into()
        .map_err(|_| "nts-length")?;
    if header.get(40..48) == Some(&[0; 8]) {
        return Err("nts-zero");
    }
    // Unfold NTP eras across February 2036 in the 1970..2106 window.
    Ok(u64::from(
        u32::from_be_bytes(raw).wrapping_sub(2_208_988_800),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: [u8; 32] = [9; 32];
    const ORIGIN: [u8; 8] = [4; 8];
    const KEY: [u8; 32] = [3; 32];

    fn prefix(seconds: u32, flags: u8, stratum: u8) -> N<Vec<u8>> {
        let mut p = vec![flags, stratum, 6, 0xec];
        p.resize(24, 0);
        p.extend(ORIGIN);
        for _ in 0..2 {
            p.extend(seconds.wrapping_add(2_208_988_800).to_be_bytes());
            p.extend([1u8; 4]);
        }
        extension(&mut p, UNIQUE, &ID)?;
        Ok(p)
    }

    fn response(seconds: u32, flags: u8, stratum: u8) -> N<Vec<u8>> {
        let mut p = prefix(seconds, flags, stratum)?;
        seal(&mut p, &KEY, &[5; 16])?;
        Ok(p)
    }

    #[test]
    fn openssl_time_response_with_encrypted_cookie() -> N<()> {
        // Independently generated with OpenSSL EVP AES-128-SIV. The two
        // AAD inputs are the header with UID, then the nonce. Plaintext
        // is a cookie extension 02 04 00 24 followed by bytes 00..1f.
        let mut packet = prefix(1_800_000_000, 0x24, 2)?;
        let key: [u8; 32] = (0u8..32)
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| "test")?;
        let mut body = vec![0, 16, 0, 52];
        body.extend([5; 16]);
        body.extend([
            63, 161, 62, 70, 204, 142, 26, 65, 54, 200, 218, 199, 175, 92, 32, 67, 116, 98, 26,
            118, 59, 55, 50, 64, 74, 69, 231, 240, 41, 108, 26, 197, 254, 234, 252, 51, 128, 0,
            113, 71, 174, 224, 76, 188, 196, 182, 231, 24, 244, 108, 246, 116,
        ]);
        extension(&mut packet, AUTH, &body)?;
        assert_eq!(verify(&packet, &key, &ID, &ORIGIN), Ok(1_800_000_000));
        *packet.last_mut().ok_or("test")? ^= 1;
        assert_eq!(verify(&packet, &key, &ID, &ORIGIN), Err("nts-auth"));
        Ok(())
    }

    #[test]
    fn only_authenticated_time_for_this_query() -> N<()> {
        let valid = response(1_800_000_000, 0x24, 2)?;
        let read = |p: &[u8]| verify(p, &KEY, &ID, &ORIGIN);
        assert_eq!(read(&valid), Ok(1_800_000_000));
        assert_eq!(read(&response(2_200_000_000, 0x24, 1)?), Ok(2_200_000_000));
        assert_eq!(verify(&valid, &[6; 32], &ID, &ORIGIN), Err("nts-auth"));
        assert_eq!(verify(&valid, &KEY, &[2; 32], &ORIGIN), Err("nts-id"));
        assert_eq!(verify(&valid, &KEY, &ID, &[5; 8]), Err("nts-origin"));
        for n in 0..valid.len() {
            assert!(read(valid.get(..n).ok_or("test")?).is_err());
            let mut corrupt = valid.clone();
            *corrupt.get_mut(n).ok_or("test")? ^= 1;
            assert!(read(&corrupt).is_err());
        }
        let mut extra = valid;
        extension(&mut extra, UNIQUE, &ID)?;
        assert!(read(&extra).is_err());
        for (flags, stratum) in [(0xe4, 1), (0x23, 2), (0x24, 0), (0x24, 16)] {
            assert_eq!(
                read(&response(1_800_000_000, flags, stratum)?),
                Err("nts-state")
            );
        }
        Ok(())
    }

    #[test]
    fn every_request_gets_fresh_nonces() -> N<()> {
        let (first, id, origin) = query(&[1; 64], &KEY)?;
        let (second, other, other_origin) = query(&[1; 64], &KEY)?;
        assert_ne!(id, other);
        assert_ne!(origin, other_origin);
        assert_ne!(first.as_slice(), second.as_slice());
        let (_, fields) = first.split_at_checked(48).ok_or("test")?;
        let (kind, uid, tail) = field(fields)?;
        assert_eq!((kind, uid), (UNIQUE, id.as_slice()));
        let (kind, cookie, tail) = field(tail)?;
        assert_eq!((kind, cookie), (COOKIE, [1; 64].as_slice()));
        let (kind, auth, tail) = field(tail)?;
        assert_eq!(kind, AUTH);
        assert!(tail.is_empty());
        authenticate(&KEY, first.get(..152).ok_or("test")?, auth)
    }
}
