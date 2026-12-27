//! Which part of the chain the checked proofs reach. H (receipt), A (archive)
//! and T (selected headers) can all differ. Never infer a checked kernel, an
//! excess sum or an exportable pair from A or T.

use serde_json::Value;

/// How far the taking in of a set of public files got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The files are here.
    Received,
    /// Their proofs are checked.
    Verified,
    /// They wait for local state.
    Waiting,
    /// They are in use.
    Applied,
    /// They were turned down.
    Rejected,
}

/// A transfer report describes one set of public files. Wallet readiness
/// and the active M6 height are determined independently by the chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bundle {
    /// How far it got.
    pub stage: Stage,
    /// The block of the set in use.
    pub height: Option<u64>,
    /// Why, as a code.
    pub reason: String,
}

impl Bundle {
    /// Reads the `gpu_point` of the status.
    pub fn read(data: &Value) -> Option<Self> {
        let height = data["bundle_height"].as_u64().filter(|h| *h > 0);
        let stage = match data["bundle_status"].as_str()? {
            "received" => Stage::Received,
            "verified" => Stage::Verified,
            "waiting" => Stage::Waiting,
            "applied" if height.is_some() => Stage::Applied,
            "rejected" => Stage::Rejected,
            _ => return None,
        };
        Some(Self {
            stage,
            height,
            reason: data["bundle_reason"].as_str().filter(|s| s.len() <= 48).unwrap_or_default().into(),
        })
    }

    /// The block of the set in use.
    pub fn active_height(&self) -> Option<u64> {
        self.height
    }
}

/// What the checked proofs cover, out of the status of the chain process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coverage {
    /// The ZeroRisk point is the current one.
    pub current: bool,
    /// The kernel proof belongs to that point.
    pub bound: bool,
    /// Payments wait for the kernel proof.
    pub required: bool,
    /// The phase of the kernel check.
    pub phase: String,
    /// Why it is not over, as a code.
    pub reason: String,
    /// The block the header proof reaches.
    pub proof: Option<u64>,
    /// The block of the kernel proof.
    pub pair: Option<u64>,
    /// The block the proved kernel history starts from.
    pub history: Option<u64>,
    /// The block a kernel history is still needed for.
    pub history_needed: Option<u64>,
    /// The set of public files taken in.
    pub bundle: Option<Bundle>,
    /// The kernel history cannot be used.
    pub history_failed: bool,
    /// A kernel history is demanded.
    pub history_required: bool,
    /// The block kernels are verified through.
    pub verified: Option<u64>,
    /// How many kernels were counted.
    pub kernels: Option<u64>,
    /// The block of the archive.
    pub archive: Option<u64>,
    /// The chosen tip.
    pub selected: Option<u64>,
    /// The block of the excess sum.
    pub excess: Option<u64>,
    /// The block the sums were compared at.
    pub sum: Option<u64>,
    /// The block the excess was carried to.
    pub carried: Option<u64>,
    /// The sums match on the chosen block.
    pub sum_valid: bool,
    /// Why range proofs are not ready, as a code.
    pub range_reason: String,
    /// Range proofs are ready or not demanded.
    pub ranges_ok: bool,
    /// The block of the range receipt.
    pub range_receipt: Option<u64>,
    /// The block range proofs were checked through here.
    pub range_native: Option<u64>,
    /// A check from the first block is demanded.
    pub native_required: bool,
    /// That check is complete.
    pub native_ready: bool,
    /// The block its roots reach.
    pub roots: Option<u64>,
}

