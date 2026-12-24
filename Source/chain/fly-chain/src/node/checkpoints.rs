//! Local checkpoint controls run on the same worker that owns branch selection.
use super::{archive_height, Node, Tip, View};
use crate::bootstrap;
use grin_util::ToHex;
use serde_json::{json, Map, Value};
use std::io::{self, Write};
use std::path::Path;
use std::sync::mpsc::SyncSender;
use std::time::Instant;

fn header_recovery(opened: fly_chain_headers::chain::Opened) -> Option<Value> {
    let tail = opened.tail?;
    Some(json!({
        "last_accepted_height": tail.last_accepted,
        "expected_height": tail.last_accepted.checked_add(1),
        "header_height": tail.header_height,
        "reason": format!("{:?}", tail.reason),
        "cut_bytes": opened.cut_bytes
    }))
}

/// One local diagnostic, written only after an actual repair. Never read as chain state.
pub(super) fn save_header_recovery(dir: &Path, opened: fly_chain_headers::chain::Opened) -> io::Result<()> {
    let Some(report) = header_recovery(opened) else { return Ok(()); };
    let mut stage = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut stage, &report)?;
    stage.write_all(b"\n")?;
    stage.as_file().sync_all()?;
    stage.persist(dir.join("last-header-recovery.json")).map_err(|e| e.error)?;
    fly_chain_headers::chain::sync_directory(dir)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WaypointState {
    #[default]
    None,
    Waiting(Tip),
    Matched(Tip),
    Conflict(Tip),
}

/// What one block of the last day cost on average, for whoever counts the
/// income of a miner: the difference of the total work of two headers of the
/// chain that was checked. Over an hour where the day is not held.
fn mean_difficulty(height: u64, work: impl Fn(u64) -> Option<u64>) -> Option<Value> {
    let last = work(height)?;
    [1440u64, 60].into_iter().find_map(|blocks| {
        let first = work(height.checked_sub(blocks)?)?;
        let mean = last.checked_sub(first)?.checked_div(blocks)?;
        (mean > 0).then(|| json!({"height": height, "blocks": blocks, "difficulty": mean}))
    })
}

#[cfg(test)]
mod mining_tests {
    use super::*;

    #[test]
    fn the_difficulty_is_the_mean_of_a_day_or_of_an_hour_that_is_held() {
        let told = |height, held: u64| mean_difficulty(height, |at| (at >= held && at <= height).then(|| at.saturating_mul(80_000_000)));
        assert_eq!(told(5000, 0), Some(json!({"height": 5000, "blocks": 1440, "difficulty": 80_000_000u64})));
        assert_eq!(told(5000, 4900), Some(json!({"height": 5000, "blocks": 60, "difficulty": 80_000_000u64})));
        assert_eq!(told(5000, 4980), None);
        assert_eq!(told(30, 0), None);
        assert_eq!(mean_difficulty(5000, |_| Some(7)), None, "headers without work tell nothing");
    }
}

impl From<Option<Tip>> for WaypointState {
    fn from(tip: Option<Tip>) -> Self {
        tip.map_or(Self::None, Self::Waiting)
    }
}

impl WaypointState {
    pub(super) fn tip(self) -> Option<Tip> {
        match self {
            Self::None => None,
            Self::Waiting(t) | Self::Matched(t) | Self::Conflict(t) => Some(t),
        }
    }
    pub(crate) fn conflict(self) -> bool {
        matches!(self, Self::Conflict(_))
    }
    fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Waiting(_) => "waiting",
            Self::Matched(_) => "matched",
            Self::Conflict(_) => "conflict",
        }
    }
    fn compare(self, height: u64, hash_at: impl FnOnce(u64) -> Option<[u8; 32]>) -> Self {
        match self.tip() {
            None => Self::None,
            Some(t) if height < t.height => Self::Waiting(t),
            Some(t) if hash_at(t.height) == Some(t.hash) => Self::Matched(t),
            Some(t) => Self::Conflict(t),
        }
    }
}

pub(super) fn checkpoint_path<'a>(data: &'a Value, key: &str) -> Result<&'a Path, &'static str> {
    data.get(key)
        .and_then(Value::as_str)
        .map(Path::new)
        .filter(|p| p.is_absolute() && p.file_name().is_some())
        .ok_or("invalid checkpoint path")
}

