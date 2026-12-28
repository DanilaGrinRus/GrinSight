//! Output key paths.
//!
//! A Grin identifier holds a depth and four 32-bit components; the identifier
//! of an output travels inside its range proof. Under the account `m/a/0`
//! the core uses three classes that cannot be confused with one another:
//!
//! | class          | path                              | depth | told apart by            |
//! |----------------|-----------------------------------|-------|--------------------------|
//! | instance branch| `m/a/0/branch/index`              | 4     | second component is 0    |
//! | stateless      | `m/a/(0x40000000 \| r0)/r1/r2`    | 4     | bit 30 of the second     |
//! | legacy         | `m/a/0/n`                         | 3     | depth                    |
use grin_keychain::{ChildNumber, ExtKeychain, Identifier, Keychain};

/// Marker bit in the second component of a stateless-receive path
/// (grin-wallet issue 844).
pub const STATELESS_MARKER: u32 = 0x4000_0000;
/// Random bits below the marker.
pub const STATELESS_R0_BITS: u32 = 27;
const R0_MASK: u32 = (1 << STATELESS_R0_BITS) - 1;
const NON_HARDENED: u32 = 0x7fff_ffff;

/// Drawn standard keys (ADR-075): `m/a/0/n` with `n` at random, far above what
/// a counter reaches. grin-wallet finds them like any key of the account, and
/// two wallets of the same words, or one made again from them, do not meet.
/// A counter of grin-wallet goes on after the highest key it finds, so the
/// last million of the keys that are not hardened stays free for it.
const DRAWN: std::ops::Range<u32> = 0x4000_0000..0x7ff0_0000;
/// The same for replies given without a record; the range tells them apart.
const DRAWN_AUTOMATIC: std::ops::Range<u32> = 0x1000_0000..0x4000_0000;

/// A key path of one of the known classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyPath {
    /// `m/account/0/branch/index`: handed out by the branch ledger.
    Branch {
        /// Account number.
        account: u32,
        /// Random identifier of the instance branch.
        branch: u32,
        /// Position in the branch.
        index: u32,
    },
    /// `m/account/(0x40000000 | r0)/r1/r2`: drawn at random per request.
    Stateless {
        /// Account number.
        account: u32,
        /// 27 random bits.
        r0: u32,
        /// 31 random bits.
        r1: u32,
        /// 31 random bits.
        r2: u32,
    },
    /// `m/account/0/n`: the keys of grin-wallet, one after another or drawn.
    Legacy {
        /// Account number.
        account: u32,
        /// Sequential index.
        index: u32,
    },
}

/// The random generator of the operating system failed.
#[derive(Debug, PartialEq, Eq)]
pub struct RngError;

impl KeyPath {
    /// A stateless path, if the components are within their ranges.
    pub fn stateless(account: u32, r0: u32, r1: u32, r2: u32) -> Option<KeyPath> {
        if r0 > R0_MASK || r1 > NON_HARDENED || r2 > NON_HARDENED {
            return None;
        }
        Some(KeyPath::Stateless {
            account,
            r0,
            r1,
            r2,
        })
    }

    /// A fresh stateless path: 89 bits from the operating system generator.
    pub fn stateless_random(account: u32) -> Result<KeyPath, RngError> {
        KeyPath::stateless_with(account, |b| getrandom::getrandom(b).map_err(|_| RngError))
    }

    /// A fresh stateless path from the given generator. A failing generator
    /// is an error: there is no fallback path and no counter.
    pub fn stateless_with(
        account: u32,
        fill: impl FnOnce(&mut [u8]) -> Result<(), RngError>,
    ) -> Result<KeyPath, RngError> {
        let mut b = [0u8; 12];
        fill(&mut b)?;
        let word = |i: usize| -> u32 {
            let mut w = [0u8; 4];
            for (dst, src) in w.iter_mut().zip(b.iter().skip(i.saturating_mul(4))) {
                *dst = *src;
            }
            u32::from_le_bytes(w)
        };
        Ok(KeyPath::Stateless {
            account,
            r0: word(0) & R0_MASK,
            r1: word(1) & NON_HARDENED,
            r2: word(2) & NON_HARDENED,
        })
    }

    /// A new standard key at random. `automatic`: for a reply without a record.
    pub fn standard_random(account: u32, automatic: bool) -> Result<KeyPath, RngError> {
        KeyPath::standard_with(account, automatic, |b| getrandom::getrandom(b).map_err(|_| RngError))
    }

    /// The same from the given generator. A failing generator, or one that
    /// keeps giving values out of the range, is an error.
    pub fn standard_with(
        account: u32,
        automatic: bool,
        mut fill: impl FnMut(&mut [u8; 4]) -> Result<(), RngError>,
    ) -> Result<KeyPath, RngError> {
        let range = if automatic { DRAWN_AUTOMATIC } else { DRAWN };
        for _ in 0..128 {
            let mut b = [0u8; 4];
            fill(&mut b)?;
            let index = u32::from_le_bytes(b) & NON_HARDENED;
            if range.contains(&index) {
                return Ok(KeyPath::Legacy { account, index });
            }
        }
        Err(RngError)
    }

    /// Whether the key was given out for a reply without a record.
    pub fn is_automatic(&self) -> bool {
        match self {
            KeyPath::Stateless { .. } => true,
            KeyPath::Legacy { index, .. } => DRAWN_AUTOMATIC.contains(index),
            KeyPath::Branch { .. } => false,
        }
    }

    /// Whether this is a standard key given out by drawing, with a record.
    pub fn is_drawn(&self) -> bool {
        matches!(self, KeyPath::Legacy { index, .. } if DRAWN.contains(index))
    }

    /// Account the path belongs to.
    pub fn account(&self) -> u32 {
        match *self {
            KeyPath::Branch { account, .. }
            | KeyPath::Stateless { account, .. }
            | KeyPath::Legacy { account, .. } => account,
        }
    }

    /// The Grin identifier of this path.
    pub fn to_identifier(&self) -> Identifier {
        match *self {
            KeyPath::Branch {
                account,
                branch,
                index,
            } => ExtKeychain::derive_key_id(4, account, 0, branch, index),
            KeyPath::Stateless {
                account,
                r0,
                r1,
                r2,
            } => ExtKeychain::derive_key_id(4, account, STATELESS_MARKER | r0, r1, r2),
            KeyPath::Legacy { account, index } => {
                ExtKeychain::derive_key_id(3, account, 0, index, 0)
            }
        }
    }
}

/// Recognise an identifier recovered from a range proof. `None` for anything
/// that is not exactly one of the three classes, including non-canonical
/// encodings.
pub fn classify(id: &Identifier) -> Option<KeyPath> {
    let p = id.to_path();
    let c: [u32; 4] = [
        component(p.path.first()),
        component(p.path.get(1)),
        component(p.path.get(2)),
        component(p.path.get(3)),
    ];
    let [account, second, third, fourth] = c;
    let candidate = match p.depth {
        3 if second == 0 && fourth == 0 => KeyPath::Legacy {
            account,
            index: third,
        },
        4 if second == 0 => KeyPath::Branch {
            account,
            branch: third,
            index: fourth,
        },
        4 if second & !R0_MASK == STATELESS_MARKER => {
            KeyPath::stateless(account, second & R0_MASK, third, fourth)?
        }
        _ => return None,
    };
    // Only the canonical encoding counts.
    if candidate.to_identifier() == *id {
        Some(candidate)
    } else {
        None
    }
}

fn component(c: Option<&ChildNumber>) -> u32 {
    c.map(|n| u32::from(*n)).unwrap_or(0)
}
