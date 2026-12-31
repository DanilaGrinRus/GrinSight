use fly_paycore_store::{Dir, Guard};
use fly_paycore_wallet::{Core, CoreError, Finalized, OpId};
use grin_keychain::Keychain;

/// These tests drive a local fixture chain synchronously. Its applied tip
/// also stands for the live selection unless the test supplies another one.
/// The reply is held first and then signed, as in the product.
pub trait FixtureSigning {
    fn send_finalize(&mut self, op: &OpId, s2: &[u8]) -> Result<Finalized, CoreError>;
}

impl<D: Dir, G: Guard, K: Keychain> FixtureSigning for Core<D, G, K> {
    fn send_finalize(&mut self, op: &OpId, s2: &[u8]) -> Result<Finalized, CoreError> {
        let deferred = self.send_waiting_for_chain(op);
        self.send_hold_reply(op, s2)?;
        self.send_finalize_held_if_current(op, self.tip(), || !deferred)
    }
}