/// Stage and sync all requested proofs before the final selection check. Publish M3
/// last, so a reader watching for the .gsz cannot see it ahead of its M5.
pub(super) fn publish_receipts(
    profile: &Path,
    destination: &Path,
    headers: &[u8],
    companion: Option<(&Path, &[u8])>,
    range: Option<(&Path, &[u8])>,
    m5: Option<(&Path, &[u8])>,
    before_publish: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "choose distinct files outside the wallet chain directory");
    let folder = destination.parent().ok_or_else(invalid)?;
    if folder.canonicalize()?.starts_with(profile.canonicalize()?)
        || [companion, range, m5].into_iter().flatten()
            .any(|(p, _)| p == destination || p.parent() != Some(folder))
        || m5.is_some_and(|(p, _)| companion.is_none_or(|(k, _)| k == p)
            || range.is_some_and(|(r, _)| p == r))
        || range.is_some_and(|(p, _)| companion.is_none_or(|(k, _)| k == p))
    {
        return Err(invalid());
    }
    let stage = |path: &Path, bytes: &[u8]| -> io::Result<tempfile::NamedTempFile> {
        match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
        }
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        io::Write::write_all(&mut file, bytes)?;
        file.as_file().sync_all()?;
        Ok(file)
    };
    let mut staged = Vec::with_capacity(4);
    for (path, data) in [companion, m5, range, Some((destination, headers))].into_iter().flatten() {
        staged.push((path, stage(path, data)?));
    }
    before_publish()?;
    let mut published = Vec::with_capacity(staged.len());
    for (path, file) in staged {
        match file.persist_noclobber(path) {
            Ok(file) => published.push((path, file)),
            Err(error) => {
                for (path, file) in published {
                    rollback_companion(path, &file);
                }
                return Err(error.error);
            }
        }
    }
    fly_chain_headers::chain::sync_directory(folder)
}

fn rollback_companion(path: &Path, file: &std::fs::File) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(a), Ok(b)) = (path.symlink_metadata(), file.metadata()) {
            if (a.dev(), a.ino()) == (b.dev(), b.ino()) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    #[cfg(not(unix))]
    {
        // No portable file identity on Windows. Preserve any result on
        // collision rather than risk unlinking a user's replacement file.
        let _ = (path, file);
    }
}

fn comparison_files(data: &Value) -> Result<(&Path, Option<&Path>), &'static str> {
    let proof = data.get("proof_path")
        .filter(|value| !value.is_null())
        .map(|_| checkpoint_path(data, "proof_path"))
        .transpose()?;
    Ok((checkpoint_path(data, "file_path")?, proof))
}

impl Node {
    pub(super) fn refresh_waypoint(&mut self) {
        let next = self
            .waypoint
            .compare(self.chain.tip().height, |h| self.chain.hash_at(h));
        if next != self.waypoint {
            if let WaypointState::Matched(tip) = next {
                if bootstrap::mark_waypoint_matched(self.chain.net(), &self.profile_root, tip)
                    .is_err()
                {
                    self.waypoint = WaypointState::Waiting(tip);
                    self.remark = Some((
                        "could not save checkpoint comparison; will retry".into(),
                        Instant::now(),
                    ));
                    return;
                }
            }
            self.waypoint = next;
        }
    }

    fn transfer_status(&self) -> Result<Value, String> {
        if self.point.autonomous() {
            bootstrap::genesis_transfer_status(self.chain.net(), &self.profile_root)
                .map_err(|e| e.to_string())
        } else {
            Ok(Value::Null)
        }
    }

    /// The height of the receipt the ZeroRisk anchor rests on and the time
    /// of its header, where this chain keeps that header.
    fn receipt_point(&self) -> Option<(u64, Option<u64>)> {
        if let Some(anchor) = self.gpu_point.anchor() {
            let height = anchor.point().endpoint().height();
            let start = self.chain.start();
            let stamp = |h: &grin_core::core::BlockHeader| u64::try_from(h.timestamp.timestamp()).ok();
            let created = if height == start.height() {
                stamp(&start.anchor)
            } else {
                self.chain.header_at(height).ok().flatten().as_ref().and_then(stamp)
            };
            return Some((height, created));
        }
        None
    }

