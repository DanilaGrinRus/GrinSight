//! What a proof of the Mainnet header history has in common with the ordinary
//! check of headers: reading a receipt from a stranger, and going on from the
//! block it ends at. Which program a receipt must be of, and what else it has
//! to say, is decided by `grin-base-point`.
#![forbid(unsafe_code)]

pub mod resume;
pub mod succinct;

use std::fmt;

/// The Mainnet block the proved history starts its last part from. A point
/// never ends below it.
pub const CUT_HEIGHT: u64 = 4_149_868;
pub const CUT_WORK: u64 = 2_380_867_795_415_769;
pub const CUT_HASH: [u8; 32] = [
    0x00, 0x02, 0xff, 0xdf, 0xda, 0xa5, 0x79, 0x83, 0x97, 0x11, 0x7e, 0xfe, 0x94, 0x4e, 0xc9, 0x03,
    0x25, 0xcb, 0xe3, 0x8b, 0x6e, 0xf6, 0x28, 0x06, 0x86, 0x8c, 0xcf, 0x02, 0xbe, 0xa6, 0xec, 0x1f,
];

const ENDPOINT_LEN: usize = 112;

/// The end of a proved header history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedEndpoint {
    authenticated: [u8; ENDPOINT_LEN],
}

impl VerifiedEndpoint {
    /// Only for bytes taken from the journal of a receipt the caller verified.
    pub fn from_authenticated(authenticated: [u8; ENDPOINT_LEN]) -> Self {
        Self { authenticated }
    }

    fn part<const N: usize>(&self, at: usize) -> [u8; N] {
        self.authenticated[at..at + N].try_into().expect("a fixed field")
    }

    pub fn height(&self) -> u64 {
        u64::from_be_bytes(self.part(0))
    }

    pub fn header_hash(&self) -> [u8; 32] {
        self.part(8)
    }

    pub fn total_work(&self) -> u64 {
        u64::from_be_bytes(self.part(40))
    }

    pub fn header_root(&self) -> [u8; 32] {
        self.part(48)
    }

    pub fn context_commitment(&self) -> [u8; 32] {
        self.part(80)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VerifyError {
    Size,
    Encoding,
    ReceiptKind,
    Proof,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Size => "the receipt exceeds the maximum size",
            Self::Encoding => "invalid encoded receipt",
            Self::ReceiptKind => "a succinct receipt is required",
            Self::Proof => "the proof does not verify",
        })
    }
}

impl std::error::Error for VerifyError {}
