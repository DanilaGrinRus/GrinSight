//! Two independent host processes and their mailbox helpers. Only the
//! stand-in relay directory is shared. No peer is pre-added as a contact.
use super::*;

fn inbox(host: &mut Proc) -> TestResult<Value> {
    host.ok("host.chat_requests", json!({"action":"status"}))
}

fn no_contact(host: &mut Proc, peer: &Value) -> TestResult {
    let list = host.ok("paycore.contacts.list", json!({}))?;
    assert_eq!(list["contacts"], json!([]));
    let early = json!({"key":peer["public"],"text":"too early"});
    assert_eq!(host.kind("paycore.messages.send", early)?, "refused");
    let history = host.ok("paycore.messages.list", json!({"key":peer["public"]}))?;
    assert_eq!(history["messages"], json!([]));
    Ok(())
}

fn single_contact(host: &mut Proc, peer: &Value, name: &str) -> TestResult {
    let list = host.ok("paycore.contacts.list", json!({}))?;
    let contacts = list["contacts"].as_array().checked()?;
    assert_eq!(contacts.len(), 1);
    let contact = contacts.first().checked()?;
    assert_eq!(contact["key"], peer["public"]);
    assert_eq!(contact["npub"], peer["npub"]);
    assert_eq!(contact["name"], name);
    assert_eq!(contact["transport"], "nostr");
    assert_eq!(contact["checked"], false);
    assert_eq!(contact["chat_only"], true);
    assert!(contact["address"].is_null());
    Ok(())
}

#[test]
fn card_request_replays_once_after_recipient_restart_then_opens_chat() -> TestResult {
    let temp = Temp::new("chat-requests")?;
    let relay = temp.relay()?;
    let start = |name: &str| Proc::start(HOST_TEST, &temp.0, name, Some(&relay));
    let mut a = start("a")?;
    let mut b = start("b")?;
    let password = "isolated chat request";
    for host in [&mut a, &mut b] {
        create(host, password, &[])?;
        host.ok("host.unlock", json!({"password":password}))?;
    }
    let alice = a.ok("paycore.identity.create", json!({}))?;
    let bob = b.ok("paycore.identity.create", json!({}))?;
    wait_for("both Nostr helpers", || {
        Ok(a.phase()? == "ready" && b.phase()? == "ready")
    })?;

    let card = inbox(&mut b)?;
    assert_eq!(card["mode"], "card");
    assert!(card.get("code").is_none());
    let issued = b.ok("host.chat_requests", json!({"action":"issue","epoch":card["epoch"]}))?;
    assert_eq!(issued["cards"][0]["limit"], 1);
    let send = json!({
        "action":"send","npub":bob["npub"],"name":"Alice","alias":"Bob",
        "address":"","share_address":false,"text":"May we talk?","code":issued["issued"]["code"]
    });
    a.ok("host.chat_requests", send.clone())?;
    wait_for("one pending request", || {
        Ok(inbox(&mut a)?["outgoing"][0]["state"] == "sent"
            && inbox(&mut b)?["incoming"].as_array().checked()?.len() == 1)
    })?;
    let pending = inbox(&mut b)?;
    assert_eq!(pending["cards"][0]["remaining"], 0);
    let request = &pending["incoming"][0];
    assert_eq!(request["npub"], alice["npub"]);
    assert_eq!(request["text"], "May we talk?");
    assert_eq!(request["name"], "Alice");
    assert_eq!(request["address"], "");
    no_contact(&mut a, &bob)?;
    no_contact(&mut b, &alice)?;

    assert_eq!(b.end()?.0, 0);
    let mut b = start("b")?;
    b.ok("host.unlock", json!({"password":password}))?;
    // A fresh helper reads the retained packet again. Wait for proof of
    // that read, not just a pending item restored from encrypted storage.
    wait_for("the second helper to replay the same request", || {
        let reads = std::fs::read_dir(temp.0.join("relay"))
            .checked()?
            .flatten()
            .filter(|e| {
                e.path()
                    .extension()
                    .is_some_and(|x| x.to_string_lossy().starts_with("read-"))
            })
            .count();
        Ok(reads >= 2)
    })?;
    assert!(a.call("host.chat_requests", send)?.is_err());
    assert_eq!(inbox(&mut b)?["incoming"], pending["incoming"]);
    assert_eq!(inbox(&mut b)?["cards"][0]["remaining"], 0);
    no_contact(&mut b, &alice)?;

    let adjust = |limit: Value| json!({"action":"limit","code":issued["issued"]["code"],"limit":limit});
    let raised = b.ok("host.chat_requests", adjust(json!(4)))?;
    assert_eq!(raised["cards"][0]["remaining"], 3);
    let open = b.ok("host.chat_requests", adjust(json!("unlimited")))?;
    assert_eq!(open["cards"][0]["limit"], "unlimited");
    assert!(open["cards"][0]["remaining"].is_null());
    b.ok("host.lock", json!({}))?;
    b.ok("host.unlock", json!({"password":password}))?;
    assert_eq!(inbox(&mut b)?, open);
    assert_eq!(b.ok("host.chat_requests", adjust(json!(1)))?["cards"][0]["remaining"], 0);
    let accept = json!({"action":"accept","id":request["id"]});
    let accepted = b.ok("host.chat_requests", accept.clone())?;
    assert_eq!(accepted["incoming"], json!([]));
    assert_eq!(accepted["added_key"], alice["public"]);
    assert!(inbox(&mut b)?.get("added_key").is_none());
    assert!(b.call("host.chat_requests", accept)?.is_err());
    wait_for("the sender to receive the approval", || {
        Ok(inbox(&mut a)?["outgoing"][0]["state"] == "accepted")
    })?;
    single_contact(&mut a, &bob, "Bob")?;
    single_contact(&mut b, &alice, "Alice")?;
    a.ok(
        "paycore.messages.send",
        json!({"key":bob["public"],"text":"hello after approval"}),
    )?;
    wait_for("ordinary chat after accepting", || {
        let history = b.ok("paycore.messages.list", json!({"key":alice["public"]}))?;
        let messages = history["messages"].as_array().checked()?;
        Ok(messages.len() == 1 && messages.first().checked()?["text"] == "hello after approval")
    })?;
    assert_eq!(inbox(&mut b)?["incoming"], json!([]));
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}