    fn export_receipt(
        &self,
        data: &Value,
        destination: &Path,
        before_publish: impl FnOnce() -> io::Result<()>,
    ) -> Result<Value, String> {
        let m51 = data["expected_kind"] == "gspair51";
        let destination_pair = data.get("kernel_path").is_some();
        let anchor = self.gpu_point.anchor().ok_or("no ZeroRisk point to export")?;
        let endpoint = anchor.base_point().endpoint();
        let (bytes, companion, height, hash) = if destination_pair {
            let path = checkpoint_path(data, "kernel_path")?;
            let pair = self.active_boundary().ok_or("no active ZeroRisk pair")?;
            let height = pair.header().height;
            if data.get("expected_height").and_then(Value::as_u64) != Some(height)
                || !self.gpu_basis_ready() || !self.kernel_status().covers(self.chain.tip().height)
            {
                return Err("ZeroRisk pair changed or not ready".into());
            }
            let (headers, kernels) = if m51 {
                if !path.extension().is_some_and(|s| s.eq_ignore_ascii_case("gsk51"))
                    || !destination.extension().is_some_and(|s| s.eq_ignore_ascii_case("gsz")) {
                    return Err("expected .gsz + .gsk51".into());
                }
                pair.export_history().ok_or("no verified M5.1 history")?
            } else {
                if pair.header() != anchor.base_point().tip()
                    || anchor.stored_point().map_err(|e| e.to_string())? != pair.export_bytes().0
                    || pair.export_history().is_some()
                {
                    return Err("legacy pair unavailable".into());
                }
                pair.export_bytes()
            };
            (headers.to_vec(), Some((path, kernels)), height, fly_chain_headers::hash_bytes(pair.header()))
        } else {
            let height = endpoint.height();
            if m51 || data.get("expected_height").is_some_and(|v| v.as_u64() != Some(height)) {
                return Err("ZeroRisk receipt changed".into());
            }
            (anchor.stored_point().map_err(|e| e.to_string())?, None, height, endpoint.header_hash())
        };
        let m5 = if data.get("m5_path").is_some() {
            let path = checkpoint_path(data, "m5_path")?;
            if !m51 || !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gskpoint"))
                || path.file_stem() != destination.file_stem() {
                return Err("expected a separate .gskpoint next to the proof pair".into());
            }
            let pair = self.active_boundary().ok_or("no active proof pair")?;
            Some((path, pair.export_bytes().1))
        } else { None };
        let range = if data.get("range_path").is_some() {
            let path = checkpoint_path(data, "range_path")?;
            if companion.is_none() || !path.extension().is_some_and(|s| s.eq_ignore_ascii_case("gsrpoint")) {
                return Err("expected a proof pair and a .gsrpoint".into());
            }
            let pair = self.active_boundary().ok_or("no active proof pair")?;
            let proof = if m51 {
                self.export_range(pair)
            } else {
                self.follow.as_ref().and_then(|f| self.ranges.public_bytes(pair.header(), &self.chain, f))
            }.ok_or("no matching verified range proof")?;
            Some((path, proof))
        } else {
            None
        };
        publish_receipts(&self.profile_root, destination, &bytes, companion, range, m5, before_publish)
            .map_err(|e| e.to_string())?;
        let hash = hash.to_hex();
        let mut result = json!({
            "kind": if m51 { "gspair51" } else if companion.is_some() { "gspair" } else { "gspoint" },
            "m3_only": companion.is_none(), "height": height, "hash": hash,
            "bytes": bytes.len(), "kernel_bytes": companion.map(|(_, k)| k.len()),
        });
        let fields = result.as_object_mut().ok_or("invalid checkpoint report")?;
        if let Some((_, proof)) = m5 {
            use sha2::{Digest, Sha256};
            fields.insert("m5_exported".into(), json!(true));
            fields.insert("m5_bytes".into(), json!(proof.len()));
            fields.insert("m5_sha256".into(), json!(format!("{:x}", Sha256::digest(proof))));
        }
        if let Some((_, proof)) = range {
            use sha2::{Digest, Sha256};
            fields.insert("range_exported".into(), json!(true));
            fields.insert("range_bytes".into(), json!(proof.len()));
            fields.insert("range_sha256".into(), json!(format!("{:x}", Sha256::digest(proof))));
        }
        if let Some((_, kernels)) = companion.filter(|_| m51) {
            let [a,b] = super::zerorisk::history::hashes(&bytes, kernels);
            fields.insert("m3_sha256".into(), json!(a));
            fields.insert("m51_sha256".into(), json!(b));
        }
        Ok(result)
    }

