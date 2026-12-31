//! An encrypted, bounded snapshot inside an already leased open profile.
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305,
};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const VERSION: &[u8; 4] = b"GSM1";

pub(super) struct ModuleFile {
    directory: PathBuf,
    key: Zeroizing<[u8; 32]>,
    domain: &'static [u8],
    max: usize,
}

/// A direct-network grant lives alongside the external rollback guard,
/// never inside the encrypted module snapshot restored with a profile.
pub(super) struct ModuleDirectGrant {
    file: Option<ModuleFile>,
    allowed: bool,
}

/// Independent local witnesses. Creating an identifier grants no access.
/// Only an explicit choice writes the matching identifier to the route file.
/// A missing, damaged or foreign guard therefore cannot authorize a copy.
#[derive(Clone, Copy, Default)]
pub(super) struct RouteWitnesses {
    pub board: Option<[u8; 16]>,
    pub exchange: Option<[u8; 16]>,
}

impl RouteWitnesses {
    pub(super) fn load(places: &crate::Places, secrets: &crate::Secrets) -> Self {
        let read = |name: &str, domain: &'static [u8]| {
            let dir = crate::session::guard_path(places, &secrets.instance).ok()?.join(name);
            let file = ModuleFile::new(dir, &secrets.root, domain, 128).ok()?;
            if let Some(id) = file.load::<Option<[u8; 16]>>().ok()? { return Some(id); }
            let id = *crate::random::<16>().ok()?;
            file.save(&Some(id)).ok()?;
            Some(id)
        };
        Self {
            board: read("board-route", b"GrinSight board route v1"),
            exchange: read("exchange-route", b"GrinSight exchange route v1"),
        }
    }
}

impl ModuleDirectGrant {
    pub(super) fn new(
        guard: io::Result<PathBuf>,
        name: &str,
        root: &[u8; 32],
        domain: &'static [u8],
    ) -> Self {
        let file = guard.ok().and_then(|guard| ModuleFile::new(guard.join(name), root, domain, 128).ok());
        let allowed = file.as_ref().and_then(|file| file.load::<bool>().ok()).unwrap_or(false);
        Self { file, allowed }
    }

    /// A legacy grant was scoped to a particular route. Discard dormant
    /// grants on migration, including when the old route cannot be read.
    /// set(false) also blocks the current session on a failed write.
    pub(super) fn retain_if(mut self, applicable: bool) -> Self {
        if self.allowed && !applicable { let _ = self.set(false); }
        self
    }

    pub(super) fn allowed(&self) -> bool {
        self.allowed
    }

    pub(super) fn set(&mut self, allowed: bool) -> io::Result<()> {
        // Revocation takes effect in memory even if the storage reports an error.
        if !allowed {
            self.allowed = false;
        }
        self.file.as_ref().ok_or_else(invalid)?.save(&allowed)?;
        self.allowed = allowed;
        Ok(())
    }
}

impl ModuleFile {
    pub(super) fn new(
        directory: PathBuf,
        root: &[u8; 32],
        domain: &'static [u8],
        max: usize,
    ) -> io::Result<Self> {
        let mut key = Zeroizing::new([0; 32]);
        hkdf::Hkdf::<sha2::Sha256>::new(None, root)
            .expand(domain, key.as_mut())
            .map_err(|_| io::Error::other("module key"))?;
        Ok(Self {
            directory,
            key,
            domain,
            max,
        })
    }

    pub(super) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(super) fn load<T: DeserializeOwned + Default>(&self) -> io::Result<T> {
        match self.bytes("state.bin")? {
            Some(bytes) => self.decode(&bytes),
            None => Ok(T::default()),
        }
    }

    /// Compare typed records, including defaults filled by older readers.
    /// Do not retain plaintext copies of the two module records in memory.
    pub(super) fn check_current<T: Serialize + DeserializeOwned + Default>(&self, live: &T) -> io::Result<()> {
        compare_records(&self.load::<T>()?, live)
    }

