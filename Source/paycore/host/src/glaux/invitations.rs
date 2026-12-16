//! Encrypted journal of invitations issued by this profile.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::path::Path;
use zeroize::Zeroizing;

const FILE: &str = "invitations-v1";
const DOMAIN: &[u8] = b"GrinSight GlauxMail issued invitations v1";
const MAX_BYTES: usize = 256 * 1024;
const SEALED_OVERHEAD: usize = 24 + 16; // XChaCha20 nonce and authentication tag.
const STORAGE: &str = "GlauxMail invitations could not be saved";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    issued_at: u64,
    expires: u64,
    listing: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManualCard {
    wire: String,
    endpoint: Option<SocketAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    i2p: Option<String>,
    expires: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    entries: Vec<Entry>,
    manual: Option<ManualCard>,
}

pub(super) struct Issued {
    key: Zeroizing<[u8; 32]>,
    journal: Option<Journal>,
}

impl Issued {
    pub(super) fn new(dir: &Path, root: &[u8; 32]) -> io::Result<Self> {
        let mut key = Zeroizing::new([0u8; 32]);
        Hkdf::<Sha256>::new(Some(DOMAIN), root)
            .expand(b"XChaCha20-Poly1305", &mut key[..])
            .map_err(|_| io::Error::other("could not derive GlauxMail invitation journal key"))?;
        let journal = read(dir, &key).ok();
        Ok(Self { key, journal })
    }

    pub(super) fn latest_manual(&self, endpoint: Option<SocketAddr>, i2p: Option<&str>, now: u64) -> &str {
        self.journal
            .as_ref()
            .and_then(|journal| journal.manual.as_ref())
            .filter(|card| card.endpoint == endpoint && card.i2p.as_deref() == i2p && card.expires > now)
            .map_or("", |card| card.wire.as_str())
    }

    pub(super) fn list(&self) -> Result<Value, String> {
        let journal = self.journal.as_ref().ok_or("GlauxMail invitations could not be read")?;
        let invitations: Vec<_> = journal.entries.iter().rev().map(|entry| {
            let mut view = json!({"issued_at": entry.issued_at, "expires": entry.expires, "source": "manual"});
            if let Some(listing) = &entry.listing {
                view = json!({"issued_at": entry.issued_at, "expires": entry.expires, "source": "board", "listing": listing});
            }
            view
        }).collect();
        Ok(json!({"invitations": invitations}))
    }

    pub(super) fn add(
        &mut self,
        dir: &Path,
        wire: &str,
        addresses: (Option<SocketAddr>, Option<String>),
        issued_at: u64,
        expires: u64,
        listing: Option<[u8; 32]>,
    ) -> Result<(), String> {
        let mut next = self.journal.clone().ok_or("GlauxMail invitations could not be read")?;
        next.entries.push(Entry {
            issued_at,
            expires,
            listing: listing.as_ref().map(|id| super::hex(id)),
        });
        if listing.is_none() {
            next.manual = Some(ManualCard { wire: wire.into(), endpoint: addresses.0, i2p: addresses.1, expires });
        }
        write(dir, &self.key, &mut next, issued_at).map_err(|error| {
            if error.kind() == io::ErrorKind::FileTooLarge {
                "The GlauxMail invitation journal is full of active invitations. Wait for one to expire."
            } else {
                STORAGE
            }
        })?;
        self.journal = Some(next);
        Ok(())
    }
}

fn read(dir: &Path, key: &[u8; 32]) -> io::Result<Journal> {
    let file = match File::open(dir.join(FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Journal::default()),
        Err(error) => return Err(error),
    };
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid GlauxMail invitation journal");
    let mut data = Vec::new();
    let limit = u64::try_from(MAX_BYTES.saturating_add(1)).map_err(|_| invalid())?;
    file.take(limit).read_to_end(&mut data)?;
    if data.len() > MAX_BYTES {
        return Err(invalid());
    }
    let (nonce, ciphertext) = data.split_first_chunk::<24>().ok_or_else(invalid)?;
    let plaintext = Zeroizing::new(XChaCha20Poly1305::new(key.into())
        .decrypt(XNonce::from_slice(nonce), Payload { msg: ciphertext, aad: DOMAIN })
        .map_err(|_| invalid())?);
    serde_json::from_slice(&plaintext).map_err(|_| invalid())
}