    fn export_status(&self) -> Result<Value, String> {
        let chain = &self.chain;
        let archive = archive_height(chain.tip().height);
        let transfer = self.transfer_status()?;
        let selected = self.current_view().wallet_status().selected.is_some();
        let (height, created, kind, reason) = if self.point.autonomous() {
            let reason = match transfer.get("state").and_then(Value::as_str) {
                Some("ready") if selected => None,
                Some("ready") => Some("unconfirmed"),
                Some("declined") => Some("genesis_declined"),
                _ => Some("genesis_pending"),
            };
            (
                transfer.get("height").and_then(Value::as_u64),
                transfer.get("created_at").and_then(Value::as_u64),
                "sampled",
                reason,
            )
        } else if let Some((height, created)) = self.receipt_point() {
            // Compare the ZeroRisk receipt itself when no local point takes precedence.
            (Some(height), created, "gspoint", (!selected).then_some("unconfirmed"))
        } else {
            let reason = if !bootstrap::extension_proof_available(
                chain.net(),
                &self.profile_root,
                self.point,
            ) {
                Some("no_proof")
            } else if !selected {
                Some("unconfirmed")
            } else if archive
                .checked_sub(3)
                .is_none_or(|h| h < chain.start().height())
            {
                Some("archive_too_low")
            } else {
                None
            };
            let created = chain
                .header_at(archive)
                .map_err(|e| e.to_string())?
                .and_then(|h| u64::try_from(h.timestamp.timestamp()).ok());
            (Some(archive), created, "extended", reason)
        };
        let origin = if self.point == crate::PointKind::ZeroRisk {
            "zerorisk"
        } else if self.point.autonomous() {
            "genesis"
        } else if self.point == crate::PointKind::Own {
            "own"
        } else {
            "release"
        };
        Ok(
            json!({"export_kind":reason.is_none().then_some(kind),"export_reason":reason,"origin":origin,
            "height":height,"created":created,"transfer":transfer,"waypoint":self.waypoint.name(),
            "waypoint_height":self.waypoint.tip().map(|t| t.height),
            "retired_points":self.retired_points.as_ref().map(|p| p.to_string_lossy())}),
        )
    }

    pub(super) fn start_waypoint_preview(
        &mut self,
        data: &Value,
        reply: &SyncSender<Result<String, String>>,
    ) -> Result<(), String> {
        if self.point.autonomous() {
            return Err("checkpoint is from a different starting point".into());
        }
        if self.preview_worker.as_ref().is_some_and(|worker| !worker.is_finished()) {
            return Err("checkpoint preview already in progress".into());
        }
        let (file, proof) = comparison_files(data)?;
        let file = file.to_path_buf();
        let proof = proof.map(Path::to_path_buf);
        let start = self.chain.start().clone();
        let net = self.chain.net();
        let reply = reply.clone();
        // The final apply checks the exact approved files against the live
        // start again. A preview only needs this immutable snapshot.
        let worker = std::thread::Builder::new().name("checkpoint-preview".into()).spawn(move || {
            let result = bootstrap::preview_waypoint(net, &file, proof.as_deref(), &start)
                .map(|info| info.as_json().to_string())
                .map_err(|error| error.to_string());
            let _ = reply.try_send(result);
        }).map_err(|_| "could not start checkpoint preview")?;
        self.preview_worker = Some(worker);
        Ok(())
    }

    // Optional, read-only snapshot from the owner thread. No wallet data,
    // peer addresses or paths. These fields never participate in selection.
    fn acceptance_status(&self, view: &View, reference: Option<u64>) -> Value {
        fn header(h: &grin_core::core::BlockHeader) -> Value {
            json!({
                "height":h.height, "hash":fly_chain_headers::hash_bytes(h).to_hex(),
                "work":h.pow.total_difficulty.to_num(), "prev":h.prev_hash.to_hex(),
                "prev_root":h.prev_root.to_hex(), "output_root":h.output_root.to_hex(),
                "rangeproof_root":h.range_proof_root.to_hex(), "kernel_root":h.kernel_root.to_hex(),
                "output_size":h.output_mmr_size, "kernel_size":h.kernel_mmr_size,
                "kernel_offset":h.total_kernel_offset.as_ref().to_hex(),
            })
        }
        let archive = view.state.as_ref().map(|s| json!({
            "height":s.height, "hash":s.hash.to_hex(), "kept":s.kept,
            "segments":s.segments, "done":s.done, "complete":s.complete,
            "work_ms":s.work_ms, "again_from":s.again_from, "cut_bytes":s.cut_bytes,
            "header":self.fetch.as_ref().map(|f| header(f.header())),
        }));
        let blocks = view.blocks.as_ref().map(|b| json!({
            "height":b.height, "hash":b.hash.to_hex(), "base":b.base, "at_tip":b.at_tip,
            "kept":b.kept, "cut_bytes":b.cut_bytes, "unspent":b.unspent,
        }));
        let previous = reference.filter(|h| *h <= view.height)
            .and_then(|h| self.chain.header_at(h).ok().flatten());
        json!({
            "headers":header(self.chain.tip_header()), "reference":previous.as_ref().map(header),
            "boundary":self.active_boundary().map(|pair| header(pair.header())),
            "archive":archive, "blocks":blocks, "peers":view.peers,
            "sync_payload_bytes":view.sync_payload_bytes, "caught_up":view.caught_up,
            "switch_pending":self.chain.switch_pending(), "recovering":self.recovery.is_some(),
        })
    }

