//! Revocable check at the immutable PIBD snapshot. Never installs a receipt.
use super::{
    current, extend, full_header, matches_bitmap, native, selected, tip, Candidate, Follow,
    HeaderChain, Net, Old, Policy, Ranges,
};
use crate::{old::cache::Cache, schedule::Schedule, state::Fetch};
use fly_chain_state::{
    archive::{rangeproof_segment_holds, ArchiveTail, State, TAIL_OUTPUTS},
    Bitmap,
};
use grin_core::{
    core::{
        hash::{Hash, Hashed},
        BlockHeader, Segment, SegmentIdentifier as Id,
    },
    ser::{ser_vec, ProtocolVersion},
};
use grin_util::secp::{constants::SINGLE_BULLET_PROOF_SIZE, pedersen::RangeProof};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    net::SocketAddr,
    path::Path,
    sync::Arc,
    thread::JoinHandle,
    time::Instant,
};

pub(super) mod blocks;
mod control;
pub(in crate::node::range_history) mod gap;
#[cfg(test)]
pub(super) mod replay;
mod traffic;
use traffic::Traffic;

type Snapshot = Arc<(State, ArchiveTail)>;
type Proofs = Segment<RangeProof>;
type Checked = Result<Value, &'static str>;
const HEIGHT: u8 = 11;
const WIDTH: u64 = 1 << HEIGHT;
/// New outputs after the proof that this device checks by itself, spent ones
/// included: 360,448, about 208 days of blocks at 1.2 outputs each. On Mainnet a year of them, 670,000,
/// left 64,000 live, each with 0.7 KB to hold and half a millisecond to check
/// on a PC. Beyond this the window says that the proof is out of date.
/// The archive keeps the segments of exactly as many.
const MAX_TAIL: u64 = TAIL_OUTPUTS;
const READ_AT_ONCE: usize = 4;

