//! The C interface of GrinSight for a window written in Swift.
//!
//! On macOS it carries two functions: [`gs_ui_call`] and [`gs_free`]. They
//! reach the display rules (`ui/rules`); under `place.*`, the question where
//! the wallet's files are and how its process is started; under `release.*`
//! and `tor.*`, short runs of the wallet's own helper programs. The wallet
//! process and everything that talks to the network stay programs of their
//! own (ADR-073). `gs_start`, `gs_send`, `gs_stop` and `gs_network_ready`, the
//! host inside the program for iOS, are not here yet.
//!
//! All `unsafe` of the package is in this file. Memory is freed by the side
//! that allocated it, and a panic does not cross the border.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    missing_docs
)]

// The same two files the Slint window uses: a second copy of these rules
// could open an empty wallet in place of the owner's.
#[allow(dead_code)]
#[path = "../../../paycore/host/src/app_layout.rs"]
mod app_layout;
#[allow(dead_code)]
#[path = "../../../ui/app/src/wallets.rs"]
mod wallets;

#[allow(dead_code)]
#[path = "../../../ui/app/src/tor.rs"]
mod tor;
#[allow(dead_code)]
#[path = "../../../ui/app/src/contact_card.rs"]
mod contact_card;
#[allow(dead_code)]
#[path = "../../../ui/app/src/book_text.rs"]
mod book_text;
#[allow(dead_code)]
#[path = "../../../ui/app/src/bridge_search.rs"]
mod bridge_search;
#[allow(dead_code)]
#[path = "../../../ui/app/src/clock.rs"]
mod clock;
#[path = "../../../ui/app/src/own_nodes.rs"]
mod own_nodes;
#[allow(dead_code)]
#[path = "../../../paycore/board-pipe/src/names.rs"]
mod names;
#[allow(dead_code, clippy::indexing_slicing, clippy::string_slice)]
#[path = "../../../paycore/host/src/relay_preferences.rs"]
mod relay_preferences;

mod board;
mod book;
mod calls;
mod card;
mod exchange;
mod group;
mod helper;
mod mail;
mod network;
mod center;
mod peers;
mod place;
mod point;
mod release;
mod sale;
mod tor_check;
mod download;
mod trouble;
mod view;
mod words;

use zeroize::Zeroize;

