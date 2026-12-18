//! Independent opt-in full pass. The worker does not receive a Candidate,
//! a result from extend, or any data from the wallet's current live state.
use super::*;
use fly_chain_state::archive::rangeproofs_of;
use fly_paycore_chain_port::OutputFact;
use grin_core::{core::OutputFeatures, ser::PMMRIndexHashable};

pub(super) struct Control {
    started: Instant,
    remaining: usize,
    expected: usize,
    verified: u64,
    ms: u64,
    report: Option<Value>,
}

impl Control {
    pub(super) fn start(state: &State, todo: &mut VecDeque<Id>) -> Result<Self, &'static str> {
        let size = state.header.output_mmr_size;
        let n = state.header.output_mmr_count();
        if n > u64::from(u32::MAX) || !todo.is_empty() {
            return Err("control_size");
        }
        for idx in 0..n.div_ceil(WIDTH) {
            let id = Id {
                height: HEIGHT,
                idx,
            };
            let (first, last) = id.segment_pos_range(size);
            let i = state.unspent.partition_point(|(pos, _)| *pos < first);
            if state.unspent.get(i).is_some_and(|(pos, _)| *pos <= last) {
                todo.push_back(id);
            }
        }
        Ok(Self {
            started: Instant::now(),
            remaining: todo.len(),
            expected: todo.len(),
            verified: 0,
            ms: 0,
            report: None,
        })
    }
    pub(super) fn dispatch(
        &self,
        s: &Snapshot,
        map: &Arc<Bitmap>,
        received: &mut BTreeMap<u64, Proofs>,
    ) -> Result<Option<JoinHandle<Checked>>, &'static str> {
        if self.report.is_some() || received.len() < self.remaining.min(4) {
            return Ok(None);
        }
        let snapshots = s.clone();
        let bitmap = map.clone();
        let batch = std::mem::take(received);
        let last = batch.len() == self.remaining;
        std::thread::Builder::new()
            .name("native-archive".into())
            .spawn(move || {
                Net::Main.enter();
                let state = &snapshots.0;
                let start = Instant::now();
                let mut count = 0usize;
                for (idx, segment) in &batch {
                    if segment.id()
                        != (Id {
                            height: HEIGHT,
                            idx: *idx,
                        })
                    {
                        return Err("control_piece");
                    }
                    count = count
                        .checked_add(verify_segment(state, &bitmap, segment.clone())?)
                        .ok_or("control_count")?;
                }
                let mut result =
                    json!({"count":count,"pieces":batch.len(),"ms":start.elapsed().as_millis()});
                if last {
                    let h = &state.header;
                    if state.outputs.size() != h.output_mmr_size
                        || state.rangeproofs.size() != h.output_mmr_size
                        || (state.outputs.root(), state.bitmap.root())
                            .hash_with_index(h.output_mmr_size)
                            != h.output_root
                        || state.rangeproofs.root() != h.range_proof_root
                    {
                        return Err("control_roots");
                    }
                    result["output_set"] = json!(extend::output_set(state)?);
                    result["live_a"] = json!(state.unspent.len());
                    result["mmr_size"] = json!(h.output_mmr_size);
                    result["a"] = json!(h.height);
                    for (key, hash) in [
                        ("a_hash", h.hash()),
                        ("output_root", h.output_root),
                        ("output_pmmr_root", state.outputs.root()),
                        ("bitmap_root", state.bitmap.root()),
                        ("range_proof_root", state.rangeproofs.root()),
                    ] {
                        result[key] = json!(hash
                            .as_bytes()
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect::<String>());
                    }
                }
                Ok(result)
            })
            .map(Some)
            .map_err(|_| "control_worker")
    }
    pub(super) fn commit(&mut self, mut v: Value, accelerated: &Value) -> Result<(), &'static str> {
        self.remaining = self
            .remaining
            .checked_sub(
                v["pieces"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or("control_count")?,
            )
            .ok_or("control_extra")?;
        self.verified = self
            .verified
            .checked_add(v["count"].as_u64().ok_or("control_count")?)
            .ok_or("control_extra")?;
        self.ms = self
            .ms
            .saturating_add(v["ms"].as_u64().ok_or("control_time")?);
        if self.remaining == 0 {
            for key in [
                "a",
                "a_hash",
                "live_a",
                "mmr_size",
                "output_set",
                "output_root",
                "output_pmmr_root",
                "bitmap_root",
                "range_proof_root",
            ] {
                if v[key].is_null() || v[key] != accelerated[key] {
                    return Err("control_mismatch");
                }
            }
            if Some(self.verified) != v["live_a"].as_u64() {
                return Err("control_gap");
            }
            v["stage"] = json!("verified");
            v["pieces"] = json!(self.expected);
            v["count"] = json!(self.verified);
            v["ms"] = json!(self.ms);
            v["elapsed_ms"] = json!(self.started.elapsed().as_millis());
            self.report = Some(v);
        }
        Ok(())
    }
    pub(super) fn report(&self) -> Value {
        self.report.clone().unwrap_or_else(||json!({"stage":"checking","remaining":self.remaining,"count":self.verified,"ms":self.ms}))
    }
}

pub(super) fn verify_segment(
    s: &State,
    bitmap: &Bitmap,
    segment: Proofs,
) -> Result<usize, &'static str> {
    let (lo, hi) = segment.id().segment_pos_range(s.header.output_mmr_size);
    let left = s.unspent.partition_point(|(p, _)| *p < lo);
    let right = s.unspent.partition_point(|(p, _)| *p <= hi);
    let expected = s.unspent.get(left..right).ok_or("control_bounds")?;
    let proofs = rangeproofs_of(segment, &s.header, bitmap).map_err(|_| "control_proof")?;
    if proofs.len() != expected.len() {
        return Err("control_count");
    }
    let mut facts = Vec::with_capacity(expected.len());
    for ((pos, out), (actual, proof)) in expected.iter().zip(proofs) {
        if *pos != actual || proof.plen != SINGLE_BULLET_PROOF_SIZE {
            return Err("control_position");
        }
        facts.push(OutputFact {
            pos: *pos,
            commit: out.commit.0,
            coinbase: out.features == OutputFeatures::Coinbase,
            proof: proof
                .proof
                .get(..proof.plen)
                .ok_or("control_length")?
                .to_vec(),
        });
    }
    if !native::verify(&facts) {
        return Err("control_native");
    }
    Ok(facts.len())
}
