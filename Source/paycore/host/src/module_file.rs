//! An encrypted, bounded snapshot inside an already leased open profile.
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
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

    fn path(&self) -> PathBuf {
        self.directory.join("state.bin")
    }

    pub(super) fn load<T: DeserializeOwned + Default>(&self) -> io::Result<T> {
        let path = self.path();
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {}
            Ok(_) => return Err(invalid()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
            Err(error) => return Err(error),
        }
        let mut bytes = Vec::new();
        let limit = u64::try_from(self.max.saturating_add(1)).map_err(|_| invalid())?;
        File::open(&path)?.take(limit).read_to_end(&mut bytes)?;
        let bytes = bytes.strip_prefix(VERSION).ok_or_else(invalid)?;
        let (nonce, encrypted) = bytes.split_first_chunk::<24>().ok_or_else(invalid)?;
        if bytes.len().saturating_add(VERSION.len()) > self.max {
            return Err(invalid());
        }
        let cipher = XChaCha20Poly1305::new((&*self.key).into());
        let plain = Zeroizing::new(
            cipher
                .decrypt(
                    XNonce::from_slice(nonce),
                    Payload {
                        msg: encrypted,
                        aad: self.domain,
                    },
                )
                .map_err(|_| invalid())?,
        );
        serde_json::from_slice(&plain).map_err(|_| invalid())
    }

    pub(super) fn save<T: Serialize>(&self, value: &T) -> io::Result<()> {
        let plain = Zeroizing::new(serde_json::to_vec(value).map_err(|_| invalid())?);
        if plain.len().saturating_add(44) > self.max {
            return Err(invalid());
        }
        let mut nonce = [0u8; 24];
        getrandom::getrandom(&mut nonce).map_err(|_| io::Error::other("module nonce"))?;
        let cipher = XChaCha20Poly1305::new((&*self.key).into());
        let encrypted = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &plain,
                    aad: self.domain,
                },
            )
            .map_err(|_| invalid())?;
        let directory = crate::private_dir(&self.directory)?;
        // Tempfile uses the extended-length path spelling on Windows.
        let directory = directory.canonicalize()?;
        let mut file = tempfile::NamedTempFile::new_in(&directory)?;
        file.write_all(VERSION)?;
        file.write_all(&nonce)?;
        file.write_all(&encrypted)?;
        file.as_file().sync_all()?;
        file.persist(directory.join("state.bin"))
            .map_err(|error| error.error)?;
        #[cfg(unix)]
        File::open(directory)?.sync_all()?;
        Ok(())
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "module data cannot be read or stored",
    )
}
