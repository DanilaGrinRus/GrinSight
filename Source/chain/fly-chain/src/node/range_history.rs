//! M6 binds a checked point to one header. The program does not attest to
//! a network, height, block hash, historical spends or wallet ownership.
use crate::{follow::Follow, old::Old};
use fly_chain_headers::{chain::HeaderChain, hash_bytes, write_header, Net};
use fly_chain_state::Bitmap;
use fly_paycore_chain_port::Tip;
use grin_core::core::BlockHeader;
use super::base::Boundary;
use grin_rangeproof_verify::Continuation;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

mod extend;
mod local;
mod native;

pub(super) struct Status {
    pub(super) receipt_height: Option<u64>,
    pub(super) reason: &'static str,
}

/// The outputs of a point. A wallet is ready without them.
#[derive(Clone)]
pub(super) struct Candidate {
    net: Net,
    tip: Tip,
    outputs: Arc<Continuation>,
    digest: [u8; 32],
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

fn matches_bitmap(point: &Continuation, bitmap: &Bitmap) -> bool {
    // The verifier checked the bitmap's popcount, length and padding.
    // Equal counts and inclusion of every live leaf therefore imply equality.
    point.outputs().unspent() == bitmap.cardinality()
        && bitmap.iter().all(|leaf| point.covers(u64::from(leaf)))
}

impl Candidate {
    pub(super) fn of(point: &Boundary) -> Self {
        Self { net: Net::Main, tip: tip(point.header()), outputs: point.outputs().clone(), digest: point.digest() }
    }

    fn outputs(&self) -> &Continuation {
        &self.outputs
    }

    fn digest(&self) -> [u8; 32] {
        self.digest
    }

    fn check_header(&self, net: Net, header: &BlockHeader) -> Result<(), &'static str> {
        if net != self.net || tip(header) != self.tip {
            return Err("m6_branch");
        }
        if header.version.0 < 3 {
            return Err("m6_header_version");
        }
        let out = self.outputs().outputs();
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
        if !matches_bitmap(self.outputs(), &bitmap) {
            return Err("m6_bitmap");
        }
        Ok(())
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
    root: PathBuf,
    current: Option<Candidate>,
    bound: Option<Bound>,
    reason: &'static str,
}

fn current(chain: &HeaderChain, follow: &Follow) -> bool {
    follow.on_chain(chain)
        && !chain.switch_pending()
        && !follow.file_trouble()
        && selected(chain, follow.archive_tip())
}

impl Ranges {
    pub(super) fn open(root: &Path) -> Self {
        Self {
            local: local::Local::default(),
            root: root.to_owned(),
            current: None,
            bound: None,
            reason: "m6_unverified",
        }
    }

    /// The outputs of the point in force.
    pub(super) fn follow_point(&mut self, point: Option<&Boundary>) {
        let digest = point.map(Boundary::digest);
        if self.current.as_ref().map(|had| had.digest) != digest {
            (self.current, self.bound) = (point.map(Candidate::of), None);
            self.reason = "m6_unverified";
        }
    }

    fn refresh(&mut self, chain: &HeaderChain, follow: &Follow) {
        if self.bound.is_some_and(|bound| bound.compatible(chain, follow)) {
            return;
        }
        self.bound = None;
        if let Some(candidate) = &self.current {
            match candidate.bind(chain, follow) {
                Ok(bound) => self.bound = Some(bound),
                Err(reason) => self.reason = reason,
            }
        }
    }

    pub(super) fn tick(&mut self, chain: &HeaderChain, follow: &Follow) {
        if current(chain, follow) {
            self.refresh(chain, follow);
        }
    }

    pub(super) fn status(&self, chain: &HeaderChain, follow: Option<&Follow>) -> Status {
        let bound = follow.filter(|follow| current(chain, follow))
            .and_then(|follow| Some((self.bound.filter(|bound| bound.compatible(chain, follow))?.at.height, follow.base())));
        Status {
            receipt_height: bound.map(|(at, _)| at),
            reason: match bound {
                Some((at, base)) if at > base => "m6_verified_from_r",
                Some(_) => "m6_verified",
                None => self.reason,
            },
        }
    }
}

#[cfg(test)]
const SAMPLE: &[u8] = include_bytes!("../../../range-verify/fixtures/SYNTHETIC-1088.gsrpoint");

#[cfg(test)]
pub(super) mod tests;