    pub(super) fn checkpoint_control(&mut self, data: &Value) -> Result<String, String> {
        let net = self.chain.net();
        let result = match data.get("action").and_then(Value::as_str) {
            Some("tx_observation") => return Ok(self.outbox.observation(
                data.get("kernel").and_then(Value::as_str).unwrap_or_default(),
                std::time::Instant::now()).to_string()),
            Some("status") => {
                if self.phases.waiting_for_wallet() {
                    if let Some(cursor) = data.get("wallet_ready_at").filter(|v| !v.is_null()) {
                        let view = self.current_view();
                        let status = view.wallet_status();
                        if !status.provisional && status.selected.is_some_and(|tip| *cursor == json!([tip.height,tip.hash])) {
                            self.phases.wallet_ready(view.peers, self.tip.sync_bytes.load(std::sync::atomic::Ordering::Relaxed));
                        }
                    }
                }
                let mut status = self.export_status()?;
                if let Some(obj) = status.as_object_mut() {
                    // The wallet RPC may have completed just before a same-height reorg.
                    let view = self.current_view();
                    let wallet = view.wallet_status();
                    if data.get("acceptance").and_then(Value::as_bool) == Some(true) {
                        obj.insert("acceptance".into(),
                            self.acceptance_status(&view, data.get("reference_height").and_then(Value::as_u64)));
                    }
                    let cursor = wallet.selected.filter(|_| !wallet.provisional)
                        .map(|tip| (tip.height, tip.hash));
                    obj.insert("verified_cursor".into(), json!(cursor));
                    obj.insert("mining".into(), json!(cursor.and_then(|(height, _)|
                        mean_difficulty(height, |at| self.chain.header_at(at).ok().flatten().map(|h| h.pow.total_difficulty.to_num())))));
                    obj.insert("peer_discovery".into(), self.peer_discovery(data.get("peer_addresses") == Some(&json!(true))));
                    obj.insert("sync_phases".into(), self.phases.report());
                    obj.insert("sync_stages".into(), self.stages.report());
                    obj.insert("archive_storage_error".into(), json!(self.archive_storage_error));
                    if let Some(report) = header_recovery(self.opened_headers) {
                        obj.insert("header_recovery".into(), report);
                    }
                    let mut gpu = self.gpu_point.report(&self.chain);
                    self.history_report(&mut gpu);
                    if self.gpu_point.configured() {
                        if let Some(details) = gpu.as_object_mut() {
                            details.insert("archive_bound".into(), json!(self.gpu_archive_bound()));
                            details.insert("m5".into(), self.sum_report());
                        }
                    }
                    if self.chain.net() == fly_chain_headers::Net::Main {
                        obj.insert("native_history".into(), self.native_status().report());
                    }
                    let ranges = self.ranges.status(&self.chain, self.follow.as_ref());
                    if data["acceptance"] == true {
                        obj.insert("segment_traffic".into(), self.ranges.local.traffic.report());
                    }
                    obj.insert("ranges".into(), json!({
                        "required":ranges.required,
                        "receipt_height":ranges.receipt_height,
                        "local_m6":self.ranges.local_report(&self.chain,self.follow.as_ref()),
                        "native_height":ranges.native_height,
                        "ready":self.ranges.ready(&self.chain,self.follow.as_ref()),
                        "reason":ranges.reason,
                    }));
                    obj.insert("gpu_point".into(), gpu);
                    if let Some(sampled) = sampled_history_report(self.point, self.past) {
                        obj.insert("sampled_history".into(), sampled);
                    }
                    obj.insert("coinbase_archive_wait".into(), json!(self.archive_wait.as_ref().map(|wait| json!({
                        "earliest_required":wait.earliest_required,"remaining":wait.remaining,"release":wait.release,
                    }))));
                    obj.insert("coinbase_maturity_failure".into(), json!(self.maturity_failure));
                    let transfer = self.transfer_view.lock().unwrap_or_else(|p| p.into_inner());
                    report_bootstrap(obj, &transfer);
                }
                status
            },
            Some("old_search_committed") => {
                self.old.completed().map_err(|e| e.to_string())?;
                self.old_search_measured(false);
                json!({"cleared":true})
            }
            Some("retry_genesis_transfer") => {
                let transfer = bootstrap::genesis_transfer_status(net, &self.profile_root)
                    .map_err(|e| e.to_string())?;
                if !self.point.autonomous() || transfer.get("state").and_then(Value::as_str) != Some("retry") {
                    return Err("there is no failed genesis transfer to retry".into());
                }
                self.retry_transfer = true;
                json!({"scheduled":true})
            }
            Some("export") => {
                if !self.gpu_basis_ready() { return Err(crate::feed::POINT_UNSELECTED.into()); }
                let destination = checkpoint_path(data, "file_path")?;
                if (data.get("kernel_path").is_some() || data.get("expected_height").is_some())
                    && (self.point.autonomous() || self.receipt_point().is_none())
                {
                    return Err("no ZeroRisk receipt selected".into());
                }
                if !self.point.autonomous()
                    && self.receipt_point().is_none()
                    && !bootstrap::extension_proof_available(net, &self.profile_root, self.point)
                {
                    return Err("no GSHP1 history proof for the active starting point".into());
                }
                self.tend_accept(Instant::now());
                let view = self.current_view();
                let expected = view
                    .wallet_status()
                    .selected
                    .ok_or(crate::feed::POINT_UNSELECTED)?;
                let before_publish = || {
                    // Re-read the time interval with the current monotonic and OS
                    // clocks after verification. Branch changes are serialized here.
                    if view.wallet_status().selected == Some(expected) {
                        Ok(())
                    } else {
                        Err(io::Error::other(crate::feed::POINT_UNSELECTED))
                    }
                };
                if !self.point.autonomous() && self.receipt_point().is_some() {
                    return self.export_receipt(data, destination, before_publish).map(|v| v.to_string());
                }
                let published = if self.point.autonomous() {
                    bootstrap::pack_genesis_on(
                        net,
                        &self.profile_root,
                        &self.chain,
                        destination,
                        before_publish,
                    )
                } else {
                    bootstrap::pack_extension(
                        &self.profile_root,
                        &self.chain,
                        Some(expected),
                        destination,
                        before_publish,
                    )
                }
                .map_err(|e| e.to_string())?;
                published.as_json()
            }
            Some("install_waypoint") => {
                if self.point.autonomous() {
                    return Err("checkpoint is from a different starting point".into());
                }
                let (file, proof) = comparison_files(data)?;
                let id = data
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or("missing checkpoint identity")?;
                let target = bootstrap::apply_waypoint(
                    net,
                    &self.profile_root,
                    file,
                    proof,
                    id,
                    self.chain.start(),
                )
                .map_err(|e| e.to_string())?;
                self.waypoint = WaypointState::Waiting(target);
                self.refresh_waypoint();
                json!({"kind":"extended","height":target.height,"locked":false,"id":id})
            }
            Some("ack_retired_points") => {
                if let Some(path) = &self.retired_points {
                    bootstrap::owned::acknowledge(path).map_err(|e| e.to_string())?;
                    self.retired_points = bootstrap::owned::pending_notice(&self.profile_root)
                        .map_err(|e| e.to_string())?;
                }
                json!({"cleared":true})
            }
            Some("remove_waypoint") => {
                bootstrap::archive_waypoint(&self.profile_root).map_err(|e| e.to_string())?;
                self.waypoint = WaypointState::None;
                json!({"removed":true})
            }
            _ => return Err("unknown checkpoint operation".into()),
        };
        Ok(result.to_string())
    }
}

