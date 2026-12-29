//! The point in force, as the node sees it. On Mainnet the wallet is not
//! ready without one: neither an old point nor an empty place stands in.
use super::{own, Base, Boundary, NotTaken, Own, Place};
use fly_chain_headers::{chain::HeaderChain, Net};
use serde_json::{json, Value};
use std::{io, path::Path};

/// Built into a release; `None` in a development build without the file. See
/// `build.rs`.
#[cfg(with_base_point)]
pub(in crate::node) const BUILT_IN: Option<&[u8]> = Some(include_bytes!("../../../point/base.gszkr"));
#[cfg(not(with_base_point))]
pub(in crate::node) const BUILT_IN: Option<&[u8]> = None;

pub(in crate::node) struct Point {
    base: Option<Base>,
    active: Option<Boundary>,
    trouble: Option<io::Error>,
    /// Headers from the built-in record to a chain that begins above the point.
    bridge: Option<HeaderChain>,
}

impl Point {
    pub(in crate::node) fn open(root: &Path, net: Net) -> io::Result<Self> {
        #[cfg(test)]
        if net == Net::Main && std::env::var_os(super::live::SWITCH).is_some() {
            return Self::unproved(root);
        }
        let base = (net == Net::Main).then(|| Base::load(root, BUILT_IN)).transpose()?;
        Ok(Self::over(base))
    }

    fn over(base: Option<Base>) -> Self {
        Self { base, active: None, trouble: None, bridge: None }
    }

    #[cfg(test)]
    pub(in crate::node) fn unproved(root: &Path) -> io::Result<Self> {
        let file = base_point::testkit::unproved_file(0);
        Ok(Self::over(Some(Base::load_with(root, Some(&file), base_point::testkit::open_unproved)?)))
    }

    /// Only Mainnet has points.
    pub(in crate::node) fn required(&self) -> bool {
        self.base.is_some()
    }

    fn look(&self, chain: &HeaderChain, height: u64) -> io::Result<Own> {
        match own(chain, height)? {
            Own::Below => match &self.bridge {
                Some(bridge) if bridge.tip_header() == &chain.start().anchor => own(bridge, height),
                _ => Ok(Own::Below),
            },
            found => Ok(found),
        }
    }

    pub(in crate::node) fn advance(&mut self, chain: &HeaderChain, now: u64) {
        let Some(base) = &self.base else { return };
        match base.in_force(|height| self.look(chain, height), now) {
            Ok(found) => {
                let found = found.cloned();
                self.active = found;
                self.trouble = None;
            }
            Err(error) => {
                self.active = None;
                self.trouble = Some(error);
            }
        }
    }

    /// The point in force, if its block is on this chain at this moment.
    pub(in crate::node) fn boundary(&self, chain: &HeaderChain) -> Option<&Boundary> {
        let active = self.active.as_ref()?;
        match self.look(chain, active.header().height) {
            Ok(Own::Header(header)) if active.point().is_block(&header) => Some(active),
            _ => None,
        }
    }

    /// The header at a height of the chain this wallet has checked, also below
    /// a chain that begins above the point.
    pub(in crate::node) fn header_below(&self, chain: &HeaderChain, height: u64)
        -> io::Result<Option<grin_core::core::BlockHeader>> {
        Ok(match self.look(chain, height)? {
            Own::Header(header) => Some(*header),
            _ => None,
        })
    }

    pub(in crate::node) fn ready_for(&self, chain: &HeaderChain) -> bool {
        !self.required() || self.boundary(chain).is_some()
    }

    /// Whether headers between the built-in record and the start of this chain
    /// are what is missing.
    pub(in crate::node) fn needs_bridge(&self, chain: &HeaderChain, now: u64) -> bool {
        self.active.is_none()
            && self.base.as_ref().is_some_and(|base| {
                matches!(base.waiting(|height| self.look(chain, height), now), Ok(Some((_, Place::BelowStart))))
            })
    }

    pub(in crate::node) fn set_bridge(&mut self, bridge: HeaderChain) {
        self.bridge = Some(bridge);
    }

    pub(in crate::node) fn drop_bridge(&mut self) {
        self.bridge = None;
    }

    /// The point in force named another sum of kernels than the coins of this
    /// wallet's own state have. It is put aside, and the next one counts.
    pub(in crate::node) fn put_aside(&mut self, chain: &HeaderChain, now: u64) -> bool {
        let Some(digest) = self.active.as_ref().map(Boundary::digest) else { return false };
        let done = self.base.as_mut().is_some_and(|base| base.put_aside(&digest));
        if done {
            self.advance(chain, now);
        }
        done
    }

