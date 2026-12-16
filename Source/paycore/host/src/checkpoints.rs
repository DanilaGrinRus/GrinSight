//! A verified preview binds the owner’s comparison point to the exact file.
use super::*;

#[derive(Deserialize)]
struct Preview {
    kind: String,
    height: u64,
    hash: String,
    samples: u64,
    id: String,
}

// Transport limits only. The chain worker parses and checks the actual
// receipts and is the only authority on which pair can be installed.
// grin_rangeproof_verify::MAX_POINT_BYTES (container + body + bitmap)
const MAX_RANGE: u64 = 16 + 8 + 328 + (2 << 20) + 160 + 3 * 64 * 32 + (16 << 20);
const MAX_M3: u64 = 2_163_106; // gpu_point::resume::MAX_POINT_BYTES
const MAX_M51: u64 = 20 + 488 + 2 * (2 << 20);

fn extension(file: &Path, suffix: &str) -> bool {
    file.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(suffix))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Receipt {
    Headers,
    Pair,
    HistoryPair,
}

impl Receipt {
    fn kind(self) -> &'static str {
        match self {
            Self::Headers => "gspoint",
            Self::Pair => "gspair",
            Self::HistoryPair => "gspair51",
        }
    }

    fn requested(p: &HostParams, file: &Path) -> Result<Option<Self>, HostFail> {
        let invalid = || bad_params("select a matching receipt type, height and file extensions");
        if let Some(path) = p.range_path.as_deref() {
            if !extension(path, "gsrpoint") || !local_import_path(path) || path.parent() != file.parent()
                || p.kernel_path.is_none() || p.expected_height.is_none()
            {
                return Err(invalid());
            }
        }
        if extension(file, "gsrpoint") || extension(file, "gsk51") || extension(file, "gskpoint") {
            return Err(invalid());
        }
        match (p.expected_height, p.expected_kind.as_deref(), p.kernel_path.as_deref()) {
            (None, None, None) => Ok(None),
            (Some(_), None | Some("gspoint"), None) => Ok(Some(Self::Headers)),
            (Some(_), None | Some("gspair"), Some(k)) if extension(k, "gskpoint")
                && extension(file, "gsz") => Ok(Some(Self::Pair)),
            (Some(_), Some("gspair51"), Some(k)) if extension(k, "gsk51")
                && extension(file, "gsz") => Ok(Some(Self::HistoryPair)),
            _ => Err(invalid()),
        }
    }

    // Bind the operation to the offer the owner saw. The active pair may be
    // newer than the local M3. Never infer M5.1 from the M5 tail or vice versa.
    fn offered(self, status: &Value, height: u64) -> bool {
        if height == 0 || status.get("export_kind").and_then(Value::as_str) != Some("gspoint")
            || status.pointer("/gpu_point/state").and_then(Value::as_str) != Some("current")
        {
            return false;
        }
        let at = |field| status.pointer(field).and_then(Value::as_u64) == Some(height);
        let local = at("/height") && at("/gpu_point/proof_height");
        let boundary = at("/gpu_point/pair_height");
        let matches = match self {
            Self::Headers => return local,
            Self::Pair => local && (boundary || status.pointer("/gpu_point/pair_height").is_none()),
            Self::HistoryPair => boundary && at("/gpu_point/kernel_history_height")
                && status.pointer("/gpu_point/kernel_history_error") == Some(&Value::Null),
        };
        matches && at("/gpu_point/m5/height")
            && status.pointer("/gpu_point/m5/phase").and_then(Value::as_str) == Some("ready")
            && status.pointer("/gpu_point/m5/verified_height").and_then(Value::as_u64)
                .is_some_and(|v| v >= height
                    && Some(v) == status.pointer("/gpu_point/selected_height").and_then(Value::as_u64))
    }
}

// Bind both directions to the actual bytes. Hashing is streamed and bounded
// even when a selected source grows after the metadata check.
struct PairFiles {
    m3: (u64, String),
    m51: (u64, String),
}