/// Writes a file of settings whole or not at all; gives its folder. Named as
/// in the Slint window, whose `tor.rs` asks for it by this name.
fn replace_settings(path: &std::path::Path, text: &str) -> std::io::Result<std::path::PathBuf> {
    use std::io::{Error, ErrorKind, Write};
    let name = path.file_name().ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
    let directory = path.parent().ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
    std::fs::create_dir_all(directory)?;
    let directory = directory.canonicalize()?;
    let mut temp = tempfile::Builder::new().prefix(".ui-").tempfile_in(&directory)?;
    temp.write_all(text.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(directory.join(name)).map_err(|e| e.error)?;
    Ok(directory)
}

fn sync_settings_directory(_directory: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(_directory)?.sync_all()?;
    Ok(())
}

/// Longest call. The history of a wallet with thousands of payments is
/// several MiB, and a contact book read from a file has up to 16 MiB, which
/// grow in JSON by the marks before its quotes and line ends.
pub const MAX_CALL: usize = 40 << 20;

/// An answer: allocated here, given back through [`gs_free`].
#[repr(C)]
pub struct GsAnswer {
    /// The first byte, or null for an answer that could not be made.
    pub bytes: *mut u8,
    /// How many bytes there are.
    pub length: usize,
}

/// Answers one call without crossing the border: a JSON text in, one out.
pub fn call(request: &[u8]) -> Vec<u8> {
    if request.is_empty() || request.len() > MAX_CALL {
        return br#"{"error":"bad_call"}"#.to_vec();
    }
    std::panic::catch_unwind(|| calls::answer(request))
        .unwrap_or_else(|_| br#"{"error":"internal"}"#.to_vec())
}

/// See `include/grinsight_core.h`.
///
/// # Safety
/// `bytes` points to `length` readable bytes that nobody writes during the
/// call, or `length` is zero.
#[no_mangle]
pub unsafe extern "C" fn gs_ui_call(bytes: *const u8, length: usize) -> GsAnswer {
    let request: &[u8] = if bytes.is_null() || length == 0 || length > MAX_CALL {
        &[]
    } else {
        // SAFETY: the pointer is not null, and the caller vouches for `length`
        // readable bytes that stay unchanged until this returns.
        unsafe { std::slice::from_raw_parts(bytes, length) }
    };
    let answer = call(request).into_boxed_slice();
    let length = answer.len();
    GsAnswer { bytes: Box::into_raw(answer).cast::<u8>(), length }
}

/// See `include/grinsight_core.h`.
///
/// # Safety
/// `pointer` and `length` are those of one answer of [`gs_ui_call`] that was
/// not freed before, or `pointer` is null.
#[no_mangle]
pub unsafe extern "C" fn gs_free(pointer: *mut u8, length: usize) {
    if pointer.is_null() { return; }
    // SAFETY: the caller gives back what `Box::into_raw` made above for a
    // boxed slice of exactly this length, and gives it back once.
    let mut answer = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(pointer, length)) };
    answer.zeroize();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn over_the_border(request: &[u8]) -> Value {
        // SAFETY: a slice of this test, and its answer is freed once below.
        let answer = unsafe { gs_ui_call(request.as_ptr(), request.len()) };
        assert!(!answer.bytes.is_null());
        // SAFETY: the bytes just given out, not freed yet.
        let value = serde_json::from_slice(unsafe { std::slice::from_raw_parts(answer.bytes, answer.length) }).unwrap_or(Value::Null);
        // SAFETY: the same pointer and length, once.
        unsafe { gs_free(answer.bytes, answer.length) };
        value
    }

    #[test]
    fn a_bad_call_is_an_answer_and_never_a_crash() {
        // SAFETY: null with any length is answered as an empty call.
        let answer = unsafe { gs_ui_call(std::ptr::null(), 7) };
        assert!(!answer.bytes.is_null());
        // SAFETY: the same pointer and length, once.
        unsafe { gs_free(answer.bytes, answer.length) };
        // SAFETY: null is allowed.
        unsafe { gs_free(std::ptr::null_mut(), 0) };
        for bad in [&b""[..], b"{", b"[]", b"null", b"\xff\xfe", b"{\"call\":7}", b"{\"call\":\"no.such\"}"] {
            assert!(over_the_border(bad).get("error").is_some(), "{bad:?}");
        }
        assert_eq!(call(&vec![b' '; MAX_CALL + 1]), br#"{"error":"bad_call"}"#);
    }

    #[test]
    fn the_largest_contact_book_fits_into_a_call() {
        let line = "m \"quoted\" text of a message\n";
        let book = line.repeat((16 << 20) / line.len());
        let request = json!({"call":"book.sealed", "args":{"text":book}}).to_string();
        assert_eq!(over_the_border(request.as_bytes()), json!({"ok":null}));
    }

    #[test]
    fn an_answer_crosses_whole() {
        let request = json!({"call":"amount.parse", "args":{"text":"1,5"}}).to_string();
        assert_eq!(over_the_border(request.as_bytes()), json!({"ok":{"nano":"1500000000", "text":"1.50"}}));
    }

    /// `catch_unwind` stops nothing in a program that aborts on a panic.
    #[test]
    fn release_profile_unwinds() {
        let manifest = include_str!("../../../Cargo.toml");
        assert!(manifest.contains("[profile.release]") && !manifest.contains("panic ="), "a panic would end the window");
    }

    /// The names of the header are the names of this file.
    #[test]
    fn the_header_names_what_is_exported() {
        let header = include_str!("../include/grinsight_core.h");
        for name in ["gs_answer gs_ui_call(const uint8_t", "void gs_free(uint8_t"] {
            assert!(header.contains(name), "{name}");
        }
        for later in ["gs_start(", "gs_send(", "gs_stop(", "gs_network_ready("] {
            assert!(!header.contains(later), "{later} is not offered on macOS");
        }
    }

    /// The rules must not bring the wallet process or the network with them.
    #[test]
    fn no_host_and_no_network_is_linked() {
        let manifest = include_str!("../Cargo.toml");
        let dependencies = manifest.split("[dependencies]").nth(1).unwrap_or_default();
        for line in dependencies.lines().map(str::trim).filter(|line| line.contains('=') && !line.starts_with('[')) {
            let name = line.split([' ', '=', '.']).next().unwrap_or_default();
            assert!(["fly-safe-display", "fly-ui-rules", "fly-paycore-clock", "serde_json", "tempfile", "zeroize", "rustix", "fly-update", "url", "unicode-normalization"].contains(&name), "{name}");
        }
    }
}
