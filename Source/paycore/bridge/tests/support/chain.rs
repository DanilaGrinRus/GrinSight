//! The toy chain shared by bridge.rs, delivery.rs and onion.rs. Each of them
//! has its own `Wallet`; `Wallet::apply` hands it a block and then moves the
//! tip its chain view shows.
#![allow(dead_code)] // each test binary uses its own part of this module

use super::{Checked, TestResult, Wallet};
use fly_paycore_keys::path::KeyPath;
use fly_paycore_wallet::Advance;
use grin_core::core::transaction::{CommitWrapper, Transaction, Weighting};
use grin_core::libtx::proof::{self, ProofBuilder};
use grin_core::ser;
use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};

pub(super) fn kc(seed: u8) -> TestResult<ExtKeychain> {
    Ok(ExtKeychain::from_seed(&[seed; 32], true).checked()?)
}

/// A toy chain that tells every wallet the same facts.
pub(super) struct Chain {
    pub(super) height: u64,
    pub(super) pos: u64,
}
impl Chain {
    pub(super) fn tip(&self) -> (u64, [u8; 32]) {
        (self.height, [self.height.to_le_bytes().first().copied().unwrap_or_default(); 32])
    }
    pub(super) fn push(&mut self, mut a: Advance, wallets: &mut [&mut Wallet]) -> TestResult {
        self.height = self.height.checked_add(1).checked()?;
        (a.height, a.hash) = self.tip();
        for w in wallets.iter_mut() {
            w.apply(&a)?;
        }
        Ok(())
    }
    pub(super) fn fund(&mut self, seed: u8, values: &[u64], wallets: &mut [&mut Wallet]) -> TestResult {
        let k = kc(seed)?;
        let builder = ProofBuilder::new(&k);
        let mut a = Advance::default();
        for (n, v) in values.iter().enumerate() {
            let key = KeyPath::Legacy {
                account: 0,
                index: u32::try_from(n).checked()?,
            }
            .to_identifier();
            let commit = k.commit(*v, &key, SwitchCommitmentType::Regular).checked()?;
            let rp = proof::create(&k, &builder, *v, &key, SwitchCommitmentType::Regular, commit, None).checked()?;
            self.pos = self.pos.checked_add(1).checked()?;
            a.outputs.push((commit, rp, self.pos, false));
        }
        self.push(a, wallets)
    }
    pub(super) fn mine(&mut self, tx: &[u8], wallets: &mut [&mut Wallet]) -> TestResult {
        let tx: Transaction = ser::deserialize(
            &mut &tx[..],
            ser::ProtocolVersion::local(),
            ser::DeserializationMode::default(),
        )
        .checked()?;
        tx.validate(Weighting::AsTransaction).checked()?;
        let mut a = Advance::default();
        for o in tx.outputs() {
            self.pos = self.pos.checked_add(1).checked()?;
            a.outputs.push((o.commitment(), o.proof, self.pos, false));
        }
        let ins: Vec<CommitWrapper> = tx.inputs().into();
        a.inputs = ins.iter().map(|c| c.commitment()).collect();
        a.kernels = tx.kernels().iter().map(|k| k.excess).collect();
        self.push(a, wallets)
    }
    pub(super) fn empty(&mut self, n: u64, wallets: &mut [&mut Wallet]) -> TestResult {
        for _ in 0..n {
            self.push(Advance::default(), wallets)?;
        }
        Ok(())
    }
}
