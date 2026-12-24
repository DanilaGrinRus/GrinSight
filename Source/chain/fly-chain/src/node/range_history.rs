//! M6 binds a checked point to one header. The program does not attest to
//! a network, height, block hash, historical spends or wallet ownership.
use crate::{follow::Follow, old::Old};
use fly_chain_headers::{chain::HeaderChain, hash_bytes, write_header, Net};
use fly_chain_state::Bitmap;
use fly_paycore_chain_port::Tip;
use grin_core::core::BlockHeader;
use grin_rangeproof_verify::RangeProofPoint;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

mod extend;
mod local;
mod native;
mod storage;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum Policy {
    Optional,
    Required,
    Native,
    Damaged,
}

pub(super) struct Status {
    pub(super) required: bool,
    pub(super) receipt_height: Option<u64>,
    pub(super) native_height: Option<u64>,
    pub(super) reason: &'static str,
}

#[derive(Clone)]
pub(super) struct Candidate {
    verify_ms: u128,
    net: Net,
    tip: Tip,
    point: RangeProofPoint,
    bytes: Vec<u8>,
}

fn tip(header: &BlockHeader) -> Tip {
    Tip {
        height: header.height,
        hash: hash_bytes(header),
    }
}

fn selected(chain: &HeaderChain, at: Tip) -> bool {
    !chain.switch_pending() && chain.hash_at(at.height) == Some(at.hash)
}

fn full_header(header: &BlockHeader) -> Option<[u8; 32]> {
    Some(Sha256::digest(write_header(header)?).into())
}

fn matches_bitmap(point: &RangeProofPoint, bitmap: &Bitmap) -> bool {
    // The verifier checked the bitmap's popcount, length and padding.
    // Equal counts and inclusion of every live leaf therefore imply equality.
    point.outputs().unspent() == bitmap.cardinality()
        && bitmap.iter().all(|leaf| point.covers(u64::from(leaf)))
}

impl Candidate {
    pub(super) fn raw(&self) -> &[u8] {
        self.bytes.get(storage::PREFIX..).unwrap_or_default()
    }

    pub(super) fn remote(header: &BlockHeader, raw: &[u8]) -> Result<Self, &'static str> {
        let point = storage::network(header, raw).map_err(|_| "m6_invalid")?;
        point.check_header(Net::Main, header)?;
        Ok(point)
    }

    fn check_header(&self, net: Net, header: &BlockHeader) -> Result<(), &'static str> {
        if net != self.net || tip(header) != self.tip {
            return Err("m6_branch");
        }
        if header.version.0 < 3 {
            return Err("m6_header_version");
        }
        let out = self.point.outputs();
        let output = header.output_root.as_bytes().try_into().map_err(|_| "m6_header_roots")?;
        let proof = header.range_proof_root.as_bytes().try_into().map_err(|_| "m6_header_roots")?;
        if !out.matches_header(header.output_mmr_size, output, proof) || out.leaves() != header.output_mmr_count() {
            return Err("m6_header_roots");
        }
        Ok(())
    }

    fn check_state(
        &self,
        archive: u64,
        applied: u64,
        bitmap_at: impl FnOnce(u64) -> Option<Bitmap>,
    ) -> Result<(), &'static str> {
        if self.tip.height > applied {
            return Err("m6_waiting_blocks");
        }
        if self.tip.height < archive {
            // A map of survivors does not attest to R -> A transitions.
            return Err("m6_before_archive");
        }
        let bitmap = bitmap_at(self.tip.height).ok_or("m6_bitmap_unavailable")?;
        if !matches_bitmap(&self.point, &bitmap) {
            return Err("m6_bitmap");
        }
        Ok(())
    }

    // An authenticated file may be retained while its local bitmap is
    // unavailable. A known mismatch must never displace a usable generation.
    pub(super) fn conflicts_with_state(&self, chain: &HeaderChain, follow: &Follow) -> bool {
        current(chain, follow)
            && matches!(
                self.bind(chain, follow),
                Err("m6_bitmap" | "m6_branch" | "m6_header_roots" | "m6_header_version")
            )
    }

    fn bind(&self, chain: &HeaderChain, follow: &Follow) -> Result<Bound, &'static str> {
        let header = chain
            .header_at(self.tip.height)
            .ok()
            .flatten()
            .ok_or("m6_headers")?;
        self.check_header(chain.net(), &header)?;
        if !selected(chain, self.tip) {
            return Err("m6_branch");
        }
        let live = follow.live();
        // Coverage starts at R, never retroactively at A.
        self.check_state(follow.base(), live.header().height, |r| {
            follow
                .range_bitmap(&header)
                .cloned()
                .or_else(|| live.bitmap_at(r))
        })?;
        Ok(Bound {
            net: self.net,
            at: self.tip,
            header: full_header(&header).ok_or("m6_headers")?,
            archive: follow.archive_tip(),
            generation: follow.generation(),
            previous: false,
        })
    }
}