#[derive(Default)]
pub(in crate::node) struct Local {
    run: Option<Run>,
    writing: Option<JoinHandle<std::io::Result<crate::node::gszkr::vault::Prepared>>>,
    abandoned: bool,
    retired: Option<JoinHandle<Checked>>,
    reason: Option<&'static str>,
    /// Sent a segment that does not fit the checked header.
    invalid: Vec<SocketAddr>,
    pub(in crate::node) traffic: Traffic,
}
struct Run {
    snapshot: Snapshot,
    bitmap: Arc<Bitmap>,
    r: BlockHeader,
    generation: u64,
    digest: [u8; 32],
    schedule: Schedule<Id>,
    cache: Cache,
    /// Not yet looked for on this device; what is not there goes to `todo`.
    unread: VecDeque<Id>,
    todo: VecDeque<Id>,
    received: BTreeMap<u64, Proofs>,
    worker: Option<JoinHandle<Checked>>,
    result: Option<Value>,
    error: Option<&'static str>,
    started: Instant,
    reused: u64,
    control: Option<control::Control>,
    gap: Option<gap::Gap>,
    suffix: Option<Arc<Vec<Proofs>>>,
    /// Nodes give out the segments of a later archive only: what is missing
    /// here cannot be asked for, and nobody is to blame for that.
    passed: bool,
}
fn ids(start: u64, end: u64) -> Result<VecDeque<Id>, &'static str> {
    if start > end || end > u64::from(u32::MAX) || end.saturating_sub(start) > MAX_TAIL {
        return Err("m6_tail_unavailable");
    }
    if start == end {
        return Ok(VecDeque::new());
    }
    Ok((start / WIDTH..end.div_ceil(WIDTH))
        .map(|idx| Id {
            height: HEIGHT,
            idx,
        })
        .collect())
}
impl Run {
    fn start(
        root: &Path,
        snapshot: Snapshot,
        p: &Candidate,
        chain: &HeaderChain,
        follow: &Follow,
    ) -> Result<Self, &'static str> {
        let r = chain
            .header_at(p.tip.height)
            .ok()
            .flatten()
            .ok_or("m6_headers")?;
        p.check_header(chain.net(), &r)?;
        let a = &snapshot.0.header;
        if !selected(chain, p.tip)
            || r.height >= a.height
            || tip(a) != follow.archive_tip()
            || chain.header_at(a.height).ok().flatten().as_ref() != Some(a)
            || a.height > follow.header().height
        {
            return Err("m6_archive_branch");
        }
        // before the walk over the bitmap: a refusal is repeated at every tick
        let unread = ids(r.output_mmr_count(), a.output_mmr_count())?;
        if let Some(map) = follow
            .range_bitmap(&r)
            .cloned()
            .or_else(|| follow.live().bitmap_at(r.height))
        {
            if !matches_bitmap(&p.point, &map) {
                return Err("m6_bitmap");
            }
        }
        let bitmap = Arc::new(
            snapshot
                .0
                .bitmap
                .as_bitmap()
                .map_err(|_| "m6_archive_bitmap")?,
        );
        let mut cache = Cache::new(&root.join("local-m6-v1"));
        let _ = cache.clear_except(Some(a.hash()));
        Ok(Self {
            snapshot,
            bitmap,
            r,
            generation: follow.generation(),
            digest: Sha256::digest(p.raw()).into(),
            schedule: Schedule::new(),
            cache,
            unread,
            todo: VecDeque::new(),
            received: BTreeMap::new(),
            worker: None,
            result: None,
            error: None,
            started: Instant::now(),
            reused: 0,
            control: None,
            gap: None,
            suffix: None,
            passed: false,
        })
    }
    fn compatible(&self, p: &Candidate, chain: &HeaderChain, follow: &Follow) -> bool {
        let a = &self.snapshot.0.header;
        self.generation == follow.generation()
            && chain.net() == Net::Main
            && current(chain, follow)
            && tip(a) == follow.archive_tip()
            && a.height <= follow.header().height
            && tip(&self.r) == p.tip
            && selected(chain, p.tip)
    }
    fn recheck(&self, p: &Candidate, chain: &HeaderChain, follow: &Follow) -> bool {
        self.compatible(p, chain, follow)
            && self.digest == <[u8; 32]>::from(Sha256::digest(p.raw()))
            && p.check_header(chain.net(), &self.r).is_ok()
            && [&self.r, &self.snapshot.0.header].into_iter().all(|h| {
                full_header(h).is_some()
                    && chain
                        .header_at(h.height)
                        .ok()
                        .flatten()
                        .as_ref()
                        .and_then(full_header)
                        == full_header(h)
            })
    }
    fn holds(&self, s: &Proofs, id: Id) -> bool {
        s.id() == id
            && s.leaf_iter()
                .all(|(_, pf)| pf.plen == SINGLE_BULLET_PROOF_SIZE)
            && rangeproof_segment_holds(s, &self.snapshot.0.header, &self.bitmap)
    }
    /// A few segments at a time: each is read and hashed on the node's thread.
    fn reuse(&mut self, old: &mut Old) {
        let snapshot = self.snapshot.clone();
        let tail = &snapshot.1;
        let hash = snapshot.0.header.hash();
        for _ in 0..READ_AT_ONCE {
            let Some(id) = self.unread.pop_front() else { return };
            let segment = tail
                .proof
                .as_ref()
                .filter(|s| s.id() == id)
                .cloned()
                .filter(|s| self.holds(s, id))
                .or_else(|| self.cache.load(hash, id).filter(|s| self.holds(s, id)))
                .or_else(|| old.cached_proof(hash, id).filter(|s| self.holds(s, id)));
            if let Some(segment) = segment {
                if let Ok(bytes) = ser_vec(&segment, ProtocolVersion::local()) {
                    old.offer_proof(hash, id, &bytes);
                }
                self.received.insert(id.idx, segment);
                self.reused = self.reused.saturating_add(1);
            } else {
                self.todo.push_back(id);
            }
        }
    }
    fn progress(
        &mut self,
        p: &Candidate,
        chain: &HeaderChain,
        follow: &Follow,
    ) -> Result<(), &'static str> {
        if self.error.is_some() || self.worker.as_ref().is_some_and(|w| !w.is_finished()) {
            return Ok(());
        }
        if let Some(worker) = self.worker.take() {
            let checked = worker.join().map_err(|_| "m6_worker")?;
            if !self.recheck(p, chain, follow) {
                return Err("m6_generation");
            }
            if self.result.is_none() {
                if let Some(gap) = self.gap.as_mut() {
                    if (!gap.authorized() || checked.is_err()) && gap.retry() {
                        return Ok(());
                    }
                }
            }
            let mut result = checked?;
            if let Some(v) = result.get("need_boundary") {
                let coords = serde_json::from_value(v.clone()).map_err(|_| "m6_boundary_size")?;
                if self.gap.is_some() {
                    return Err("m6_boundary_missing");
                }
                self.gap = Some(gap::Gap::new(coords, self));
                return Ok(());
            }
            if let Some(control) = self.control.as_mut() {
                control.commit(result, self.result.as_ref().ok_or("m6_control_target")?)?;
            } else {
                let fields = result.as_object_mut().ok_or("m6_report")?;
                fields.insert(
                    "elapsed_ms".into(),
                    json!(self.started.elapsed().as_millis()),
                );
                fields.insert("reused_segments".into(), json!(self.reused));
                if let Some(g) = self.gap.as_ref() {
                    fields.insert("boundary".into(), g.report());
                }
                self.suffix = None;
                self.result = Some(result);
                // An independent second pass, only for an explicitly requested acceptance run.
                if std::env::var_os("GRINSIGHT_M6_CONTROL").as_deref()
                    == Some(std::ffi::OsStr::new("1"))
                {
                    self.control = Some(control::Control::start(&self.snapshot.0, &mut self.todo)?);
                }
            }
        }
        if let Some(control) = self.control.as_mut() {
            self.worker = control.dispatch(&self.snapshot, &self.bitmap, &mut self.received)?;
        } else if self.result.is_none() && self.unread.is_empty() && self.todo.is_empty() {
            let snapshot = self.snapshot.clone();
            let r = self.r.clone();
            let point = p.clone();
            let links = self.gap.as_ref().and_then(|g| g.links.clone());
            if self.gap.is_some() && links.is_none() {
                return Ok(());
            }
            let proofs = self
                .suffix
                .get_or_insert_with(|| {
                    Arc::new(
                        std::mem::take(&mut self.received)
                            .into_values()
                            .collect::<Vec<_>>(),
                    )
                })
                .clone();
            self.worker = Some(
                std::thread::Builder::new()
                    .name("m6-archive".into())
                    .spawn(move || {
                        Net::Main.enter();
                        let (state, tail) = snapshot.as_ref();
                        let start = r.output_mmr_count();
                        let end = state.header.output_mmr_count();
                        let cut = tail.outputs.partition_point(|s| {
                            start == end || s.id().idx < (start >> s.id().height)
                        });
                        let outputs = tail.outputs.get(cut..).ok_or("m6_tail_unavailable")?;
                        match extend::verify_with_links(
                            &point,
                            &r,
                            state,
                            outputs,
                            &proofs,
                            links.as_ref(),
                        ) {
                            Err("m6_boundary_needed") if links.is_none() => {
                                let span =
                                    extend::boundary::plan(&point, &r, state, outputs, &proofs)?;
                                Ok(json!({"need_boundary":span.coords()}))
                            }
                            outcome => outcome,
                        }
                    })
                    .map_err(|_| "m6_worker")?,
            );
        }
        Ok(())
    }
}

