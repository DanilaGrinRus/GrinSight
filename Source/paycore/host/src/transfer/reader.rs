//! Reference reader for a **test** of the interchange format. No dependency
//! on the writer, live profile, endpoints, or dispatch. No production RPC.
use super::{Document, Network};
use chacha20poly1305::{
    aead::{AeadInOut, KeyInit},
    XChaCha20Poly1305,
};
use std::io::{self, Read, Write};
use zeroize::Zeroizing;

pub(super) fn read(
    mut source: impl Read,
    network: Network,
    password: &str,
) -> Result<Document, ()> {
    let mut header = [0u8; 62];
    source.read_exact(&mut header).map_err(|_| ())?;
    let tag = match network {
        Network::Main => 1,
        Network::Test => 2,
        Network::Automated => 3,
    };
    if header.get(..16) != Some(b"GrinSight-Move-1")
        || header.get(16..18) != Some(&[1, tag])
        || password.len() > 512
        || password.chars().count() < 12
    {
        return Err(());
    }
    let n = u32::from_le_bytes(header.get(58..).ok_or(())?.try_into().map_err(|_| ())?);
    if !(1..=67_108_864).contains(&n) {
        return Err(());
    }
    let mut body = Zeroizing::new(vec![0u8; usize::try_from(n).map_err(|_| ())?]);
    source.read_exact(&mut body).map_err(|_| ())?;
    let mut mac = [0u8; 16];
    source.read_exact(&mut mac).map_err(|_| ())?;
    if source.read(&mut [0u8]).map_err(|_| ())? != 0 {
        return Err(());
    }
    let mut key = Zeroizing::new([0u8; 32]);
    scrypt::scrypt(
        password.as_bytes(),
        header.get(18..34).ok_or(())?,
        &scrypt::Params::new(17, 8, 1).map_err(|_| ())?,
        key.as_mut(),
    )
    .map_err(|_| ())?;
    XChaCha20Poly1305::new((&*key).into())
        .decrypt_inout_detached(
            header.get(34..58).ok_or(())?.try_into().map_err(|_| ())?,
            &header,
            body.as_mut_slice().into(),
            (&mac).into(),
        )
        .map_err(|_| ())?;
    parse(&body, network)
}

pub(super) fn parse(body: &[u8], network: Network) -> Result<Document, ()> {
    let doc: Document = serde_json::from_slice(body).map_err(|e| eprintln!("transfer fixture schema at {}:{}", e.line(), e.column()))?;
    // Named fields in v1 always have the documented order. This also catches
    // arrays supplied for structs, missing nulls and duplicate map keys.
    let mut check = Exact(body);
    serde_json::to_writer(&mut check, &doc).map_err(|_| eprintln!("transfer fixture noncanonical at byte {}", body.len().saturating_sub(check.0.len())))?;
    if !check.0.is_empty() {
        return Err(());
    }
    doc.validate(network).map_err(|_| eprintln!("transfer fixture validation"))?;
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
