use super::*;
#[test]
fn a_declared_payment_address_is_not_the_identity_of_the_messenger() {
    let mut f = Flow { testnet: Some(false), ..Flow::default() };
    let declared = [8u8; 32];
    f.contacts.push(ContactRec { glaux: false, needs_signed_invite: false, npub: String::new(), key: "a".into(), shown: "Alice".into(), raw_name: "Alice".into(),
        address: Some(address_of_key(&declared, false)), checked: false, phrase: contact_phrase::Phrase::Idle });
    f.contacts.push(ContactRec { glaux: false, needs_signed_invite: false, npub: String::new(), key: "b".into(), shown: "Bob".into(), raw_name: "Bob".into(), address: None, checked: false, phrase: contact_phrase::Phrase::Idle });
    f.incoming.push(Incoming { id: "delivery".into(), slate: String::new(), from: "b".into() });
    let (manual, _, address) = incoming_sender(&f, None, Some(declared));
    assert!(manual != "Alice" && !address.is_empty());
    let (delivered, _, _) = incoming_sender(&f, Some("delivery"), Some(declared));
    assert_eq!(delivered, "Bob");
}
