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

    pub(crate) fn history_is_current(&self, state: fly_paycore_wallet::ChainState) -> bool {
        self.at_tip
            && state == fly_paycore_wallet::ChainState::AtTip
            && self
                .core
                .old_search()
                .is_none_or(|search| search.next.is_none())
    }
}
