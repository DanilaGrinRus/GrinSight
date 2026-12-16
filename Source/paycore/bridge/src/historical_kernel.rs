use fly_paycore_chain_port::{
    kernel::{Action, Answer, Cursor, Query},
    ChainFeed, Tip, Unknown,
};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

type Op = [u8; 16];

#[derive(Clone, Copy)]
pub(super) struct Evidence {
    pub height: u64,
    pub exact: bool,
}

#[derive(Clone, Copy, Default)]
struct Reading {
    cursor: Option<Cursor>,
    matching_pos: Option<u64>,
    allowed_bytes: u64,
    consent: Option<u64>,
    working: bool,
}

/// Holds local progress, never in the journal. After restart the network
/// proof is read from disk and checked again by the chain provider.
#[derive(Default)]
pub(super) struct History {
    reading: BTreeMap<Op, Reading>,
    absent: BTreeSet<Op>,
    proved: BTreeMap<Op, Evidence>,
}

impl History {
    pub fn clear(&mut self) {
        self.reading.clear();
        self.absent.clear();
        self.proved.clear();
    }

    pub fn evidence(&self, op: &Op) -> Option<Evidence> {
        self.proved.get(op).copied()
    }

    pub fn ruled_out(&self, op: &Op) -> bool {
        self.absent.contains(op)
    }

    pub fn consent(&self, op: &Op) -> Option<u64> {
        self.reading.get(op)?.consent
    }

    pub fn working(&self, op: &Op) -> bool {
        self.reading.get(op).is_some_and(|read| read.working)
    }

    pub fn approve(&mut self, op: &Op, bytes: u64) -> bool {
        let Some(read) = self
            .reading
            .get_mut(op)
            .filter(|read| read.consent == Some(bytes))
        else {
            return false;
        };
        read.allowed_bytes = bytes;
        read.consent = None;
        read.working = true;
        true
    }

    pub fn read(
        &mut self,
        feed: &mut dyn ChainFeed,
        at: Tip,
        mut candidates: impl Iterator<Item = (Op, u64, [u8; 33])>,
        budget: Duration,
    ) -> Option<bool> {
        let Some((op, made, excess)) = candidates.find(|(op, _, _)| {
            self.consent(op).is_none() && !self.proved.contains_key(op) && !self.absent.contains(op)
        }) else {
            return Some(false);
        };
        let read = self.reading.entry(op).or_default();
        let action = match (read.cursor, read.matching_pos) {
            (Some(cursor), Some(pos)) => Action::Locate { cursor, pos },
            (cursor, _) => Action::Read {
                cursor,
                allowed_bytes: read.allowed_bytes,
            },
        };
        let answer = feed.historical_kernel_in_slice(Query { at, made, action }, budget);
        if matches!(answer, Ok(None)) {
            return None;
        }
        Some(match answer.and_then(|answer| answer.ok_or(Unknown)) {
            Ok(Answer::Pending) => {
                read.working = true;
                false
            }
            Ok(Answer::Consent(bytes)) => {
                read.consent = Some(bytes);
                read.working = false;
                false
            }
            Ok(Answer::Restart) => {
                read.cursor = None;
                read.matching_pos = None;
                false
            }
            Ok(Answer::NoRange) => {
                self.reading.remove(&op);
                self.absent.insert(op);
                true
            }
            Ok(Answer::Piece {
                cursor,
                leaves,
                more,
            }) => {
                if let Some(leaf) = leaves.iter().find(|leaf| leaf.excess == excess) {
                    read.cursor = Some(cursor);
                    read.matching_pos = Some(leaf.pos);
                    read.working = true;
                    return Some(true);
                }
                if let Some(index) = cursor.index.checked_add(1).filter(|_| more) {
                    read.cursor = Some(Cursor { index, ..cursor });
                    read.working = true;
                } else {
                    self.reading.remove(&op);
                    self.absent.insert(op);
                }
                true
            }
            Ok(Answer::Located { height, exact })
                if read.matching_pos.is_some() && height <= at.height =>
            {
                self.reading.remove(&op);
                self.proved.insert(op, Evidence { height, exact });
                true
            }
            Ok(Answer::Located { .. }) | Err(_) => {
                read.working = false;
                false
            }
        })
    }
}
