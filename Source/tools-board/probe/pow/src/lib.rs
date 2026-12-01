#![forbid(unsafe_code)]

//! NIP-13 search over the canonical NIP-01 event ID. Signing is a separate step.

use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};

pub struct EventTemplate<'a> {
    pub pubkey: &'a str,
    pub created_at: u64,
    pub kind: u32,
    pub tags: &'a [Vec<String>],
    pub content: &'a str,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Solution {
    pub nonce: u64,
    pub id: [u8; 32],
    pub attempts: u64,
    pub encoded_bytes: usize,
}

#[derive(Debug)]
pub enum Error {
    PublicKey,
    Kind,
    ExistingNonce,
    Difficulty,
    Encoding(serde_json::Error),
    Cancelled,
    Exhausted,
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Encoding(error)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::PublicKey => "expected a lowercase 32-byte hex public key",
            Self::Kind => "event kind exceeds the NIP-01 range",
            Self::ExistingNonce => "template already has a nonce tag",
            Self::Difficulty => "difficulty exceeds the SHA-256 digest width",
            Self::Encoding(_) => "could not encode the NIP-01 event",
            Self::Cancelled => "proof of work cancelled",
            Self::Exhausted => "nonce space exhausted",
        })
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Encoding(error) => Some(error),
            _ => None,
        }
    }
}

pub fn leading_zero_bits(id: &[u8; 32]) -> u16 {
    let mut total = 0;
    for byte in id {
        total += u16::try_from(byte.leading_zeros()).unwrap_or(8);
        if *byte != 0 {
            break;
        }
    }
    total
}

/// The tag is appended in this order when constructing the unsigned event.
pub fn nonce_tag(nonce: u64, difficulty: u16) -> Vec<String> {
    vec!["nonce".into(), nonce.to_string(), difficulty.to_string()]
}

fn serialize_around_nonce(
    event: &EventTemplate<'_>,
    difficulty: u16,
) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let mut prefix = b"[0,".to_vec();
    serde_json::to_writer(&mut prefix, event.pubkey)?;
    prefix.push(b',');
    serde_json::to_writer(&mut prefix, &event.created_at)?;
    prefix.push(b',');
    serde_json::to_writer(&mut prefix, &event.kind)?;
    prefix.extend_from_slice(b",[");
    for tag in event.tags {
        serde_json::to_writer(&mut prefix, tag)?;
        prefix.push(b',');
    }
    prefix.extend_from_slice(b"[\"nonce\",\"");

    let mut suffix = b"\",\"".to_vec();
    suffix.extend_from_slice(itoa::Buffer::new().format(difficulty).as_bytes());
    suffix.extend_from_slice(b"\"]],");
    serde_json::to_writer(&mut suffix, event.content)?;
    suffix.push(b']');
    Ok((prefix, suffix))
}

/// Retain the template verbatim and append the returned nonce tag before signing.
/// Start a new search if the timestamp, content, tags or public key change.
pub fn mine(
    event: &EventTemplate<'_>,
    difficulty: u16,
    first_nonce: u64,
    cancelled: &AtomicBool,
) -> Result<Solution, Error> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    if difficulty > 256 {
        return Err(Error::Difficulty);
    }
    if event.pubkey.len() != 64
        || !event
            .pubkey
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(Error::PublicKey);
    }
    if u16::try_from(event.kind).is_err() {
        return Err(Error::Kind);
    }
    if event
        .tags
        .iter()
        .any(|tag| tag.first().is_some_and(|name| name == "nonce"))
    {
        return Err(Error::ExistingNonce);
    }

    let (prefix, suffix) = serialize_around_nonce(event, difficulty)?;
    let mut prepared = Sha256::new();
    prepared.update(&prefix);
    let mut decimal = itoa::Buffer::new();
    let mut nonce = first_nonce;
    loop {
        if nonce & 1023 == 0 && cancelled.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let nonce_bytes = decimal.format(nonce).as_bytes();
        let mut sha = prepared.clone();
        sha.update(nonce_bytes);
        sha.update(&suffix);
        let id = sha.finalize().into();
        if leading_zero_bits(&id) >= difficulty {
            if cancelled.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let attempts = nonce
                .checked_sub(first_nonce)
                .and_then(|count| count.checked_add(1))
                .ok_or(Error::Exhausted)?;
            let encoded_bytes = prefix
                .len()
                .saturating_add(nonce_bytes.len())
                .saturating_add(suffix.len());
            return Ok(Solution {
                nonce,
                id,
                attempts,
                encoded_bytes,
            });
        }
        nonce = nonce.checked_add(1).ok_or(Error::Exhausted)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Public field from the example in NIP-13. There is no signing key here.
    const PUBLIC: &str = "a48380f4cfcc1ad5378294fcac36439770f9c878dd880ffa94bb74ea54a6f243";

    #[test]
    fn the_published_nip_13_vector_matches() -> Result<(), Error> {
        let event = EventTemplate {
            pubkey: PUBLIC,
            created_at: 1_651_794_653,
            kind: 1,
            tags: &[],
            content: "It's just me mining my own business",
        };
        let proof = mine(&event, 20, 776_797, &AtomicBool::new(false))?;
        let actual: String = proof.id.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(
            actual,
            "000006d8c378af1779d2feebc7603a125d99eca0ccf1085959b307f64e5dd358"
        );
        assert_eq!(proof.attempts, 1);
        assert_eq!(leading_zero_bits(&proof.id), 21);
        Ok(())
    }

    #[test]
    fn search_matches_full_serialization_with_unicode_and_escapes() -> Result<(), Error> {
        let tags = vec![
            vec!["d".into(), "тест".into()],
            vec!["t".into(), "GRIN".into()],
        ];
        let event = EventTemplate {
            pubkey: PUBLIC,
            created_at: 1_770_000_000,
            kind: 30_402,
            tags: &tags,
            content: "木\n\t\"\\\r\u{8}\u{c}",
        };
        let proof = mine(&event, 10, 7, &AtomicBool::new(false))?;
        let mut mined_tags = tags.clone();
        mined_tags.push(nonce_tag(proof.nonce, 10));
        let encoded = serde_json::to_vec(&(
            0_u8,
            event.pubkey,
            event.created_at,
            event.kind,
            mined_tags,
            event.content,
        ))?;
        let expected: [u8; 32] = Sha256::digest(&encoded).into();
        assert_eq!(proof.id, expected);
        assert_eq!(proof.encoded_bytes, encoded.len());
        assert_eq!(proof.attempts, proof.nonce - 6);
        assert!(leading_zero_bits(&proof.id) >= 10);
        assert_eq!(leading_zero_bits(&[0; 32]), 256);
        Ok(())
    }

    #[test]
    fn cancelled_and_invalid_searches_do_not_supply_a_proof() {
        let mut event = EventTemplate {
            pubkey: PUBLIC,
            created_at: 0,
            kind: 30_402,
            tags: &[],
            content: "",
        };
        let ready = AtomicBool::new(false);
        assert!(matches!(
            mine(&event, 16, 0, &AtomicBool::new(true)),
            Err(Error::Cancelled)
        ));
        assert!(matches!(
            mine(&event, 257, 0, &ready),
            Err(Error::Difficulty)
        ));
        assert!(matches!(
            mine(&event, 256, u64::MAX, &ready),
            Err(Error::Exhausted)
        ));
        let tags = vec![nonce_tag(7, 16)];
        event.tags = &tags;
        assert!(matches!(
            mine(&event, 16, 0, &ready),
            Err(Error::ExistingNonce)
        ));
    }
}