/// The genesis verifier has not handed its committed point to the chain yet.
pub(super) fn pending_status(request: &str, view: &View) -> Result<String, String> {
    let request: Value = serde_json::from_str(request).map_err(|_| "invalid checkpoint request")?;
    if view.gpu_basis_pending {
        let reason = view.problem.as_deref().unwrap_or("waiting for the ZeroRisk point");
        if request.get("action").and_then(Value::as_str) != Some("status") {
            return Err(reason.into());
        }
        let gpu = match view.gpu_replay_height {
            Some(height) => json!({"state":"replaying","height":height}),
            None => json!({"state":"waiting","error":reason}),
        };
        return Ok(json!({"origin":"gpu_point","height":null,"export_kind":null,
            "export_reason":"gpu_pending","gpu_point":gpu}).to_string());
    }
    if request.get("action").and_then(Value::as_str) != Some("status") {
        return Err("verifying headers from genesis".into());
    }
    let mut status = json!({"export_kind":null,"export_reason":"genesis_pending","origin":"genesis",
        "height":null,"created":null,"waypoint":"none","waypoint_height":null,
        "transfer":null});
    if let Some(obj) = status.as_object_mut() { report_bootstrap(obj, view); }
    Ok(status.to_string())
}

fn report_bootstrap(status: &mut Map<String, Value>, view: &View) {
    // Decline is persisted by a separate process. Suppress the last paused
    // receipt after that decision, while still allowing an active conversion
    // of another retained generation to report its work.
    let declined = status.get("transfer").and_then(|v| v.get("state")).and_then(Value::as_str) == Some("declined");
    let visible = !declined || view.bootstrap_power_active;
    let progress = view.bootstrap_progress.filter(|_| visible);
    let space = view.bootstrap_space.filter(|_| visible);
    status.extend([
        ("genesis_progress".to_owned(), json!(progress.map(crate::bootstrap::Progress::json))),
        ("bootstrap_space".to_owned(), json!(space.map(|(required, available)| json!({"required":required,"available":available})))),
        ("bootstrap_power_active".to_owned(), json!(view.bootstrap_power_active)),
    ]);
}