impl Ranges {
    pub(in crate::node) fn local_tick(
        &mut self,
        chain: &HeaderChain,
        follow: &Follow,
        fetch: Option<&Fetch>,
        old: &mut Old,
    ) {
        let local = &mut self.local;
        if local.abandoned {
            if local.writing.as_ref().is_some_and(|job| !job.is_finished()) {
                return;
            }
            local.writing = None;
            local.abandoned = false;
        }
        let point = self
            .staged
            .as_ref()
            .or(self.extra.as_ref())
            .or(self.current.as_ref())
            .or(self.previous.as_ref());
        let Some(p) = point.filter(|p| {
            self.policy == Policy::Optional
                && p.net == Net::Main
                && current(chain, follow)
                && p.tip.height < follow.base()
                && self.bound.is_none()
        }) else {
            local.cancel("m6_ineligible");
            return;
        };
        if local
            .run
            .as_ref()
            .is_some_and(|r| !r.compatible(p, chain, follow))
        {
            local.cancel("m6_generation")
        }
        if local.retired.as_ref().is_some_and(|w| !w.is_finished()) {
            return;
        }
        local.retired = None;
        if local.run.is_none() {
            let Some(snap) = fetch.and_then(|f| f.snapshot.as_ref()) else {
                local.reason = Some("m6_snapshot_unavailable");
                return;
            };
            match Run::start(&self.root, snap.clone(), p, chain, follow) {
                Ok(run) => local.run = Some(run),
                Err(e) => {
                    local.reason = Some(e);
                    return;
                }
            }
        }
        if let Some(run) = local.run.as_mut() {
            run.reuse(old);
            if let Err(e) = run.progress(p, chain, follow) {
                run.error = Some(e);
            }
            if self.staged.is_none()
                && (self.pending_extra.is_some() || local.writing.is_some())
                && run.result.is_some()
                && run.error.is_none()
                && run.recheck(p, chain, follow)
            {
                if let Some(pair) = self.pending_extra.take() {
                    let root = self.root.join("local-m6-v1");
                    let point = p.clone();
                    local.writing = std::thread::Builder::new()
                        .name("m6-private".into())
                        .spawn(move || {
                            Net::Main.enter();
                            std::fs::create_dir_all(&root)?;
                            crate::node::gszkr::vault::prepare_bundle(&root, pair, &point)
                        })
                        .ok();
                    if local.writing.is_none() {
                        run.error = Some("m6_storage");
                    }
                } else if local.writing.as_ref().is_some_and(|w| w.is_finished()) {
                    // Only the current generation may select the completed bank.
                    if local
                        .writing
                        .take()
                        .and_then(|w| w.join().ok())
                        .and_then(Result::ok)
                        .and_then(|bank| bank.commit().ok())
                        .is_none()
                    {
                        run.error = Some("m6_storage");
                    }
                }
            }
        }
    }
    pub(in crate::node) fn local_report(
        &self,
        chain: &HeaderChain,
        follow: Option<&Follow>,
    ) -> Value {
        let point = self
            .staged
            .as_ref()
            .or(self.extra.as_ref())
            .or(self.current.as_ref())
            .or(self.previous.as_ref());
        let Some(((run, p), f)) =
            self.local
                .run
                .as_ref()
                .zip(point)
                .zip(follow)
                .filter(|((run, p), f)| {
                    self.policy == Policy::Optional
                        && self.bound.is_none()
                        && run.recheck(p, chain, f)
                })
        else {
            return json!({"stage":"inactive","reason":self.local.reason.unwrap_or("m6_waiting_archive")});
        };
        let mut report = run
            .result
            .clone()
            .unwrap_or_else(|| json!({"r":p.tip.height,"a":f.base(),"reused_segments":run.reused}));
        let Some(fields) = report.as_object_mut() else {
            return json!({"stage":"refused","reason":"m6_report"});
        };
        if run.result.is_none() {
            if let Some(g) = &run.gap {
                fields.insert("boundary".into(), g.report());
            }
        }
        let stage = if run.error.is_some() {
            "refused"
        } else if self.local.writing.is_some() {
            "storing"
        } else if run.result.is_some() {
            "verified"
        } else if run.worker.is_some() {
            "checking"
        } else if run.gap.is_some() {
            "boundary"
        } else if run.passed && !run.todo.is_empty() {
            "waiting"
        } else {
            "segments"
        };
        fields.insert("stage".into(), json!(stage));
        fields.insert("reason".into(), json!(run.error));
        fields.insert("policy".into(), json!("optional"));
        fields.insert("m6_ms".into(), json!(p.verify_ms));
        fields.insert("generation".into(), json!(run.generation));
        fields.insert("remaining".into(), json!(run.todo.len().saturating_add(run.unread.len())));
        let control = run
            .control
            .as_ref()
            .map_or(Value::Null, control::Control::report);
        fields.insert("control".into(), control);
        report
    }
}
impl Local {
    pub(in crate::node) fn needs_segments(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| r.error.is_none() && !r.passed && !r.todo.is_empty())
    }
    /// `served`: the height of the archive nodes give out now.
    pub(in crate::node) fn serve_at(&mut self, served: u64) {
        let Some(run) = self.run.as_mut() else { return };
        let passed = run.snapshot.0.header.height != served;
        if passed && !run.passed {
            run.schedule.withdraw(|_| true);
        }
        run.passed = passed;
    }
    pub(in crate::node) fn take_invalid(&mut self) -> Vec<SocketAddr> {
        std::mem::take(&mut self.invalid)
    }
    pub(in crate::node) fn cancel(&mut self, reason: &'static str) {
        self.abandoned |= self.writing.is_some();
        if let Some(mut run) = self.run.take() {
            self.retired = run.worker.take();
        }
        self.reason = Some(reason);
    }
    pub(in crate::node) fn outstanding(&self, addr: SocketAddr) -> usize {
        self.run.as_ref().map_or(0, |r| {
            let block = r.gap.as_ref().is_some_and(|g| g.requests.awaiting(addr));
            r.schedule.out_to(addr).saturating_add(usize::from(block))
        })
    }
    pub(in crate::node) fn forget(&mut self, addr: SocketAddr) {
        if let Some(run) = self.run.as_mut() {
            run.schedule.forget(addr);
            if let Some(gap) = run.gap.as_mut() {
                gap.requests.forget(addr);
            }
        }
    }
    pub(in crate::node) fn expire(&mut self, now: Instant) -> Vec<SocketAddr> {
        self.run
            .as_mut()
            .map_or_else(Vec::new, |r| r.schedule.expire(now))
    }
    pub(in crate::node) fn renew_deadlines(&mut self, now: Instant) {
        if let Some(run) = self.run.as_mut() {
            run.schedule.restart_waits(now)
        }
    }
    pub(in crate::node) fn plan(
        &mut self,
        now: Instant,
        peers: &[SocketAddr],
    ) -> Vec<(SocketAddr, Hash, Id)> {
        let Some(run) = self.run.as_mut().filter(|r| r.error.is_none() && !r.passed) else {
            return vec![];
        };
        let hash = run.snapshot.0.header.hash();
        let window = if run.control.is_some() {
            16usize.saturating_sub(run.received.len())
        } else {
            16
        };
        let wanted: Vec<_> = run.todo.iter().take(window).copied().collect();
        let plan = run.schedule.plan_with_backup(now, &wanted, peers);
        plan.into_iter()
            .map(|(peer, id)| {
                self.traffic.sent(
                    hash,
                    if run.control.is_some() {
                        "control"
                    } else {
                        "local"
                    },
                    id,
                    peer,
                );
                (peer, hash, id)
            })
            .collect()
    }
    pub(in crate::node) fn arrived(
        &mut self,
        peer: SocketAddr,
        hash: Hash,
        segment: &Proofs,
        old: &mut Old,
    ) -> bool {
        let Some(run) = self
            .run
            .as_mut()
            .filter(|r| r.snapshot.0.header.hash() == hash)
        else {
            return false;
        };
        let id = segment.id();
        if run.schedule.consume_duplicate(peer, id) {
            return true;
        }
        let Some(sent) = run.schedule.take_reply(peer, id) else {
            // Asked for before the archive of the nodes moved on. More than the
            // few that can be on their way are strays like any other.
            return run.passed && !run.schedule.stray(peer);
        };
        let size = crate::schedule::payload_bytes(segment);
        let now = Instant::now();
        self.traffic.received(
            hash,
            if run.control.is_some() {
                "control"
            } else {
                "local"
            },
            id,
            peer,
            size,
        );
        if run.error.is_some() || !run.todo.contains(&id) {
            return true;
        }
        if !run.holds(segment, id) {
            run.schedule.invalid(peer, id, now);
            self.invalid.push(peer);
            if !run.schedule.retry_elsewhere(id, peer, now) {
                run.error = Some("m6_unusable_segment");
            }
            return true;
        }
        run.schedule.verified(peer, id, sent, size, now);
        if run.control.is_none() {
            if let Ok(bytes) = ser_vec(segment, ProtocolVersion::local()) {
                let _ = run.cache.save(hash, id, &bytes);
                old.offer_proof(hash, id, &bytes);
            }
        }
        run.received.insert(id.idx, segment.clone());
        run.todo.retain(|k| *k != id);
        true
    }
}
