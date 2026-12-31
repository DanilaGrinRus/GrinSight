//! The receipt boundary, accepted archive and selected tip can all differ.
//! Never call wallet-facing history APIs here: those require this very gate.
use super::Node;
use fly_chain_headers::{hash_bytes, Net};
use fly_chain_state::tally::Basis;
use grin_core::core::{pmmr, BlockHeader};
use grin_util::ToHex;
use serde_json::{json, Value};
use std::{io, time::Instant};

#[derive(Clone, Copy, Debug)]
pub(super) struct Coverage {
    pub phase: &'static str,
    pub reason: &'static str,
    required: bool,
    pub height: Option<u64>,
    pub archive_height: Option<u64>,
    pub verified_height: Option<u64>,
    kernels: Option<u64>,
}

impl Coverage {
    fn at(self, phase: &'static str, reason: &'static str) -> Self {
        Self {
            phase,
            reason,
            ..self
        }
    }

    pub(super) fn covers(self, tip: u64) -> bool {
        self.phase == "ready" && self.verified_height == Some(tip)
    }

    pub(super) fn report(self) -> Value {
        json!({
            "required": self.required, "phase": self.phase, "reason": self.reason,
            "height": self.height, "archive_height": self.archive_height,
            "verified_height": self.verified_height, "kernels": self.kernels,
            // M5's excess sum is not extended by the header or block cursor.
            "excess_height": self.height,
        })
    }

    // Live::apply checks every consecutive block (including H when A < H)
    // against its complete verified header, kernel size and kernel root.
    // For A > H we first require the independent segment pass through A.
    // No kernel from the overlap may ever be pushed onto the M5 peaks twice.
    fn with_blocks(
        mut self,
        h: &BlockHeader,
        a: &BlockHeader,
        applied: &BlockHeader,
        tip: &BlockHeader,
    ) -> Self {
        if applied.height < a.height
            || applied.height > tip.height
            || (a.height == h.height && a != h)
            || (applied.height == h.height && applied != h)
            || (applied.height == tip.height && applied != tip)
        {
            return self.at("blocked", "incompatible_branch");
        }
        if a.height > h.height
            && (self.verified_height != Some(a.height)
                || self.kernels != Some(pmmr::n_leaves(a.kernel_mmr_size)))
        {
            return self.at("waiting", "m5_segments");
        }
        if applied.height >= h.height {
            self.verified_height = Some(applied.height);
            self.kernels = Some(pmmr::n_leaves(applied.kernel_mmr_size));
        }
        if applied.height == tip.height && applied.height >= h.height {
            self.at("ready", "ready")
        } else {
            self.at("waiting", "waiting_blocks")
        }
    }
}

/// This is also the last check after a replay. A matching height or PoW hash
/// alone does not bind all fields of a Grin header. Never reuse a previous
/// generation's marker, even if it has exactly the same tip.
fn sums_at(follow: &crate::follow::Follow, selected: &BlockHeader, basis: Option<&Basis>) -> bool {
    let Some(sum) = follow.live().tally() else {
        return false;
    };
    follow.sum_failure().is_none()
        && follow.durable()
        && follow.sum_settled
        && sum.header() == selected
        && sum.header() == follow.header()
        && basis == Some(sum.basis())
}

impl Node {
    /// The point in force, on the selected chain as it is now.
    pub(super) fn active_boundary(&self) -> Option<&super::base::Boundary> {
        self.gpu_point.boundary(&self.chain)
    }

    /// Also below a chain that begins above the point, once the headers between
    /// the built-in record and that start have been checked.
    pub(super) fn m5_header(&self, height: u64) -> io::Result<Option<BlockHeader>> {
        if self.chain.net() != Net::Main
            || self.chain.switch_pending()
            || height > self.chain.tip().height
        {
            return Ok(None);
        }
        self.gpu_point.header_below(&self.chain, height)
    }

    /// Both boundary headers must belong to this selected branch. The gap
    /// has authenticated every complete PMMR root from H through A.
    pub(super) fn sum_basis(&self) -> Option<Basis> {
        let archive = self
            .fetch
            .as_ref()
            .filter(|fetch| fetch.complete() && self.gpu_archive_bound())?
            .header();
        let pair = self.active_boundary()?;
        let h = pair.header();
        if self.m5_header(h.height).ok()?? != *h {
            return None;
        }
        let k = pair.excess();
        if archive.height > h.height {
            Basis::new(h, k, archive, self.m5_excess()?).ok()
        } else {
            if archive.height == h.height && archive != h {
                return None;
            }
            Basis::new(h, k, h, k).ok()
        }
    }

