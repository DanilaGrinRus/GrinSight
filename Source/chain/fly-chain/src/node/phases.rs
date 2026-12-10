use super::View;
use serde_json::{json, Value};
use std::time::Instant;

/// First arrival at each milestone in this chain-process generation. These
/// historical measurements never certify the current state of the wallet.
pub(super) struct Phases {
    start: Instant,
    first_peer: Option<Value>,
    headers: Option<Value>,
    state: Option<Value>,
    blocks: Option<Value>,
    quorum: Option<Value>,
    wallet: Option<Value>,
}

impl Phases {
    pub(super) fn new(start: Instant) -> Self {
        Self {
            start,
            first_peer: None,
            headers: None,
            state: None,
            blocks: None,
            quorum: None,
            wallet: None,
        }
    }

    fn record(slot: &mut Option<Value>, reached: bool, start: Instant, peers: usize, bytes: u64) {
        if reached && slot.is_none() {
            *slot = Some(
                json!({"elapsed_ms":u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
                "p2p_payload_bytes":bytes,"peers":peers}),
            );
        }
    }

    pub(super) fn observe(&mut self, view: &View, bytes: u64) {
        let start = self.start;
        let n = view.peers;
        Self::record(&mut self.first_peer, n > 0, start, n, bytes);
        Self::record(&mut self.headers, view.caught_up, start, n, bytes);
        Self::record(
            &mut self.state,
            view.blocks.is_some() || view.state.as_ref().is_some_and(|s| s.complete),
            start,
            n,
            bytes,
        );
        Self::record(
            &mut self.blocks,
            view.blocks.as_ref().is_some_and(|b| b.at_tip),
            start,
            n,
            bytes,
        );
        Self::record(&mut self.quorum, view.selection().0, start, n, bytes);
    }

    pub(super) fn waiting_for_wallet(&self) -> bool {
        self.wallet.is_none()
    }

    pub(super) fn complete(&self) -> bool {
        self.first_peer.is_some() && self.headers.is_some() && self.state.is_some()
            && self.blocks.is_some() && self.quorum.is_some() && self.wallet.is_some()
    }

    pub(super) fn wallet_ready(&mut self, peers: usize, bytes: u64) {
        Self::record(&mut self.wallet, true, self.start, peers, bytes);
    }

    pub(super) fn report(&self) -> Value {
        // 0.5.3: how long this run has gone on, so the window can count the
        // time to a step not reached yet
        json!({"peer":self.first_peer,"headers":self.headers,"state":self.state,"blocks":self.blocks,
            "quorum":self.quorum,"wallet":self.wallet,
            "now_ms":u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_samples_keep_the_first_observation_including_zero_network_bytes() {
        let mut phases = Phases::new(Instant::now());
        let mut view = View::default();
        phases.observe(&view, 0);
        assert!(phases.report().get("peer").is_some_and(Value::is_null));
        view.peers = 2;
        view.caught_up = true;
        phases.observe(&view, 0);
        let first = phases.report();
        view.peers = 1;
        phases.observe(&view, 1240);
        phases.wallet_ready(1, 1240);
        let report = phases.report();
        assert_eq!(first.get("peer"), report.get("peer"));
        assert_eq!(
            report.pointer("/headers/p2p_payload_bytes"),
            Some(&json!(0))
        );
        assert_eq!(report.pointer("/wallet/peers"), Some(&json!(1)));
        assert_eq!(
            report.pointer("/wallet/p2p_payload_bytes"),
            Some(&json!(1240))
        );
        assert!(report.get("quorum").is_some_and(Value::is_null));
        assert!(report.get("now_ms").and_then(Value::as_u64).is_some());
    }
}
