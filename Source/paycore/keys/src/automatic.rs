//! Numbers of the keys for replies without a record (ADR-075).
//!
//! Nothing is written down about such a reply, so a repeated number would not
//! be noticed, and anybody may ask for replies without paying. Numbers drawn
//! one by one out of 805 million repeat after some tens of thousands. So they
//! are taken in blocks: a block is drawn, written down before the first of its
//! numbers is used, and never taken again. The record grows with the blocks,
//! eight bytes for 1024 replies.
//!
//! The numbers of a block do not stand side by side. grin-wallet goes on with
//! the number after the highest one it finds; were that the next of the same
//! block, a stranger could hold an unpaid reply for it already.
use crate::path::{KeyPath, RngError, DRAWN_AUTOMATIC};
use std::collections::BTreeSet;

/// Numbers in a block.
const BLOCK: u32 = 1024;
const BLOCKS: u32 = (DRAWN_AUTOMATIC.end - DRAWN_AUTOMATIC.start) / BLOCK;
const DRAW_MASK: u32 = BLOCKS.next_power_of_two() - 1;
/// Bytes one block takes in the record.
pub const ENTRY: usize = 8;

/// A block that was drawn and is not in the record yet.
#[derive(Debug)]
pub struct NewBlock {
    number: u32,
    first: u32,
}

impl NewBlock {
    /// What to append to the record before the block is used: the number, and
    /// the same with every bit turned, so that a torn write is not taken for one.
    pub fn entry(&self) -> [u8; ENTRY] {
        let (mut out, turned) = ([0u8; ENTRY], !self.number);
        for (to, from) in out.iter_mut().zip(self.number.to_le_bytes().into_iter().chain(turned.to_le_bytes())) {
            *to = from;
        }
        out
    }
}

/// Hands out numbers, each once.
#[derive(Debug, Default)]
pub struct AutomaticKeys {
    used: BTreeSet<u32>,
    block: u32,
    at: u32,
    left: u32,
}

impl AutomaticKeys {
    /// From the record, which is empty for a new wallet or one made again from
    /// its words. Entries that are damaged are passed over.
    pub fn from_record(record: &[u8]) -> Self {
        let word = |bytes: &[u8]| bytes.iter().rev().fold(0u32, |n, b| (n << 8) | u32::from(*b));
        let used = record.chunks_exact(ENTRY).filter_map(|entry| {
            let (number, turned) = entry.split_at(ENTRY / 2);
            let number = word(number);
            (number < BLOCKS && word(turned) == !number).then_some(number)
        }).collect();
        Self { used, ..Self::default() }
    }

    /// The blocks taken so far, in order: a copy of the wallet carries them.
    pub fn blocks(&self) -> Vec<u32> {
        self.used.iter().copied().collect()
    }

    /// The record of such a list, or `None` if it is not one.
    pub fn record_of(blocks: &[u32]) -> Option<Vec<u8>> {
        let rising = blocks.iter().zip(blocks.iter().skip(1)).all(|(a, b)| a < b);
        (rising && blocks.last().is_none_or(|last| *last < BLOCKS))
            .then(|| blocks.iter().flat_map(|number| NewBlock { number: *number, first: 0 }.entry()).collect())
    }

    /// Draw a block that was never taken. Not used until [`Self::take`].
    pub fn draw(&self) -> Result<NewBlock, RngError> {
        self.draw_with(|b| getrandom::getrandom(b).map_err(|_| RngError))
    }

    /// The same from the given generator. A failing generator, or one that
    /// keeps giving blocks that are taken, is an error.
    pub fn draw_with(&self, mut fill: impl FnMut(&mut [u8; 4]) -> Result<(), RngError>) -> Result<NewBlock, RngError> {
        for _ in 0..1024 {
            let mut b = [0u8; 4];
            fill(&mut b)?;
            let number = u32::from_le_bytes(b) & DRAW_MASK;
            if number < BLOCKS && !self.used.contains(&number) {
                // Not from its beginning: two wallets of the same words that
                // draw the same block still have to meet on a number in it.
                let mut b = [0u8; 4];
                fill(&mut b)?;
                return Ok(NewBlock { number, first: u32::from_le_bytes(b) % BLOCK });
            }
        }
        Err(RngError)
    }

    /// Go on with a block whose entry is in the record for good.
    pub fn take(&mut self, block: NewBlock) {
        self.used.insert(block.number);
        self.block = block.number;
        self.at = block.first;
        self.left = BLOCK;
    }

    /// The next key, or `None` when a new block is needed.
    pub fn next(&mut self, account: u32) -> Option<KeyPath> {
        self.left = self.left.checked_sub(1)?;
        let inside = self.at;
        self.at = self.at.wrapping_add(1) % BLOCK;
        let index = DRAWN_AUTOMATIC.start.checked_add(inside.checked_mul(BLOCKS)?)?.checked_add(self.block)?;
        Some(KeyPath::Legacy { account, index })
    }
}
