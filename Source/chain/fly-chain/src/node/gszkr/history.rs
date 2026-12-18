//! Only the chain owner publishes a verified and durable local history.
use super::{now, Candidate, Decision, Node, VerifiedPair};
use crate::node::{
    checkpoints::checkpoint_path,
    zerorisk::history::{hashes, read, History, Prepared},
};
use fly_chain_headers::Net;
use grin_core::core::BlockHeader;
use serde_json::{json, Value};
use std::{io, path::PathBuf, sync::mpsc::SyncSender, thread::JoinHandle};

type Reply = SyncSender<Result<String, String>>;

struct Full {
    m5: PathBuf,
    m6: PathBuf,
    expected: [String; 2],
}

struct Checked {
    staged: Prepared,
    range: Option<Candidate>,
}

impl Full {
    fn stage(
        self,
        root: &std::path::Path,
        headers: &std::path::Path,
        history: &std::path::Path,
        expected: [String; 2],
        time: u64,
    ) -> io::Result<Checked> {
        let bad = || io::Error::from(io::ErrorKind::InvalidData);
        let m3 = read(headers, gpu_point::resume::MAX_POINT_BYTES)?;
        let m51 = read(history, grin_kernel_verify::history::LIMIT)?;
        let m5 = read(&self.m5, grin_kernel_verify::MAX_POINT_BYTES)?;
        let m6 = read(&self.m6, grin_rangeproof_verify::MAX_POINT_BYTES)?;
        if hashes(&m3, &m51) != expected || hashes(&m5, &m6) != self.expected {
            return Err(bad());
        }
        let (pair, range) =
            super::verify_bundle(&m3, &m5, &m51, &m6, time).map_err(io::Error::other)?;
        Ok(Checked {
            staged: Prepared::import_full(root, pair, &m6)?,
            range: Some(range),
        })
    }
}

pub(super) struct Import {
    worker: JoinHandle<io::Result<Checked>>,
    reply: Reply,
    snapshot: Snapshot,
    stale: bool,
}

struct Snapshot {
    tip: BlockHeader,
    archive: Option<BlockHeader>,
    generation: Option<u64>,
    local: VerifiedPair,
    active: Option<VerifiedPair>,
}

pub(in crate::node) fn same_boundary(pair: &VerifiedPair, selected: &BlockHeader) -> bool {
    pair.header() == selected
}

fn identical(a: &VerifiedPair, b: &VerifiedPair) -> bool {
    a.header() == b.header()
        && a.kernels() == b.kernels()
        && a.peaks() == b.peaks()
        && a.raw_excess() == b.raw_excess()
        && a.export_bytes() == b.export_bytes()
}

pub(super) fn compatible(base: &VerifiedPair, candidate: &VerifiedPair) -> bool {
    candidate.export_history().is_some()
        && (identical(base, candidate)
            || (candidate.header().height > base.header().height
                && candidate.header().total_difficulty() > base.header().total_difficulty()))
}

impl Snapshot {
    fn capture(node: &Node) -> Option<Self> {
        Some(Self {
            tip: node.chain.tip_header().clone(),
            archive: node.fetch.as_ref().map(|a| a.header().clone()),
            generation: node.follow.as_ref().map(|f| f.generation()),
            local: node.gpu_point.pair()?.clone(),
            active: node.active_boundary().cloned(),
        })
    }

    fn current(&self, node: &Node) -> bool {
        !node.chain.switch_pending()
            && node.chain.net() == Net::Main
            && &self.tip == node.chain.tip_header()
            && self.archive.as_ref() == node.fetch.as_ref().map(|a| a.header())
            && self.generation == node.follow.as_ref().map(|f| f.generation())
            && node
                .gpu_point
                .pair()
                .is_some_and(|p| identical(p, &self.local))
            && match (&self.active, node.active_boundary()) {
                (Some(a), Some(b)) => identical(a, b) && a.export_history() == b.export_history(),
                (None, None) => true,
                _ => false,
            }
    }
}

impl Node {
    pub(in crate::node) fn history_gate(&self) -> bool {
        !self.gpu_point.recovering()
            && (!self.points.history.required() || self.active_boundary().is_some())
    }

