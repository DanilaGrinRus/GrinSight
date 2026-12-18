//! Generation-local reconstruction. Only the verified archive and the journal
//! records authenticated during this very open can supply the two operands.
use super::Blocks;
use crate::advance::Live;
use crate::tally::{self, Basis, Cursor, Failure};
use grin_util::secp::pedersen::Commitment;
use std::thread::{self, JoinHandle};

pub(super) struct Audit {
    worker: Option<JoinHandle<Result<Commitment, Failure>>>,
    raw: Option<Result<Commitment, Failure>>,
    cursor: Option<Cursor>,
    // A deterministic failure cannot be repaired by re-reading the same prefix.
    // An actual rewind or a different authenticated M5 source invalidates it.
    failed: Option<(Basis, Failure)>,
}

impl Audit {
    pub(super) fn start(state: &Live, workers: usize) -> Self {
        // This worker receives no handles to the archive or the new generation.
        let items = state.commitments();
        let worker = thread::Builder::new()
            .name("archive-sum".into())
            .spawn(move || tally::sum_outputs(&items, workers))
            .ok();
        Self {
            worker,
            raw: None,
            cursor: None,
            failed: None,
        }
    }
    fn poll(&mut self) -> Result<Option<Commitment>, Failure> {
        if self.worker.as_ref().is_some_and(|j| !j.is_finished()) {
            return Ok(None);
        }
        if let Some(j) = self.worker.take() {
            self.raw = Some(j.join().unwrap_or(Err(Failure::Point)));
        }
        self.raw.unwrap_or(Err(Failure::Storage)).map(Some)
    }
    pub(super) fn rewind(&mut self) {
        self.cursor = None;
        self.failed = None;
    }
}

impl Blocks {
    /// Scheduler hint only. A cursor is never evidence that the tip is ready.
    pub fn sum_replay_height(&self) -> Option<u64> {
        Some(self.audit.as_ref()?.cursor.as_ref()?.at().1.height)
    }

    /// Check an archive and replay a bounded number of previously accepted
    /// bodies. No wallet call is involved. A cursor never outlives its Blocks.
    /// Returns true only if a complete global check has reached the live tip.
    pub fn check_sums(&mut self, basis: &Basis, budget: usize) -> Result<bool, Failure> {
        if self
            .live
            .tally()
            .is_some_and(|v| v.basis() == basis && v.header() == self.live.header())
        {
            return Ok(true);
        }
        let audit = self.audit.as_mut().ok_or(Failure::Storage)?;
        if let Some((failed, reason)) = &audit.failed {
            if failed == basis {
                return Err(*reason);
            }
            audit.rewind();
        }
        let Some(raw) = audit.poll()? else {
            return Ok(false);
        };
        let start = audit.cursor.take().filter(|v| v.at().0 == basis);
        let mut current = match start {
            Some(cursor) => cursor,
            None => match Cursor::begin(basis.clone(), &self.base, raw) {
                Ok(cursor) => cursor,
                Err(reason) => {
                    audit.failed = Some((basis.clone(), reason));
                    return Err(reason);
                }
            },
        };
        let result = self.replay_sums(&mut current, budget);
        let audit = self.audit.as_mut().ok_or(Failure::Storage)?;
        match result {
            // Preserve the last authenticated position even when a later read
            // failed partway through this budget. Never skip the failed record.
            Ok(false) | Err(Failure::Storage) => audit.cursor = Some(current),
            Err(reason) => audit.failed = Some((basis.clone(), reason)),
            Ok(true) => {}
        }
        result
    }

    fn replay_sums(&mut self, current: &mut Cursor, budget: usize) -> Result<bool, Failure> {
        // At most UNDO_KEPT historical checks fit in the undo ring. For a
        // longer replay the early prefix still has to pass, in order.
        self.live.associate(current)?;
        for _ in 0..budget {
            let height = current.at().1.height;
            if height >= self.live.header().height {
                break;
            }
            let next = height.checked_add(1).ok_or(Failure::Size)?;
            let block = self
                .read(next)
                .map_err(|_| Failure::Storage)?
                .ok_or(Failure::Storage)?;
            let candidate = current.next(&block)?;
            self.live.associate(&candidate)?;
            *current = candidate;
        }
        Ok(self.live.tally().is_some_and(|v| {
            v.basis() == current.at().0 && v.header() == self.live.header()
        }))
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::advance::Maturity;
    use crate::testkit::{Source, Temp};

    #[test]
    fn sum_fault_replay_preserves_prefix_and_latches_deterministic_failure() -> Result<(), String> {
        let source = Source::thin(40);
        let dir = Temp::new("sum-replay");
        let header = |h| source.blocks.get(usize::try_from(h).ok()?).map(|b| b.header.clone());
        let (mut blocks, _) = Blocks::open_checking(
            &dir.0, || Ok(source.collect()), false, |h| Ok(header(h)), Some(1),
        ).map_err(|e| format!("{e:?}"))?;
        for h in 21..=24 {
            let b = source.blocks.get(h).ok_or("block")?;
            blocks.add(b, &b.header, Maturity::at(b.header.height, header))
                .map_err(|e| format!("{e:?}"))?;
        }
        let basis_at = |h: usize| -> Result<Basis, String> {
            let b = source.blocks.get(h).ok_or("basis")?;
            let k = b.kernels().first().ok_or("kernel")?.excess;
            Basis::new(&b.header, k, &b.header, k).map_err(|e| format!("{e:?}"))
        };
        let basis = basis_at(24)?;
        let position = Blocks::sum_replay_height;
        let start = std::time::Instant::now();
        while position(&blocks).is_none() {
            assert_eq!(blocks.check_sums(&basis, 1), Ok(false));
            assert!(start.elapsed().as_secs() < 30);
            thread::yield_now();
        }
        assert_eq!(position(&blocks), Some(21));
        // Break record 23 midway through a budget, after 22 succeeded.
        let digest = blocks.records.get(2).ok_or("record")?.digest;
        let other = blocks.records.first().ok_or("first record")?.digest;
        blocks.records.get_mut(2).ok_or("record")?.digest = other;
        assert_eq!(blocks.check_sums(&basis, 2), Err(Failure::Storage));
        assert_eq!(position(&blocks), Some(22));
        blocks.records.get_mut(2).ok_or("record")?.digest = digest;
        assert_eq!(blocks.check_sums(&basis, 1), Ok(false));
        assert_eq!(position(&blocks), Some(23));
        // A Mainnet tally cannot certify the automated network at its boundary.
        assert_eq!(blocks.check_sums(&basis, 1), Err(Failure::Branch));
        assert_eq!(blocks.check_sums(&basis, 0), Err(Failure::Branch));
        assert!(blocks.live().tally().is_none());
        assert!(blocks.back().map_err(|e| e.to_string())?);
        assert_eq!(blocks.check_sums(&basis, 1), Ok(false));
        assert_eq!(position(&blocks), Some(21));
        assert_eq!(blocks.check_sums(&basis_at(23)?, 3), Err(Failure::Branch));
        assert_eq!(blocks.check_sums(&basis, 1), Ok(false));
        Ok(())
    }
}
