use super::*;
#[test]
fn a_declared_payment_address_is_not_the_identity_of_the_messenger() {
    let mut f = Flow { testnet: Some(false), ..Flow::default() };
    let declared = [8u8; 32];
    f.contacts.push(ContactRec { glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(), npub: String::new(), key: "a".into(), shown: "Alice".into(), raw_name: "Alice".into(),
        address: Some(address_of_key(&declared, false)), checked: false, phrase: contact_phrase::Phrase::Idle });
    f.contacts.push(ContactRec { glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(), npub: String::new(), key: "b".into(), shown: "Bob".into(), raw_name: "Bob".into(), address: None, checked: false, phrase: contact_phrase::Phrase::Idle });
    f.incoming.push(Incoming { id: "delivery".into(), slate: String::new(), from: "b".into(), expires_at: None });
    let (manual, _, address) = incoming_sender(&f, None, Some(declared));
    assert!(manual != "Alice" && !address.is_empty());
    let (delivered, _, _) = incoming_sender(&f, Some("delivery"), Some(declared));
    assert_eq!(delivered, "Bob");
}

#[test]
fn manual_approval_requires_delivery_evidence() {
    assert_eq!(reply_delivery(&json!({"sent":false})), ReplyDelivery::Unconfirmed);
    assert_eq!(reply_delivery(&json!({"sent":false,"stored":false})), ReplyDelivery::Unconfirmed);
    assert_eq!(reply_delivery(&json!({"sent":false,"stored":true})), ReplyDelivery::Saved);
    assert_eq!(reply_delivery(&json!({"sent":false,"stored":true,"expired":true})), ReplyDelivery::Expired);
    assert_eq!(reply_delivery(&json!({"sent":true})), ReplyDelivery::Accepted);
}

#[test]
fn automatic_answers_and_expiry_free_manual_slots() {
    use super::apply_view::update_approvals;
    let mut requests = Vec::new();
    let request = |id: u32, deadline: u64| json!({
        "kind":"needs_approval", "id":id.to_string(), "slate":"s1", "expires_at":deadline
    });
    for n in 0..16 { update_approvals(&mut requests, &request(n, 100), 50); }
    assert_eq!(requests.len(), 16);
    update_approvals(&mut requests, &json!({"id":"1","kind":"payment_answered"}), 51);
    update_approvals(&mut requests, &json!({"id":"2","kind":"reply_pending","stored":false}), 51);
    assert_eq!(requests.len(), 15);
    update_approvals(&mut requests, &json!({"id":"2","kind":"reply_pending","stored":true}), 51);
    assert_eq!(requests.len(), 14);
    update_approvals(&mut requests, &request(17, 200), 100);
    update_approvals(&mut requests, &request(18, 100), 100);
    assert_eq!(requests.len(), 1);
    assert!(requests.iter().any(|r| r.id == "17"));
}
