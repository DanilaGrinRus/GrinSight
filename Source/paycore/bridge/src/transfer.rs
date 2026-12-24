//! Host-only profile transfer. This is deliberately not a JSON-RPC method.
use super::{Bridge, Dir, Guard, Keychain};
use fly_paycore_wallet::transfer::WalletSnapshot;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    /// Read a consistent archive from an already unlocked core, without network I/O.
    pub fn transfer_snapshot(&self) -> Result<WalletSnapshot, String> {
        let current = self.history_is_current(self.wallet_basis().state);
        self.core.transfer_snapshot(
            |op| {
                if !current {
                    return None;
                }
                self.kernel_history
                    .evidence(op)
                    .map(|e| (e.height, e.exact))
            },
            self.approvals.iter().map(|approval| approval.id),
        )
    }

    /// Tell the core which payments the verified history shows as mined. Only
    /// while that history is current, as the window shows them confirmed.
    pub(crate) fn explain_mined_payments(&mut self) {
        let known = self.kernel_history.proved().next().is_some()
            && self.history_is_current(self.wallet_basis().state);
        let ops: Vec<_> = if known { self.kernel_history.proved().collect() } else { Vec::new() };
        self.core.set_mined_in_history(ops);
        // Holds until a rollback or a new anchor clears it, not only at the
        // tip: each new block would else stop new payments for a moment.
        self.core.set_history_checked(self.kernel_history.checked());
    }

    pub(crate) fn history_is_current(&self, state: fly_paycore_wallet::ChainState) -> bool {
        self.at_tip
            && state == fly_paycore_wallet::ChainState::AtTip
            && self
                .core
                .old_search()
                .is_none_or(|search| search.next.is_none())
    }
}