#[derive(Clone, Copy)]
struct Bound {
    net: Net,
    at: Tip,
    header: [u8; 32],
    archive: Tip,
    generation: u64,
    previous: bool,
}

impl Bound {
    fn compatible(&self, chain: &HeaderChain, follow: &Follow) -> bool {
        self.net == chain.net()
            && self.generation == follow.generation()
            && self.archive == follow.archive_tip()
            && selected(chain, self.archive)
            && self.at.height <= follow.header().height
            && selected(chain, self.at)
            && chain
                .header_at(self.at.height)
                .ok()
                .flatten()
                .and_then(|header| full_header(&header))
                == Some(self.header)
    }
}

pub(super) struct Ranges {
    pub(super) local: local::Local,
    // Fully verified bundle whose older boundary cannot replace the basis.
    extra: Option<Candidate>,
    pending_extra: Option<super::zerorisk::VerifiedPair>,
    root: PathBuf,
    policy: Policy,
    staged: Option<Candidate>,
    current: Option<Candidate>,
    previous: Option<Candidate>,
    bound: Option<Bound>,
    scan: Option<native::Scan>,
    reason: &'static str,
}

fn current(chain: &HeaderChain, follow: &Follow) -> bool {
    follow.on_chain(chain)
        && !chain.switch_pending()
        && !follow.file_trouble()
        && selected(chain, follow.archive_tip())
}

fn permitted(policy: Policy, receipt: Option<u64>, archive: u64, native: bool) -> bool {
    match policy {
        Policy::Optional => true,
        Policy::Damaged => false,
        Policy::Native => native,
        Policy::Required => receipt.is_some_and(|r| r >= archive),
    }
}

impl Ranges {
    pub(super) fn open(root: &Path) -> Self {
        let policy = storage::policy(root).unwrap_or(Policy::Damaged);
        let staged = storage::pending(root);
        let current = storage::load(root, false);
        let previous = storage::load(root, true);
        let invalid = staged.is_err() || current.is_err() || previous.is_err();
        Self {
            local: local::Local::default(),
            extra: None,
            pending_extra: None,
            root: root.to_owned(),
            policy,
            staged: staged.ok().flatten(),
            current: current.ok().flatten(),
            previous: previous.ok().flatten(),
            bound: None,
            scan: None,
            reason: if invalid {
                "m6_invalid"
            } else {
                "m6_unverified"
            },
        }
    }

    /// A packaged receipt is an untrusted, in-memory candidate. Use the
    /// regular current slot so replay captures its bitmap even past undo.
    /// Never substitute for damaged data, manual staging or native mode.
    pub(super) fn for_node(root: &Path, net: Net) -> Self {
        let mut ranges = Self::open(root);
        if net == Net::Main
            && ranges.reason == "m6_unverified"
            && ranges.current.is_none()
            && ranges.previous.is_none()
            && ranges.accepts_remote()
        {
            match storage::bundled() {
                Ok(point) => ranges.current = Some(point),
                Err(_) => ranges.reason = "m6_invalid",
            }
        }
        let private = root.join("local-m6-v1");
        if net == Net::Main
            && ranges.policy == Policy::Optional
            && ranges.accepts_remote()
            && private.join("gszkr-v1").is_dir()
        {
            // Never read this cache as a candidate for the public boundary.
            if let Ok((_, Some(p))) =
                super::gszkr::vault::restore(&private, super::clock_ms() / 1000)
            {
                ranges.extra = Some(p);
            }
        }
        ranges
    }

