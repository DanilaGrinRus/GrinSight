use fly_paycore_store::{Dir, Guard};
use fly_paycore_wallet::{Core, CoreError, Finalized, OpId};
use grin_keychain::Keychain;

/// These tests drive a local fixture chain synchronously. Its applied tip
/// also stands for the live selection unless the test supplies another one.
pub trait FixtureSigning {
    fn send_finalize(&mut self, op: &OpId, s2: &[u8]) -> Result<Finalized, CoreError>;
}

impl<D: Dir, G: Guard, K: Keychain> FixtureSigning for Core<D, G, K> {
    fn send_finalize(&mut self, op: &OpId, s2: &[u8]) -> Result<Finalized, CoreError> {
        let deferred = self.send_waiting_for_chain(op);
        self.send_finalize_if_current(op, s2, self.tip(), || !deferred)
    }
}