#[test]
fn invitation_and_queue_follow_the_messaging_identity() -> TestResult {
    let temp = Temp::new("request-key-replacement")?;
    let mut host = Proc::start(HOST_TEST, &temp.0, "local", None)?;
    let password = "isolated offline request";
    create(&mut host, password, &[])?;
    assert_eq!(
        host.kind("host.chat_requests", json!({"action":"status"}))?,
        "locked"
    );
    host.ok("host.unlock", json!({"password":password}))?;
    assert_eq!(inbox(&mut host)?["ready"], false);
    let original = host.ok("paycore.identity.create", json!({}))?;
    let initial = inbox(&mut host)?;
    let renewed = host.ok("host.chat_requests", json!({"action":"rotate"}))?;
    assert_ne!(initial["epoch"], renewed["epoch"]);
    let issued = host.ok("host.chat_requests", json!({"action":"issue","epoch":renewed["epoch"],"limit":4}))?;
    let private = issued["issued"]["code"].as_str().checked()?;
    assert_ne!(private, renewed["epoch"]);
    assert!(!inbox(&mut host)?.to_string().contains(private));
    let edited = host.ok("host.chat_requests", json!({"action":"limit","code":private,"limit":5}))?;
    assert_eq!(edited["cards"][0]["remaining"], 5);
    assert!(edited.get("remaining").is_none());
    let mut remote = Proc::start(HOST_TEST, &temp.0, "peer", None)?;
    create(&mut remote, password, &[])?;
    remote.ok("host.unlock", json!({"password":password}))?;
    let other = remote.ok("paycore.identity.create", json!({}))?;
    let addr = remote.ok("paycore.address", json!({}))?;
    let request = json!({"action":"send","npub":other["npub"],"alias":"Other","name":"Local",
        "address":addr["slatepack"],"share_address":true,"text":"Привет"});
    let queued = host.ok("host.chat_requests", request)?;
    assert_eq!(queued["outgoing"][0]["state"], "queued");
    host.ok("host.lock", json!({}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    assert_eq!(inbox(&mut host)?, queued);
    let replaced = host.ok("paycore.identity.create", json!({"replace":true}))?;
    assert_ne!(original["npub"], replaced["npub"]);
    let fresh = inbox(&mut host)?;
    assert_ne!(fresh["epoch"], renewed["epoch"]);
    assert_eq!(fresh["cards"], json!([]));
    assert_eq!(fresh["outgoing"], json!([]));
    assert_eq!(host.end()?.0, 0);
    assert_eq!(remote.end()?.0, 0);
    Ok(())
}

#[test]
fn legacy_card_with_open_inbox_preserves_existing_details_and_shares_only_the_selected_address(
) -> TestResult {
    let temp = Temp::new("chat-existing")?;
    let relay = temp.relay()?;
    let mut a = Proc::start(HOST_TEST, &temp.0, "a", Some(&relay))?;
    let mut b = Proc::start(HOST_TEST, &temp.0, "b", Some(&relay))?;
    for host in [&mut a, &mut b] {
        let password = "isolated conversation";
        create(host, password, &[])?;
        host.ok("host.unlock", json!({"password":password}))?;
        host.ok("paycore.identity.create", json!({}))?;
    }
    let alice = a.ok("paycore.address", json!({}))?;
    let bob = b.ok("paycore.identity.get", json!({}))?;
    let addr = b.ok("paycore.address", json!({}))?;
    a.ok(
        "paycore.contacts.add",
        json!({"key":bob["public"],"name":"Saved","address":addr["address"]}),
    )?;
    let before = a.ok("paycore.contacts.list", json!({}))?;
    b.ok("host.chat_requests", json!({"action":"mode","mode":"any"}))?;
    a.ok(
        "host.chat_requests",
        json!({"action":"send","npub":bob["npub"],
        "name":"Alice","alias":"Replacement","address":"","share_address":true}),
    )?;
    wait_for("request from old card", || {
        Ok(inbox(&mut b)?["incoming"].as_array().checked()?.len() == 1)
    })?;
    let pending = inbox(&mut b)?;
    let item = pending.pointer("/incoming/0").checked()?;
    assert_eq!(item["address"], alice["slatepack"]);
    b.ok(
        "host.chat_requests",
        json!({"action":"accept","id":item["id"]}),
    )?;
    wait_for("approval on an existing contact", || {
        Ok(inbox(&mut a)?["outgoing"][0]["state"] == "accepted")
    })?;
    assert_eq!(before, a.ok("paycore.contacts.list", json!({}))?);
    let after = b.ok("paycore.contacts.list", json!({}))?;
    assert_eq!(
        after.pointer("/contacts/0/address"),
        Some(&alice["address"])
    );
    assert_eq!(after.pointer("/contacts/0/chat_only"), Some(&json!(true)));
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}

#[test]
fn separate_invitations_reach_the_restarted_inbox_independently() -> TestResult {
    let temp = Temp::new("chat-separate")?;
    let relay = temp.relay()?;
    let start = |name: &str| Proc::start(HOST_TEST, &temp.0, name, Some(&relay));
    let password = "isolated inbox";
    let mut owner = start("owner")?;
    create(&mut owner, password, &[])?;
    owner.ok("host.unlock", json!({"password":password}))?;
    let key = owner.ok("paycore.identity.create", json!({}))?;
    let current = inbox(&mut owner)?;
    let mut issue = |limit: u32| owner.ok("host.chat_requests", json!({
        "action":"issue","epoch":current["epoch"],"limit":limit
    }));
    let a = issue(1)?;
    let b = issue(3)?;
    assert_eq!(owner.end()?.0, 0);

    let mut owner = start("owner")?;
    owner.ok("host.unlock", json!({"password":password}))?;
    wait_for("restarted inbox", || Ok(owner.phase()? == "ready"))?;
    for (index, (alias, card)) in [("Alice", a), ("Bob", b)].into_iter().enumerate() {
        let mut sender = start(alias)?;
        create(&mut sender, password, &[])?;
        sender.ok("host.unlock", json!({"password":password}))?;
        sender.ok("paycore.identity.create", json!({}))?;
        wait_for("sender", || Ok(sender.phase()? == "ready"))?;
        sender.ok("host.chat_requests", json!({
            "action":"send","npub":key["npub"],"name":alias,"alias":"Owner",
            "address":"","share_address":false,"text":"Hello","code":card["issued"]["code"]
        }))?;
        wait_for("independent request", || {
            Ok(inbox(&mut owner)?["incoming"].as_array().checked()?.len() == index + 1)
        })?;
        assert_eq!(sender.end()?.0, 0);
    }
    let status = inbox(&mut owner)?;
    assert!(status.get("remaining").is_none());
    assert_eq!(status["cards"][0]["remaining"], 0);
    assert_eq!(status["cards"][1]["remaining"], 2);
    let rotated = owner.ok("host.chat_requests", json!({"action":"rotate"}))?;
    assert_eq!(rotated["cards"], json!([]));
    assert_eq!(rotated["incoming"], status["incoming"]);
    assert_eq!(owner.end()?.0, 0);
    Ok(())
}

#[test]
fn full_card_and_shared_address_survive_restart_without_granting_trust() -> TestResult {
    let temp = Temp::new("chat-full-card")?;
    let relay = temp.relay()?;
    let start = |name: &str| Proc::start(HOST_TEST, &temp.0, name, Some(&relay));
    let password = "isolated full card";
    let mut sender = start("sender")?;
    let mut owner = start("owner")?;
    for host in [&mut sender, &mut owner] {
        create(host, password, &[])?;
        host.ok("host.unlock", json!({"password":password}))?;
        host.ok("paycore.identity.create", json!({}))?;
    }
    wait_for("both helpers", || Ok(sender.phase()? == "ready" && owner.phase()? == "ready"))?;
    let alice = sender.ok("paycore.address", json!({}))?;
    let bob = owner.ok("paycore.address", json!({}))?;
    let key = owner.ok("paycore.identity.get", json!({}))?;
    let state = inbox(&mut owner)?;
    let card = owner.ok("host.chat_requests", json!({"action":"issue","epoch":state["epoch"],"limit":1}))?;
    sender.ok("host.chat_requests", json!({
        "action":"send","npub":key["npub"],"name":"Alice","alias":"Bob",
        "address":bob["slatepack"],"share_address":true,"code":card["issued"]["code"]
    }))?;
    wait_for("shared address", || Ok(inbox(&mut owner)?["incoming"][0]["address"] == alice["slatepack"]))?;
    let incoming = inbox(&mut owner)?;
    owner.ok("host.chat_requests", json!({"action":"accept","id":incoming["incoming"][0]["id"]}))?;
    wait_for("receipt", || Ok(inbox(&mut sender)?["outgoing"][0]["state"] == "accepted"))?;
    assert_eq!(sender.end()?.0, 0);
    assert_eq!(owner.end()?.0, 0);
    for (profile, peer) in [("owner", alice), ("sender", bob)] {
        let mut host = start(profile)?;
        host.ok("host.unlock", json!({"password":password}))?;
        let list = host.ok("paycore.contacts.list", json!({}))?;
        let contact = &list["contacts"][0];
        assert!(peer["address"].is_string());
        assert_eq!(contact["address"], peer["address"]);
        assert_eq!(contact["checked"], false);
        assert_eq!(contact["chat_only"], true);
        assert_eq!(host.end()?.0, 0);
    }
    Ok(())
}