fn digest(path: &Path, limit: u64) -> Option<(u64, String)> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > limit {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut hash = Sha256::new();
    let len = std::io::copy(&mut file.take(limit.saturating_add(1)), &mut hash).ok()?;
    (len == meta.len()).then(|| (len, hex::encode(hash.finalize())))
}

impl PairFiles {
    fn read(headers: &Path, kernels: &Path) -> Option<Self> {
        Some(Self { m3: digest(headers, MAX_M3)?, m51: digest(kernels, MAX_M51)? })
    }

    fn confirmed(&self, reply: &Value) -> bool {
        reply.get("kind").and_then(Value::as_str) == Some("gspair51")
            && reply.get("bytes").and_then(Value::as_u64) == Some(self.m3.0)
            && reply.get("kernel_bytes").and_then(Value::as_u64) == Some(self.m51.0)
            && reply.get("m3_sha256").and_then(Value::as_str) == Some(self.m3.1.as_str())
            && reply.get("m51_sha256").and_then(Value::as_str) == Some(self.m51.1.as_str())
    }
}

// Validate every path that comes from the window lexically, before even
// querying its metadata: a local disk only, no share, no device and no `..`.
// The chain checks the same boundary again when installing the pair.
fn local_import_path(path: &Path) -> bool {
    use std::path::Component;
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            || path.components().any(|c| matches!(c, Component::Normal(s) if s.to_string_lossy().contains(':')))
        {
            return false;
        }
    }
    true
}

fn import_request(p: &HostParams) -> Result<(Value, PairFiles), HostFail> {
    let invalid = || bad_params("select exactly one .gsz and one .gsk51 file");
    if p.expected_kind.as_deref() != Some("gspair51") || p.expected_height.is_some()
        || p.checkpoint_path.is_some() || p.proof_path.is_some()
    {
        return Err(invalid());
    }
    let headers = p.file_path.as_deref().filter(|p| local_import_path(p) && extension(p, "gsz")).ok_or_else(invalid)?;
    let kernels = p.kernel_path.as_deref().filter(|p| local_import_path(p) && extension(p, "gsk51")).ok_or_else(invalid)?;
    let files = PairFiles::read(headers, kernels).ok_or_else(invalid)?;
    let request = json!({"action":"import_zerorisk","expected_kind":"gspair51",
        "file_path":headers,"kernel_path":kernels,"m3_sha256":files.m3.1,"m51_sha256":files.m51.1});
    Ok((request, files))
}

fn import_reply(reply: &Value, files: &PairFiles) -> Result<Value, HostFail> {
    let refused = || fail(-32033, "checkpoint_import_refused", "");
    if !files.confirmed(reply) {
        return Err(refused());
    }
    let height = reply.get("height").and_then(Value::as_u64).filter(|h| *h > 0).ok_or_else(refused)?;
    let hash = reply.get("hash").and_then(Value::as_str).filter(|h| hex_digest(h)).ok_or_else(refused)?;
    Ok(json!({"imported":true,"kind":"gspair51","height":height,"hash":hash}))
}

fn hex_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn file_start_disabled() -> HostFail {
    fail(-32033, "checkpoint_start_import_disabled", "a starting point from a file is not accepted")
}

fn selection(p: &HostParams) -> Result<(&Path, Option<&Path>), HostFail> {
    let valid = |p: &Path| local_import_path(p) && p.is_file();
    match (&p.file_path, &p.checkpoint_path, &p.proof_path) {
        (Some(file), None, None) if valid(file) => Ok((file, None)),
        (None, Some(point), Some(proof)) if valid(point) && valid(proof) && point != proof => {
            Ok((point, Some(proof)))
        }
        _ => Err(bad_params(
            "select a checkpoint file or the separate checkpoint and proof files",
        )),
    }
}

fn preserved_destination(p: &HostParams) -> Result<&PathBuf, HostFail> {
    p.file_path.as_ref().filter(|path| {
        local_import_path(path) && path.extension().and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gshp"))
    }).ok_or_else(|| bad_params("select a .gshp destination"))
}