fn write(dir: &Path, key: &[u8; 32], journal: &mut Journal, now: u64) -> io::Result<()> {
    let fits = |bytes: usize| bytes.saturating_add(SEALED_OVERHEAD) <= MAX_BYTES;
    let mut plaintext = Zeroizing::new(serde_json::to_vec(journal)?);
    if !fits(plaintext.len()) {
        journal.entries.retain(|entry| entry.expires > now);
        if journal.manual.as_ref().is_some_and(|card| card.expires <= now) {
            journal.manual = None;
        }
        plaintext = Zeroizing::new(serde_json::to_vec(journal)?);
        if !fits(plaintext.len()) {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
    }
    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut nonce).map_err(|_| io::Error::other("no randomness"))?;
    let ciphertext = XChaCha20Poly1305::new(key.into())
        .encrypt(XNonce::from_slice(&nonce), Payload { msg: &plaintext, aad: DOMAIN })
        .map_err(|_| io::Error::other(STORAGE))?;
    #[cfg(windows)]
    let dir = dir.canonicalize()?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(&nonce)?;
    file.write_all(&ciphertext)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(dir.join(FILE))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_journal_keeps_live_invitations_and_reclaims_expired_history() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = [4; 32];
        let endpoint = SocketAddr::from(([127, 0, 0, 1], 8000));
        let mut issued = Issued::new(dir.path(), &root)?;
        let entry = Entry { issued_at: 1, expires: 8, listing: Some("a".repeat(64)) };
        let mut journal = Journal::default();
        let available = MAX_BYTES - SEALED_OVERHEAD - serde_json::to_vec(&journal)?.len();
        let entry_len = serde_json::to_vec(&entry)?.len() + 1;
        journal.entries = vec![entry; (available + 1) / entry_len];
        if let Some(first) = journal.entries.first_mut() { first.expires = 9; }
        write(dir.path(), &issued.key, &mut journal, 1)?;
        issued.journal = Some(journal);
        let wire = "synthetic manual card".repeat(40);
        assert!(issued.add(dir.path(), &wire, (Some(endpoint), None), 2, 100, None).is_err());
        let on_disk = read(dir.path(), &issued.key)?;
        assert!(on_disk.entries.len() > 100);
        assert!(on_disk.manual.is_none());
        issued.add(dir.path(), &wire, (Some(endpoint), None), 8, 100, None).map_err(io::Error::other)?;
        let restored = Issued::new(dir.path(), &root)?;
        assert_eq!(restored.latest_manual(Some(endpoint), None, 11), wire);
        let entries = read(dir.path(), &restored.key)?.entries;
        assert_eq!(entries.iter().map(|entry| entry.expires).collect::<Vec<_>>(), [9, 100]);
        Ok(())
    }

    // SECURITY PROBE (audit 16.12.2026): report-13 A8 - an invitation journal that cannot be read.
    #[test]
    fn sec_probe_unreadable_invitation_journal_stops_new_invitations() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = [4; 32];
        let endpoint = SocketAddr::from(([127, 0, 0, 1], 8000));
        let mut issued = Issued::new(dir.path(), &root)?;
        println!("PROBE invitations healthy add={:?}", issued.add(dir.path(), "first card", (Some(endpoint), None), 10, 1000, None));
        let file = dir.path().join(FILE);
        let good = std::fs::read(&file)?;
        let mut flipped = good.clone();
        if let Some(last) = flipped.last_mut() { *last ^= 1; }
        for (name, bytes) in [("one_bit_flipped", flipped), ("truncated_to_10", good[..10].to_vec()), ("empty_file", Vec::new())] {
            std::fs::write(&file, &bytes)?;
            let mut results = Vec::new();
            for _ in 0..2 {
                let mut reopened = Issued::new(dir.path(), &root)?;
                results.push(format!("journal_read={} list={} add={:?} latest_manual={:?}", reopened.journal.is_some(),
                    reopened.list().map(|_| "ok").unwrap_or_else(|e| if e.is_empty() { "err" } else { "err" }),
                    reopened.add(dir.path(), "new card", (Some(endpoint), None), 20, 2000, None),
                    reopened.latest_manual(Some(endpoint), None, 30)));
            }
            println!("PROBE invitations damage={name} reopen_twice={results:?} damaged_file_left_in_place={}", std::fs::read(&file)? == bytes);
        }
        std::fs::write(&file, &good)?;
        let mut restored = Issued::new(dir.path(), &root)?;
        println!("PROBE invitations restored_by_hand add={:?}", restored.add(dir.path(), "new card", (Some(endpoint), None), 20, 2000, None));
        // control: no file at all is an empty journal
        let empty = tempfile::tempdir()?;
        let mut fresh = Issued::new(empty.path(), &root)?;
        println!("PROBE invitations missing_file add={:?}", fresh.add(empty.path(), "new card", (Some(endpoint), None), 20, 2000, None));
        Ok(())
    }
}
