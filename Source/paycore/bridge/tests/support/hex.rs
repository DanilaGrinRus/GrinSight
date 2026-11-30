use super::{Checked, TestResult};

pub(super) fn unhex(text: &str) -> TestResult<Vec<u8>> {
    text.as_bytes().chunks_exact(2)
        .map(|pair| -> TestResult<u8> {
            let digits = std::str::from_utf8(pair).checked()?;
            u8::from_str_radix(digits, 16).checked()
        })
        .collect()
}