fn export_destination(p: &HostParams) -> Result<(&PathBuf, Option<Receipt>), HostFail> {
    let file = p
        .file_path
        .as_ref()
        .ok_or_else(|| bad_params("select a destination"))?;
    if !local_import_path(file)
        || file.file_name().is_none()
        || p.checkpoint_path.is_some()
        || p.proof_path.is_some()
    {
        return Err(bad_params("select a destination"));
    }
    let receipt = Receipt::requested(p, file)?;
    if let Some(path) = &p.kernel_path {
        if p.expected_height.is_none() || !local_import_path(path) || path == file
            || path.file_name().is_none() || path.parent() != file.parent()
        {
            return Err(bad_params("choose two different files in the same directory"));
        }
    }
    Ok((file, receipt))
}

impl Host {
    pub(super) fn previous_chain(&self) -> Result<Value, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        let profile = &self.places.profile;
        let instance = &wallet.instance;
        let (copies, bytes) = session::previous_chain::inventory(profile, instance)
            .map_err(|_| fail(-32033, "previous_chain_unavailable", ""))?;
        let export = self.places.chain.as_ref().is_some_and(|c| c.inside.is_none())
            && session::previous_chain::published_pairs(profile, instance, wallet.network.name())
                .is_ok_and(|pairs| !pairs.is_empty());
        Ok(json!({"copies": copies, "bytes": bytes, "can_export": export}))
    }

    pub(super) fn delete_previous_chain(&self, p: &HostParams) -> Result<Value, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        if p.confirmed != Some(true) {
            return Err(bad_params("confirm deletion"));
        }
        session::previous_chain::delete(&self.places.profile, &wallet.instance)
            .map_err(|_| fail(-32033, "previous_chain_delete_refused", ""))?;
        self.previous_chain()
    }

    pub(super) fn export_preserved_checkpoint(&self, p: &HostParams) -> Result<Value, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        let destination = preserved_destination(p)?;
        let refused = || fail(-32033, "checkpoint_export_refused", "");
        let parent = destination.parent().ok_or_else(refused)?.canonicalize()
            .map_err(|_| refused())?;
        if parent.starts_with(self.places.profile.canonicalize().map_err(|_| refused())?)
            || destination.symlink_metadata().is_ok()
        {
            return Err(refused());
        }
        let pairs = session::previous_chain::published_pairs(&self.places.profile, &wallet.instance, wallet.network.name())
            .map_err(|_| refused())?;
        for (point, proof) in pairs {
            let output = self.checkpoint_tool("pack-checkpoint", "checkpoint_export_unavailable")?
                .arg(point).arg(proof).arg(destination).output().map_err(|_| refused())?;
            if !output.status.success() {
                continue;
            }
            let result: Preview = serde_json::from_slice(&output.stdout).map_err(|_| refused())?;
            if result.kind == "sampled" && result.samples > 0 && hex_digest(&result.hash) {
                return Ok(json!({"exported": true, "height": result.height, "hash": result.hash,
                    "samples": result.samples, "kind": result.kind}));
            }
            return Err(refused());
        }
        Err(refused())
    }

    fn comparison_request(
        &self, p: &HostParams, action: &str, id: Option<&str>,
    ) -> Result<Value, HostFail> {
        if self.runner.is_none() {
            return Err(fail(-32040, "locked", ""));
        }
        let (path, proof) = selection(p)?;
        Ok(json!({"action":action,"file_path":path,"proof_path":proof,"id":id}))
    }

    fn checked_preview(&self, p: &HostParams) -> Result<Preview, HostFail> {
        let refused = || fail(-32033, "checkpoint_preview_refused", "");
        let request = self.comparison_request(p, "preview_waypoint", None)?;
        let output = self.checkpoint_live(request).map_err(|err| {
            if err.kind == "checkpoint_control_refused" { refused() } else { err }
        })?;
        let result: Preview = serde_json::from_value(output).map_err(|_| refused())?;
        if result.kind != "extended"
            || result.samples == 0
            || !hex_digest(&result.hash)
            || !hex_digest(&result.id)
        {
            return Err(refused());
        }
        Ok(result)
    }

    pub(super) fn preview_checkpoint(&self, p: &HostParams) -> Result<Value, HostFail> {
        let r = self.checked_preview(p)?;
        Ok(json!({"kind":r.kind,"height":r.height,"hash":r.hash,"samples":r.samples,"id":r.id}))
    }

    pub(super) fn import_zerorisk(&self, p: &HostParams) -> Result<Value, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        let (request, files) = import_request(p)?;
        if wallet.network != Network::Main {
            return Err(fail(-32033, "checkpoint_import_refused", ""));
        }
        // A repair must be possible even when no current pair can be exported.
        // This call never invokes an external checkpoint utility or resets the profile.
        let reply = self.checkpoint_live(request).map_err(|err| {
            if err.kind == "checkpoint_control_refused" {
                fail(-32033, "checkpoint_import_refused", "")
            } else { err }
        })?;
        import_reply(&reply, &files)
    }

    pub(super) fn checkpoint_live(&self, request: Value) -> Result<Value, HostFail> {
        let wallet = self
            .runner
            .as_ref()
            .ok_or_else(|| fail(-32040, "locked", ""))?;
        let line = json!({"jsonrpc":"2.0","id":1,"method":"paycore.chain.checkpoint_control",
            "params":{"request":request}})
        .to_string();
        let reply = wallet
            .runner
            .call(&line)
            .map_err(|_| fail(-32033, "checkpoint_unavailable", ""))?;
        let value: Value =
            serde_json::from_str(&reply).map_err(|_| fail(-32033, "checkpoint_unavailable", ""))?;
        value.get("result").cloned().ok_or_else(|| {
            let message = value
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let detail = value
                .pointer("/error/data/reason")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if detail.contains("a starting point from a file is not accepted") {
                file_start_disabled()
            } else if message.contains("different starting point")
                || detail.contains("different starting point")
            {
                fail(-32033, "checkpoint_different_start", "")
            } else {
                fail(-32033, "checkpoint_control_refused", "")
            }
        })
    }

    pub(super) fn install_waypoint(&self, p: &HostParams) -> Result<Value, HostFail> {
        let r = self.checked_preview(p)?;
        if p.expected_kind.as_deref() != Some(&r.kind) || p.pair_id.as_deref() != Some(&r.id) {
            return Err(fail(-32033, "checkpoint_preview_changed", ""));
        }
        let request = self.comparison_request(p, "install_waypoint", Some(&r.id))?;
        let reply = self.checkpoint_live(request)?;
        if reply.get("id") != Some(&json!(r.id))
            || reply.get("height") != Some(&json!(r.height))
            || reply.get("kind") != Some(&json!("extended"))
            || reply.get("locked") != Some(&json!(false))
        {
            return Err(fail(-32033, "checkpoint_control_refused", ""));
        }
        Ok(json!({"installed":true,"locked":false,"height":r.height,"hash":r.hash,
            "samples":r.samples,"kind":r.kind,"id":r.id}))
    }

    pub(super) fn make_own_point(&self) -> Result<Value, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        let owner = wallet.own_point.as_ref().ok_or_else(|| fail(-32033, "no_point", ""))?;
        let status = self.checkpoint_live(json!({"action":"status"}))?;
        if !matches!(status.get("origin").and_then(Value::as_str), Some("release" | "own")) {
            return Err(fail(-32033, "no_point", ""));
        }
        let line = json!({"jsonrpc":"2.0","id":1,"method":"paycore.chain.point","params":{}}).to_string();
        let reply = wallet.runner.call(&line).map_err(|_| fail(-32033, "no_point", "did not answer"))?;
        let value: Value = serde_json::from_str(&reply).map_err(|_| fail(-32033, "no_point", ""))?;
        let record = value.pointer("/result/point").and_then(Value::as_str).ok_or_else(|| {
            let reason = value.pointer("/error/data/reason").and_then(Value::as_str).unwrap_or_default();
            fail(-32033, "no_point", reason)
        })?;
        let height = owner.save(record.to_string()).map_err(|_| fail(-32033, "own_point_save_unconfirmed", ""))?;
        Ok(json!({"saved":true,"height":height}))
    }

    pub(super) fn export_checkpoint(&self, p: &HostParams) -> Result<Value, HostFail> {
        if self.runner.is_none() {
            return Err(fail(-32040, "locked", ""));
        }
        let (file, receipt) = export_destination(p)?;
        let offered = self
            .checkpoint_live(json!({"action":"status"}))
            .map_err(|_| fail(-32033, "checkpoint_export_unavailable", ""))?;
        if !matches!(
            offered.get("export_kind").and_then(Value::as_str),
            Some("sampled" | "extended" | "gspoint")
        ) {
            return Err(fail(-32033, "checkpoint_export_unavailable", ""));
        }
        let mut request = json!({"action":"export","file_path":file});
        if let (Some(height), Some(receipt)) = (p.expected_height, receipt) {
            if !receipt.offered(&offered, height) {
                return Err(fail(-32033, "checkpoint_export_unavailable", ""));
            }
            request["expected_height"] = json!(height);
            request["expected_kind"] = json!(receipt.kind());
            if let Some(kernel) = &p.kernel_path {
                request["kernel_path"] = json!(kernel);
            }
            if let Some(range) = &p.range_path {
                if offered.pointer("/ranges/receipt_height").and_then(Value::as_u64) != Some(height) {
                    return Err(fail(-32033, "checkpoint_export_unavailable", ""));
                }
                request["range_path"] = json!(range);
            }
        }
        let refused = || fail(-32033, "checkpoint_export_refused", "");
        let out = self
            .checkpoint_live(request)
            .map_err(|_| refused())?;
        let kind = out
            .get("kind")
            .and_then(Value::as_str)
            .filter(|k| match receipt {
                Some(expected) => *k == expected.kind(),
                None => matches!(*k, "sampled" | "extended" | "gspoint"),
            })
            .ok_or_else(refused)?;
        let height = out
            .get("height")
            .and_then(Value::as_u64)
            .ok_or_else(refused)?;
        let hash = out
            .get("hash")
            .and_then(Value::as_str)
            .filter(|hash| hex_digest(hash))
            .ok_or_else(refused)?;
        if let Some(expected) = p.expected_height {
            let published = |field: &str, path: &Path| {
                out.get(field).and_then(Value::as_u64).is_some_and(|bytes| bytes != 0
                    && std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == bytes))
            };
            let confirmed = if receipt == Some(Receipt::HistoryPair) {
                p.kernel_path.as_ref().and_then(|k| PairFiles::read(file, k))
                    .is_some_and(|files| files.confirmed(&out))
            } else {
                published("bytes", file) && p.kernel_path.as_ref().is_none_or(|p| published("kernel_bytes", p))
            };
            let range_ok = p.range_path.as_deref().is_none_or(|path| {
                digest(path, MAX_RANGE).is_some_and(|(len, hash)| {
                    out["range_bytes"].as_u64() == Some(len)
                        && out["range_sha256"].as_str() == Some(hash.as_str())
                })
            });
            if height != expected || !confirmed || !range_ok {
                return Err(refused());
            }
        }
        // 0.5.2: a ZeroRisk point is a receipt, not a sample: it has no count
        let samples = match kind {
            "gspoint" | "gspair" | "gspair51" => 0,
            _ => out
                .get("samples")
                .and_then(Value::as_u64)
                .filter(|n| *n > 0)
                .ok_or_else(refused)?,
        };
        let mut result = json!({"exported":true,"height":height,"hash":hash,"samples":samples,"kind":kind});
        if matches!(kind, "gspoint" | "gspair" | "gspair51") {
            result["m3_only"] = json!(kind == "gspoint");
            if p.range_path.is_some() {
                result["range_exported"] = json!(true);
            }
        }
        Ok(result)
    }

    pub(super) fn decline_genesis_transfer(&self) -> Result<Value, HostFail> {
        let refused = || fail(-32033, "checkpoint_decline_refused", "");
        let output = self
            .checkpoint_command("decline-genesis-transfer", "checkpoint_decline_refused")?
            .output()
            .map_err(|_| refused())?;
        if !output.status.success() {
            return Err(refused());
        }
        let result: Value = serde_json::from_slice(&output.stdout).map_err(|_| refused())?;
        if result.get("state").and_then(Value::as_str) != Some("declined") {
            return Err(refused());
        }
        Ok(json!({"declined":true}))
    }
}

