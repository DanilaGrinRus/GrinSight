//! Only local generated keys and the test chain from core.rs.
use super::*;
use fly_paycore_wallet::transfer::{Changes, MessageState, WalletSnapshot};
use zeroize::Zeroizing;

fn snapshot(core: &C) -> Result<WalletSnapshot, String> {
    core.transfer_snapshot(|_| None, std::iter::empty())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn refused(core: &C, kind: &str, id: &[u8]) {
    assert!(snapshot(core).is_err_and(|e| e == format!("{kind}:{}", hex(id))));
}

#[test]
fn transfer_keeps_linked_contacts_group_messages_and_marks_without_envelopes() -> TestResult {
    let Setup { mut core, .. } = funded(1, &[4 * GRIN])?;
    let out = core.unspent().first().checked()?.0;
    core.output_keep(&out, true).checked()?;
    let owner = core.identity_create(false).checked()?;
    let glaux = ed25519_dalek::SigningKey::from_bytes(&[8; 32])
        .verifying_key()
        .to_bytes();
    let address = Some(core.receive_address().checked()?);
    core.contact_add_from_request(CONTACT, "Bob", address)
        .checked()?;
    core.contact_check(&CONTACT, true).checked()?;
    core.contact_set_glaux(glaux, "Bob mail", "test invite", address)
        .checked()?;
    core.contact_link(CONTACT, glaux, address, address, true)
        .checked()?;
    core.message_archive(CONTACT, [3; 32], false, "archived", 100)
        .checked()?;
    let group = format!(
        "grinsight-group 1 {}",
        serde_json::json!({
            "g":hex(&[1; 16]), "i":hex(&[2; 16]), "m":[hex(&owner), hex(&CONTACT)],
            "n":"Test", "t":"message"
        })
    );
    let sent = core
        .send_with_group_choice(CONTACT, &group, 110, true, &mut |s| {
            Sealing::new(4).seal(s.as_bytes())
        })
        .checked()?;
    core.message_note(&sent, true).checked()?;
    let pending = core
        .send_with_group_choice(glaux, "testing", 120, false, &mut |s| {
            Sealing::new(5).seal(s.as_bytes())
        })
        .checked()?;
    refused(&core, "mail", &pending);
    core.message_note(&pending, true).checked()?;
    let before = core.journal_tail();
    let export = snapshot(&core)?;
    assert!(before == core.journal_tail());
    assert!(export.kept == [hex(&out)]);
    assert!(export.unrecorded.iter().any(|o| o.commit == hex(&out)));
    assert!(export
        .contacts
        .iter()
        .any(|c| c.key == hex(&CONTACT) && c.checked && c.chat_only));
    assert!(export
        .contacts
        .iter()
        .any(|c| c.key == hex(&glaux) && c.glaux_invite.as_deref() == Some("test invite")));
    assert!(export.contact_links.len() == 1 && export.groups.len() == 1);
    assert!(export
        .messages
        .iter()
        .any(|m| m.text == "archived" && m.state == MessageState::Archived));
    assert!(export
        .messages
        .iter()
        .any(|m| m.text == group && m.state == MessageState::RelayAccepted));
    let plain = Zeroizing::new(serde_json::to_string(&export).checked()?);
    for forbidden in [
        "sealed:",
        "key_id",
        "envelope",
        "expires_at",
        "pending",
        "keychain",
    ] {
        assert!(!plain.contains(forbidden));
    }
    let mut decoded: WalletSnapshot = serde_json::from_str(&plain).checked()?;
    decoded.validate()?;
    decoded.contact_links.first_mut().checked()?.glaux = hex(&CONTACT);
    assert!(decoded.validate().is_err());
    let broken = Zeroizing::new(plain.replacen("\"kept\":", "\"unknown\":[],\"kept\":", 1));
    assert!(serde_json::from_str::<WalletSnapshot>(&broken).is_err());
    Ok(())
}

#[test]
fn transfer_blocks_active_states_and_checks_both_sides_of_a_payment_proof() -> TestResult {
    let Setup {
        mut core,
        mut chain,
        ..
    } = funded(1, &[4 * GRIN])?;
    let mut peer = funded(2, &[])?.core;
    let target = peer.receive_address().checked()?;
    let request = core.send_prepare_with_proof(GRIN, 0, target).checked()?;
    refused(&core, "payment", &request.op);
    let reply = peer.receive_draft(&request.s1, Some(123)).checked()?;
    let slate = fly_paycore_wallet::slate_summary(&request.s1).checked()?;
    refused(&peer, "payment", &slate.id);
    let result = core.send_finalize(&request.op, &reply).checked()?;
    refused(&core, "payment", &request.op);
    let from_history = core.transfer_snapshot(
        |op| (*op == request.op).then_some((3, false)),
        std::iter::empty(),
    )?;
    let recovered = from_history.payments.first().checked()?;
    assert!(recovered.historical && recovered.height_bound);
    chain.mine(&mut [&mut core, &mut peer], &result.tx)?;
    for (wallet, incoming) in [(&core, false), (&peer, true)] {
        let data = snapshot(wallet)?;
        let bytes = Zeroizing::new(serde_json::to_vec(&data).checked()?);
        let mut read: WalletSnapshot = serde_json::from_slice(&bytes).checked()?;
        read.validate()?;
        let payment = read.payments.first_mut().checked()?;
        assert!(payment.incoming == incoming && !payment.historical && !payment.height_bound);
        assert!(
            payment.proof.is_some() && payment.amount == GRIN && payment.fee == Some(slate.fee)
        );
        assert!(payment.at == incoming.then_some(123) && payment.recipient == Some(hex(&target)));
        payment.amount = 1;
        assert!(read.validate().is_err());
        let payment = read.payments.first_mut().checked()?;
        payment.amount = GRIN;
        payment.proof.as_mut().checked()?.signature = "00".repeat(64);
        assert!(read.validate().is_err());
    }
    core.chain_rollback(2).checked()?;
    refused(&core, "payment", &request.op);
    Ok(())
}

#[test]
fn transfer_refuses_signed_invoice_until_mined_and_omits_cancelled_operation() -> TestResult {
    let Setup {
        mut core,
        mut chain,
        ..
    } = funded(1, &[5 * GRIN])?;
    let mut peer = funded(2, &[])?.core;
    let manual = core.send_prepare(GRIN, 0, None, false).checked()?;
    core.send_cancel(&manual.op).checked()?;
    assert!(snapshot(&core)?.payments.is_empty());
    let (id, i1) = peer.invoice_issue(GRIN, Some(200)).checked()?;
    refused(&peer, "payment", &id);
    let (op, i2) = core.invoice_pay(&i1, GRIN).checked()?;
    let result = peer.invoice_finalize(&id, &i2).checked()?;
    refused(&peer, "payment", &id);
    refused(&core, "payment", &op);
    chain.mine(&mut [&mut core, &mut peer], &result.tx)?;
    for wallet in [&core, &peer] {
        let archive = snapshot(wallet)?;
        assert!(archive.payments.len() == 1);
        let payment = archive.payments.first().checked()?;
        assert!(payment.invoice && payment.proof.is_none());
    }
    assert!(core
        .transfer_snapshot(|_| None, [[7; 32]].into_iter())
        .is_err_and(|e| e == format!("payment:{}", hex(&[7; 32]))));
    // restored from the copy, the payer does not pay the same invoice again
    let sim = Sim::new();
    let mut back = create(&sim, 1)?;
    back.transfer_restore(&snapshot(&core)?).checked()?;
    let tail = back.journal_tail();
    assert!(matches!(back.invoice_review(&i1), Err(CoreError::Conflict)));
    assert!(matches!(back.invoice_pay(&i1, GRIN), Err(CoreError::Conflict)));
    assert_eq!(tail, back.journal_tail());
    Ok(())
}

#[test]
fn transfer_manual_and_deleted_payee_are_archived_without_making_up_an_address() -> TestResult {
    for use_contact in [false, true] {
        let Setup {
            mut core,
            mut chain,
            ..
        } = funded(1, &[5 * GRIN])?;
        let mut peer = funded(2, &[])?.core;
        let request = if use_contact {
            prepare_delivery(&mut core, &mut Sealing::new(1), GRIN, false)?.checked()?
        } else {
            core.send_prepare(GRIN, 0, None, false).checked()?
        };
        let reply = peer.receive_draft(&request.s1, None).checked()?;
        let fin = core.send_finalize(&request.op, &reply).checked()?;
        chain.mine(&mut [&mut core, &mut peer], &fin.tx)?;
        if use_contact {
            core.contact_remove(&CONTACT).checked()?;
        }
        let export = snapshot(&core)?;
        let payment = export.payments.first().checked()?;
        assert!(
            export.contacts.is_empty() && payment.contact == use_contact.then(|| hex(&CONTACT))
        );
        assert!(payment.proof.is_none() && payment.recipient.is_none() && payment.at.is_none());
    }
    Ok(())
}

#[test]
fn transfer_changes_name_what_an_earlier_copy_does_not_have() -> TestResult {
    let Setup { mut core, mut chain, .. } = funded(1, &[4 * GRIN])?;
    let mut peer = funded(2, &[])?.core;
    core.contact_set(CONTACT, "Bob", None).checked()?;
    core.message_archive(CONTACT, [3; 32], false, "first", 100).checked()?;
    let copy = snapshot(&core)?;
    let before = core.journal_tail();
    assert_eq!(core.transfer_changes(&copy), Some(Changes::default()));
    assert!(peer.transfer_changes(&copy).is_none(), "a copy of another wallet is not compared");
    assert!(before == core.journal_tail());

    // a contact and a message: both are named
    let other = ed25519_dalek::SigningKey::from_bytes(&[8; 32]).verifying_key().to_bytes();
    core.contact_set_glaux(other, "Ann", "test invite", None).checked()?;
    core.message_archive(CONTACT, [4; 32], true, "second", 110).checked()?;
    core.contact_set(CONTACT, "Bob B.", None).checked()?;
    let mut expected = Changes { contacts: 1, messages: 1, edited: 1, ..Changes::default() };
    assert_eq!(core.transfer_changes(&copy), Some(expected));

    // an unfinished payment refuses a new copy, and is still a change
    let cancelled = core.send_prepare(GRIN, 0, None, false).checked()?;
    core.send_cancel(&cancelled.op).checked()?;
    assert_eq!(core.transfer_changes(&copy), Some(expected));
    let request = core.send_prepare(GRIN, 0, None, false).checked()?;
    refused(&core, "payment", &request.op);
    expected.payments = 1;
    assert_eq!(core.transfer_changes(&copy), Some(expected));
    let reply = peer.receive_draft(&request.s1, None).checked()?;
    let fin = core.send_finalize(&request.op, &reply).checked()?;
    chain.mine(&mut [&mut core, &mut peer], &fin.tx)?;
    assert_eq!(core.transfer_changes(&copy), Some(expected));

    // a new messaging key is not in the copy
    core.identity_create(false).checked()?;
    expected.messenger = true;
    assert_eq!(core.transfer_changes(&copy), Some(expected));

    // the next copy has it all; what is removed afterwards is told too
    let next = snapshot(&core)?;
    assert_eq!(core.transfer_changes(&next), Some(Changes::default()));
    core.contact_remove(&other).checked()?;
    assert_eq!(core.transfer_changes(&next), Some(Changes { removed: 1, ..Changes::default() }));
    Ok(())
}

#[test]
fn transfer_restores_only_an_empty_wallet_of_the_same_words() -> TestResult {
    let Setup { mut core, mut chain, .. } = funded(1, &[4 * GRIN])?;
    let mut peer = funded(2, &[])?.core;
    core.identity_create(false).checked()?;
    core.contact_set(CONTACT, "Bob", None).checked()?;
    let waiting = core
        .send_with_group_choice(CONTACT, "not sent yet", 120, false, &mut |s| Sealing::new(5).seal(s.as_bytes()))
        .checked()?;
    // this wallet is paid, so that its copy holds an incoming payment
    let request = core.send_prepare(GRIN, 0, None, false).checked()?;
    let reply = peer.receive_draft(&request.s1, Some(123)).checked()?;
    let fin = core.send_finalize(&request.op, &reply).checked()?;
    chain.mine(&mut [&mut core, &mut peer], &fin.tx)?;
    let copy = snapshot(&core)?;
    let paid = snapshot(&peer)?;

    // neither a wallet in use nor one of other words takes it
    let tail = core.journal_tail();
    assert!(core.transfer_restore(&copy).is_err() && tail == core.journal_tail());
    let (first, second) = (Sim::new(), Sim::new());
    let mut empty = create(&first, 2)?;
    let tail = empty.journal_tail();
    assert!(empty.transfer_restore(&copy).is_err() && tail == empty.journal_tail());
    assert!(snapshot(&empty)?.contacts.is_empty());

    // a payment already received is not received again
    let taken = empty.transfer_restore(&paid).checked()?;
    assert_eq!((taken.payments, empty.past_payments().len()), (1, 1));
    assert!(matches!(empty.delivery_request(&request.s1), Err(CoreError::Conflict)));
    assert_eq!(empty.transfer_changes(&paid), Some(Changes::default()));

    // what was waiting is kept and has nothing left to send
    let mut back = create(&second, 1)?;
    let taken = back.transfer_restore(&copy).checked()?;
    assert_eq!((taken.contacts, taken.messages, taken.unsent), (1, 1, 1));
    let again = snapshot(&back)?;
    let message = again.messages.first().checked()?;
    assert!(message.id == hex(&waiting) && message.state == MessageState::Archived);
    assert!(back.transfer_restore(&copy).is_err(), "a second copy into the same wallet");
    Ok(())
}

/// Unattended receive that the owner switched off stays off in the wallet made
/// from the copy; a wallet whose owner never chose says nothing about it, and
/// its copy has the fields it always had.
#[test]
fn transfer_keeps_unattended_receive_switched_off() -> TestResult {
    let Setup { mut core, .. } = funded(1, &[4 * GRIN])?;
    let silent = serde_json::to_string(&snapshot(&core)?).checked()?;
    assert!(!silent.contains("auto_receive_off"));
    let never: WalletSnapshot = serde_json::from_str(&silent).checked()?;
    let first = Sim::new();
    let mut fresh = create(&first, 1)?;
    fresh.transfer_restore(&never).checked()?;
    assert!(!fresh.auto_receive_chosen());

    core.set_auto_receive(true, true).checked()?;
    assert!(!snapshot(&core)?.auto_receive_off);
    core.set_auto_receive(false, true).checked()?;
    let written = serde_json::to_string(&snapshot(&core)?).checked()?;
    let copy: WalletSnapshot = serde_json::from_str(&written).checked()?;
    let second = Sim::new();
    let mut back = create(&second, 1)?;
    back.transfer_restore(&copy).checked()?;
    drop(back);
    let (back, _) = open(&second, 1)?;
    assert!(back.auto_receive_chosen() && back.auto_receive_since().is_none());
    Ok(())
}
