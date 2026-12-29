//! ADR-075: whoever takes the words of a GrinSight wallet to grin-wallet finds
//! all the money there, in the main account. The scan is the one of
//! `grin_wallet_libwallet` 5.5.1 with its own database, given a node that knows
//! the outputs of a toy chain. Nothing of GrinSight takes part in it but the
//! outputs themselves.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};
#[path = "support/chain.rs"]
mod chain;
#[path = "support/signing.rs"]
mod signing;
use chain::{create, kc, net, parse, Chain, C, MATURITY};
use signing::FixtureSigning;

use fly_paycore_keys::path::KeyPath;
use fly_paycore_store::sim::Sim;
use grin_core::core::transaction::Transaction;
use grin_keychain::{ExtKeychain, Identifier};
use grin_util::secp::key::SecretKey;
use grin_util::secp::pedersen::{Commitment, RangeProof};
use grin_util::{Mutex, ZeroingString};
use grin_wallet_libwallet::{
    scan, Error, NodeClient, NodeVersionInfo, OutputStatus, WalletBackend, WalletInst, WalletLCProvider,
};
use std::collections::HashMap;
use std::sync::Arc;

const GRIN: u64 = 1_000_000_000;

/// A node that knows only these outputs, all unspent.
#[derive(Clone)]
struct Node {
    height: u64,
    outputs: Vec<(Commitment, RangeProof, bool, u64, u64)>,
}

fn no<T>() -> Result<T, Error> {
    Err(Error::GenericError("not asked by a scan".into()))
}

type Listing = (u64, u64, Vec<(Commitment, RangeProof, bool, u64, u64)>);

impl NodeClient for Node {
    fn node_url(&self) -> &str { "" }
    fn set_node_url(&mut self, _: &str) {}
    fn node_api_secret(&self) -> Option<String> { None }
    fn set_node_api_secret(&mut self, _: Option<String>) {}
    fn post_tx(&self, _: &Transaction, _: bool) -> Result<(), Error> { no() }
    fn get_version_info(&mut self) -> Option<NodeVersionInfo> { None }
    fn get_chain_tip(&self) -> Result<(u64, String), Error> { Ok((self.height, String::new())) }
    fn get_kernel(&mut self, _: &Commitment, _: Option<u64>, _: Option<u64>)
        -> Result<Option<(grin_core::core::TxKernel, u64, u64)>, Error> { no() }
    fn get_outputs_from_node(&self, _: Vec<Commitment>) -> Result<HashMap<Commitment, (String, u64, u64)>, Error> { no() }
    fn get_outputs_by_pmmr_index(&self, _: u64, _: Option<u64>, _: u64) -> Result<Listing, Error> {
        let last = self.outputs.len() as u64;
        Ok((last, last, self.outputs.clone()))
    }
    fn height_range_to_pmmr_indices(&self, _: u64, _: Option<u64>) -> Result<(u64, u64), Error> {
        Ok((1, self.outputs.len() as u64))
    }
}

/// The part of grin-wallet around the library: here only the open wallet.
struct Program(WalletBackend<Node, ExtKeychain>);

impl<'a> WalletInst<'a, Program, Node, ExtKeychain> for Program {
    fn lc_provider(&mut self) -> Result<&mut dyn WalletLCProvider<'a, Node, ExtKeychain>, Error> { Ok(self) }
}

impl<'a> WalletLCProvider<'a, Node, ExtKeychain> for Program {
    fn set_top_level_directory(&mut self, _: &str) -> Result<(), Error> { no() }
    fn get_top_level_directory(&self) -> Result<String, Error> { no() }
    fn create_wallet(&mut self, _: Option<&str>, _: Option<ZeroingString>, _: usize, _: ZeroingString, _: bool) -> Result<(), Error> { no() }
    fn open_wallet(&mut self, _: Option<&str>, _: ZeroingString, _: bool, _: bool) -> Result<Option<SecretKey>, Error> { no() }
    fn close_wallet(&mut self, _: Option<&str>) -> Result<(), Error> { no() }
    fn wallet_exists(&self, _: Option<&str>) -> Result<bool, Error> { no() }
    fn get_mnemonic(&self, _: Option<&str>, _: ZeroingString) -> Result<ZeroingString, Error> { no() }
    fn validate_mnemonic(&self, _: ZeroingString) -> Result<(), Error> { no() }
    fn recover_from_mnemonic(&self, _: ZeroingString, _: ZeroingString) -> Result<(), Error> { no() }
    fn change_password(&self, _: Option<&str>, _: ZeroingString, _: ZeroingString) -> Result<(), Error> { no() }
    fn delete_wallet(&self, _: Option<&str>) -> Result<(), Error> { no() }
    fn wallet_inst(&mut self) -> Result<&mut WalletBackend<Node, ExtKeychain>, Error> { Ok(&mut self.0) }
}

