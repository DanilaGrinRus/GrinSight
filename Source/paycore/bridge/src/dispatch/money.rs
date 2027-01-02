//! `Bridge::dispatch`, the key to the coins: putting it away and taking it
//! back while letters, notices and the board go on (ADR-098).

use super::*;
use std::sync::{Arc, Mutex};

/// Where the host lays the key down for the wallet to take. It never travels
/// in a request: the request only says that it is there.
pub type KeySlot<K> = Arc<Mutex<Option<Box<K>>>>;

/// What signs. Reading a slate is not here: a plain one needs no key, and one
/// that was encrypted for the address is refused where it is read. Refused at the door while the money is locked, so that the window hears
/// this and not "the chain is not ready".
fn needs_money(method: &str) -> bool {
    matches!(
        method,
        "paycore.outputs.collect"
            | "paycore.invoice.return"
            | "paycore.send.prepare"
            | "paycore.send.finalize"
            | "paycore.send.hold_reply"
            | "paycore.send.finalize_held"
            | "paycore.onion.send"
            | "paycore.onion.accept"
            | "paycore.receive.draft"
            | "paycore.request.issue"
            | "paycore.request.pay"
            | "paycore.request.receive"
            | "paycore.invoice.issue"
            | "paycore.invoice.finalize"
            | "paycore.invoice.pay"
    )
}

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    /// Take the key from here when the host says that the owner gave the
    /// password. Without a slot the money, once locked, stays locked.
    pub fn set_money_keys(&mut self, slot: KeySlot<K>) {
        self.money_keys = Some(slot);
    }

    /// While this is raised, an offer of an exchange is under way that the
    /// wallet has to read and answer: the money is not locked over it.
    pub fn set_offer_expected(&mut self, expected: bool) {
        self.offer_expected = expected;
    }

    pub(super) fn may_call(&self, method: &str) -> Result<(), CoreError> {
        if needs_money(method) { self.core.require_money() } else { Ok(()) }
    }

    /// What the window has to know before it offers to lock.
    pub(super) fn rpc_money_status(&self) -> Result<Value, Fail> {
        let (sends, invoices) = self.core.money_under_way();
        Ok(json!({
            "locked": self.core.money_locked(),
            "sends_under_way": sends.iter().map(|op| hex(op)).collect::<Vec<_>>(),
            "invoices_under_way": invoices.iter().map(|id| hex(id)).collect::<Vec<_>>(),
            // An exchange was asked to pay to the address and may do so any moment.
            "withdrawal_expected": self.expects_withdrawal() || self.offer_expected,
            // A payment was just accepted through Tor; for some seconds more.
            "reply_travels": self.tor_reply_travels(),
            "taken_by_itself": self.takes_by_itself(),
        }))
    }

    /// Lock. With `give_up` the payments under way are cancelled first and
    /// their reserve comes back; the owner was asked. Without it they are a
    /// reason to refuse.
    pub(super) fn rpc_money_lock(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let give_up = p.flag("give_up")?;
        if self.takes_by_itself() {
            // The till and the payouts sign with nobody at the screen.
            return Err(CoreError::Refused("payments are taken by themselves").into());
        }
        if self.core.money_locked() {
            // Said again, it must not end a Tor that others are using.
            return self.rpc_money_status();
        }
        if !give_up && self.tor_reply_travels() {
            return Err(CoreError::Refused("a reply is on its way through Tor").into());
        }
        if !give_up && (self.expects_withdrawal() || self.offer_expected) {
            return Err(CoreError::Refused("a withdrawal is on its way").into());
        }
        if give_up {
            let (sends, invoices) = self.core.money_under_way();
            if sends.iter().any(|op| self.core.send_waiting_for_chain(op)) {
                // Before anything is cancelled: it would be refused at the end.
                return Err(CoreError::Refused(fly_paycore_wallet::PAYMENT_UNDER_WAY).into());
            }
            for (name, id) in sends.iter().map(|op| ("op", op)).chain(invoices.iter().map(|id| ("slate_id", id))) {
                let mut named = Map::new();
                named.insert(name.into(), hex(id).into());
                let named = Params(&named);
                if name == "op" { self.rpc_send_cancel(&named)? } else { self.rpc_receive_abandon(&named)? };
            }
        }
        self.core.money_lock()?;
        self.forget_address_key();
        // Until the key is back no block is read: what is shown is of this moment.
        self.at_tip = false;
        self.missed_blocks = true;
        // What was refused until now was offered again and again: once more.
        self.forget_refusals();
        self.rpc_money_status()
    }

    fn forget_refusals(&mut self) {
        self.posted.retain(|_, (_, outcome)| *outcome != Broadcast::Rejected);
        self.posted_invoices.retain(|_, (_, outcome)| *outcome != Broadcast::Rejected);
    }

    fn tor_reply_travels(&self) -> bool {
        self.tor_answered.is_some_and(|at| self.ports.local.since(at) < TOR_REPLY_TRAVELS)
    }

    /// Take the key the host has laid down. The blocks missed meanwhile are
    /// read by the following rounds, as after opening the wallet.
    pub(super) fn rpc_money_unlock(&mut self) -> Result<Value, Fail> {
        let key = self.money_keys.as_ref()
            .and_then(|slot| slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take())
            .ok_or_else(|| Fail::from(CoreError::MoneyLocked))?;
        let was_locked = self.core.money_locked();
        self.core.money_unlock(key)?;
        self.held_back.clear();
        // A refusal heard meanwhile is asked for again once the blocks are read.
        self.forget_refusals();
        if was_locked {
            self.bring_address_key_back();
        }
        self.rpc_money_status()
    }
}
