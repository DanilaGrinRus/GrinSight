//! 0.5.2: sealing the owner's contact book with a password of its own.
//!
//! A book with conversations holds private words and amounts, so the window
//! may ask for it to be sealed before it is written where the owner chooses.
//! The password is the file's, not the wallet's: any wallet that is told it
//! opens the file. The text is sealed in pieces, each a request small enough
//! for the pipe; a piece is bound to its number, so pieces cannot be
//! reordered or left out of the middle unnoticed.
use crate::{bad_params, fail, HostFail};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde_json::{json, Value};
use zeroize::Zeroizing;

/// The most text in one piece.
pub(crate) const MAX_PIECE: usize = 96 * 1024;
const MAX_PASSWORD: usize = 512;
const LOG_N: u8 = 15;
const TAG: &[u8] = b"grinsight-book-1";

fn refused(name: &'static str) -> HostFail {
    fail(-32056, name, "")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    text.as_bytes().chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect()
}

fn key(password: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>, HostFail> {
    if password.is_empty() || password.len() > MAX_PASSWORD {
        return Err(bad_params("password"));
    }
    let params = scrypt::Params::new(LOG_N, 8, 1).map_err(|_| refused("book_seal"))?;
    let mut key = Zeroizing::new([0u8; 32]);
    scrypt::scrypt(password.as_bytes(), salt, &params, key.as_mut()).map_err(|_| refused("book_seal"))?;
    Ok(key)
}

fn bound(index: u64, last: bool) -> Vec<u8> {
    let mut aad = TAG.to_vec();
    aad.extend_from_slice(&index.to_le_bytes());
    aad.push(u8::from(last));
    aad
}

fn seal(text: &str, index: u64, last: bool, password: &str) -> Result<String, HostFail> {
    if text.len() > MAX_PIECE {
        return Err(bad_params("text"));
    }
    let (mut salt, mut nonce) = ([0u8; 16], [0u8; 24]);
    getrandom::getrandom(&mut salt).map_err(|_| refused("book_seal"))?;
    getrandom::getrandom(&mut nonce).map_err(|_| refused("book_seal"))?;
    let key = key(password, &salt)?;
    let sealed = XChaCha20Poly1305::new(key.as_ref().into())
        .encrypt(XNonce::from_slice(&nonce), Payload { msg: text.as_bytes(), aad: &bound(index, last) })
        .map_err(|_| refused("book_seal"))?;
    Ok(format!("{}.{}.{}", hex(&salt), hex(&nonce), hex(&sealed)))
}

fn open(piece: &str, index: u64, last: bool, password: &str) -> Result<Zeroizing<String>, HostFail> {
    let mut parts = piece.trim().split('.');
    let (Some(salt), Some(nonce), Some(sealed), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(refused("book_file"));
    };
    let (salt, nonce, sealed) = (unhex(salt), unhex(nonce), unhex(sealed));
    let (Some(salt), Some(nonce), Some(sealed)) = (salt, nonce, sealed) else { return Err(refused("book_file")) };
    if salt.len() != 16 || nonce.len() != 24 || sealed.len() > MAX_PIECE.saturating_add(64) {
        return Err(refused("book_file"));
    }
    let key = key(password, &salt)?;
    // a wrong password and a changed piece look the same, and are said so
    let plain = XChaCha20Poly1305::new(key.as_ref().into())
        .decrypt(XNonce::from_slice(&nonce), Payload { msg: sealed.as_slice(), aad: &bound(index, last) })
        .map_err(|_| refused("book_password"))?;
    String::from_utf8(plain).map(Zeroizing::new).map_err(|_| refused("book_file"))
}

/// `host.book.seal` and `host.book.open`: one piece of a contact book.
pub(crate) fn call(method: &str, params: &Value) -> Result<Value, HostFail> {
    let text = |name: &str| params.get(name).and_then(Value::as_str).ok_or_else(|| bad_params(name));
    let index = params.get("index").and_then(Value::as_u64).ok_or_else(|| bad_params("index"))?;
    let last = params.get("last").and_then(Value::as_bool).ok_or_else(|| bad_params("last"))?;
    let password = Zeroizing::new(text("password")?.to_owned());
    match method {
        "seal" => Ok(json!({ "piece": seal(text("text")?, index, last, &password)? })),
        "open" => Ok(json!({ "text": open(text("piece")?, index, last, &password)?.as_str() })),
        _ => Err(fail(-32601, "method_not_found", "")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_piece_opens_only_with_its_password_at_its_place() -> Result<(), String> {
        let piece = seal("контакты и слова", 1, false, "1").map_err(|_| "seal")?;
        assert!(!piece.contains("контакты"));
        assert_eq!(open(&piece, 1, false, "1").map_err(|_| "open")?.as_str(), "контакты и слова");
        assert!(open(&piece, 1, false, "2").is_err(), "another password");
        assert!(open(&piece, 2, false, "1").is_err(), "another place");
        assert!(open(&piece, 1, true, "1").is_err(), "taken for the last piece");
        assert!(open("zz.zz.zz", 0, true, "1").is_err());
        assert!(seal("x", 0, true, "").is_err(), "an open book is not sealed here");
        assert_ne!(piece, seal("контакты и слова", 1, false, "1").map_err(|_| "seal")?);
        Ok(())
    }
}
