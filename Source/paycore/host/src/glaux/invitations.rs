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
const MAX_BYTES: u64 = 256 * 1024;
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
    endpoint: SocketAddr,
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

    pub(super) fn latest_manual(&self, endpoint: Option<SocketAddr>, now: u64) -> &str {
        self.journal
            .as_ref()
            .and_then(|journal| journal.manual.as_ref())
            .filter(|card| Some(card.endpoint) == endpoint && card.expires > now)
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
        endpoint: SocketAddr,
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
            next.manual = Some(ManualCard { wire: wire.into(), endpoint, expires });
        }
        write(dir, &self.key, &next).map_err(|_| STORAGE)?;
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
    file.take(MAX_BYTES.saturating_add(1)).read_to_end(&mut data)?;
    if u64::try_from(data.len()).map_err(|_| invalid())? > MAX_BYTES {
        return Err(invalid());
    }
    let (nonce, ciphertext) = data.split_first_chunk::<24>().ok_or_else(invalid)?;
    let plaintext = Zeroizing::new(XChaCha20Poly1305::new(key.into())
        .decrypt(XNonce::from_slice(nonce), Payload { msg: ciphertext, aad: DOMAIN })
        .map_err(|_| invalid())?);
    serde_json::from_slice(&plaintext).map_err(|_| invalid())
}

fn write(dir: &Path, key: &[u8; 32], journal: &Journal) -> io::Result<()> {
    let plaintext = Zeroizing::new(serde_json::to_vec(journal)?);
    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut nonce).map_err(|_| io::Error::other("no randomness"))?;
    let ciphertext = XChaCha20Poly1305::new(key.into())
        .encrypt(XNonce::from_slice(&nonce), Payload { msg: &plaintext, aad: DOMAIN })
        .map_err(|_| io::Error::other(STORAGE))?;
    let len = nonce.len().saturating_add(ciphertext.len());
    if u64::try_from(len).map_err(|_| io::Error::other(STORAGE))? > MAX_BYTES {
        return Err(io::Error::other(STORAGE));
    }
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
