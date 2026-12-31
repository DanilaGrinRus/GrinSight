//! Reader of the interchange format, written apart from the writer: no
//! dependency on it, the live profile, endpoints or dispatch. The tests read
//! the published vectors with it; `host.profile.verify_transfer` checks a
//! file with it and writes nothing.
use super::{Document, Network};
use chacha20poly1305::{
    aead::{AeadInOut, KeyInit},
    XChaCha20Poly1305,
};
use std::io::{self, Read, Write};
use zeroize::Zeroizing;

/// Why a file was not read. Nothing of the file or the password is in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refused {
    /// Not a transfer file, or cut before the end of its header.
    NotTransfer,
    /// A transfer file of a format this version does not read.
    Format,
    /// A transfer file of another network.
    OtherNetwork,
    /// A password no transfer file can have: too short or too long.
    Password,
    /// The length does not fit the header: cut, joined or padded.
    Length,
    /// The seal does not open: another password, or changed bytes.
    Sealed,
    /// Opened, and the contents are not a valid document of this network.
    Contents,
}

impl Refused {
    /// The code given to the interface.
    pub(super) fn kind(self) -> &'static str {
        match self {
            Refused::NotTransfer => "transfer_not_a_file",
            Refused::Format => "transfer_format",
            Refused::OtherNetwork => "transfer_other_network",
            Refused::Password => "transfer_password",
            Refused::Length => "transfer_damaged",
            Refused::Sealed => "transfer_password_or_damaged",
            Refused::Contents => "transfer_contents",
        }
    }
}

pub(super) fn read(source: impl Read, network: Network, password: &str) -> Result<Document, Refused> {
    let body = body(source, network, 1, |salt| {
        if password.len() > 512 || password.chars().count() < 12 {
            return Err(Refused::Password);
        }
        let mut key = Zeroizing::new([0u8; 32]);
        let params = scrypt::Params::new(17, 8, 1).map_err(|_| Refused::Sealed)?;
        scrypt::scrypt(password.as_bytes(), salt, &params, key.as_mut()).map_err(|_| Refused::Sealed)?;
        Ok(key)
    })?;
    parse(&body, network)
}

/// The version of the frame, if these bytes begin as a file of ours.
pub(super) fn version(bytes: &[u8]) -> Option<u8> {
    bytes.strip_prefix(b"GrinSight-Move-1").and_then(|rest| rest.first()).copied()
}

/// The opened contents of a frame of this version and network. `key` is asked
/// only for a file of the right length.
pub(super) fn body(
    mut source: impl Read,
    network: Network,
    version: u8,
    key: impl FnOnce(&[u8]) -> Result<Zeroizing<[u8; 32]>, Refused>,
) -> Result<Zeroizing<Vec<u8>>, Refused> {
    let mut header = [0u8; 62];
    source.read_exact(&mut header).map_err(|_| Refused::NotTransfer)?;
    let tag = match network {
        Network::Main => 1,
        Network::Test => 2,
        Network::Automated => 3,
    };
    if header.get(..16) != Some(b"GrinSight-Move-1") {
        return Err(Refused::NotTransfer);
    }
    match header.get(16..18) {
        Some([form, found]) if *form == version && *found == tag => {}
        Some([form, 1..=3]) if *form == version => return Err(Refused::OtherNetwork),
        _ => return Err(Refused::Format),
    }
    let n = u32::from_le_bytes(header.get(58..).ok_or(Refused::Length)?.try_into().map_err(|_| Refused::Length)?);
    if !(1..=67_108_864).contains(&n) {
        return Err(Refused::Length);
    }
    let mut body = Zeroizing::new(vec![0u8; usize::try_from(n).map_err(|_| Refused::Length)?]);
    source.read_exact(&mut body).map_err(|_| Refused::Length)?;
    let mut mac = [0u8; 16];
    source.read_exact(&mut mac).map_err(|_| Refused::Length)?;
    if source.read(&mut [0u8]).map_err(|_| Refused::Length)? != 0 {
        return Err(Refused::Length);
    }
    let key = key(header.get(18..34).ok_or(Refused::Length)?)?;
    XChaCha20Poly1305::new((&*key).into())
        .decrypt_inout_detached(
            header.get(34..58).ok_or(Refused::Length)?.try_into().map_err(|_| Refused::Length)?,
            &header,
            body.as_mut_slice().into(),
            (&mac).into(),
        )
        .map_err(|_| Refused::Sealed)?;
    Ok(body)
}

/// Where a test vector went wrong. Production says nothing: the body is secret.
#[cfg(test)]
fn said(what: std::fmt::Arguments<'_>) {
    eprintln!("{what}");
}
#[cfg(not(test))]
fn said(_what: std::fmt::Arguments<'_>) {}

pub(super) fn parse(body: &[u8], network: Network) -> Result<Document, Refused> {
    let doc: Document = serde_json::from_slice(body).map_err(|e| {
        said(format_args!("transfer fixture schema at {}:{}", e.line(), e.column()));
        Refused::Contents
    })?;
    // Named fields in v1 always have the documented order. This also catches
    // arrays supplied for structs, missing nulls and duplicate map keys.
    let mut check = Exact(body);
    serde_json::to_writer(&mut check, &doc).map_err(|_| {
        said(format_args!("transfer fixture noncanonical at byte {}", body.len().saturating_sub(check.0.len())));
        Refused::Contents
    })?;
    if !check.0.is_empty() {
        return Err(Refused::Contents);
    }
    doc.validate(network).map_err(|_| {
        said(format_args!("transfer fixture validation"));
        Refused::Contents
    })?;
    Ok(doc)
}

struct Exact<'a>(&'a [u8]);
impl Write for Exact<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .strip_prefix(bytes)
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
