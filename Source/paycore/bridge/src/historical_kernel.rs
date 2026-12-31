use fly_paycore_chain_port::{
    kernel::{Action, Answer, Coverage, Cursor, Query},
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
    // A completed search with a missing prefix must yield the queue to
    // other payments, but it never authorizes another broadcast.
    uncovered: BTreeSet<Op>,
    proved: BTreeMap<Op, Evidence>,
}

impl History {
    pub fn clear(&mut self) {
        self.reading.clear();
        self.absent.clear();
        self.uncovered.clear();
        self.proved.clear();
    }

    /// A few blocks were undone, down to `to`. What was found in the blocks
    /// below stands: they did not change. Blocks above are read by the wallet
    /// itself, so a search that ended stays ended too. Only a search under way
    /// begins again: its place was named for another tip.
    pub fn rolled_back(&mut self, to: u64) {
        self.reading.clear();
        self.proved.retain(|_, found| found.height <= to);
    }

    pub fn evidence(&self, op: &Op) -> Option<Evidence> {
        self.proved.get(op).copied()
    }

    pub fn proved(&self) -> impl Iterator<Item = Op> + '_ {
        self.proved.keys().copied()
    }

    /// Payments whose search is over: found, ruled out, or beyond what the
    /// available history can say.
    pub fn checked(&self) -> impl Iterator<Item = Op> + '_ {
        self.proved().chain(self.absent.iter().copied()).chain(self.uncovered.iter().copied())
    }

    pub fn ruled_out(&self, op: &Op) -> bool {
        self.absent.contains(op)
    }

    pub fn uncovered(&self, op: &Op) -> bool {
        self.uncovered.contains(op)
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
            self.consent(op).is_none()
                && !self.proved.contains_key(op)
                && !self.ruled_out(op)
                && !self.uncovered(op)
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
        let query = Query { at, made, action };
        let answer = feed.historical_kernel_in_slice(query, budget);
        if matches!(answer, Ok(None)) {
            return None;
        }
        Some(match answer.and_then(|answer| answer.filter(|a| a.answers(query)).ok_or(Unknown)) {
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
                if more {
                    // answers() rejects a continuation beyond the last index.
                    let index = cursor.index.saturating_add(1);
                    read.cursor = Some(Cursor { index, ..cursor });
                    read.working = true;
                } else {
                    self.reading.remove(&op);
                    match cursor.coverage {
                        Coverage::Complete => self.absent.insert(op),
                        Coverage::MissingPrefix => self.uncovered.insert(op),
                    };
                }
                true
            }
            Ok(Answer::Located { height, exact }) => {
                self.reading.remove(&op);
                self.proved.insert(op, Evidence { height, exact });
                true
            }
            Err(_) => {
                read.working = false;
                false
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fly_paycore_chain_port::{kernel::Leaf, Posted, Status, Step};

    const TIP: Tip = Tip { height: 60, hash: [8; 32] };
    const FIRST: Op = [1; 16];
    const SECOND: Op = [2; 16];

    struct Reply(Result<Answer, Unknown>);

    impl ChainFeed for Reply {
        fn status(&mut self) -> Option<Status> { None }
        fn next(&mut self, _: Option<Tip>) -> Result<Step, Unknown> { Err(Unknown) }
        fn post(&mut self, _: &[u8]) -> Posted { Posted::Unknown }
        fn historical_kernel(&mut self, _: Query) -> Result<Answer, Unknown> { self.0.clone() }
    }

    fn read(history: &mut History, reply: Result<Answer, Unknown>) -> Option<bool> {
        let candidates = [(FIRST, 2, [1; 33]), (SECOND, 3, [2; 33])];
        history.read(&mut Reply(reply), TIP, candidates.into_iter(), Duration::from_secs(1))
    }

    fn page(index: u64, coverage: Coverage, more: bool) -> Answer {
        Answer::Piece {
            cursor: Cursor { archive: TIP, index, coverage },
            leaves: vec![Leaf { pos: if index == 1 { 4095 } else { 8191 }, excess: [3; 33] }],
            more,
        }
    }

    #[test]
    fn uncovered_kernel_yields_to_next_payment_and_retries_after_reanchor() {
        let mut history = History::default();
        assert_eq!(read(&mut history, Ok(page(1, Coverage::MissingPrefix, true))), Some(true));
        assert!(history.working(&FIRST));
        assert!(!history.uncovered(&FIRST));
        assert_eq!(read(&mut history, Ok(page(2, Coverage::MissingPrefix, false))), Some(true));
        assert!(history.uncovered(&FIRST));
        assert!(!history.working(&FIRST));
        assert!(!history.ruled_out(&FIRST));
        assert!(history.evidence(&FIRST).is_none());

        assert_eq!(read(&mut history, Ok(page(1, Coverage::Complete, false))), Some(true));
        assert!(history.ruled_out(&SECOND));
        assert!(!history.ruled_out(&FIRST));
        assert_eq!(read(&mut history, Ok(Answer::NoRange)), Some(false));

        history.clear();
        assert!(!history.uncovered(&FIRST));
        assert!(!history.ruled_out(&SECOND));
        assert_eq!(read(&mut history, Ok(page(1, Coverage::Complete, false))), Some(true));
        assert!(history.ruled_out(&FIRST));
    }

    #[test]
    fn a_block_undone_at_the_top_forgets_only_what_it_undid() {
        let mut history = History::default();
        history.proved.insert(FIRST, Evidence { height: 40, exact: true });
        history.proved.insert(SECOND, Evidence { height: 60, exact: true });
        history.absent.insert([3; 16]);
        history.uncovered.insert([4; 16]);
        history.rolled_back(59);
        assert_eq!(history.evidence(&FIRST).map(|e| e.height), Some(40));
        assert!(history.evidence(&SECOND).is_none());
        assert!(history.ruled_out(&[3; 16]) && history.uncovered(&[4; 16]));
    }

    #[test]
    fn kernel_history_errors_and_changed_coverage_never_prove_absence() {
        let mut history = History::default();
        assert_eq!(read(&mut history, Ok(page(1, Coverage::MissingPrefix, true))), Some(true));
        for invalid in [
            Err(Unknown),
            Ok(Answer::NoRange),
            Ok(page(2, Coverage::Complete, false)),
            Ok(page(1, Coverage::MissingPrefix, false)),
        ] {
            assert_eq!(read(&mut history, invalid), Some(false));
            assert!(!history.ruled_out(&FIRST));
            assert!(!history.uncovered(&FIRST));
        }
        assert_eq!(read(&mut history, Ok(Answer::Restart)), Some(false));
        assert_eq!(read(&mut history, Ok(page(1, Coverage::Complete, false))), Some(true));
        assert!(history.ruled_out(&FIRST));
    }
}