    pub(in crate::node) fn offer(&mut self, bytes: &[u8], described: Option<(u64, [u8; 32], u64)>, chain: &HeaderChain, now: u64)
        -> Result<Place, NotTaken> {
        let bridge = self.bridge.take();
        let look = |height| match own(chain, height)? {
            Own::Below => match &bridge {
                Some(bridge) if bridge.tip_header() == &chain.start().anchor => own(bridge, height),
                _ => Ok(Own::Below),
            },
            found => Ok(found),
        };
        let taken = match &mut self.base {
            Some(base) => base.offer(bytes, described, look, now),
            None => Err(NotTaken::OtherBranch),
        };
        self.bridge = bridge;
        self.advance(chain, now);
        taken
    }

    /// The file of the point in force, read again and compared by its digest.
    pub(in crate::node) fn file(&self) -> io::Result<Option<Vec<u8>>> {
        match (&self.base, &self.active) {
            (Some(base), Some(active)) => base.file(&active.digest(), BUILT_IN),
            _ => Ok(None),
        }
    }

    pub(in crate::node) fn digests(&self) -> Vec<[u8; 32]> {
        self.base.as_ref().map(Base::digests).unwrap_or_default()
    }

    pub(in crate::node) fn heights(&self) -> [Option<u64>; 3] {
        self.base.as_ref().map_or([None; 3], Base::heights)
    }

    fn waits(&self, chain: &HeaderChain, now: u64) -> Option<(u64, Place)> {
        let base = self.base.as_ref()?;
        let (held, at) = base.waiting(|height| self.look(chain, height), now).ok()??;
        Some((held.header().height, at))
    }

    pub(in crate::node) fn waits_for_headers(&self, chain: &HeaderChain, now: u64) -> bool {
        self.trouble.is_none()
            && matches!(self.waits(chain, now), Some((_, Place::WaitingHeaders | Place::InForce | Place::BelowStart)))
    }

    pub(in crate::node) fn report(&self, chain: &HeaderChain, now: u64) -> Value {
        if !self.required() {
            return json!({"state": "absent"});
        }
        let active = self.boundary(chain);
        let waits = self.waits(chain, now);
        let state = match (active, waits) {
            (Some(_), _) => "current",
            _ if self.trouble.is_some() => "error",
            (None, Some((_, Place::WaitingHeaders | Place::InForce))) => "catching_up",
            (None, Some((_, Place::AheadOfClock))) => "ahead_of_clock",
            (None, Some((_, Place::OtherBranch))) => "other_branch",
            (None, Some((_, Place::BelowStart))) => "awaiting_overlap",
            (None, None) => "missing",
        };
        json!({
            "state": state,
            "pair_required": true,
            "proof_height": active.map(|b| b.header().height),
            "pair_height": active.map(|b| b.header().height),
            "waiting_height": waits.map(|(height, _)| height),
            "damaged_files": self.base.as_ref().map(|base| base.damaged),
            "selected_start_height": chain.start().height(),
            "selected_height": chain.tip().height,
            "error": self.trouble.as_ref().map(ToString::to_string),
            "error_kind": self.trouble.as_ref().map(|_| "storage"),
        })
    }

    pub(in crate::node) fn pending_reason(&self, chain: &HeaderChain, now: u64) -> Option<String> {
        if self.ready_for(chain) {
            return None;
        }
        if let Some(error) = &self.trouble {
            return Some(format!("ZeroRisk: the point cannot be read: {error}"));
        }
        let tip = chain.tip().height;
        Some(match self.waits(chain, now) {
            Some((height, Place::WaitingHeaders | Place::InForce)) =>
                format!("ZeroRisk: the point at block {height} waits for verified headers (now at block {tip})."),
            Some((height, Place::AheadOfClock)) =>
                format!("ZeroRisk: block {height} of the point is dated later than the clock of this device."),
            Some((height, Place::OtherBranch)) =>
                format!("ZeroRisk: the point at block {height} is not on the selected chain."),
            Some((height, Place::BelowStart)) =>
                format!("ZeroRisk: the point at block {height} waits for the headers before block {}.", chain.start().height()),
            None => "ZeroRisk: this wallet has no point of the chain yet.".into(),
        })
    }
}