    pub(super) fn tend_sums(&mut self, now: Instant) {
        if !self.gpu_point.required() || self.chain.switch_pending() {
            return;
        }
        let Some(basis) = self.sum_basis() else {
            return;
        };
        let Some(follow) = self.follow.as_mut() else {
            return;
        };
        let Some(fetch) = self.fetch.as_ref() else {
            return;
        };
        if follow.base() == fetch.header().height
            && follow.archive_tip().hash == hash_bytes(fetch.header())
            && follow.on_chain(&self.chain)
            && !follow.file_trouble()
        {
            if !follow.check_sums(&basis) {
                // The archive answers to the headers, so a wrong sum at its very
                // start is the point's. A block that fails later is not.
                let wrong = follow.failed_sum_header().is_none()
                    && follow.sum_failure() == Some(fly_chain_state::tally::Failure::Mismatch);
                if wrong && self.gpu_point.put_aside(&self.chain, super::clock_ms() / 1000) {
                    self.ranges.follow_point(self.gpu_point.boundary(&self.chain));
                }
                return;
            }
            if follow.header() != self.chain.tip_header() {
                return;
            }
            if !follow.durable() {
                follow.sync();
            }
            if !follow.durable() || follow.sum_settled {
                return;
            }
            if self.blocks_retry.is_some_and(|(at, _)| now < at) {
                return;
            }
            // Mark a reopened store only after authenticating its entire suffix.
            let ok = self.settled_in(fetch.directory(), fetch.header()).is_ok();
            self.archive_storage_error = !ok;
            if !ok {
                let delay = std::time::Duration::from_secs(5);
                self.blocks_retry = Some((super::later(now, delay), delay));
                return;
            }
            self.blocks_retry = None;
            let live = self.fetch.as_ref().filter(|fetch| !fetch.local_archive).map(|fetch| fetch.directory().to_path_buf());
            if let Some(follow) = self.follow.as_mut() {
                follow.sum_settled = true;
            }
            // Only now is the new state certain, and what it follows on is not needed.
            if let Some(live) = live { self.retire_superseded(&live); }
        }
    }

    pub(super) fn sums_current(&self) -> bool {
        let Some(follow) = self.follow.as_ref() else {
            return false;
        };
        sums_at(follow, self.chain.tip_header(), self.sum_basis().as_ref())
    }

    pub(super) fn sum_report(&self) -> Value {
        let coverage = self.kernel_status();
        let mut value = coverage.report();
        let current = coverage.required && coverage.covers(self.chain.tip().height);
        let follow = self.follow.as_ref();
        let checked = follow
            .filter(|f| f.on_chain(&self.chain) && f.durable())
            .and_then(|f| f.live().tally())
            .filter(|v| Some(v.basis()) == self.sum_basis().as_ref());
        let hex = |h: &BlockHeader| hash_bytes(h).to_hex();
        let reason = match follow.and_then(|f| f.sum_failure()) {
            Some(fail) => format!("{fail:?}"),
            None => coverage.reason.to_string(),
        };
        let Some(fields) = value.as_object_mut() else { return value };
        fields.insert("sum_status".into(), json!(if !coverage.required {
            "unavailable"
        } else if current {
            "verified"
        } else if coverage.phase == "blocked" {
            "blocked"
        } else {
            "waiting"
        }));
        fields.insert("sum_reason".into(), json!(reason));
        if let Some(header) = follow.and_then(|f| f.failed_sum_header()) {
            fields.insert("sum_refused_height".into(), json!(header.height));
            fields.insert("sum_refused_hash".into(), json!(hex(header)));
        }
        fields.insert("sum_height".into(), json!(checked.map(|v| v.header().height)));
        fields.insert("sum_hash".into(), json!(checked.map(|v| hex(v.header()))));
        fields.insert("selected_hash".into(), json!(hex(self.chain.tip_header())));
        fields.insert("generation".into(), json!(follow.map(|f| f.generation())));
        fields.insert("carried_excess_height".into(), json!(checked
            .map(|v| v.header().height)
            .or_else(|| self.sum_basis().map(|b| b.first().height))));
        value
    }