#[cfg(test)]
mod receipt_tests {
    use super::*;

    #[test]
    fn stale_or_legacy_offers_do_not_authorize_a_pair() {
        let offer = json!({"export_kind":"gspoint", "height":100, "gpu_point":{
            "state":"current", "proof_height":100, "selected_height":104, "m5":{"phase":"ready","height":100,"verified_height":104}}});
        assert!(Receipt::Pair.offered(&offer, 100));
        assert!(!Receipt::HistoryPair.offered(&offer, 100));
        assert!(!Receipt::Pair.offered(&offer, 99));
        let mut changed = offer.clone();
        changed["gpu_point"]["m5"]["height"] = json!(101);
        assert!(!Receipt::Pair.offered(&changed, 100));
        changed["gpu_point"]["m5"] = Value::Null;
        assert!(Receipt::Headers.offered(&changed, 100));
        assert!(!Receipt::Pair.offered(&changed, 100));
        changed["gpu_point"]["state"] = json!("checking");
        assert!(!Receipt::Headers.offered(&changed, 100));
    }

    #[test]
    fn m51_offer_follows_the_active_pair_and_checked_tail() {
        let offer = json!({"export_kind":"gspoint","height":100,"gpu_point":{
            "state":"current","proof_height":100,"selected_height":112,"pair_height":108,
            "kernel_history_height":108,"kernel_history_error":null,
            "m5":{"phase":"ready","height":108,"verified_height":112}}});
        assert!(Receipt::Headers.offered(&offer, 100));
        assert!(Receipt::HistoryPair.offered(&offer, 108));
        assert!(!Receipt::HistoryPair.offered(&offer, 100));
        assert!(!Receipt::HistoryPair.offered(&offer, 112));
        assert!(!Receipt::Pair.offered(&offer, 108));
        for (field, replacement) in [
            ("pair_height", json!(100)),
            ("kernel_history_height", json!(112)),
            ("kernel_history_error", json!("history_required")),
            ("selected_height", json!(113)),
            ("state", json!("checking")),
        ] {
            let mut changed = offer.clone();
            changed["gpu_point"][field] = replacement;
            assert!(!Receipt::HistoryPair.offered(&changed, 108), "{field}");
        }
        let mut changed = offer;
        changed["gpu_point"]["m5"]["phase"] = json!("checking");
        assert!(!Receipt::HistoryPair.offered(&changed, 108));
    }