fn sampled_history_report(point: crate::PointKind, history: Option<&str>) -> Option<Value> {
    use fly_chain_headers::proof::{sampled_work_lower_bound_bps, POINTS};
    if !point.built_in() || history != Some(super::HISTORY_SAMPLED) {
        return None;
    }
    // The sampled marker comes from a successful verification of POINTS answers.
    let basis_points = sampled_work_lower_bound_bps(POINTS)?;
    Some(json!({"points": POINTS, "minimum_work_basis_points": basis_points}))
}

#[cfg(test)]
mod tests {
    use super::{pending_status, report_bootstrap, sampled_history_report, Tip, View, WaypointState};

    #[test]
    fn stage_all_proofs_or_leave_existing_files_alone() -> std::io::Result<()> {
        use std::{fs, io};
        let root = tempfile::tempdir()?;
        let dir = tempfile::tempdir()?;
        let h = dir.path().join("proof.gsz");
        let k = dir.path().join("proof.gsk51");
        let r = dir.path().join("proof.gsrpoint");
        let publish = |ready| super::publish_receipts(
            root.path(), &h, b"headers", Some((&k, b"history")), Some((&r, b"ranges")), None,
            || if ready { Ok(()) } else { Err(io::Error::other("boundary changed")) },
        );
        assert!(publish(false).is_err());
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        fs::write(&r, b"existing")?;
        assert!(publish(true).is_err());
        assert_eq!(fs::read(&r)?, b"existing");
        assert!(!h.exists() && !k.exists());
        fs::remove_file(&r)?;
        publish(true)?;
        assert_eq!(fs::read(h)?, b"headers");
        assert_eq!(fs::read(k)?, b"history");
        assert_eq!(fs::read(r)?, b"ranges");
        Ok(())
    }