    pub(super) fn offer_older(
        &mut self,
        pair: &super::zerorisk::VerifiedPair,
        point: &Candidate,
        chain: &HeaderChain,
        follow: &Follow,
    ) -> bool {
        let h = pair.header();
        if self.policy != Policy::Optional
            || !self.accepts_remote()
            || !current(chain, follow)
            || self.bound.is_some()
            || h.height >= follow.base()
            || pair.export_history().is_none()
            || !selected(chain, tip(h))
            || chain.header_at(h.height).ok().flatten().as_ref() != Some(h)
            || point.check_header(chain.net(), h).is_err()
            || point.conflicts_with_state(chain, follow)
        {
            return false;
        }
        if self
            .extra
            .as_ref()
            .is_some_and(|p| p.tip == point.tip && p.raw() == point.raw())
        {
            return true;
        }
        self.local.cancel("m6_source_changed");
        self.extra = Some(point.clone());
        self.pending_extra = Some(pair.clone());
        true
    }

    pub(super) fn accepts_remote(&self) -> bool {
        matches!(self.policy, Policy::Optional | Policy::Required)
            && self.staged.is_none()
            && ["range-pending-v1.txt", "range-pending-v1.gsrpoint"]
                .iter()
                .all(|name| matches!(self.root.join(name).try_exists(), Ok(false)))
    }