    pub(super) fn kernel_status(&self) -> Coverage {
        let mut state = Coverage {
            phase: "disabled",
            reason: "m3_only",
            required: self.gpu_point.required(),
            height: None,
            verified_height: None,
            kernels: None,
            archive_height: None,
        };
        let archive = self.fetch.as_ref().filter(|_| self.gpu_archive_bound());
        state.archive_height = archive.filter(|f| f.complete()).map(|f| f.header().height);
        if !state.required {
            return state;
        }
        // A newer linked M5 can be used after the local mandatory pair has
        // authenticated the history. For H < A the existing, independently
        // verified frontier starts even earlier and must still reach A.
        let Some(pair) = self.active_boundary() else {
            return state.at("checking", "checking_headers");
        };
        let h = pair.header();
        state.height = Some(h.height);
        match self.m5_header(h.height) {
            Ok(Some(header)) if header == *h => {}
            Ok(Some(_)) => return state.at("blocked", "incompatible_branch"),
            Ok(None) => return state.at("waiting", "waiting_headers"),
            Err(_) => return state.at("blocked", "storage"),
        }
        state.verified_height = Some(h.height);
        state.kernels = Some(pair.kernels());
        let Some(fetch) = archive else {
            return state.at("waiting", "waiting_archive");
        };
        let a = fetch.header();
        if a.height > h.height {
            let Some(gap) = self.m5_gap() else {
                return state.at("waiting", "m5_segments");
            };
            if gap.blocked {
                return state.at("blocked", gap.reason);
            }
            state.verified_height = Some(gap.height);
            state.kernels = Some(gap.kernels);
            if !gap.ready {
                return state.at("checking", gap.reason);
            }
        }
        if !fetch.complete() {
            return state.at("waiting", "waiting_archive");
        }
        let Some(follow) = self.follow.as_ref().filter(|f| {
            f.base() == a.height
                && f.archive_tip().hash == hash_bytes(a)
                && f.on_chain(&self.chain)
                && !f.file_trouble()
        }) else {
            return state.at("waiting", "waiting_blocks");
        };
        if self.maturity_failure.is_some() || self.recovery.is_some() || self.file_trouble {
            return state.at("waiting", "recovery");
        }
        let complete = state.with_blocks(h, a, follow.header(), self.chain.tip_header());
        if follow.sum_failure().is_some() {
            return complete.at("blocked", "sum_failed");
        }
        if complete.phase == "ready" && !self.sums_current() {
            return complete.at("checking", "checking_sum");
        }
        complete
    }
}

#[derive(Default)]
pub(super) struct StageLog {
    last: Option<(&'static str, &'static str, Option<u64>, Instant)>,
}

impl StageLog {
    pub(super) fn observe(&mut self, progress: Coverage, tip: u64) {
        let Coverage {
            phase,
            reason,
            archive_height,
            height,
            verified_height,
            ..
        } = progress;
        let mut elapsed = 0;
        if let Some((previous, code, archive, since)) = self.last {
            if (previous, code, archive) == (phase, reason, archive_height) {
                return;
            }
            elapsed = since.elapsed().as_millis();
        }
        self.last = Some((phase, reason, archive_height, Instant::now()));
        fly_debug_log::dlog!(Chain, Info,
            "M5 stage={phase} code={reason} proof={height:?} archive={archive_height:?} checked={verified_height:?} tip={tip} previous_ms={elapsed}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::base::Boundary;

    fn frontier(h: &BlockHeader, a: &BlockHeader) -> Coverage {
        Coverage {
            phase: "checking",
            reason: "verifying_kernels",
            required: true,
            archive_height: Some(a.height),
            height: Some(h.height),
            verified_height: Some(h.height),
            kernels: Some(pmmr::n_leaves(h.kernel_mmr_size)),
        }
    }

    #[test]
    fn m5_older_archive_requires_the_bridge_and_one_more_checked_block() -> io::Result<()> {
        let pair = Boundary::unproved();
        let h = pair.header();
        let t = BlockHeader {
            height: h.height + 1,
            kernel_mmr_size: 12_974_138,
            ..h.clone()
        };
        let a = BlockHeader {
            height: super::super::archive_height(t.height),
            kernel_mmr_size: 12_966_784,
            ..h.clone()
        };
        assert_eq!(h.height - a.height, 3_388);
        assert_eq!(pair.kernels() - pmmr::n_leaves(a.kernel_mmr_size), 3_675);
        let progress = frontier(h, &a);
        assert!(!progress.with_blocks(h, &a, &a, &t).covers(t.height));
        assert!(!progress.with_blocks(h, &a, h, &t).covers(t.height));
        let done = progress.with_blocks(h, &a, &t, &t);
        assert!(done.covers(t.height));
        assert!(!done.covers(t.height + 1));
        assert_eq!(done.report()["excess_height"], h.height);
        assert_eq!(done.kernels, Some(6_487_075));
        Ok(())
    }

    #[test]
    fn m5_equal_and_later_archives_never_bypass_the_authenticated_boundary() {
        Net::Main.enter();
        let h = BlockHeader {
            height: 100,
            kernel_mmr_size: 4,
            ..Default::default()
        };
        let t = BlockHeader {
            height: 101,
            kernel_mmr_size: 7,
            ..h.clone()
        };
        let forged = BlockHeader {
            kernel_mmr_size: 3,
            ..h.clone()
        };
        let s = frontier(&h, &h);
        assert!(s.with_blocks(&h, &h, &h, &h).covers(100));
        assert!(!s.with_blocks(&h, &forged, &t, &t).covers(101));
        assert!(!s.with_blocks(&h, &h, &forged, &h).covers(100));
        let mut gap = frontier(&h, &t);
        assert!(!gap.with_blocks(&h, &t, &t, &t).covers(101));
        gap.verified_height = Some(t.height);
        assert!(!gap.with_blocks(&h, &t, &t, &t).covers(101));
        gap.kernels = Some(4);
        assert!(gap.with_blocks(&h, &t, &t, &t).covers(101));
    }
}

#[cfg(test)]
pub(super) mod public_fixture;