impl Coverage {
    /// Reads `paycore.chain.checkpoint_control`. `None` when the program demands
    /// no proof of kernels at all.
    pub fn read(status: &Value) -> Option<Self> {
        let missing = Value::Null;
        let native = status.get("native_history").unwrap_or(&missing);
        let ranges = status.get("ranges").unwrap_or(&missing);
        let native_required = native["required"].as_bool() == Some(true);
        let ranges_required = ranges["required"].as_bool() == Some(true);
        let extra_policy = native_required || ranges_required;
        let gpu = status
            .get("gpu_point")
            .or_else(|| extra_policy.then_some(&missing))?;
        let kind = gpu.get("proof_kind").and_then(Value::as_str);
        let history_required = gpu["kernel_history_required"].as_bool() == Some(true);
        let history_needed = gpu["kernel_history_needed"].as_u64().filter(|h| *h > 0);
        let history_error = !gpu["kernel_history_error"].is_null() || history_needed.is_some();
        let bundle = Bundle::read(gpu);
        let history_present = !gpu["kernel_history_height"].is_null();
        let mandatory = history_required
            || history_error
            || history_present
            || gpu.get("pair_required").and_then(Value::as_bool) == Some(true)
            || matches!(kind, Some("m3_m5" | "awaiting_pair_overlap"));
        let m5 = gpu
            .get("m5")
            .or_else(|| (mandatory || extra_policy || bundle.is_some()).then_some(&missing))?;
        let phase = m5.get("phase").and_then(Value::as_str).unwrap_or_default();
        let required = mandatory || m5.get("required").and_then(Value::as_bool).unwrap_or(true);
        let pair = m5.get("height").and_then(Value::as_u64);
        // H belongs to the active pair. A newly selected pair can be newer
        // than the original M3 from which header synchronisation started.
        let history = gpu["kernel_history_height"].as_u64().filter(|height| {
            *height > 0
                && !history_error
                && gpu["pair_height"].as_u64() == Some(*height)
                && pair == Some(*height)
                && m5["required"].as_bool() == Some(true)
                && gpu["pair_required"].as_bool() == Some(true)
                && gpu["proof_kind"].as_str() == Some("m3_m5")
                && !matches!(
                    gpu["state"].as_str(),
                    None | Some("error" | "absent" | "awaiting_overlap")
                )
                && gpu["selected_height"]
                    .as_u64()
                    .is_none_or(|tip| tip >= *height)
        });
        if !required
            && !extra_policy
            && bundle.is_none()
            && phase == "disabled"
            && gpu.get("proof_height").and_then(Value::as_u64).is_none()
        {
            return None;
        }
        let hash = m5.get("sum_hash").and_then(Value::as_str);
        Some(Self {
            range_reason: ranges["reason"].as_str().unwrap_or_default().into(),
            ranges_ok: !ranges_required || ranges["ready"].as_bool() == Some(true),
            range_receipt: ranges["receipt_height"].as_u64(),
            range_native: ranges["native_height"].as_u64(),
            native_required,
            native_ready: native["complete"].as_bool() == Some(true),
            roots: native["roots_height"].as_u64(),
            sum: m5.get("sum_height").and_then(Value::as_u64),
            carried: m5.get("carried_excess_height").and_then(Value::as_u64),
            sum_valid: m5.get("sum_status").and_then(Value::as_str) == Some("verified")
                && hash.is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                && hash == m5.get("selected_hash").and_then(Value::as_str),
            current: gpu.get("state").and_then(Value::as_str) == Some("current"),
            bound: matches!(kind, None | Some("m3_m5"))
                && gpu
                    .get("pair_height")
                    .is_none_or(|height| height.as_u64() == pair)
                && gpu
                    .get("pair_required")
                    .is_none_or(|flag| flag.as_bool() == Some(true))
                && m5.get("required").and_then(Value::as_bool) == Some(true),
            required,
            phase: phase.into(),
            reason: m5
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            proof: gpu.get("proof_height").and_then(Value::as_u64),
            pair,
            history,
            history_needed,
            bundle,
            history_failed: history_error || (history_present && history.is_none()),
            history_required,
            verified: m5.get("verified_height").and_then(Value::as_u64),
            kernels: m5.get("kernels").and_then(Value::as_u64),
            archive: m5.get("archive_height").and_then(Value::as_u64),
            selected: gpu.get("selected_height").and_then(Value::as_u64),
            excess: m5.get("excess_height").and_then(Value::as_u64),
        })
    }