    fn bytes(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        let path = self.directory.join(name);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {}
            Ok(_) => return Err(invalid()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
        let mut bytes = Vec::new();
        let limit = u64::try_from(self.max.saturating_add(1)).map_err(|_| invalid())?;
        File::open(&path)?.take(limit).read_to_end(&mut bytes)?;
        if bytes.len() > self.max {
            return Err(invalid());
        }
        Ok(Some(bytes))
    }

    fn decode<T: DeserializeOwned>(&self, bytes: &[u8]) -> io::Result<T> {
        self.decode_format(bytes, VERSION, self.domain)
    }

    fn decode_format<T: DeserializeOwned>(&self, bytes: &[u8], version: &[u8; 4], aad: &[u8]) -> io::Result<T> {
        let bytes = bytes.strip_prefix(version).ok_or_else(invalid)?;
        let (nonce, encrypted) = bytes.split_first_chunk::<24>().ok_or_else(invalid)?;
        let cipher = XChaCha20Poly1305::new((&*self.key).into());
        let plain = Zeroizing::new(
            cipher
                .decrypt(
                    nonce.into(),
                    Payload {
                        msg: encrypted,
                        aad,
                    },
                )
                .map_err(|_| invalid())?,
        );
        serde_json::from_slice(&plain).map_err(|_| invalid())
    }

    pub(super) fn save<T: Serialize>(&self, value: &T) -> io::Result<()> {
        self.write("state.bin", &self.encode_format(value, VERSION, self.domain)?)
    }

    fn encode_format<T: Serialize>(&self, value: &T, version: &[u8; 4], aad: &[u8]) -> io::Result<Vec<u8>> {
        let plain = Zeroizing::new(serde_json::to_vec(value).map_err(|_| invalid())?);
        if plain.len().saturating_add(44) > self.max {
            return Err(invalid());
        }
        let mut nonce = [0u8; 24];
        getrandom::getrandom(&mut nonce).map_err(|_| io::Error::other("module nonce"))?;
        let cipher = XChaCha20Poly1305::new((&*self.key).into());
        let encrypted = cipher
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg: &plain,
                    aad,
                },
            )
            .map_err(|_| invalid())?;
        Ok([version.as_slice(), nonce.as_slice(), encrypted.as_slice()].concat())
    }

    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let directory = crate::private_dir(&self.directory)?;
        // Tempfile uses the extended-length path spelling on Windows.
        let directory = directory.canonicalize()?;
        let mut file = tempfile::NamedTempFile::new_in(&directory)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        file.persist(directory.join(name))
            .map_err(|error| error.error)?;
        #[cfg(unix)]
        File::open(directory)?.sync_all()?;
        Ok(())
    }
}

fn compare_records<T: Serialize>(committed: &T, live: &T) -> io::Result<()> {
    use sha2::{Digest, Sha256};
    // Stream canonical typed JSON. Avoid two extra Vecs containing keys
    // and messages for a board that may already consume 16 MiB.
    struct Sink(Sha256);
    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }
    let digest = |value: &T| {
        let mut sink = Sink(Sha256::new());
        serde_json::to_writer(&mut sink, value).map_err(|_| invalid())?;
        Ok::<_, io::Error>(sink.0.finalize())
    };
    if digest(committed)? != digest(live)? { return Err(invalid()); }
    Ok(())
}

/// The exchange's last committed state is pinned outside the restorable profile.
/// The only information in the encrypted guard is a digest of the encrypted file.
#[cfg(feature = "exchange-orkoswap")]
pub(super) struct ExchangeFile {
    pub(super) data: ModuleFile,
    pub(super) witness: ModuleFile,
}

#[cfg(feature = "exchange-orkoswap")]
impl ExchangeFile {
    /// Unlike unlock this must not convert a legacy file or finish a staged write.
    pub(super) fn check_current<T: Serialize + DeserializeOwned + Default>(&self, live: &T) -> io::Result<()> {
        let expected: Option<String> = self.witness.load()?;
        let committed: T = match (expected, self.data.bytes("state.bin")?) {
            (None, None) => T::default(),
            (Some(digest), Some(bytes)) if Self::digest(&bytes) == digest => {
                self.data.decode_format(&bytes, Self::VERSION, Self::AAD)?
            }
            _ => return Err(invalid()),
        };
        compare_records(&committed, live)
    }