    pub(super) fn receive(
        &mut self,
        point: Candidate,
        header: &BlockHeader,
        chain: &HeaderChain,
        follow: &Follow,
    ) -> Result<(), &'static str> {
        if !self.accepts_remote() || !current(chain, follow) || !selected(chain, tip(header)) {
            return Err("m6_unavailable");
        }
        point.check_header(chain.net(), header)?;
        if chain
            .header_at(header.height)
            .ok()
            .flatten()
            .as_ref()
            .and_then(full_header)
            != Some(full_header(header).ok_or("m6_headers")?)
        {
            return Err("m6_branch");
        }
        point.bind(chain, follow)?;
        if let Some(h) = self.status(chain, Some(follow)).receipt_height {
            // Returning success for a strictly older point would let the
            // caller wait forever for a binding that we never installed.
            if h > header.height {
                return Err("m6_newer");
            }
            if h == header.height {
                return Ok(());
            }
        }
        self.staged = Some(point);
        self.refresh(chain, follow);
        if self.staged.take().is_some() {
            return Err(self.reason);
        }
        Ok(())
    }

    /// Export of a verified proof is distinct from evidence of application.
    /// Never use this accessor to satisfy a sync or publication gate.
    pub(super) fn verified_bytes(&self, header: &BlockHeader) -> Option<&[u8]> {
        [&self.current, &self.previous]
            .into_iter()
            .flatten()
            .find(|point| point.check_header(Net::Main, header).is_ok())
            .map(Candidate::raw)
    }

    pub(super) fn public_bytes(
        &self,
        header: &BlockHeader,
        chain: &HeaderChain,
        follow: &Follow,
    ) -> Option<&[u8]> {
        if self.status(chain, Some(follow)).receipt_height != Some(header.height)
            || self.bound?.header != full_header(header)?
        {
            return None;
        }
        let candidate = if self.bound?.previous {
            self.previous.as_ref()?
        } else {
            self.current.as_ref()?
        };
        if candidate.tip != tip(header) {
            return None;
        }
        candidate.bytes.get(storage::PREFIX..)
    }

    pub(super) fn heights(&self) -> [Option<u64>; 3] {
        [&self.staged, &self.current, &self.previous]
            .map(|slot| slot.as_ref().map(|point| point.tip.height))
    }

    fn refresh(&mut self, chain: &HeaderChain, follow: &Follow) {
        if !self
            .bound
            .is_some_and(|bound| bound.compatible(chain, follow))
        {
            self.bound = None;
            for (previous, slot) in [(false, &self.current), (true, &self.previous)] {
                let Some(candidate) = slot else {
                    continue;
                };
                match candidate.bind(chain, follow) {
                    Ok(bound) => {
                        self.bound = Some(Bound { previous, ..bound });
                        break;
                    }
                    Err(reason) => self.reason = reason,
                }
            }
        }
        let Some(staged) = &self.staged else {
            return;
        };
        if self
            .bound
            .is_some_and(|bound| bound.at.height >= staged.tip.height)
        {
            return;
        }
        let candidate = match staged.bind(chain, follow) {
            Ok(bound) => bound,
            Err(reason) => {
                self.reason = reason;
                return;
            }
        };
        let old = self
            .bound
            .and_then(|bound| {
                if bound.previous {
                    self.previous.as_ref()
                } else {
                    self.current.as_ref()
                }
            })
            .or(self.current.as_ref())
            .or(self.previous.as_ref());
        if storage::install(&self.root, staged, old).is_err() {
            self.reason = "m6_storage";
            return;
        }
        if self.bound.is_none_or(|bound| !bound.previous) && self.current.is_some() {
            self.previous = self.current.take();
        }
        self.current = self.staged.take();
        self.bound = Some(candidate);
    }

    pub(super) fn tick(
        &mut self,
        chain: &HeaderChain,
        follow: &Follow,
        old: &mut Old,
        now: Instant,
    ) {
        if self.policy == Policy::Damaged || !current(chain, follow) {
            return;
        }
        if self
            .scan
            .as_ref()
            .is_some_and(|scan| !scan.compatible(chain, follow))
        {
            self.scan = None;
        }
        self.refresh(chain, follow);
        if self.policy == Policy::Native {
            if self.scan.is_none() {
                self.scan = native::Scan::start(chain, follow);
            }
            if let Some(scan) = &mut self.scan {
                scan.tick(chain, follow, old, now);
            }
        }
    }

    pub(super) fn status(&self, chain: &HeaderChain, follow: Option<&Follow>) -> Status {
        let mut status = Status {
            required: self.policy != Policy::Optional,
            receipt_height: None,
            native_height: None,
            reason: self.reason,
        };
        if self.policy == Policy::Damaged {
            status.reason = "range_policy";
            return status;
        }
        let Some(follow) = follow.filter(|follow| current(chain, follow)) else {
            if status.required {
                status.reason = "range_waiting_archive";
            }
            return status;
        };
        status.receipt_height = self
            .bound
            .filter(|b| b.compatible(chain, follow))
            .map(|b| b.at.height);
        if let Some(scan) = self.scan.as_ref().filter(|s| s.compatible(chain, follow)) {
            if scan.complete() {
                status.native_height = Some(follow.header().height);
                status.reason = "range_native_verified";
            } else {
                status.reason = scan.reason();
            }
        } else if let Some(r) = status.receipt_height {
            status.reason = if r > follow.base() {
                "m6_verified_from_r"
            } else {
                "m6_verified"
            };
        }
        status
    }

    /// A mandatory receipt needs the authenticated path from the archive
    /// through R after restart. Never retire that archive by rolling past R.
    pub(super) fn may_roll(&self, chain: &HeaderChain, follow: Option<&Follow>, base: u64) -> bool {
        match self.policy {
            Policy::Damaged => false,
            Policy::Required => self
                .status(chain, follow)
                .receipt_height
                .is_some_and(|r| r >= base),
            Policy::Native | Policy::Optional => true,
        }
    }

    pub(super) fn ready(&self, chain: &HeaderChain, follow: Option<&Follow>) -> bool {
        if self.policy == Policy::Optional {
            return true;
        }
        let Some(follow) = follow else {
            return false;
        };
        if !current(chain, follow)
            || !follow.durable()
            || !full_header(follow.header())
                .is_some_and(|actual| full_header(chain.tip_header()) == Some(actual))
        {
            return false;
        }
        let status = self.status(chain, Some(follow));
        permitted(
            self.policy,
            status.receipt_height,
            follow.base(),
            status.native_height == Some(follow.header().height),
        )
    }
}

#[cfg(test)]
const SAMPLE: &[u8] = include_bytes!("../../../range-verify/fixtures/SYNTHETIC-1088.gsrpoint");

#[cfg(test)]
pub(super) mod tests;
