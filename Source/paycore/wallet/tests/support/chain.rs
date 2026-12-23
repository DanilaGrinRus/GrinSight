//! The wallets and the toy chain shared by core.rs, golden.rs and
//! standard.rs. golden.rs writes its reference journals through this code:
//! the paths, positions, hashes and their order are part of those files.
#![allow(dead_code)] // each test binary uses its own part of this module

use super::{Checked, TestResult};
use fly_paycore_keys::path::KeyPath;
use fly_paycore_store::sim::{Sim, SimDir, SimGuard};
use fly_paycore_store::{Identity, RootKey};
use fly_paycore_wallet::{Advance, Core, OpenReport};
use grin_core::core::transaction::{CommitWrapper, Transaction, Weighting};
use grin_core::global::{self, ChainTypes};
use grin_core::libtx::proof::{self, ProofBuilder};
use grin_core::ser;
use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};
use grin_util::secp::pedersen::Commitment;

pub type C = Core<SimDir, SimGuard, ExtKeychain>;

pub const MATURITY: u64 = 3;

pub fn net() {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
}
pub fn id() -> Identity {
    Identity {
        network: 2,
        genesis: [7; 32],
        instance: [9; 16],
    }
}
pub fn root() -> RootKey {
    RootKey::new([0x42; 32])
}
pub fn kc(seed: u8) -> TestResult<ExtKeychain> {
    Ok(ExtKeychain::from_seed(&[seed; 32], true).checked()?)
}
pub fn create(sim: &Sim, seed: u8) -> TestResult<C> {
    Ok(Core::create(sim.dir(), sim.guard(), &root(), id(), kc(seed)?, 0, MATURITY).checked()?)
}
pub fn open(sim: &Sim, seed: u8) -> TestResult<(C, OpenReport)> {
    Ok(Core::open(sim.dir(), sim.guard(), &root(), id(), kc(seed)?, MATURITY).checked()?)
}

pub fn fixture_hash(height: u64) -> [u8; 32] {
    let [low, high, ..] = height.to_le_bytes();
    let mut result = [low; 32];
    let [_, second, ..] = &mut result;
    *second = high;
    result
}

pub fn parse(tx: &[u8]) -> TestResult<Transaction> {
    let tx: Transaction = ser::deserialize(
        &mut &tx[..],
        ser::ProtocolVersion::local(),
        ser::DeserializationMode::default(),
    )
    .checked()?;
    tx.validate(Weighting::AsTransaction).checked()?;
    Ok(tx)
}

/// A toy chain: only what the wallets need to be told.
pub struct Chain {
    pub height: u64,
    pub pos: u64,
    /// The counter behind the paths of funded outputs.
    pub legacy: u32,
}
impl Chain {
    pub fn new() -> Chain {
        Chain {
            height: 0,
            pos: 0,
            legacy: 0,
        }
    }
    pub fn block(&mut self, a: &mut Advance) -> TestResult {
        self.height = self.height.checked_add(1).checked()?;
        a.height = self.height;
        a.hash = fixture_hash(self.height);
        Ok(())
    }
    /// Give `seed` plain outputs of the given values on old-style paths.
    pub fn fund(&mut self, wallets: &mut [&mut C], seed: u8, values: &[u64]) -> TestResult<Vec<Commitment>> {
        let mut keys = vec![];
        for _ in values {
            keys.push(KeyPath::Legacy {
                account: 0,
                index: self.legacy,
            });
            self.legacy = self.legacy.checked_add(1).checked()?;
        }
        self.fund_on(wallets, seed, values, &keys)
    }
    /// Outputs for `seed` on the given paths (a standard index: the same
    /// words used in grin-wallet or on another device).
    pub fn fund_on(
        &mut self,
        wallets: &mut [&mut C],
        seed: u8,
        values: &[u64],
        keys: &[KeyPath],
    ) -> TestResult<Vec<Commitment>> {
        let k = kc(seed)?;
        let b = ProofBuilder::new(&k);
        let mut a = Advance::default();
        let mut commits = vec![];
        for (v, path) in values.iter().zip(keys) {
            let key = path.to_identifier();
            let commit = k.commit(*v, &key, SwitchCommitmentType::Regular).checked()?;
            let rp = proof::create(&k, &b, *v, &key, SwitchCommitmentType::Regular, commit, None).checked()?;
            self.pos = self.pos.checked_add(1).checked()?;
            a.outputs.push((commit, rp, self.pos, false));
            commits.push(commit);
        }
        self.block(&mut a)?;
        for w in wallets.iter_mut() {
            w.chain_advance(&a).checked()?;
        }
        Ok(commits)
    }
    pub fn advance_of(&mut self, tx: &[u8]) -> TestResult<Advance> {
        let tx = parse(tx)?;
        let mut a = Advance::default();
        for o in tx.outputs() {
            self.pos = self.pos.checked_add(1).checked()?;
            a.outputs.push((o.commitment(), o.proof, self.pos, false));
        }
        let ins: Vec<CommitWrapper> = tx.inputs().into();
        a.inputs = ins.iter().map(|c| c.commitment()).collect();
        a.kernels = tx.kernels().iter().map(|k| k.excess).collect();
        self.block(&mut a)?;
        Ok(a)
    }
    pub fn mine(&mut self, wallets: &mut [&mut C], tx: &[u8]) -> TestResult {
        let a = self.advance_of(tx)?;
        for w in wallets.iter_mut() {
            w.chain_advance(&a).checked()?;
        }
        Ok(())
    }
    pub fn empty(&mut self, wallets: &mut [&mut C], n: u64) -> TestResult {
        for _ in 0..n {
            let mut a = Advance::default();
            self.block(&mut a)?;
            for w in wallets.iter_mut() {
                w.chain_advance(&a).checked()?;
            }
        }
        Ok(())
    }
}