    /// Whether `load` would open the state. Unlike it, this neither pins a
    /// legacy file nor finishes a staged write.
    pub(super) fn check_readable<T: DeserializeOwned>(&self) -> io::Result<()> {
        let expected: Option<String> = self.witness.load()?;
        let current = self.data.bytes("state.bin")?;
        let Some(expected) = expected else {
            return current.map_or(Ok(()), |bytes| self.data.decode::<T>(&bytes).map(|_| ()));
        };
        let matching = |bytes: &Vec<u8>| Self::digest(bytes) == expected;
        let bytes = match current.filter(matching) {
            Some(bytes) => bytes,
            None => self.data.bytes("state.next")?.filter(matching).ok_or_else(invalid)?,
        };
        self.data.decode_format::<T>(&bytes, Self::VERSION, Self::AAD).map(|_| ())
    }

    const VERSION: &'static [u8; 4] = b"GSM2";
    const AAD: &'static [u8] = b"GrinSight exchange witnessed state v2";

    pub(super) fn directory(&self) -> &Path {
        self.data.directory()
    }

    fn digest(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(bytes))
    }

    fn publish(&self) -> io::Result<()> {
        let directory = self.directory().canonicalize()?;
        std::fs::rename(directory.join("state.next"), directory.join("state.bin"))?;
        #[cfg(unix)]
        File::open(directory)?.sync_all()?;
        Ok(())
    }

    pub(super) fn load<T: DeserializeOwned + Serialize + Default>(&self) -> io::Result<T> {
        let expected: Option<String> = self.witness.load()?;
        let current = self.data.bytes("state.bin")?;
        if let Some(expected) = expected {
            if let Some(bytes) = current.filter(|bytes| Self::digest(bytes) == expected) {
                return self.data.decode_format(&bytes, Self::VERSION, Self::AAD);
            }
            let staged = self.data.bytes("state.next")?
                .filter(|bytes| Self::digest(bytes) == expected).ok_or_else(invalid)?;
            let value = self.data.decode_format(&staged, Self::VERSION, Self::AAD)?;
            self.publish()?;
            return Ok(value);
        }
        // First open of a profile from a version without a witness. Authenticate
        // its state before pinning it. A new profile has no snapshot to pin.
        if let Some(bytes) = current {
            let value = self.data.decode(&bytes)?;
            // The upgraded blob also identifies itself to a future reader.
            self.save(&value)?;
            Ok(value)
        } else {
            Ok(T::default())
        }
    }

    pub(super) fn save<T: Serialize>(&self, value: &T) -> io::Result<()> {
        let bytes = self.data.encode_format(value, Self::VERSION, Self::AAD)?;
        self.data.write("state.next", &bytes)?;
        self.witness.save(&Self::digest(&bytes))?;
        self.publish()
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "module data cannot be read or stored",
    )
}

