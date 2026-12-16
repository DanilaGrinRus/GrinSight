//! `Bridge::dispatch`, the chain the wallet follows and the search for old outputs.
//! Bodies of the arms of the one `match`, which itself stays in dispatch.rs; moved unchanged (0.5.4A).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    // what the core's decisions are made against, asked now
    pub(super) fn rpc_wallet_chain_status(&mut self) -> Result<Value, Fail> {
        let basis = self.wallet_basis();
        let balance = self.balance_json(&basis);
        let signing_wait = basis.signing_wait().or_else(|| {
            self.core.old_search().is_some_and(|search| search.next.is_some())
                .then_some(ports::SigningWait::Recovery)
        });
        // The display takes selection, time and confirmation policy from
        // the same chain reply. A selected tip without valid time cannot
        // certify the wallet, even if the provider reports it at the tip.
        Ok(json!({
            "balance": balance,
            "verified_cursor": basis.signing_tip(),
            "state": match basis.state {
                fly_paycore_wallet::ChainState::AtTip if basis.confirmed_time.is_none() => "behind",
                fly_paycore_wallet::ChainState::AtTip => "at_tip",
                fly_paycore_wallet::ChainState::Behind => "behind",
                fly_paycore_wallet::ChainState::Unknown => "unknown",
            },
            "selected_height": basis.confirmed_time.and(basis.selected).map(|(height, _)| height),
            "confirmed_time": basis.confirmed_time,
            "k_conf": basis.k_conf,
            "tip_height": self.core.tip_height(),
            "signing_wait": signing_wait.map(ports::SigningWait::code),
        }))
    }

    pub(super) fn rpc_chain_status(&mut self) -> Result<Value, Fail> {
        Ok(json!({
            "state": match self.ports.chain.chain_state() {
                fly_paycore_wallet::ChainState::AtTip => "at_tip",
                fly_paycore_wallet::ChainState::Behind => "behind",
                fly_paycore_wallet::ChainState::Unknown => "unknown",
            },
            "k_conf": self.ports.chain.k_conf(),
            "rangeproofs_authenticated": self.ports.chain.rangeproofs_authenticated(),
            "selected_height": self.ports.chain.selected_tip().map(|(height, _)| height),
            "confirmed_time": self.ports.clock.confirmed_time(),
            "tip_height": self.core.tip_height(),
        }))
    }

    // K188: a starting point made by the chain layer from the chain
    // it verified; the reason there is none is the layer's own
    pub(super) fn rpc_chain_point(&mut self) -> Result<Value, Fail> {
        let feed = self.feed.as_mut().ok_or_else(no_chain)?;
        match feed.point().map(String::from_utf8) {
            Ok(Ok(point)) if !point.is_empty() => Ok(json!({ "point": point })),
            Ok(_) => Err(fail(-32033, "no_point", "the starting point made is not text")),
            Err(why) => Err(fail(-32033, "no_point", &why)),
        }
    }

    pub(super) fn rpc_chain_checkpoint_control(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let request = p.0.get("request").filter(|v| v.is_object()).ok_or_else(|| bad_params("request"))?;
        if request.get("action").and_then(Value::as_str) == Some("tx_observation") {
            let feed = self.feed.as_mut().ok_or_else(no_chain)?;
            return tx_observation::read(request, |line| feed.checkpoint_control(line));
        }
        if request.get("action").and_then(Value::as_str) == Some("old_search_committed") {
            return Err(bad_params("reserved for the wallet journal"));
        }
        // Only the wallet journal can say that old-output recovery is
        // complete. Ignore caller-supplied cursors, including on restart.
        let status;
        let request = if request.get("action").and_then(Value::as_str) == Some("status") {
            let finished = self.core.old_search().is_none_or(|search| search.next.is_none());
            let mut report = json!({"action":"status","wallet_ready_at":self.core.tip().filter(|_| finished)});
            if request.get("peer_addresses") == Some(&Value::Bool(true)) {
                report["peer_addresses"] = Value::Bool(true);
            }
            status = report;
            &status
        } else { request };
        let feed = self.feed.as_mut().ok_or_else(no_chain)?;
        let receipt = feed.checkpoint_control(&request.to_string()).map_err(|why| fail(-32033, "checkpoint_refused", &why))?;
        serde_json::from_str(&receipt).map_err(|_| fail(-32033, "checkpoint_refused", "invalid chain receipt"))
    }

    pub(super) fn rpc_chain_bootstrap_genesis(&mut self) -> Result<Value, Fail> {
        let feed = self.feed.as_mut().ok_or_else(no_chain)?;
        feed.schedule_genesis().map_err(|why| fail(-32033, "bootstrap_refused", &why))?;
        Ok(json!({ "scheduled": true }))
    }

    // the search for outputs older than the wallet's blocks
    pub(super) fn rpc_search_start(&mut self) -> Result<Value, Fail> {
        self.core.old_search_start()?;
        Ok(self.search_json())
    }

    // Where the time of following the chain went since the profile
    // was opened: a measurement for whoever tunes the program, with
    // nothing of the wallet's contents in it. Milliseconds.
    pub(super) fn rpc_chain_timing(&mut self) -> Result<Value, Fail> {
        let ms = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        let wallet = self.core.timing();
        Ok(json!({
            "rounds": self.asked.rounds,
            "blocks": { "asked": self.asked.steps, "ask_ms": ms(self.asked.steps_took) },
            "pieces": { "read": self.asked.pieces, "not_ready": self.asked.not_ready, "ask_ms": ms(self.asked.pieces_took) },
            "wallet": {
                "events": wallet.events,
                "keys_ms": ms(wallet.keys),
                "check_ms": ms(wallet.check),
                "write_ms": ms(wallet.write),
                "apply_ms": ms(wallet.apply),
            },
        }))
    }
}
