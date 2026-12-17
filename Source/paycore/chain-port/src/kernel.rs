//! Public history needed to confirm a payment missed during an archive jump.
use super::{Tip, COMMIT_LEN};

/// Most leaves in a standard Grin kernel segment.
pub const LEAVES_PER_SEGMENT: usize = 2_048;
/// Conservative download estimate for a full standard kernel segment.
pub const SEGMENT_BYTES: u64 = 256 * 1024;
/// Download allowance per payment before the owner is asked.
pub const AUTOMATIC_BYTES: u64 = 50_000_000;

/// A query conveys an interval and public positions, never a wallet kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Query {
    /// Exact position of the wallet in the blocks checked by this process.
    pub at: Tip,
    /// Lower height bound, taken from the wallet's signed operation.
    pub made: u64,
    /// Work requested of the chain layer.
    pub action: Action,
}

/// A segment request or a lookup for a position found in a checked segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Start or continue reading pieces in order.
    Read {
        /// `None` means the first piece. The archive hash fixes later pieces.
        cursor: Option<Cursor>,
        /// Latest estimate the owner approved for this payment, if any.
        allowed_bytes: u64,
    },
    /// Resolve the position of a leaf the wallet identified locally.
    Locate {
        /// The checked piece that contained the leaf.
        cursor: Cursor,
        /// The zero-based PMMR position of the leaf.
        pos: u64,
    },
}

/// What a search through the last page can establish about a missing kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    /// The first page reaches the signing height or starts at kernel zero.
    Complete,
    /// Earlier unchecked segments may still contain the payment.
    MissingPrefix,
}

/// One segment and the checked archive its proof uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// Header committing to the segment.
    pub archive: Tip,
    /// Zero-based standard kernel segment index.
    pub index: u64,
    /// Kept constant through paging. A change requires starting over.
    pub coverage: Coverage,
}

/// A leaf of the checked kernel PMMR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Leaf {
    /// The zero-based PMMR position.
    pub pos: u64,
    /// Public kernel excess.
    pub excess: [u8; COMMIT_LEN],
}

/// Result of a historical query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The query is inside the window of checked bodies (or empty).
    NoRange,
    /// Archive changed while paging through a previous query.
    Restart,
    /// The chain process is fetching the requested piece.
    Pending,
    /// Owner approval is needed before fetching a missing piece.
    Consent(u64),
    /// A checked piece in the requested interval.
    Piece {
        /// Piece identifier and the proof's archive header.
        cursor: Cursor,
        /// Each matching position in this piece, in order.
        leaves: Vec<Leaf>,
        /// More pages are available. The final page only proves absence
        /// when the cursor also reports complete coverage.
        more: bool,
    },
    /// A confirmation located using the current verified headers.
    Located {
        /// Exact height, or the known upper bound (archive) for an older leaf.
        height: u64,
        /// Whether the exact block survives in the local verified headers.
        exact: bool,
    },
}

impl Answer {
    /// Check the reply against the request for both in-process and pipe feeds.
    /// The chain layer verifies the segment proof against the selected archive.
    pub fn answers(&self, query: Query) -> bool {
        match (self, query.action) {
            (Self::Restart, _)
            | (Self::NoRange, Action::Read { cursor: None, .. })
            | (Self::Pending, Action::Read { .. }) => true,
            (Self::Consent(n), Action::Read { allowed_bytes, .. }) => {
                *n > allowed_bytes.max(AUTOMATIC_BYTES)
            }
            (Self::Piece { cursor, leaves, more }, Action::Read { cursor: expected, .. }) => {
                cursor.archive.height <= query.at.height
                    && expected.is_none_or(|want| want == *cursor)
                    && (!*more || cursor.index < u64::MAX)
                    && (1..=LEAVES_PER_SEGMENT).contains(&leaves.len())
                    && leaves.iter().map(|leaf| leaf.pos).is_sorted_by(|a, b| a < b)
            }
            (Self::Located { height, exact }, Action::Locate { cursor, .. }) => {
                *height > query.made
                    && *height <= query.at.height
                    && *height <= cursor.archive.height
                    && (*exact || *height == cursor.archive.height)
            }
            _ => false,
        }
    }
}
