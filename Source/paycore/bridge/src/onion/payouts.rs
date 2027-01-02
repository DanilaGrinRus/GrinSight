//! Payouts of a mining pool taken with nobody at the screen (ADR-068).
//!
//! A pool pays at any hour, and its request waits only as long as its
//! connection. While the owner has this on, a payment through Tor that is
//! large enough is answered at once. Who sent it is not known and cannot
//! be: it is taken from anybody.
//!
//! Nothing is written. The reply is made without a record, so requests that
//! are never paid leave no trace and take no place, and the money is found
//! by the scan. The permission itself lives in memory only: it ends with the
//! session, and no older copy of the profile can bring it back.
use super::{rpc_err, rpc_ok};
use crate::{hex, AutoReplyBudget, Bridge, Fail, PAYOUT_MIN_THRESHOLD};
use fly_paycore_store::{Dir, Guard};
use fly_paycore_wallet::{CoreError, SlateSummary};
use grin_keychain::Keychain;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Numbers of the payments answered here that are remembered, so that one
/// sent again is not offered to the owner or to an order of the till.
const MAX_ANSWERED: usize = 256;
const BUSY: &str = "the wallet is busy, try again later";
const HANDLED: &str = "this payment was already handled";
const NOT_TAKEN: &str = "the wallet could not take this payment";

/// What the owner lets the wallet take with nobody at the screen. One of them
/// at most: a payment for an order must never be taken for a payout.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Leave {
    #[default]
    Nothing,
    /// Payouts, from this sum.
    Payouts(u64),
    /// Payments of exactly the sum of an open order; the till accepts them.
    Till,
}

/// The owner's permission and what was answered under it, of one session.
#[derive(Default)]
pub(super) struct Payouts {
    leave: Leave,
    /// Apart from that of the contacts: strangers must not use theirs up.
    budget: AutoReplyBudget,
    answered: VecDeque<[u8; 16]>,
    /// Raised by the host when the window is locked. It holds at once, also
    /// while the wallet is too busy to be told that all this has ended.
    held: Option<Arc<AtomicBool>>,
}

impl Payouts {
    fn remember(&mut self, id: [u8; 16]) {
        if self.answered.contains(&id) {
            return;
        }
        if self.answered.len() >= MAX_ANSWERED {
            self.answered.pop_front();
        }
        self.answered.push_back(id);
    }
}

type Decided = (Option<String>, Value);

