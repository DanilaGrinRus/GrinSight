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

// Bind the operation to the offer the owner saw, including when an old
// worker only knows how to save a single receipt. The worker still
// rechecks the active proof and branch immediately before publication.
fn receipt_offer(status: &Value, height: u64, pair: bool) -> bool {
    height != 0
        && status.get("export_kind").and_then(Value::as_str) == Some("gspoint")
        && status.get("height").and_then(Value::as_u64) == Some(height)
        && status.pointer("/gpu_point/state").and_then(Value::as_str) == Some("current")
        && status.pointer("/gpu_point/proof_height").and_then(Value::as_u64) == Some(height)
        && (!pair || (status.pointer("/gpu_point/m5/phase").and_then(Value::as_str) == Some("ready")
            && status.pointer("/gpu_point/m5/height").and_then(Value::as_u64) == Some(height)
            && status.pointer("/gpu_point/m5/verified_height").and_then(Value::as_u64)
                .is_some_and(|v| v >= height && Some(v) == status.pointer("/gpu_point/selected_height").and_then(Value::as_u64))))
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
    let valid = |p: &Path| p.is_absolute() && p.is_file();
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
        let destination = p.file_path.as_ref().filter(|path| {
            path.is_absolute() && path.extension().and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("gshp"))
        }).ok_or_else(|| bad_params("select a .gshp destination"))?;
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
        let file = p
            .file_path
            .as_ref()
            .ok_or_else(|| bad_params("select a destination"))?;
        if !file.is_absolute()
            || file.file_name().is_none()
            || p.checkpoint_path.is_some()
            || p.proof_path.is_some()
        {
            return Err(bad_params("select a destination"));
        }
        let pair = p.kernel_path.is_some();
        if let Some(path) = &p.kernel_path {
            if p.expected_height.is_none() || !path.is_absolute() || path == file
                || path.file_name().is_none() || path.parent() != file.parent()
            {
                return Err(bad_params("choose two different files in the same directory"));
            }
        }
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
        if let Some(height) = p.expected_height {
            if !receipt_offer(&offered, height, pair) {
                return Err(fail(-32033, "checkpoint_export_unavailable", ""));
            }
            request["expected_height"] = json!(height);
            if let Some(kernel) = &p.kernel_path {
                request["kernel_path"] = json!(kernel);
            }
        }
        let refused = || fail(-32033, "checkpoint_export_refused", "");
        let out = self
            .checkpoint_live(request)
            .map_err(|_| refused())?;
        let kind = out
            .get("kind")
            .and_then(Value::as_str)
            .filter(|k| match (p.expected_height, pair) {
                (Some(_), true) => *k == "gspair",
                (Some(_), false) => *k == "gspoint",
                (None, _) => matches!(*k, "sampled" | "extended" | "gspoint"),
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
            if height != expected || !published("bytes", file)
                || p.kernel_path.as_ref().is_some_and(|path| !published("kernel_bytes", path))
            {
                return Err(refused());
            }
        }
        // 0.5.2: a ZeroRisk point is a receipt, not a sample: it has no count
        let samples = match kind {
            "gspoint" | "gspair" => 0,
            _ => out
                .get("samples")
                .and_then(Value::as_u64)
                .filter(|n| *n > 0)
                .ok_or_else(refused)?,
        };
        let mut result = json!({"exported":true,"height":height,"hash":hash,"samples":samples,"kind":kind});
        if matches!(kind, "gspoint" | "gspair") {
            result["m3_only"] = json!(kind == "gspoint");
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
        assert!(receipt_offer(&offer, 100, true));
        assert!(!receipt_offer(&offer, 99, true));
        let mut changed = offer.clone();
        changed["gpu_point"]["m5"]["height"] = json!(101);
        assert!(!receipt_offer(&changed, 100, true));
        changed["gpu_point"]["m5"] = Value::Null;
        assert!(receipt_offer(&changed, 100, false));
        assert!(!receipt_offer(&changed, 100, true));
        changed["gpu_point"]["state"] = json!("checking");
        assert!(!receipt_offer(&changed, 100, false));
    }
}
