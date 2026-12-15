//! Only the chain owner publishes a verified and durable local history.
use super::{now, Decision, Node, VerifiedPair};
use crate::node::{
    checkpoints::checkpoint_path,
    zerorisk::history::{hashes, History, Prepared},
};
use fly_chain_headers::Net;
use grin_core::core::BlockHeader;
use serde_json::{json, Value};
use std::{io, sync::mpsc::SyncSender, thread::JoinHandle};

type Reply = SyncSender<Result<String, String>>;

pub(super) struct Import {
    worker: JoinHandle<io::Result<Prepared>>,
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
        !self.points.history.required() || self.active_boundary().is_some()
    }

    pub(in crate::node) fn history_report(&self, gpu: &mut Value) {
        let pair = self.active_boundary();
        let required = self.points.history.required();
        let rejected = matches!(self.points.history, History::Damaged)
            || self.points.history.pair().is_some_and(|candidate| {
                self.gpu_point.pair().is_some_and(|p| !compatible(p, candidate))
                    || matches!(self.m5_header(candidate.header().height), Ok(Some(h)) if &h != candidate.header())
            });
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
        for path in [&headers, &history] {
            if path.components().any(|part| part == std::path::Component::ParentDir) {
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
            .spawn(move || Prepared::import(&root, &headers, &history, expected, now()))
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
            let staged = worker
                .join()
                .ok()
                .and_then(Result::ok)
                .ok_or("M5.1 pair rejected")?;
            let pair = &staged.pair;
            if stale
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
            let repair =
                matches!(self.points.history, History::Damaged) && staged.replaces_exact_pair();
            if identical(previous, pair) || repair {
                if pair.header().height <= self.chain.tip().height && !self.linked_header(pair) {
                    return Err("M5.1 branch mismatch".into());
                }
            } else if self.candidate_link(pair, self.point_ready()) != Decision::Linked {
                return Err("M5.1 candidate not linked".into());
            }
            let (a, b) = pair.export_history().ok_or("M5.1 history missing")?;
            let [m3, m51] = hashes(a, b);
            let response = json!({
                "kind":"gspair51", "height":pair.header().height,
                "hash":fly_chain_headers::hash_bytes(pair.header()).iter().map(|b|format!("{b:02x}")).collect::<String>(),
                "bytes":a.len(), "kernel_bytes":b.len(), "m3_sha256":m3,"m51_sha256":m51,
            });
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
                    self.refresh_post_gate();
                    return Err("M5.1 storage error".into());
                }
            };
            self.points.retire_server();
            self.points.staged = None;
            self.points.active = None;
            self.points.history = History::Verified(Box::new(checked));
            self.refresh_post_gate();
            Ok(response.to_string())
        })();
        let _ = reply.try_send(result);
    }
}
