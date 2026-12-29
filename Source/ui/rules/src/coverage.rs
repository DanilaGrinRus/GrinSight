//! Which part of the chain the checked proofs reach. H (point), A (archive)
//! and T (selected headers) can all differ. Never infer a checked kernel, an
//! excess sum or a point that can be given out from A or T.

use serde_json::Value;

/// What the checked proofs cover, out of the status of the chain process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coverage {
    /// The point is in force on the selected chain.
    pub current: bool,
    /// The kernels are the ones of that point.
    pub bound: bool,
    /// Payments wait for the kernel proof.
    pub required: bool,
    /// The phase of the kernel check.
    pub phase: String,
    /// Why it is not over, as a code.
    pub reason: String,
    /// The block of the point in force.
    pub proof: Option<u64>,
    /// The block the kernels of the point reach.
    pub pair: Option<u64>,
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
        let mandatory = gpu.get("pair_required").and_then(Value::as_bool) == Some(true);
        let m5 = gpu
            .get("m5")
            .or_else(|| (mandatory || extra_policy).then_some(&missing))?;
        let phase = m5.get("phase").and_then(Value::as_str).unwrap_or_default();
        let required = mandatory || m5.get("required").and_then(Value::as_bool).unwrap_or(true);
        let pair = m5.get("height").and_then(Value::as_u64);
        if !required
            && !extra_policy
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
            bound: gpu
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
        (!self.native_required || self.native_ready)
            && self.current
            && self.bound
            && self.phase == "ready"
            && self.proof.is_some()
            && self.proof == self.pair
            && self.verified.zip(self.pair).is_some_and(|(v, h)| v >= h)
            && self.verified == self.selected
            && self.sum_valid
            && self.sum == self.selected
            && self.carried == self.sum
            && self.kernels.is_some_and(|count| count != 0)
    }

    /// The block of the point that can be given out: in force, and the coins of
    /// the wallet in balance with it.
    pub fn point_export(&self) -> Option<u64> {
        self.pair.filter(|_| self.paired())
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
            "gpu_point": {"state":"current", "pair_required":true, "pair_height":90, "proof_height":90, "selected_height":100,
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
        assert_eq!(good.point_export(), Some(90));
        for (at, bad) in [("/gpu_point/state", json!("advancing")), ("/gpu_point/m5/phase", json!("counting")), ("/gpu_point/m5/kernels", json!(0)),
            ("/gpu_point/m5/verified_height", json!(99)), ("/gpu_point/m5/sum_status", json!("mismatch")), ("/gpu_point/m5/selected_hash", json!("cd")),
            ("/gpu_point/pair_height", json!(91)), ("/ranges/ready", json!(false))] {
            let mut other = whole();
            *other.pointer_mut(at).ok_or("no such field")? = bad;
            let other = Coverage::read(&other).ok_or("nothing read")?;
            assert!(!other.covers(Some(100)) && other.point_export().is_none(), "{at}");
        }
        Ok(())
    }
}