    #[test]
    fn range_output_requires_a_sibling_of_the_requested_pair() {
        let dir = std::env::temp_dir();
        let file = dir.join("proof.gsz");
        let mut p = HostParams {
            expected_height: Some(101), expected_kind: Some("gspair51".into()),
            kernel_path: Some(dir.join("proof.gsk51")),
            range_path: Some(dir.join("proof.gsrpoint")), ..Default::default()
        };
        assert!(matches!(Receipt::requested(&p, &file), Ok(Some(Receipt::HistoryPair))));
        p.range_path = Some(dir.join("other/proof.gsrpoint"));
        assert!(Receipt::requested(&p, &file).is_err());
        p.range_path = p.kernel_path.clone();
        assert!(Receipt::requested(&p, &file).is_err());
        p.range_path = Some(dir.join("proof.gsrpoint"));
        p.kernel_path = None;
        p.expected_kind = Some("gspoint".into());
        assert!(Receipt::requested(&p, &file).is_err());
    }

    #[test]
    fn m51_export_requires_explicit_matching_type_and_two_paths() {
        let file = Path::new("point.gsz");
        let mut p = HostParams {
            expected_height: Some(100), expected_kind: Some("gspair51".into()),
            kernel_path: Some("point.gsk51".into()), ..Default::default()
        };
        assert!(matches!(Receipt::requested(&p, file), Ok(Some(Receipt::HistoryPair))));
        assert!(Receipt::requested(&p, Path::new("point.gsk51")).is_err());
        p.expected_kind = None;
        assert!(Receipt::requested(&p, file).is_err());
        p.kernel_path = Some("point.gskpoint".into());
        assert!(matches!(Receipt::requested(&p, file), Ok(Some(Receipt::Pair))));
        p.expected_kind = Some("gspair51".into());
        assert!(Receipt::requested(&p, file).is_err());
        p.kernel_path = None;
        assert!(Receipt::requested(&p, file).is_err());
        p.expected_height = None;
        assert!(Receipt::requested(&p, file).is_err());
    }