    /// Whether headers, kernels and range proofs all reach the chosen tip.
    pub fn paired(&self) -> bool {
        self.ranges_ok && self.kernel_chain_ready()
    }

    fn kernel_chain_ready(&self) -> bool {
        !self.history_failed
            && (!self.history_required || self.history.is_some())
            && (!self.native_required || self.native_ready)
            && self.current
            && self.bound
            && self.phase == "ready"
            && self.proof.is_some()
            && (self.history.is_some() || self.proof == self.pair)
            && self.verified.zip(self.pair).is_some_and(|(v, h)| v >= h)
            && self.verified == self.selected
            && self.sum_valid
            && self.sum == self.selected
            && self.carried == self.sum
            && self.kernels.is_some_and(|count| count != 0)
    }

    /// Whether a pair of files can be given out for this block.
    pub fn legacy_export(&self, height: u64) -> bool {
        self.history.is_none()
            && self.paired()
            && self.pair == Some(height)
            && self.proof == Some(height)
    }

    /// Whether files with range proofs can be given out.
    pub fn range_export(&self) -> bool {
        self.bundle_export()
            || (self.paired() && self.range_receipt.is_some() && self.range_receipt == self.pair)
    }

    // A stored bundle can be exported while its M6 awaits local state.
    // This must never enable the payment or synchronization readiness path.
    fn bundle_export(&self) -> bool {
        self.history.is_some()
            && self.history == self.bundle.as_ref().and_then(Bundle::active_height)
            && self.kernel_chain_ready()
    }

    /// The block a kernel history can be given out for.
    pub fn history_export(&self) -> Option<u64> {
        self.history
            .filter(|_| self.paired() || self.bundle_export())
    }

    /// Whether nothing demanded is missing at this tip.
    pub fn covers(&self, tip: Option<u64>) -> bool {
        self.ranges_ok
            && (!self.native_required || self.native_ready)
            && (!self.required || (self.paired() && self.selected == tip))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn whole() -> Value {
        let hash = "ab".repeat(32);
        json!({
            "gpu_point": {"state":"current", "proof_kind":"m3_m5", "pair_required":true, "pair_height":90, "proof_height":90, "selected_height":100,
                "m5": {"phase":"ready", "required":true, "height":90, "verified_height":100, "kernels":5, "sum_height":100,
                    "carried_excess_height":100, "sum_status":"verified", "sum_hash":hash, "selected_hash":hash}},
            "ranges": {"required":true, "ready":true}
        })
    }

    #[test]
    fn a_program_without_proofs_holds_nothing_back() {
        assert_eq!(Coverage::read(&json!({})), None);
        assert_eq!(Coverage::read(&json!({"gpu_point":{"state":"absent"}})), None);
    }

    #[test]
    fn one_missing_proof_is_enough_to_say_no() -> Result<(), &'static str> {
        let good = Coverage::read(&whole()).ok_or("nothing read")?;
        assert!(good.covers(Some(100)) && !good.covers(Some(101)) && !good.covers(None));
        for (at, bad) in [("/gpu_point/state", json!("advancing")), ("/gpu_point/m5/phase", json!("counting")), ("/gpu_point/m5/kernels", json!(0)),
            ("/gpu_point/m5/verified_height", json!(99)), ("/gpu_point/m5/sum_status", json!("mismatch")), ("/gpu_point/m5/selected_hash", json!("cd")),
            ("/gpu_point/pair_height", json!(91)), ("/ranges/ready", json!(false))] {
            let mut other = whole();
            *other.pointer_mut(at).ok_or("no such field")? = bad;
            assert!(!Coverage::read(&other).ok_or("nothing read")?.covers(Some(100)), "{at}");
        }
        Ok(())
    }
}