    pub(in crate::node) fn history_report(&self, gpu: &mut Value) {
        let pair = self.active_boundary();
        let required = self.points.history.required();
        let rejected = matches!(self.points.history, History::Damaged)
            || self.points.history.pair().is_some_and(|candidate| {
                self.gpu_point.pair().is_some_and(|p| !compatible(p, candidate))
                    || matches!(self.m5_header(candidate.header().height), Ok(Some(h)) if &h != candidate.header())
            });
        if matches!(self.points.history, History::Damaged) {
            if let Some(height) =
                crate::node::zerorisk::history::recovery_height(&self.profile_root)
            {
                gpu["kernel_history_needed"] = json!(height);
            }
        }
        self.bundle_report(gpu);
        gpu["pair_height"] = json!(pair.map(|p| p.header().height));
        gpu["kernel_history_required"] = json!(required);
        gpu["kernel_history_error"] = json!(rejected.then_some("history_required"));
        gpu["kernel_history_height"] = json!(pair
            .filter(|p| p.export_history().is_some() && self.linked_header(p))
            .map(|p| p.header().height));
    }

    pub(in crate::node) fn invalidate_history_import(&mut self) {
        if let Some(import) = self.points.importing.as_mut() {
            import.stale = true;
        }
    }

    pub(in crate::node) fn start_history_import(
        &mut self,
        data: &Value,
        reply: &Reply,
    ) -> Result<(), String> {
        if self.chain.net() != Net::Main
            || self.chain.switch_pending()
            || self.points.importing.is_some()
            || self.points.writing.is_some()
            || data["expected_kind"] != "gspair51"
        {
            return Err("M5.1 import unavailable".into());
        }
        let snapshot = Snapshot::capture(self).ok_or("M5.1 requires a local M3 + M5 basis")?;
        let headers = checkpoint_path(data, "file_path")?.to_owned();
        let history = checkpoint_path(data, "kernel_path")?.to_owned();
        let full = if data.get("m5_path").is_some() || data.get("range_path").is_some() {
            let m5 = checkpoint_path(data, "m5_path")?.to_owned();
            let m6 = checkpoint_path(data, "range_path")?.to_owned();
            if [(&m5, "gskpoint"), (&m6, "gsrpoint"), (&history, "gsk51")]
                .into_iter()
                .any(|(path, ext)| {
                    path.parent() != headers.parent()
                        || path.file_stem() != headers.file_stem()
                        || !path
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
                })
            {
                return Err("expected four matching proof files".into());
            }
            Some(Full {
                m5,
                m6,
                expected: [
                    data["m5_sha256"]
                        .as_str()
                        .ok_or("M5 digest missing")?
                        .to_owned(),
                    data["m6_sha256"]
                        .as_str()
                        .ok_or("M6 digest missing")?
                        .to_owned(),
                ],
            })
        } else {
            None
        };
        for path in [&headers, &history]
            .into_iter()
            .chain(full.iter().flat_map(|f| [&f.m5, &f.m6]))
        {
            if path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            {
                return Err("invalid history file path".into());
            }
            #[cfg(windows)]
            if !matches!(path.components().next(), Some(std::path::Component::Prefix(p))
                if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
                || path.components().any(|part| matches!(part, std::path::Component::Normal(s) if s.to_string_lossy().contains(':')))
            {
                return Err("choose a local history file".into());
            }
        }
        if !headers
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("gsz"))
            || !history
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("gsk51"))
        {
            return Err("expected .gsz + .gsk51".into());
        }
        let expected = [
            data["m3_sha256"]
                .as_str()
                .ok_or("M3 digest missing")?
                .to_owned(),
            data["m51_sha256"]
                .as_str()
                .ok_or("M5.1 digest missing")?
                .to_owned(),
        ];
        let root = self.profile_root.clone();
        let worker = std::thread::Builder::new()
            .name("verify-m51".into())
            .spawn(move || match full {
                Some(files) => files.stage(&root, &headers, &history, expected, now()),
                None => {
                    Prepared::import(&root, &headers, &history, expected, now()).map(|staged| {
                        Checked {
                            staged,
                            range: None,
                        }
                    })
                }
            })
            .map_err(|_| "M5.1 worker unavailable")?;
        self.points.importing = Some(Import {
            worker,
            reply: reply.clone(),
            snapshot,
            stale: false,
        });
        Ok(())
    }

    pub(super) fn finish_history_import(&mut self) {
        if !self
            .points
            .importing
            .as_ref()
            .is_some_and(|i| i.worker.is_finished())
        {
            return;
        }
        let Some(Import {
            worker,
            reply,
            snapshot,
            stale,
        }) = self.points.importing.take()
        else {
            return;
        };
        let result = (|| -> Result<String, String> {
            let Checked { staged, range } = worker
                .join()
                .ok()
                .and_then(Result::ok)
                .ok_or("M5.1 pair rejected")?;
            let pair = &staged.pair;
            if stale
                || !staged.permits_replacement()
                || !snapshot.current(self)
                || !compatible(&snapshot.local, pair)
                || self.points.writing.is_some()
            {
                return Err("M5.1 generation changed".into());
            }
            // Repair of the same base does not depend on an already ready
            // wallet. A higher boundary still needs the full selection and
            // authenticated live tally used by GSZKR.
            let previous = snapshot.active.as_ref().unwrap_or(&snapshot.local);
            let repair = matches!(self.points.history, History::Damaged)
                && (staged.replaces_exact_pair() || staged.repairs_boundary());
            if identical(previous, pair) || repair {
                if pair.header().height <= self.chain.tip().height && !self.linked_header(pair) {
                    return Err("M5.1 branch mismatch".into());
                }
            } else {
                let decision = self.candidate_link(pair, self.point_ready());
                if decision == Decision::Unavailable && self.linked_header(pair) {
                    if let (Some(point),Some(follow)) = (&range,&self.follow) {
                        if self.ranges.offer_older(pair,point,&self.chain,follow) {
                            // This is not a successful M5.1 import. In particular
                            // do not commit Prepared, or change the active basis.
                            return Err("M5.1 history_unavailable; M6 local check pending".into());
                        }
                    }
                }
                if decision != Decision::Linked {
                    return Err("M5.1 candidate not linked".into());
                }
            }
            let (a, b) = pair.export_history().ok_or("M5.1 history missing")?;
            let [m3, m51] = hashes(a, b);
            let mut response = json!({
                "kind":"gspair51", "height":pair.header().height,
                "hash":fly_chain_headers::hash_bytes(pair.header()).iter().map(|b|format!("{b:02x}")).collect::<String>(),
                "bytes":a.len(), "kernel_bytes":b.len(), "m3_sha256":m3,"m51_sha256":m51,
            });
            if let Some(candidate) = &range {
                if self
                    .follow
                    .as_ref()
                    .is_some_and(|f| candidate.conflicts_with_state(&self.chain, f))
                {
                    return Err("M6 local state mismatch".into());
                }
                let m5 = pair.export_bytes().1;
                let [d5, d6] = hashes(m5, candidate.raw());
                let fields = response.as_object_mut().ok_or("invalid import report")?;
                fields.insert("bundle_imported".into(), json!(true));
                fields.insert("m5_bytes".into(), json!(m5.len()));
                fields.insert("range_bytes".into(), json!(candidate.raw().len()));
                fields.insert("m5_sha256".into(), json!(d5));
                fields.insert("m6_sha256".into(), json!(d6));
            }
            self.invalidate_published_basis();
            let checked = match staged.commit(&self.profile_root) {
                Ok(pair) => pair,
                Err(_) => {
                    // A failed directory sync may follow a successful rename.
                    // Do not let a cached legacy decision outlive a new marker.
                    let recovered = History::load(&self.profile_root, now());
                    self.points.history = if self.points.history.required() && !recovered.required()
                    {
                        History::Damaged
                    } else {
                        recovered
                    };
                    self.points.load_manual(&self.profile_root);
                    self.refresh_post_gate();
                    return Err("M5.1 storage error".into());
                }
            };
            self.points.halt();
            self.points.staged = None;
            self.points.active = None;
            self.points.manual = range.or_else(|| {
                let previous = self.points.history.pair()?;
                if previous.export_history() != checked.export_history() {
                    return None;
                }
                self.points.manual.take()
            });
            self.points.history = History::Verified(Box::new(checked));
            self.points.retry_manual = None;
            self.gpu_point
                .finish_recovery(&self.profile_root, now())
                .map_err(|_| "M3 recovery pending; reopen the profile")?;
            self.refresh_post_gate();
            Ok(response.to_string())
        })();
        let _ = reply.try_send(result);
    }
}

#[cfg(test)]
mod acceptance;
