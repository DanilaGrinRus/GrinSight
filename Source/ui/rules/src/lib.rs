//! The rules both windows of GrinSight share: the Slint one and the SwiftUI
//! one. What a pasted text is, what an amount and a fee come to, which state a
//! payment is in, where the wallet stands with the chain.
//!
//! A rule answers with a code and its numbers. The words, and the language
//! they are in, are the window's. Nothing here draws, reads a file or talks to
//! the network, and nothing here permits a payment: the wallet process decides.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    missing_docs
)]

pub mod approval;
pub mod asks;
pub mod born;
pub mod bridges;
pub mod center;
pub mod chain;
pub mod channel;
pub mod commands;
pub mod countries;
pub mod coverage;
pub mod errors;
pub mod group;
pub mod launch;
pub mod mail;
pub mod market;
pub mod mining;
pub mod payment;
pub mod peers;
pub mod point;
pub mod quality;
pub mod recognise;
pub mod route;
pub mod sale;
pub mod send;
pub mod steps;
pub mod table;
pub mod trouble;

use serde_json::Value;

/// A text field of an answer; `None` when it is absent or not a text.
fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn number(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool) == Some(true)
}

/// Nanogrin as the wallet writes them: a text of digits, or an integer.
fn nano(value: &Value, key: &str) -> u64 {
    match value.get(key) {
        Some(Value::String(digits)) => digits.parse().unwrap_or(0),
        Some(other) => other.as_u64().unwrap_or(0),
        None => 0,
    }
}

/// A name in lower case, as the window compares names: the Turkish letters
/// with and without a dot are one letter.
fn lower(text: &str) -> String {
    text.trim().replace(['İ', 'ı'], "i").to_lowercase()
}
