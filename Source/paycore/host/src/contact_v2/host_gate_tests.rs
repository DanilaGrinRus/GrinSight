use super::*;
use serde_json::Value;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Replies(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Replies {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .map_err(|_| std::io::Error::other("reply"))?
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn launch(root: &Path, method: &str, params: Value) -> Result<()> {
    rpc(root, None, method, params).map(drop)
}

fn rpc(root: &Path, pass: Option<&str>, method: &str, params: Value) -> Result<Value> {
    run(root, pass, &[], method, params)
}

/// The same after some calls in the same session.
fn rpc_after(root: &Path, pass: &str, before: &[&str], method: &str, params: Value) -> Result<Value> {
    run(root, Some(pass), before, method, params)
}

fn run(root: &Path, pass: Option<&str>, before: &[&str], method: &str, params: Value) -> Result<Value> {
    let mut setup = crate::Setup::product();
    setup.kdf_min_log_n = 10;
    setup.kdf_log_n = 10;
    let args = [
        "--profile".to_owned(),
        root.join("profile").display().to_string(),
        "--guard-dir".to_owned(),
        root.join("guard").display().to_string(),
    ];
    let replies = Replies::default();
    let input = serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
    let mut request = String::new();
    if let Some(pass) = pass {
        let unlock = serde_json::json!({"jsonrpc":"2.0","id":2,"method":"host.unlock","params":{"password":pass}});
        request.push_str(&format!("{unlock}\n"));
    }
    for method in before {
        request.push_str(&format!("{}\n", serde_json::json!({"jsonrpc":"2.0","id":3,"method":method,"params":{}})));
    }
    request.push_str(&format!("{input}\n"));
    if crate::run(setup, &args, request.as_bytes(), replies.clone()) != 0 {
        return Err("host start");
    }
    let raw = replies.0.lock().map_err(|_| "host output")?;
    for line in raw.split(|b| *b == b'\n').filter(|s| !s.is_empty()) {
        let v: Value = serde_json::from_slice(line).map_err(|_| "host result")?;
        if v.get("id") == Some(&Value::from(1)) {
            return match v.pointer("/error/message").and_then(Value::as_str) {
                Some("profile_damaged") => Err("profile_damaged"),
                Some(kind) => {
                    eprintln!("unexpected host error category {kind}");
                    Err("host error")
                }
                None if v.get("result").is_some() => {
                    v.get("result").cloned().ok_or("missing result")
                }
                _ => Err("unexpected reply"),
            };
        }
    }
    Err("no reply")
}

#[test]
fn preview_never_writes_and_mutual_qr_needs_both_confirmations() -> Result<()> {
    let tmp = tempfile::tempdir().map_err(|_| "temp")?;
    let root = tmp.path();
    let dir = root.join("profile");
    let password = "isolated test password";
    launch(
        root,
        "host.profile.create",
        serde_json::json!({"password":password,"network":"test"}),
    )?;
    assert!(rpc(
        root,
        None,
        "host.contact_v2.show",
        serde_json::json!({"audience":"personal"})
    )
    .is_err());
    let (link, _) = card(7)?.present(Some([9; 16]))?;
    let preview = || {
        rpc(
            root,
            Some(password),
            "host.contact_v2.preview",
            serde_json::json!({"link":link}),
        )
    };
    let accept = |mutual, upgrade, pass: &str| {
        rpc(
            root,
            Some(password),
            "host.contact_v2.accept_qr",
            serde_json::json!({
                "link":link,"password":pass,"confirm_mutual":mutual,"confirm_upgrade":upgrade,
            }),
        )
    };
    // the first unlock has given the profile its book, once and with nothing in it
    let previewed = preview()?;
    assert_eq!(previewed.get("upgrade_required"), Some(&Value::Bool(false)));
    let before = fs::read(dir.join(profile::FILE)).map_err(|_| "profile")?;
    let book = fs::read(dir.join(ACTIVE)).map_err(|_| "book")?;
    for audience in ["personal", "public"] {
        let shown = rpc(root, Some(password), "host.contact_v2.show", serde_json::json!({"audience":audience}))?;
        assert_eq!(shown.get("state"), Some(&Value::from("missing")), "{audience}: the place holder is no card");
        assert!(shown.get("link").is_none() && shown.get("name").is_none());
    }
    assert_eq!(previewed.get("has_invitation"), Some(&Value::Bool(true)));
    assert!(previewed.get("code").is_none());
    for internal in [
        "host.contact_commit",
        "host.contact_legacy",
        "host.contact_mail",
    ] {
        assert!(rpc(
            root,
            Some(password),
            internal,
            serde_json::json!({"action":"inbox"})
        )
        .is_err());
    }
    assert!(rpc(
        root,
        Some(password),
        "host.contact_v2.invitation",
        serde_json::json!({"password":password,"link":link,"confirm_issue":true})
    )
    .is_err());
    assert!(accept(false, true, password).is_err());
    assert!(accept(true, true, "wrong").is_err());
    assert_eq!(fs::read(dir.join(ACTIVE)).map_err(|_| "book")?, book);
    assert_eq!(
        fs::read(dir.join(profile::FILE)).map_err(|_| "profile")?,
        before
    );
    let result = accept(true, false, password)?;
    assert_eq!(result.get("accepted"), Some(&Value::Bool(true)));
    assert_eq!(result.get("checked"), Some(&Value::Bool(false)));
    assert_eq!(
        preview()?.get("upgrade_required"),
        Some(&Value::Bool(false))
    );
    // the same person again: nothing to merge and no second contact
    assert_eq!(preview()?.get("legacy"), Some(&serde_json::json!([])));
    assert_eq!(accept(true, false, password)?, result);
    let call = |op: &str, params: Value| {
        rpc(
            root,
            Some(password),
            &format!("host.contact_v2.{op}"),
            params,
        )
    };
    let words = |id: Key| {
        call(
            "words",
            serde_json::json!({"password":password,"id":hex::encode(id)}),
        )
    };
    let old = identity(7)?;
    let new = identity(8)?;
    let before = fs::read(dir.join(ACTIVE)).map_err(|_| "read")?;
    let phrase = words(old.id())?;
    assert_eq!(fs::read(dir.join(ACTIVE)).map_err(|_| "read")?, before);
    let compare = |id: Key| {
        call(
            "compare",
            serde_json::json!({"password":password,"id":hex::encode(id),"words":phrase.get("words"),"confirmed":true}),
        )
    };
    assert_eq!(compare(old.id())?.get("checked"), Some(&Value::Bool(true)));
    let record = new.countersign(&old.propose(new.id(), 17)?)?;
    let relocate = |confirm| {
        call(
            "apply_move",
            serde_json::json!({"password":password,"link":card(8)?.link(),"record":URL_SAFE_NO_PAD.encode(record.bytes()),"confirm_move":confirm}),
        )
    };
    assert!(relocate(false).is_err());
    assert_eq!(words(old.id())?.get("checked"), Some(&Value::Bool(true)));
    assert_eq!(relocate(true)?.get("checked"), Some(&Value::Bool(false)));
    assert!(words(old.id()).is_err());
    assert!(compare(new.id()).is_err());
    assert_eq!(words(new.id())?.get("moved"), Some(&Value::Bool(true)));
    Ok(())
}

#[test]
fn mutual_qr_creates_only_explicit_local_i2p_route_and_survives_restart() -> Result<()> {
    use serde_json::json;
    let tmp = tempfile::tempdir().map_err(|_| "temp")?;
    let root = tmp.path();
    let password = "test route password";
    launch(
        root,
        "host.profile.create",
        json!({"password":password,"network":"test"}),
    )?;
    let call = |op: &str, p: Value| rpc(root, Some(password), &format!("host.contact_v2.{op}"), p);
    let c = card(7)?;
    let id = hex::encode(c.id());
    let auth = json!({"password":password,"id":id});
    let enable = |confirmed, serial: &str| {
        call(
            "enable_glaux",
            json!({"password":password,"id":id,"serial":serial,"confirm_enable":confirmed}),
        )
    };
    call(
        "accept_qr",
        json!({"link":c.link(),"password":password,"confirm_upgrade":true,"confirm_mutual":true}),
    )?;
    let before = call("routes", auth.clone())?;
    assert_eq!(before.get("can_enable_glaux"), Some(&json!(true)));
    assert_eq!(before.get("active_glaux"), Some(&json!(false)));
    assert!(enable(false, "1").is_err());
    assert!(enable(true, "2").is_err());
    assert_eq!(enable(true, "1")?.get("enabled"), Some(&json!(true)));
    assert!(enable(true, "1").is_err());
    let after = call("routes", auth)?;
    assert_eq!(after.get("active_glaux"), Some(&json!(true)));
    // ADR-071: an exchange in person opens the conversation by itself
    assert_eq!(after.get("active_nostr"), Some(&json!(true)));
    assert_eq!(after.get("checked"), Some(&json!(false)));
    let list = rpc(root, Some(password), "paycore.contacts.list", json!({}))?;
    let rows = list.get("contacts").and_then(Value::as_array).ok_or("contacts")?;
    assert_eq!(rows.iter().filter(|c| c.get("glaux_route") == Some(&json!("i2p"))).count(), 1);
    assert!(rows.len() == 2 && rows.iter().all(|c| c.get("person_id") == Some(&json!(id)) && c.get("checked") == Some(&json!(false))));
    Ok(())
}

#[test]
fn a_move_waits_for_received_mail_and_removal_finishes_the_mail_of_a_closed_channel() -> Result<()> {
    use crate::glaux_transport::{plant_mail, GlauxIdentity};
    use serde_json::json;
    let tmp = tempfile::tempdir().map_err(|_| "temp")?;
    let root = tmp.path();
    let dir = root.join("profile");
    let password = "test route password";
    launch(
        root,
        "host.profile.create",
        json!({"password":password,"network":"test"}),
    )?;
    let call = |method: &str, params: Value| rpc(root, Some(password), method, params);
    let sender = GlauxIdentity::from_profile_root(&[70; 32]).map_err(|_| "glaux")?;
    let mut claims = channels()?;
    claims.signing = hex::decode(sender.public())
        .map_err(|_| "key")?
        .try_into()
        .map_err(|_| "length")?;
    let (old, new) = (identity(7)?, identity(8)?);
    let c = old.issue(claims, Audience::Personal, 1, 0, |_| Ok(()))?;
    call(
        "host.contact_v2.accept_qr",
        json!({"link":c.link(),"password":password,"confirm_upgrade":true,"confirm_mutual":true}),
    )?;
    call(
        "host.contact_v2.enable_glaux",
        json!({"password":password,"id":hex::encode(c.id()),"serial":"1","confirm_enable":true}),
    )?;
    let saved = profile::open(&dir, password.as_bytes(), 10).map_err(|_| "profile")?;
    let own = GlauxIdentity::from_profile_root(&saved.root).map_err(|_| "glaux")?;
    let mail = crate::session::glaux_dir(&dir, &saved.instance);
    let id = plant_mail(&mail, &sender, &own, b"GSTEXT1\nwaiting").map_err(|_| "mail")?;
    let waiting = mail
        .join("glaux-mail-v1")
        .join("inbox")
        .join(format!("{}.pending", hex::encode(id)));
    let record = new.countersign(&old.propose(new.id(), 17)?)?;
    let target = card(8)?.link();
    let relocate = || {
        call(
            "host.contact_v2.apply_move",
            json!({"password":password,"link":target,"record":URL_SAFE_NO_PAD.encode(record.bytes()),"confirm_move":true}),
        )
    };
    assert!(relocate().is_err());
    assert!(waiting.is_file());
    let held = root.join("held");
    fs::rename(&waiting, &held).map_err(|_| "hold")?;
    relocate()?;
    // A frame admitted just before the move: kept while the contact exists.
    fs::rename(&held, &waiting).map_err(|_| "return")?;
    call("paycore.contacts.list", json!({}))?;
    assert!(waiting.is_file());
    call("paycore.contacts.remove", json!({"key":sender.public()}))?;
    let done = waiting.with_extension("done");
    assert!(!waiting.exists() && done.is_file());
    // Mail of a contact removed by an earlier version comes back from
    // quarantine as waiting: the next start finishes it as well.
    fs::rename(&done, &waiting).map_err(|_| "earlier")?;
    call("paycore.contacts.list", json!({}))?;
    assert!(!waiting.exists() && done.is_file());
    Ok(())
}

#[test]
fn explicit_enablement_is_chat_only_survives_restart_and_never_replaces_existing_records(
) -> Result<()> {
    use serde_json::json;
    let tmp = tempfile::tempdir().map_err(|_| "temp")?;
    let root = tmp.path();
    let password = "test route password";
    launch(
        root,
        "host.profile.create",
        json!({"password":password,"network":"test"}),
    )?;
    let call = |op: &str, p: Value| rpc(root, Some(password), &format!("host.contact_v2.{op}"), p);
    let c = card(7)?;
    let id = hex::encode(c.id());
    let auth = json!({"password":password,"id":id});
    let enable = |confirmed, serial: &str| {
        call(
            "enable_nostr",
            json!({"password":password,"id":id,"serial":serial,"confirm_enable":confirmed}),
        )
    };
    call(
        "accept_qr",
        json!({"link":c.link(),"password":password,"confirm_upgrade":true,"confirm_mutual":true}),
    )?;
    assert_eq!(
        call("list", json!({"password":password}))?.pointer("/contacts/0/id"),
        Some(&json!(id))
    );
    // ADR-071: accepted means connected; the six words are not asked for first
    assert_eq!(call("routes", auth.clone())?.get("active_nostr"), Some(&json!(true)));
    // a removed contact comes back only by the owner's word, for this very card
    rpc(root, Some(password), "paycore.contacts.remove", json!({"key":hex::encode(c.channels().nostr)}))?;
    assert!(enable(false, "1").is_err());
    assert!(enable(true, "2").is_err());
    assert_eq!(
        call("routes", auth.clone())?.get("active_nostr"),
        Some(&json!(false))
    );
    assert_eq!(enable(true, "1")?.get("enabled"), Some(&json!(true)));
    assert_eq!(
        call("routes", auth)?.get("active_nostr"),
        Some(&json!(true))
    );
    assert!(enable(true, "1").is_err());
    let records = rpc(root, Some(password), "paycore.contacts.list", json!({}))?;
    assert_eq!(records.pointer("/contacts/0/person_id"), Some(&json!(id)));
    assert_eq!(records.pointer("/contacts/0/chat_only"), Some(&json!(true)));
    assert_eq!(
        records
            .get("contacts")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    Ok(())
}

#[test]
fn one_step_adds_a_contact_without_the_unproven_address_and_the_proof_completes_it() -> Result<()> {
    use serde_json::json;
    let tmp = tempfile::tempdir().map_err(|_| "temp")?;
    let root = tmp.path();
    let password = "one step password";
    launch(root, "host.profile.create", json!({"password":password,"network":"test"}))?;
    let call = |method: &str, params: Value| rpc(root, Some(password), method, params);
    let contacts = || -> Result<Vec<Value>> {
        call("paycore.contacts.list", json!({}))?.get("contacts").and_then(Value::as_array).cloned().ok_or("contacts")
    };
    let (link, own) = (card(7)?.link(), card(8)?.link());
    let add = |params: Value| call("host.contact_v2.add", params);
    // nothing without the owner's word, the right network, and the right password where one is given
    assert!(add(json!({"link":link,"confirm_add":false})).is_err());
    assert!(add(json!({"link":link.replace("d=", "d=A"),"confirm_add":true})).is_err());
    assert!(add(json!({"link":link,"confirm_add":true,"own_link":own,"password":"wrong"})).is_err());
    assert!(contacts()?.is_empty());
    let first = add(json!({"link":link,"confirm_add":true,"own_link":own,"password":password}))?;
    // there is no relay in this test: the contact stays, the card is not sent, and both are said
    assert_eq!((first.get("new"), first.get("queued")), (Some(&json!(true)), Some(&json!(false))));
    // no password while the window is open: the same contact, and no second one
    let again = add(json!({"link":link,"confirm_add":true,"own_link":own}))?;
    assert_eq!((again.get("new"), again.get("queued")), (Some(&json!(false)), Some(&json!(false))));
    let rows = contacts()?;
    assert_eq!(rows.len(), 1);
    let row = rows.first().ok_or("row")?;
    assert_eq!(row.get("chat_only"), Some(&json!(true)), "nothing from it is accepted by itself");
    assert_eq!(row.get("checked"), Some(&json!(false)));
    let signed = json!(hex::encode(card(7)?.channels().grin.ok_or("address")?));
    assert_eq!(row.get("address"), Some(&signed), "the address is there at once");
    assert_eq!(row.get("address_claimed"), Some(&json!(true)), "and is only the word of the link");
    // as a forged link would leave it: the key of the person and the address of another
    let wrong = hex::encode(ed25519_dalek::SigningKey::from_bytes(&[41; 32]).verifying_key().to_bytes());
    call("paycore.contacts.set", json!({"key":row.get("key"),"name":row.get("name"),"address":wrong}))?;
    assert_ne!(contacts()?.first().and_then(|row| row.get("address")), Some(&signed));
    // again: no second contact
    assert_eq!(add(json!({"link":link,"confirm_add":true}))?.get("new"), Some(&json!(false)));
    assert_eq!(contacts()?.len(), 1);
    // the proof of the channel completes the same contact
    let token = call("host.contact_v2.preview", json!({"link":link}))?
        .get("merge_token").and_then(Value::as_str).ok_or("token")?.to_owned();
    let done = call("host.contact_v2.accept_qr",
        json!({"link":link,"confirm_mutual":true,"confirm_upgrade":true,"password":password,"merge_token":token}))?;
    assert_eq!((done.get("connected"), done.get("address_behind")), (Some(&json!(true)), Some(&json!(false))), "the signed address took its place");
    let rows = contacts()?;
    assert_eq!(rows.len(), 1);
    let row = rows.first().ok_or("row")?;
    assert_eq!(row.get("address"), Some(&json!(hex::encode(card(7)?.channels().grin.ok_or("address")?))));
    assert_eq!(row.get("person_id"), Some(&json!(hex::encode(card(7)?.id()))));
    assert_eq!((row.get("chat_only"), row.get("checked")), (Some(&json!(true)), Some(&json!(false))));
    Ok(())
}

/// The owner is asked for the password at the door and no more. Behind a locked
/// window nothing about contacts is answered.
#[test]
fn contacts_need_no_password_while_the_window_is_open_and_nothing_behind_it() -> Result<()> {
    use serde_json::json;
    let tmp = tempfile::tempdir().map_err(|_| "temp")?;
    let root = tmp.path();
    let password = "asked at the door";
    launch(root, "host.profile.create", json!({"password":password,"network":"test"}))?;
    let call = |op: &str, params: Value| rpc(root, Some(password), &format!("host.contact_v2.{op}"), params);
    let friend = card(7)?;
    let id = hex::encode(friend.id());
    let done = call("accept_qr", json!({"link":friend.link(),"confirm_mutual":true,"confirm_upgrade":false}))?;
    assert_eq!((done.get("accepted"), done.get("connected")), (Some(&json!(true)), Some(&json!(true))));
    let words = call("words", json!({"id":id}))?.get("words").cloned().ok_or("words")?;
    assert_eq!(call("compare", json!({"id":id,"words":words,"confirmed":true}))?.get("checked"), Some(&json!(true)));
    let list = call("list", json!({}))?;
    assert_eq!(list.pointer("/contacts/0/checked"), Some(&json!(true)));
    assert_eq!(call("routes", json!({"id":id}))?.get("active_nostr"), Some(&json!(true)));
    // a password that is given is still checked, and signing away an identity needs one
    assert!(call("list", json!({"password":"wrong"})).is_err());
    let to = hex::encode(card(8)?.id());
    assert!(call("propose_move", json!({"from":id,"to":to,"confirm_identity_only":true})).is_err());
    assert!(call("apply_move", json!({"link":friend.link(),"record":"A".repeat(274),"confirm_move":true})).is_err());
    for (op, params) in [("list", json!({})), ("words", json!({"id":id})), ("compare", json!({"id":id,"words":words,"confirmed":false}))] {
        let method = format!("host.contact_v2.{op}");
        assert!(rpc(root, None, &method, params.clone()).is_err(), "{op}: the wallet is locked");
        let locked = rpc_after(root, password, &["host.window.suspend"], &method, params);
        assert!(locked.is_err(), "{op}: the window is locked");
    }
    assert_eq!(call("list", json!({}))?, list, "and nothing has changed behind it");
    Ok(())
}

/// Keys in a card are the word of its sender: naming the key of somebody
/// else's contact there must not give that contact's name away.
#[test]
fn a_card_naming_the_key_of_another_contact_never_gets_its_name() -> Result<()> {
    use serde_json::json;
    let tmp = tempfile::tempdir().map_err(|_| "temp")?;
    let root = tmp.path();
    let password = "same name password";
    launch(root, "host.profile.create", json!({"password":password,"network":"test"}))?;
    let call = |method: &str, params: Value| rpc(root, Some(password), method, params);
    let name_of = |key: Key| -> Result<String> {
        let list = call("paycore.contacts.list", json!({}))?;
        let rows = list.get("contacts").and_then(Value::as_array).ok_or("contacts")?;
        let key = json!(hex::encode(key));
        let row = rows.iter().find(|row| row.get("key") == Some(&key)).ok_or("contact")?;
        let name = row.get("name").and_then(Value::as_str).ok_or("name")?;
        Ok(name.to_owned())
    };
    // a key that is valid both as a Nostr key and as the signing key of a card
    let mut known = None;
    for n in 20..80 {
        let key = identity(n)?.id();
        if call("paycore.contacts.set", json!({"key":hex::encode(key),"name":"Bob"})).is_ok() {
            known = Some(key);
            break;
        }
    }
    let known = known.ok_or("fixture key")?;
    let mut claims = channels()?;
    claims.signing = known;
    let nostr = claims.nostr;
    let forged = identity(7)?.issue(claims, Audience::Personal, 1, 0, |_| Ok(()))?;
    call("host.contact_v2.add", json!({"link":forged.link(),"confirm_add":true}))?;
    assert!(name_of(nostr)?.starts_with("Bob \u{b7} "));
    // a twin saved by an earlier version is told apart when its address comes
    call("paycore.contacts.set", json!({"key":hex::encode(nostr),"name":"Bob"}))?;
    let link = card(7)?.link();
    let token = call("host.contact_v2.preview", json!({"link":link}))?
        .get("merge_token").and_then(Value::as_str).ok_or("token")?.to_owned();
    let done = call("host.contact_v2.accept_qr",
        json!({"link":link,"confirm_mutual":true,"confirm_upgrade":true,"password":password,"merge_token":token}))?;
    assert_eq!(done.get("connected"), Some(&json!(true)));
    assert!(name_of(nostr)?.starts_with("Bob \u{b7} "));
    assert_eq!(name_of(known)?, "Bob");
    Ok(())
}

#[test]
fn a_new_card_and_a_second_channel_of_the_same_person_keep_the_name() -> Result<()> {
    use serde_json::json;
    let tmp = tempfile::tempdir().map_err(|_| "temp")?;
    let root = tmp.path();
    let password = "same person password";
    launch(root, "host.profile.create", json!({"password":password,"network":"test"}))?;
    let call = |method: &str, params: Value| rpc(root, Some(password), method, params);
    let first = card(7)?;
    call("host.contact_v2.accept_qr",
        json!({"link":first.link(),"confirm_mutual":true,"confirm_upgrade":true,"password":password}))?;
    call("host.contact_v2.enable_glaux",
        json!({"password":password,"id":hex::encode(first.id()),"serial":"1","confirm_enable":true}))?;
    let mut next = channels()?;
    // twice the generator: another valid x-only key
    next.nostr = hex::decode("c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5")
        .map_err(|_| "fixture")?
        .try_into()
        .map_err(|_| "fixture")?;
    let next = identity(7)?.issue(next, Audience::Personal, 1, first.serial(), |_| Ok(()))?;
    call("host.contact_v2.add", json!({"link":next.link(),"confirm_add":true}))?;
    let list = call("paycore.contacts.list", json!({}))?;
    let rows = list.get("contacts").and_then(Value::as_array).ok_or("contacts")?;
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row.get("name") == Some(&json!("Bob"))));
    Ok(())
}

#[test]
fn prior_nostr_record_needs_current_merge_approval_without_modifying_the_old_entry() -> Result<()> {
    use serde_json::json;
    let tmp = tempfile::tempdir().map_err(|_| "temp")?;
    let root = tmp.path();
    let password = "isolated merge password";
    launch(
        root,
        "host.profile.create",
        json!({"password":password,"network":"test"}),
    )?;
    let call = |method: &str, params: Value| rpc(root, Some(password), method, params);
    let c = card(7)?;
    let key = hex::encode(c.channels().nostr);
    let save = |name: &str| call("paycore.contacts.set", json!({"key":key,"name":name}));
    save("Earlier")?;
    let preview = || call("host.contact_v2.preview", json!({"link":c.link()}));
    let older = preview()?;
    let approve = |token: &str| {
        call(
            "host.contact_v2.accept_qr",
            json!({"link":c.link(),"confirm_mutual":true,"confirm_upgrade":true,"password":password,"merge_token":token}),
        )
    };
    assert!(approve("").is_err());
    save("Updated")?;
    assert!(approve(
        older
            .get("merge_token")
            .and_then(Value::as_str)
            .ok_or("token")?
    )
    .is_err());
    let current = preview()?;
    assert_eq!(
        current.pointer("/legacy/0/name").and_then(Value::as_str),
        Some("Updated")
    );
    let accepted = approve(
        current
            .get("merge_token")
            .and_then(Value::as_str)
            .ok_or("token")?,
    )?;
    assert_eq!(accepted.get("checked"), Some(&Value::Bool(false)));
    let list = call("paycore.contacts.list", json!({}))?;
    assert_eq!(
        list.pointer("/contacts/0/name").and_then(Value::as_str),
        Some("Updated")
    );
    let dir = root.join("profile");
    let opened = profile::open_profile(&dir, password.as_bytes(), 10).map_err(|_| "reopen")?;
    let lease = profile::Lease::acquire(&dir).map_err(|_| "lease")?;
    let book = super::super::super::vault::read_active(
        &lease,
        &opened.secrets,
        opened.contact_generation().ok_or("generation")?,
    )?;
    assert_eq!(
        book.lookup(c.id())?.ok_or("missing")?.references,
        &[c.channels().nostr]
    );
    Ok(())
}

#[test]
fn host_restarts_require_the_authenticated_active_generation_before_reset() -> Result<()> {
    let tmp = tempfile::tempdir().map_err(|_| "temp")?;
    let root = tmp.path();
    let dir = root.join("profile");
    let pass = "test fixture password only";
    launch(
        root,
        "host.profile.create",
        serde_json::json!({"password":pass,"network":"test"}),
    )?;
    let s = profile::open(&dir, pass.as_bytes(), 10).map_err(|_| "test profile")?;
    transaction(
        &dir,
        pass.as_bytes(),
        10,
        (Network::Test, s.instance),
        true,
        |_, d| {
            d.book().accept(&card(7)?, Evidence::MutualQr, &[], false)?;
            Ok(())
        },
    )?;
    let unlock = |reset: bool| {
        launch(
            root,
            "host.unlock",
            serde_json::json!({"password":pass,"reset_guard":reset}),
        )
    };
    unlock(false)?;
    unlock(false)?;
    let active = dir.join(ACTIVE);
    let staged = dir.join(STAGING);
    let second = dir.join(crate::contact_v2::SECOND);
    let book = fs::read(&active).map_err(|_| "read")?;
    // one of the two files is enough, whichever it is
    assert_eq!(fs::read(&second).map_err(|_| "second")?, book);
    fs::write(&active, b"damaged by a disk, and longer than a nonce").map_err(|_| "fixture")?;
    unlock(false)?;
    assert_eq!(fs::read(&active).map_err(|_| "read")?, book);
    fs::remove_file(&active).map_err(|_| "remove")?;
    unlock(false)?;
    assert_eq!(fs::read(&active).map_err(|_| "read")?, book);
    fs::remove_file(&second).map_err(|_| "remove")?;
    let profile_bytes = fs::read(dir.join(profile::FILE)).map_err(|_| "profile")?;
    fs::rename(&active, &staged).map_err(|_| "staged")?;
    for reset in [false, true] {
        assert_eq!(unlock(reset), Err("profile_damaged"));
    }
    assert!(!active.exists());
    fs::write(&active, b"damaged").map_err(|_| "fixture")?;
    for reset in [false, true] {
        assert_eq!(unlock(reset), Err("profile_damaged"));
    }
    assert_eq!(fs::read(&active).map_err(|_| "read")?, b"damaged");
    assert_eq!(
        fs::read(dir.join(profile::FILE)).map_err(|_| "profile")?,
        profile_bytes
    );
    fs::copy(&staged, &active).map_err(|_| "fixture")?;
    unlock(false)
}