    #[test]
    fn history_file_selection_must_be_absolute_and_unambiguous() -> std::io::Result<()> {
        let root = std::env::current_dir()?;
        assert!(local_import_path(&root.join("proof.gsz")));
        assert!(!local_import_path(&root.join("dir").join("..").join("proof.gsk51")));
        assert!(!local_import_path(Path::new("proof.gsz")));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn history_selection_accepts_drives_only_without_accessing_files() {
        for name in [r"C:\proof.gsz", r"\\?\C:\proof.gsk51"] {
            assert!(local_import_path(Path::new(name)));
        }
        for name in [
            r"\\server\share\proof.gsz", r"//server/share/proof.gsk51",
            r"\\?\UNC\server\share\proof.gsz", r"\\.\C:\proof.gsk51",
            r"C:\proof:stream.gsz", r"C:relative.gsk51",
        ] {
            assert!(!local_import_path(Path::new(name)));
        }
    }

    #[test]
    fn m51_import_rejects_incomplete_oversized_or_ambiguous_inputs() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let m3 = dir.path().join("point.gsz");
        let m51 = dir.path().join("history.GSK51");
        let mut p = HostParams {
            file_path: Some(m3.clone()), kernel_path: Some(m51.clone()),
            expected_kind: Some("gspair51".into()), ..Default::default()
        };
        std::fs::write(&m3, b"abc")?;
        assert!(import_request(&p).is_err());
        std::fs::write(&m51, b"")?;
        assert!(import_request(&p).is_err());
        std::fs::write(&m51, b"defg")?;
        let (request, files) = import_request(&p).map_err(|e| std::io::Error::other(e.kind))?;
        assert_eq!((files.m3.0, files.m51.0), (3, 4));
        assert_eq!(request, json!({"action":"import_zerorisk","expected_kind":"gspair51",
            "file_path":m3,"kernel_path":m51,
            "m3_sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "m51_sha256":files.m51.1}));
        let reply = json!({"kind":"gspair51","bytes":3,"kernel_bytes":4,
            "m3_sha256":files.m3.1,"m51_sha256":files.m51.1});
        assert!(files.confirmed(&reply));
        std::fs::write(&m51, b"abcd")?;
        assert!(PairFiles::read(&m3, &m51).is_some_and(|f| !f.confirmed(&reply)));
        p.proof_path = Some(m3.clone());
        assert!(import_request(&p).is_err());
        p.proof_path = None;
        p.expected_kind = Some("gspair".into());
        assert!(import_request(&p).is_err());
        p.expected_kind = Some("gspair51".into());
        std::fs::File::create(&m51)?.set_len(MAX_M51 + 1)?;
        assert!(import_request(&p).is_err());
        std::fs::write(&m51, b"defg")?;
        std::fs::File::create(&m3)?.set_len(MAX_M3 + 1)?;
        assert!(import_request(&p).is_err());
        Ok(())
    }

    #[test]
    fn m51_import_requires_an_exact_worker_acknowledgement() {
        let files = PairFiles { m3: (12, "b".repeat(64)), m51: (45, "c".repeat(64)) };
        let reply = json!({"kind":"gspair51","height":100,"hash":"a".repeat(64),
            "bytes":12,"kernel_bytes":45,"m3_sha256":files.m3.1,"m51_sha256":files.m51.1});
        assert!(import_reply(&reply, &files).is_ok_and(|v| v["imported"] == true));
        for (field, replacement) in [
            ("kind", json!("gspair")), ("height", json!(0)), ("hash", json!("missing")),
            ("bytes", json!(13)), ("kernel_bytes", Value::Null),
            ("m3_sha256", Value::Null), ("m51_sha256", json!("f".repeat(64))),
        ] {
            let mut changed = reply.clone();
            changed[field] = replacement;
            assert!(import_reply(&changed, &files).is_err(), "{field}");
        }
    }

    // Every checkpoint input that takes a path from the window refuses a share, a device
    // namespace and `..` lexically, before anything is opened. The only UNC host an unfixed
    // build would open here is the loopback address of this machine.
    #[cfg(windows)]
    #[test]
    fn checkpoint_inputs_refuse_shares_and_parent_dirs_without_opening_them() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join("sub"))?;
        let local = dir.path().join("point.gsz");
        std::fs::write(&local, b"abc")?;
        std::fs::write(dir.path().join("proof.gsz"), b"defg")?;
        let single = |path: &Path| selection(&HostParams { file_path: Some(path.into()), ..Default::default() }).is_ok();
        let export = |gsz: &Path| export_destination(&HostParams {
            file_path: Some(gsz.into()), expected_height: Some(100), expected_kind: Some("gspair51".into()),
            kernel_path: Some(gsz.with_extension("gsk51")), range_path: Some(gsz.with_extension("gsrpoint")),
            ..Default::default() }).is_ok();
        assert!(single(&local));
        assert!(export(&local));
        assert!(preserved_destination(&HostParams { file_path: Some(local.with_extension("gshp")), ..Default::default() }).is_ok());
        for path in [
            dir.path().join("sub").join("..").join("point.gsz"),
            PathBuf::from(r"\\127.0.0.1\C$\Windows\win.ini"),
            PathBuf::from("//127.0.0.1/C$/Windows/win.ini"),
            PathBuf::from(r"\\?\UNC\127.0.0.1\C$\Windows\win.ini"),
            PathBuf::from(r"\\.\C:\Windows\win.ini"),
            PathBuf::from(r"\\server\share\point.gsz"),
        ] {
            let name = path.display().to_string();
            assert!(!single(&path), "preview and install took {name}");
            let pair = HostParams { checkpoint_path: Some(local.clone()), proof_path: Some(path.clone()), ..Default::default() };
            assert!(selection(&pair).is_err(), "preview and install took the proof {name}");
            let gsz = path.with_extension("gsz");
            assert!(!export(&gsz), "export took {name}");
            assert!(preserved_destination(&HostParams { file_path: Some(path.with_extension("gshp")), ..Default::default() }).is_err(),
                "the export of a kept point took {name}");
            // each of the three export paths is checked on its own
            for field in 0..2 {
                let mut p = HostParams { file_path: Some(local.clone()), expected_height: Some(100),
                    expected_kind: Some("gspair51".into()), kernel_path: Some(local.with_extension("gsk51")),
                    range_path: Some(local.with_extension("gsrpoint")), ..Default::default() };
                if field == 0 { p.kernel_path = Some(gsz.with_extension("gsk51")); } else { p.range_path = Some(gsz.with_extension("gsrpoint")); }
                assert!(export_destination(&p).is_err(), "export took {name} as its path {field}");
            }
        }
        let proof = dir.path().join("proof.gsz");
        assert!(selection(&HostParams { checkpoint_path: Some(local), proof_path: Some(proof), ..Default::default() }).is_ok());
        Ok(())
    }
}