    #[test]
    fn m51_export_cancel_and_reimport_exact_generation() -> std::io::Result<()> {
        use super::super::zerorisk::{history::hashes, VerifiedPair, RELEASE_HISTORY, RELEASE_RECEIPT};
        use std::{fs, io};
        let root = tempfile::tempdir()?;
        let output = tempfile::tempdir()?;
        let h = output.path().join("pair.gsz");
        let k = output.path().join("pair.gsk51");
        let first = VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_HISTORY, 2_000_000_000)?;
        let (a,b) = first.export_history().unwrap();
        assert!(super::publish_receipts(root.path(), &h, a, Some((&k,b)), None, None, || {
            Err(io::Error::other("selection changed"))
        }).is_err());
        assert_eq!(fs::read_dir(output.path())?.count(), 0);
        super::publish_receipts(root.path(), &h, a, Some((&k,b)), None, None, || Ok(()))?;
        let (m3, m51) = (fs::read(&h)?, fs::read(&k)?);
        let digests = hashes(&m3, &m51);
        assert_eq!(digests, hashes(RELEASE_RECEIPT, RELEASE_HISTORY));
        let second = VerifiedPair::verify_history(&m3, &m51, 2_000_000_000)?;
        assert_eq!(first.export_history(), second.export_history());
        assert_eq!(first.header(),second.header());
        assert_eq!(first.raw_excess(),second.raw_excess());
        println!("M5.1 export H={} SHA-256 {} {}", second.header().height, digests[0],digests[1]);
        Ok(())
    }

    #[test]
    fn m5_export_is_consistent_and_does_not_overwrite() -> std::io::Result<()> {
        use super::super::zerorisk::{RELEASE_KERNELS, RELEASE_RECEIPT};
        use std::{fs, io};
        let profile = tempfile::tempdir()?;
        let output = tempfile::tempdir()?;
        let h = output.path().join("point.gsz");
        let k = output.path().join("point.gskpoint");
        let export = |valid| super::publish_receipts(profile.path(), &h, RELEASE_RECEIPT,
            Some((&k, RELEASE_KERNELS)), None, None, || if valid { Ok(()) } else { Err(io::Error::other("selection changed")) });
        assert!(export(false).is_err());
        assert_eq!(fs::read_dir(output.path())?.count(), 0);
        fs::write(&k, b"existing")?;
        assert!(export(true).is_err());
        assert!(!h.exists());
        assert_eq!(fs::read(&k)?, b"existing");
        fs::remove_file(&k)?;
        export(true)?;
        assert!(export(true).is_err());
        assert_eq!(fs::read(&h)?, RELEASE_RECEIPT);
        assert_eq!(fs::read(&k)?, RELEASE_KERNELS);
        assert!(super::publish_receipts(profile.path(), &profile.path().join("local.gsz"),
            RELEASE_RECEIPT, None, None, None, || Ok(())).is_err());
        let single = output.path().join("single.gsz");
        super::publish_receipts(profile.path(), &single, RELEASE_RECEIPT, None, None, None, || Ok(()))?;
        assert_eq!(fs::read(single)?, RELEASE_RECEIPT);
        Ok(())
    }

    #[test]
    fn only_a_verified_built_in_sample_reports_a_work_bound() {
        use crate::node::{HISTORY_EXTENDED, HISTORY_REFUSED, HISTORY_SAMPLED};
        use crate::PointKind;
        let expected = Some(serde_json::json!({"points": 420, "minimum_work_basis_points": 8_095}));
        assert_eq!(sampled_history_report(PointKind::Release, Some(HISTORY_SAMPLED)), expected);
        assert_eq!(sampled_history_report(PointKind::Own, Some(HISTORY_SAMPLED)), None);
        assert_eq!(sampled_history_report(PointKind::Genesis, Some(HISTORY_SAMPLED)), None);
        for history in [None, Some(HISTORY_REFUSED), Some(HISTORY_EXTENDED)] {
            assert_eq!(sampled_history_report(PointKind::Release, history), None);
        }
    }

    #[test]
    fn a_declined_transfer_hides_its_last_paused_receipt() -> Result<(), String> {
        let mut status = serde_json::json!({"transfer":{"state":"declined"}});
        let details = status.as_object_mut().ok_or("not a status object")?;
        let mut view = View {
            bootstrap_progress: Some(crate::bootstrap::Progress::migrating(5, 100, 200)),
            bootstrap_space: Some((3000, 1000)),
            ..View::default()
        };
        report_bootstrap(details, &view);
        assert_eq!(details.get("bootstrap_space"), Some(&serde_json::Value::Null));
        assert_eq!(details.get("genesis_progress"), Some(&serde_json::Value::Null));
        view.bootstrap_power_active = true;
        view.bootstrap_space = None;
        report_bootstrap(details, &view);
        assert!(details.get("genesis_progress").is_some_and(serde_json::Value::is_object));
        Ok(())
    }

    #[test]
    fn pending_status_reports_local_progress_without_a_checkpoint_offer() -> Result<(), String> {
        let view = View {
            bootstrap_progress: Some(crate::bootstrap::Progress::migrating(5, 100, 200)),
            bootstrap_space: Some((3000, 1000)),
            ..View::default()
        };
        let answer = pending_status(r#"{"action":"status"}"#, &view)?;
        let receipt: serde_json::Value = serde_json::from_str(&answer).map_err(|e| e.to_string())?;
        assert_eq!(receipt.pointer("/genesis_progress/verified").and_then(serde_json::Value::as_u64), Some(5));
        assert_eq!(receipt.pointer("/bootstrap_space/available").and_then(serde_json::Value::as_u64), Some(1000));
        assert_eq!(receipt.get("bootstrap_power_active").and_then(serde_json::Value::as_bool), Some(false));
        assert_eq!(receipt.get("export_kind"), Some(&serde_json::Value::Null));
        assert!(pending_status(r#"{"action":"export"}"#, &view).is_err());
        Ok(())
    }

    #[test]
    fn each_branch_is_compared_when_it_reaches_the_waypoint() {
        let target = Tip { height: 20, hash: [7; 32] };
        let waiting = WaypointState::Waiting(target);
        assert_eq!(waiting.compare(19, |_| None), waiting);
        let matched = waiting.compare(21, |height| (height == 20).then_some(target.hash));
        assert_eq!(matched, WaypointState::Matched(target));
        assert_eq!(matched.compare(18, |_| None), waiting);
        let conflict = matched.compare(22, |_| Some([9; 32]));
        assert_eq!(conflict, WaypointState::Conflict(target));
        assert_eq!(conflict.compare(23, |_| Some(target.hash)), matched);
    }
}
