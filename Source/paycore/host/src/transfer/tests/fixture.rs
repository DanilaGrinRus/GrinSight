//! Real wallet journal and local simulated counterparty, without sockets.
use crate::HostCore;
use fly_paycore_keys::path::KeyPath;
use fly_paycore_store::{sim::Sim, Identity, RootKey};
use fly_paycore_wallet::{Advance, Core, Envelope};
use grin_core::{
    core::transaction::{CommitWrapper, Transaction, Weighting},
    libtx::proof::{self, ProofBuilder},
    ser,
};
use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};
use serde_json::Value;

fn failed<T>(_: T) -> String {
    "fixture operation failed".into()
}

fn block(h: u8) -> Advance {
    Advance {
        height: h.into(),
        hash: [h; 32],
        ..Advance::default()
    }
}

pub(super) fn seed(c: &mut HostCore, keys: &ExtKeychain, _: &Value) -> Result<(), String> {
    let mut first = block(1);
    let builder = ProofBuilder::new(keys);
    for index in 0..4u32 {
        let key = KeyPath::Legacy { account: 0, index }.to_identifier();
        let value = 3_000_000_000;
        let switch = SwitchCommitmentType::Regular;
        let commit = keys.commit(value, &key, switch).map_err(failed)?;
        let rp =
            proof::create(keys, &builder, value, &key, switch, commit, None).map_err(failed)?;
        first
            .outputs
            .push((commit, rp, u64::from(index).saturating_add(1), false));
    }
    let sim = Sim::new();
    let mut peer = Core::create(
        sim.dir(),
        sim.guard(),
        &RootKey::new([42; 32]),
        Identity {
            network: 2,
            genesis: [7; 32],
            instance: [9; 16],
        },
        ExtKeychain::from_seed(&[31; 32], true).map_err(failed)?,
        0,
        3,
    )
    .map_err(failed)?;
    for a in [first, block(2)] {
        c.chain_advance(&a).map_err(failed)?;
        peer.chain_advance(&a).map_err(failed)?;
    }
    let keep = c.unspent().first().ok_or("no test outputs")?.0;
    c.output_keep(&keep, true).map_err(failed)?;
    let owner = c.identity_create(false).map_err(failed)?;
    let key = peer.identity_create(false).map_err(failed)?;
    let address = peer.receive_address().map_err(failed)?;
    c.contact_set(key, "Ива", Some(address)).map_err(failed)?;
    c.contact_check(&key, true).map_err(failed)?;
    let glaux = ed25519_dalek::SigningKey::from_bytes(&[8; 32])
        .verifying_key()
        .to_bytes();
    c.contact_set_glaux(glaux, "Ива", "fixture-invite", Some(address))
        .map_err(failed)?;
    c.contact_link(key, glaux, Some(address), Some(address), true)
        .map_err(failed)?;
    c.archive_with_exit(key, [13; 32], false, "архив", 99, false)
        .map_err(failed)?;
    let group = format!(
        "grinsight-group 1 {}",
        serde_json::json!({
            "g":hex::encode([1;16]), "i":hex::encode([2;16]),"m":[hex::encode(owner),hex::encode(key)],
            "n":"Проверка", "t":"тест"
        })
    );
    let msg = c
        .send_group_copy(key, &group, 102, true, Vec::new(), &mut |_| {
            Ok(Envelope {
                event_id: [5; 32],
                bytes: b"excluded-group-envelope".to_vec(),
                expires_at: 1_800_000_000,
            })
        })
        .map_err(failed)?;
    c.message_note(&msg, true).map_err(failed)?;
    let mut position = 4u64;
    for h in 3..=5u8 {
        let send = match h {
            3 => c.send_prepare_delivery(100_000_000, 0, Some(address), key, &mut |_| {
                Ok(Envelope {
                    event_id: [6; 32],
                    bytes: b"excluded-payment-envelope".to_vec(),
                    expires_at: 1_800_000_000,
                })
            }),
            4 => c.send_prepare_with_proof(200_000_000, 0, address),
            _ => c.send_prepare(300_000_000, 0),
        }
        .map_err(failed)?;
        let reply = peer.receive_draft(&send.s1, Some(130)).map_err(failed)?;
        c.send_hold_reply(&send.op, &reply).map_err(failed)?;
        let signed = c
            .send_finalize_held_if_current(&send.op, c.tip(), || true)
            .map_err(failed)?;
        let tx: Transaction = ser::deserialize(
            &mut signed.tx.as_slice(),
            ser::ProtocolVersion::local(),
            ser::DeserializationMode::default(),
        )
        .map_err(failed)?;
        tx.validate(Weighting::AsTransaction).map_err(failed)?;
        let mut a = block(h);
        for o in tx.outputs() {
            position = position.saturating_add(1);
            a.outputs.push((o.commitment(), o.proof, position, false));
        }
        let inputs: Vec<CommitWrapper> = tx.inputs().into();
        a.inputs = inputs.iter().map(|input| input.commitment()).collect();
        a.kernels = tx.kernels().iter().map(|k| k.excess).collect();
        c.chain_advance(&a).map_err(failed)?;
        peer.chain_advance(&a).map_err(failed)?;
    }
    Ok(())
}
