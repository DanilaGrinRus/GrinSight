//! Coordinate only the missing part of a spent parent. A network reply
//! never marks it verified. The caller replays both PMMRs before commit.
use super::{blocks::ArchiveBlocks, *};
use crate::node::gszkr;
use grin_core::core::Block;
use std::time::Duration;

type Links = (Vec<Hash>, Vec<Hash>);
struct Query {
    from: SocketAddr,
    hash: Hash,
    height: u64,
    deadline: Instant,
}

pub(super) struct Gap {
    coords: [u64; 5],
    started: Instant,
    context: [u8; 32],
    transfer: Option<gszkr::edge::Fetch>,
    ordinal: usize,
    blocks: Option<ArchiveBlocks>,
    query: Option<Query>,
    failed: Vec<SocketAddr>,
    attempts: u32,
    block_bytes: u64,
    wire_bytes: u64,
    wire_requests: u64,
    source: &'static str,
    pub(super) links: Option<Links>,
}

pub(in crate::node::range_history) fn context(
    r: &BlockHeader,
    digest: &[u8; 32],
    a: &BlockHeader,
) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"GSZKR/Mainnet/M6-boundary/1")
        .chain_update(r.height.to_be_bytes())
        .chain_update(r.hash().as_bytes())
        .chain_update(digest)
        .chain_update(a.height.to_be_bytes())
        .chain_update(a.hash().as_bytes())
        .chain_update(a.output_mmr_count().to_be_bytes())
        .finalize()
        .into()
}

impl Gap {
    pub(super) fn new(coords: [u64; 5], run: &Run) -> Self {
        Self {
            coords,
            started: Instant::now(),
            context: context(&run.r, &run.digest, &run.snapshot.0.header),
            transfer: None,
            ordinal: 0,
            blocks: None,
            query: None,
            failed: Vec::new(),
            attempts: 0,
            block_bytes: 0,
            wire_bytes: 0,
            wire_requests: 0,
            source: "pending",
            links: None,
        }
    }

    pub(super) fn authorized(&self) -> bool {
        !self.transfer.as_ref().is_some_and(|job| job.revoked())
    }

    pub(super) fn retry(&mut self) -> bool {
        if self.transfer.take().is_none() {
            return false;
        }
        self.links = None;
        self.source = "pending";
        true
    }

    pub(super) fn report(&self) -> Value {
        json!({"coords":self.coords,"source":self.source,"attempts":self.attempts,
            "block_bytes":self.block_bytes,"block_requests":self.attempts,
            "response_bytes":self.wire_bytes,"request_bytes":self.wire_requests,
            "wire_attempts":self.ordinal,"retries":self.failed.len(),
            "outputs":self.links.as_ref().map_or(0,|p|p.0.len()), "proofs":self.links.as_ref().map_or(0,|p|p.1.len()),
            "elapsed_ms":self.started.elapsed().as_millis()})
    }

    fn wire(&mut self, session: Option<&gszkr::Session>, route: &crate::net::Route) -> bool {
        if self.blocks.is_some() {
            return false;
        }
        let Some(session) = session else {
            self.transfer = None;
            return false;
        };
        if let Some(job) = self.transfer.as_mut() {
            let Some(result) = job.poll() else {
                return true;
            };
            match result {
                Ok(v) => {
                    self.wire_bytes = self.wire_bytes.saturating_add(v.received);
                    self.wire_requests = self.wire_requests.saturating_add(v.sent);
                    self.links = Some((v.outputs, v.proofs));
                    self.source = "gszkr_048";
                    return true;
                }
                Err(e) => {
                    self.transfer = None;
                    if e.kind() == std::io::ErrorKind::NotFound {
                        return false;
                    }
                }
            }
        }
        self.transfer = session.request_boundary(route, self.context, self.coords, self.ordinal);
        if self.transfer.is_some() {
            self.ordinal = self.ordinal.saturating_add(1);
            return true;
        }
        false
    }
    fn block_plan(
        &mut self,
        chain: &HeaderChain,
        r: &BlockHeader,
        a: &BlockHeader,
        now: Instant,
        peers: &[SocketAddr],
    ) -> Result<Option<(SocketAddr, Hash)>, &'static str> {
        if self.started.elapsed() > Duration::from_secs(180) || self.failed.len() >= 6 {
            return Err("m6_boundary_unavailable");
        }
        if let Some(q) = &self.query {
            if now < q.deadline {
                return Ok(None);
            }
            self.failed.push(q.from);
            self.query = None;
        }
        if self.blocks.is_none() {
            let [_, lo, so, lp, sp] = self.coords;
            self.blocks = Some(ArchiveBlocks::new(r, a, (lo, so), (lp, sp), |h| {
                chain.header_at(h).ok().flatten()
            })?);
        }
        let batch = self.blocks.as_ref().ok_or("m6_boundary_missing")?;
        if let Some((height, hash)) = batch.needed()? {
            if let Some(&from) = peers.iter().find(|p| !self.failed.contains(p)) {
                self.attempts = self.attempts.saturating_add(1);
                self.query = Some(Query {
                    from,
                    hash,
                    height,
                    deadline: crate::node::later(now, Duration::from_secs(10)),
                });
                return Ok(Some((from, hash)));
            }
        } else {
            let batch = self.blocks.take().ok_or("m6_boundary_missing")?;
            self.block_bytes = batch.bytes();
            self.links = Some(batch.finish()?);
            self.source = "grin_blocks";
        }
        Ok(None)
    }
}
impl Local {
    pub(in crate::node) fn needs_gap(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| r.gap.is_some() && r.result.is_none() && r.error.is_none())
    }
    pub(in crate::node) fn needs_archive_blocks(&self) -> bool {
        self.run.as_ref().is_some_and(|r| {
            r.error.is_none()
                && r.gap
                    .as_ref()
                    .is_some_and(|g| g.links.is_none() && g.blocks.is_some())
        })
    }
    pub(in crate::node) fn gap_plan(
        &mut self,
        chain: &HeaderChain,
        session: Option<&gszkr::Session>,
        route: &crate::net::Route,
        now: Instant,
        peers: &[SocketAddr],
    ) -> Option<(SocketAddr, Hash)> {
        let r = self
            .run
            .as_mut()
            .filter(|r| r.error.is_none() && r.result.is_none() && r.worker.is_none())?;
        let g = r.gap.as_mut()?;
        if g.links.is_some() || g.wire(session, route) {
            return None;
        }
        match g.block_plan(chain, &r.r, &r.snapshot.0.header, now, peers) {
            Ok(decision) => decision,
            Err(e) => {
                r.error = Some(e);
                None
            }
        }
    }
    pub(in crate::node) fn gap_arrived(&mut self, addr: SocketAddr, b: &Block) -> bool {
        let Some(g) = self
            .run
            .as_mut()
            .filter(|r| r.error.is_none())
            .and_then(|r| r.gap.as_mut())
        else {
            return false;
        };
        let Some(q) = g
            .query
            .as_ref()
            .filter(|q| q.from == addr && q.height == b.header.height)
        else {
            return false;
        };
        if q.hash != b.hash()
            || Instant::now() > q.deadline
            || !g.blocks.as_mut().is_some_and(|batch| batch.push(b).is_ok())
        {
            g.failed.push(addr);
        }
        g.query = None;
        true
    }
}