fn refused(rpc: &Value, words: &'static str) -> Decided {
    (Some(rpc_err(rpc, words)), json!({ "kind": "dropped", "reason": words }))
}

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    /// While this is raised, nothing is taken with nobody at the screen.
    pub fn set_payouts_hold(&mut self, held: Arc<AtomicBool>) {
        self.onion.payouts.held = Some(held);
    }

    /// Switch payouts on with the smallest sum to take. The host asks for the
    /// password before it does.
    pub(crate) fn set_payouts(&mut self, least: u64) -> Result<(), Fail> {
        self.core.require_money()?;
        if least < PAYOUT_MIN_THRESHOLD {
            return Err(CoreError::Refused("the smallest payout is below 1 GRIN").into());
        }
        if self.onion.expected.is_none() {
            return Err(CoreError::Refused("the orders of the till cannot be read").into());
        }
        if !self.ports.chain.rangeproofs_authenticated() {
            return Err(CoreError::Refused("unattended receive needs authenticated range proofs").into());
        }
        self.onion.payouts.leave = Leave::Payouts(least);
        Ok(())
    }

    /// Let the till accept payments of its open orders by itself. Payouts end.
    pub(crate) fn set_till_leave(&mut self) -> Result<(), Fail> {
        self.core.require_money()?;
        if self.onion.expected.is_none() {
            return Err(CoreError::Refused("the orders of the till cannot be read").into());
        }
        self.onion.payouts.leave = Leave::Till;
        Ok(())
    }

    /// Whether the owner lets payments be taken with nobody at the screen.
    pub(crate) fn takes_by_itself(&self) -> bool {
        self.onion.payouts.leave != Leave::Nothing
    }

    /// Whether an exchange was asked to pay to this address and has not yet.
    pub(crate) fn expects_withdrawal(&self) -> bool {
        !self.onion.withdrawals.is_empty()
    }

    /// End what is on, or only the one that is named.
    pub(crate) fn end_leave(&mut self, only: Option<bool>) {
        let of_till = self.onion.payouts.leave == Leave::Till;
        if only.is_none_or(|till| till == of_till) {
            self.onion.payouts.leave = Leave::Nothing;
        }
    }

    /// Whether the till may accept a payment by itself now. The wallet has to
    /// stand at the tip itself: the till counts the blocks read after it.
    pub fn till_may_accept(&self) -> bool {
        self.onion.payouts.leave == Leave::Till && self.payouts_permitted() && self.require_signing_tip().is_ok()
    }

    /// The same for a withdrawal the owner ordered from an exchange: the wallet
    /// stands at a verified tip, and the owner has not locked it.
    pub fn withdrawal_may_accept(&self) -> bool {
        self.payouts_permitted() && self.require_signing_tip().is_ok()
    }

    /// The payments that wait for a word: the number of the request, of the
    /// payment, and its sum.
    pub fn onion_waiting(&self) -> impl Iterator<Item = (u64, [u8; 16], u64)> + '_ {
        self.onion.asks.iter().map(|ask| (ask.id, ask.slate_id, ask.amount))
    }

    pub(crate) fn payouts_told(&self) -> Value {
        match self.onion.payouts.leave {
            Leave::Nothing => json!({ "on": false }),
            Leave::Payouts(least) => json!({ "on": true, "min_amount": least.to_string(), "ready": self.payouts_permitted() }),
            Leave::Till => json!({ "on": false, "till": true, "ready": self.till_may_accept() }),
        }
    }

    fn payouts_permitted(&self) -> bool {
        if self.onion.payouts.held.as_ref().is_some_and(|held| held.load(Ordering::SeqCst)) {
            return false;
        }
        if self.core.money_locked() { return false; }
        // Without a position of its own the wallet could miss the block with
        // the money, and no record would say that there was any.
        self.core.tip().is_some() && self.ports.chain.payout_receive_allowed() && self.ports.chain.rangeproofs_authenticated()
    }

    /// What becomes of a payment by itself. `None`: the owner decides, as
    /// without this. The order of the steps is that of ADR-068.
    pub(super) fn payout_request(&mut self, id: u64, rpc: &Value, slate: &[u8], summary: &SlateSummary) -> Option<Decided> {
        let least = match self.onion.payouts.leave {
            Leave::Nothing => return None,
            Leave::Payouts(least) => Some(least),
            Leave::Till => None,
        };
        match self.core.standing_reply(slate, self.ports.clock.confirmed_time()) {
            Ok(None) => {}
            // the very same bytes again: no new signature
            Ok(Some(reply)) => return Some(match serde_json::from_slice(&reply) {
                Ok(reply) => (Some(rpc_ok(rpc, reply)), json!({ "kind": "reply_repeated", "via": "tor", "slate_id": hex(&summary.id) })),
                Err(_) => refused(rpc, NOT_TAKEN),
            }),
            // a lost reply is given again; all else is for the till or the owner
            _ if least.is_none() => return None,
            Err(CoreError::Conflict) => return Some(refused(rpc, HANDLED)),
            Err(_) => return Some(refused(rpc, NOT_TAKEN)),
        }
        let least = least?;
        let again = self.onion.payouts.answered.contains(&summary.id);
        // a payment of the sum of an open order belongs to the till
        let of_an_order = self.onion.withdrawals.contains(&summary.amount)
            || self.onion.expected.as_ref().is_none_or(|sums| sums.contains(&summary.amount));
        if summary.amount < least || of_an_order {
            return again.then(|| refused(rpc, HANDLED));
        }
        if !self.payouts_permitted() {
            return again.then(|| refused(rpc, BUSY));
        }
        if !self.onion.port.as_mut().is_some_and(|port| port.awaiting(id)) {
            return Some((None, json!({ "kind": "dropped", "reason": "the sender no longer waits" })));
        }
        // Over the budget the sender hears "busy". It never becomes a
        // question to the owner: a flood would then fill the places there.
        if !self.onion.payouts.budget.take(self.ports.local.now()) {
            return Some(refused(rpc, BUSY));
        }
        let Ok((reply, output)) = self.core.receive_payout(slate, least) else {
            return Some(refused(rpc, NOT_TAKEN));
        };
        // Nothing has left yet: a reply made while the chain changed its
        // verdict is thrown away.
        if !self.payouts_permitted() {
            return Some(refused(rpc, BUSY));
        }
        let Ok(reply) = serde_json::from_slice::<Value>(&reply) else {
            return Some(refused(rpc, NOT_TAKEN));
        };
        self.onion.payouts.remember(summary.id);
        self.tor_answered = Some(self.ports.local.now());
        Some((Some(rpc_ok(rpc, reply)), json!({
            "kind": "payout_answered",
            "via": "tor",
            "slate_id": hex(&summary.id),
            "amount": summary.amount.to_string(),
            "output": hex(&output),
        })))
    }
}
