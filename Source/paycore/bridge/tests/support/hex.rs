#![allow(dead_code)] // each test binary uses its own part of this module

use super::{Checked, TestResult};

pub(super) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
pub(super) fn unhex(text: &str) -> TestResult<Vec<u8>> {
    text.as_bytes().chunks_exact(2)
        .map(|pair| -> TestResult<u8> {
            let digits = std::str::from_utf8(pair).checked()?;
            u8::from_str_radix(digits, 16).checked()
        })
        .collect()
}