#[cfg(all(test, feature = "exchange-orkoswap"))]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    #[test]
    fn transfer_requires_committed_state_and_never_finishes_a_staged_write() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let file = ExchangeFile {
            data: ModuleFile::new(dir.path().join("data"), &[1; 32], b"test", 128).checked()?,
            witness: ModuleFile::new(dir.path().join("guard"), &[2; 32], b"test", 128).checked()?,
        };
        file.check_current(&0u64).checked()?;
        file.save(&1u64).checked()?;
        file.check_current(&1u64).checked()?;
        assert!(file.check_current(&0u64).is_err());
        let first = file.data.bytes("state.bin").checked()?.checked()?;
        let stage = file.data.encode_format(&2u64, ExchangeFile::VERSION, ExchangeFile::AAD).checked()?;
        file.data.write("state.next", &stage).checked()?;
        file.witness.save(&ExchangeFile::digest(&stage)).checked()?;
        assert!(file.check_current(&1u64).is_err());
        assert!(file.check_current(&2u64).is_err());
        assert_eq!(file.data.bytes("state.bin").checked()?.checked()?, first);
        assert_eq!(file.data.bytes("state.next").checked()?.checked()?, stage);
        Ok(())
    }

    #[test]
    fn two_open_module_files_isolate_profiles_and_keep_the_last_bounded_write() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let a = ModuleFile::new(dir.path().join("a"), &[1; 32], b"fixture", 128).checked()?;
        let b = ModuleFile::new(dir.path().join("b"), &[2; 32], b"fixture", 128).checked()?;
        a.save(&3u64).checked()?;
        b.save(&7u64).checked()?;
        assert!(b.save(&"x".repeat(128)).is_err());
        assert_eq!(a.load::<u64>().checked()?, 3);
        assert_eq!(b.load::<u64>().checked()?, 7);
        b.write("state.bin", &a.bytes("state.bin").checked()?.checked()?).checked()?;
        assert!(b.load::<u64>().is_err());
        assert_eq!(a.load::<u64>().checked()?, 3);
        Ok(())
    }

    #[test]
    fn legacy_state_is_pinned_and_an_interrupted_commit_opens_the_committed_version() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let snapshot = ExchangeFile {
            data: ModuleFile::new(dir.path().join("profile"), &[17; 32], b"test exchange", 256).checked()?,
            witness: ModuleFile::new(dir.path().join("guard"), &[17; 32], b"test witness", 256).checked()?,
        };
        snapshot.data.save(&1u64).checked()?;
        assert_eq!(snapshot.load::<u64>().checked()?, 1);
        assert!(snapshot.witness.load::<Option<String>>().checked()?.is_some());
        let next = snapshot.data.encode_format(&2u64, ExchangeFile::VERSION, ExchangeFile::AAD).checked()?;
        snapshot.data.write("state.next", &next).checked()?;
        assert_eq!(snapshot.load::<u64>().checked()?, 1, "the staged write has not been committed");
        snapshot.witness.save(&ExchangeFile::digest(&next)).checked()?;
        assert_eq!(snapshot.load::<u64>().checked()?, 2, "complete the committed write on restart");
        assert_eq!(snapshot.load::<u64>().checked()?, 2);
        let witness = snapshot.witness.directory().join("state.bin");
        let aside = snapshot.witness.directory().join("held");
        std::fs::rename(&witness, &aside).checked()?;
        assert!(snapshot.load::<u64>().is_err(), "a missing witness is not a legacy snapshot");
        std::fs::rename(aside, witness).checked()?;
        snapshot.data.write("state.bin", b"damaged").checked()?;
        assert!(snapshot.load::<u64>().is_err());
        Ok(())
    }
}

/// Keep the former boolean in the on-disk format without trusting its value.
pub(super) fn discard_legacy_grant<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    <bool as serde::Deserialize>::deserialize(d).map(|_| false)
}

#[cfg(test)]
pub(super) fn fixture(route: crate::connection::Route) -> crate::checked::TestResult<(tempfile::TempDir, crate::session::Places, crate::profile::Secrets)> {
    use crate::{checked::Checked, profile::Secrets, session::Places};
    let home = tempfile::tempdir().checked()?;
    let places = Places {
        profile: home.path().join("profile"),
        guard_root: home.path().join("guard"),
        previous_guard_root: None,
        nostr: None,
        chain: None,
        onion: None,
        device_key: None,
        tor: crate::chain::TorSet::managed(route, fly_paycore_clock::LocalClock::system()),
        clock: fly_paycore_clock::LocalClock::system(),
    };
    let secrets = Secrets {
        network: crate::profile::Network::Automated,
        seed: Zeroizing::new(Vec::new()),
        root: Zeroizing::new([7; 32]),
        guard_wrap: Zeroizing::new([8; 32]),
        instance: [9; 16],
        account: 0,
        backup_pending: false,
    };
    Ok((home, places, secrets))
}