/// The folder of one database, gone at the end.
struct Folder(std::path::PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What a new grin-wallet with the words `seed` holds after its scan: every
/// output's account and value, the number of accounts, the next key number.
fn found(seed: u8, node: Node) -> TestResult<(Vec<(Identifier, u64)>, usize, u32)> {
    let dir = Folder(std::env::temp_dir().join(format!("grinsight-scan-{}-{seed}", std::process::id())));
    std::fs::create_dir_all(&dir.0).checked()?;
    let height = node.height;
    let mut backend = WalletBackend::new(dir.0.to_str().checked()?, node).checked()?;
    backend.set_keychain(kc(seed)?, false, false).checked()?;
    let program: Box<dyn WalletInst<'static, Program, Node, ExtKeychain>> = Box::new(Program(backend));
    let program = Arc::new(Mutex::new(program));
    scan(program.clone(), None, false, 1, height, 1, height, None, &None).checked()?;
    let mut held = program.lock();
    let wallet = held.lc_provider().checked()?.wallet_inst().checked()?;
    let outputs = wallet.iter().checked()?.map(|o| {
        assert_eq!(o.status, OutputStatus::Unspent);
        (o.root_key_id, o.value)
    }).collect();
    let accounts = wallet.acct_path_iter().checked()?.count();
    let next = wallet.current_child_index(&WalletBackend::<Node, ExtKeychain>::default_path()).checked()?;
    Ok((outputs, accounts, next))
}

fn outputs_of(txs: &[Vec<u8>]) -> TestResult<Vec<(Commitment, RangeProof, bool, u64, u64)>> {
    let mut list = vec![];
    for tx in txs {
        for o in parse(tx)?.outputs() {
            list.push((o.commitment(), o.proof, false, 5, list.len() as u64 + 1));
        }
    }
    Ok(list)
}

/// A received payment, one received unattended, and change: all are in the main
/// account, nothing beside it, and grin-wallet has numbers left to count on.
#[test]
fn grin_wallet_finds_every_new_output_in_its_main_account() -> TestResult {
    net();
    let (sa, sb) = (Sim::new(), Sim::new());
    let (mut a, mut b) = (create(&sa, 1)?, create(&sb, 2)?);
    let mut chain = Chain::new();
    chain.fund(&mut [&mut a, &mut b], 1, &[5 * GRIN, 4 * GRIN, 3 * GRIN])?;
    chain.empty(&mut [&mut a, &mut b], MATURITY)?;
    let mut txs = vec![];
    let mut pay = |a: &mut C, b: &mut C, chain: &mut Chain, automatic: bool| -> TestResult {
        let p = a.send_prepare(GRIN, 0, None, false).checked()?;
        let s2 = if automatic {
            b.set_auto_receive(true, true).checked()?;
            b.receive_stateless_with_output(&p.s1, 0).checked()?.0
        } else {
            b.receive_draft(&p.s1, None).checked()?
        };
        let fin = a.send_finalize(&p.op, &s2).checked()?;
        chain.mine(&mut [a, b], &fin.tx)?;
        txs.push(fin.tx);
        Ok(())
    };
    pay(&mut a, &mut b, &mut chain, false)?;
    pay(&mut a, &mut b, &mut chain, true)?;
    let node = Node { height: chain.height, outputs: outputs_of(&txs)? };
    let main = WalletBackend::<Node, ExtKeychain>::default_path();

    // the receiver's words
    let (held, accounts, next) = found(2, node.clone())?;
    assert_eq!(held, vec![(main.clone(), GRIN), (main.clone(), GRIN)]);
    assert_eq!(accounts, 1, "no account beside the main one");
    assert!((0x1000_0000..0x7ff0_0001).contains(&next), "{next}");
    // the payer's words: the change of both payments
    let (held, accounts, _) = found(1, node)?;
    assert_eq!(held.len(), 2);
    assert!(held.iter().all(|(account, _)| *account == main));
    assert_eq!(accounts, 1);
    Ok(())
}

/// Why it matters: money on a key of a branch, as versions up to 0.6.6 gave it
/// out, is found as well, but in an account of its own. The main one is empty.
#[test]
fn an_output_of_an_old_branch_lands_beside_the_main_account() -> TestResult {
    net();
    let k = kc(3)?;
    let path = KeyPath::Branch { account: 0, branch: 70_000, index: 0 };
    let key = path.to_identifier();
    let regular = grin_keychain::SwitchCommitmentType::Regular;
    let commit = grin_keychain::Keychain::commit(&k, GRIN, &key, regular).checked()?;
    let builder = grin_core::libtx::proof::ProofBuilder::new(&k);
    let proof = grin_core::libtx::proof::create(&k, &builder, GRIN, &key, regular, commit, None).checked()?;
    let (held, accounts, _) = found(3, Node { height: 9, outputs: vec![(commit, proof, false, 5, 1)] })?;
    let main = WalletBackend::<Node, ExtKeychain>::default_path();
    assert!(matches!(held.as_slice(), [(account, GRIN)] if *account != main));
    assert_eq!(accounts, 2);
    Ok(())
}
