mod fixture;
use super::*;
use std::{
    fs,
    io::Write,
    sync::{atomic::AtomicU64, mpsc},
};
type Test = Result<(), Box<dyn std::error::Error>>;
const OWNER: &str = "automated test wallet only";
const PASSWORD: &str = "GrinSight-test-vector-1";
const EXPORT: &str = "host.profile.export_transfer";

// Read the published bytes, independently of the current writer. Never
// regenerate the reference set as part of the compatibility test.
#[test]
fn published_055_transfer_vectors() -> Test {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/test-vectors/0.5.5");
    let read = |name: &str| -> Result<_, Box<dyn std::error::Error>> {
        let bytes = fs::read(dir.join(name))?;
        Ok(reader::read(bytes.as_slice(), Network::Automated, PASSWORD))
    };
    let simple = read("automated.gst")?.map_err(|_| "0.5.5 contact")?;
    assert!(simple.snapshot.wallet.payments.is_empty());
    #[cfg(not(feature = "exchange-orkoswap"))]
    {
        assert!(simple.snapshot.exchange.is_some());
        // The reference reader must never discard real exchange state.
        assert!(read("history.gst")?.is_err());
    }
    assert!(serde_json::to_string(&simple)?.contains("Ива"));
    #[cfg(feature = "exchange-orkoswap")]
    {
        let full = read("history.gst")?.map_err(|_| "0.5.5 history")?;
        let wallet = &full.snapshot.wallet;
        assert_eq!(wallet.contact_links.len(), 1);
        assert_eq!(wallet.kept.len(), 1);
        assert_eq!(wallet.groups.len(), 1);
        let mut amounts: Vec<_> = wallet.payments.iter().map(|p| p.amount).collect();
        amounts.sort_unstable();
        assert_eq!(amounts, [100_000_000, 200_000_000, 300_000_000]);
    }
    for name in ["damaged.gst", "short.gst", "joined.gst", "unknown.gst"] {
        assert!(read(name)?.is_err(), "accepted {name}");
    }
    Ok(())
}

fn host(dir: &Path) -> Result<Host, String> {
    let setup = crate::Setup {
        allow_automated: true,
        kdf_log_n: 10,
        kdf_min_log_n: 10,
        ..crate::Setup::product()
    };
    let args = vec![
        "--profile".into(),
        dir.join("profile").display().to_string(),
        "--guard-dir".into(),
        dir.join("guard").display().to_string(),
    ];
    let places = crate::places(crate::parse_args(&args)?, &setup, None)?;
    let (lines, _) = mpsc::sync_channel(32);
    let connection_on_disk = places.tor.route();
    Ok(Host {
        setup,
        places,
        out: crate::Out {
            lines,
            dropped: Arc::new(AtomicU64::new(0)),
        },
        runner: None,
        window_suspended: false,
        payouts_on: false,
        report: Default::default(),
        chain_report: Default::default(),
        connection_on_disk,
        connection_revision: 0,
    })
}

fn call(host: &mut Host, method: &str, params: Value) -> Result<Value, String> {
    let line = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
    let answer = host.handle(&line);
    if method == EXPORT
        && [OWNER, PASSWORD, "do-not-echo"]
            .iter()
            .any(|s| answer.contains(s))
    {
        return Err("export returned confidential input".into());
    }
    serde_json::from_str(&answer).map_err(|_| "invalid reply".into())
}

fn ok(host: &mut Host, method: &str, params: Value) -> Result<Value, String> {
    let mut reply = call(host, method, params)?;
    reply.get_mut("result").map(Value::take).ok_or_else(|| {
        format!(
            "{method}: {}",
            reply
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("failed")
        )
    })
}

fn args(path: &Path) -> Value {
    json!({"password":OWNER, "new_password":PASSWORD,"repeat_password":PASSWORD,"path":path})
}

fn opened(h: &mut Host) -> Result<String, String> {
    let reply = ok(
        h,
        "host.profile.create",
        json!({"password":OWNER,"network":"automated"}),
    )?;
    ok(h, "host.unlock", json!({"password":OWNER}))?;
    reply
        .get("mnemonic")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or("no test phrase".into())
}

#[test]
fn transfer_errors_never_echo_arbitrary_data() {
    for source in [
        "exchange:state",
        "board:state",
        "mail:do-not-echo",
        "payment:do-not-echo",
        "exchange:local-test-token",
        "board:some/path",
        "settings:password",
    ] {
        let err = refusal(source.into());
        assert!(err.kind == "transfer_invalid" && err.reason.is_empty());
    }
    let batch = vec!["ab".repeat(32); 40].join(",");
    let result = refusal(format!("mail:{batch}"));
    assert!(result.reason.len() <= 2000 && result.reason.split(',').count() == 30);
    let mixed = format!("payment:{},{}", "de".repeat(32), "ac".repeat(16));
    let result = refusal(mixed.clone());
    assert!(result.kind == "transfer_pending" && result.reason == mixed);
    assert_eq!(refusal("order:42".into()).reason, "order:42");
    assert!(refusal("order:private".into()).reason.is_empty());
    assert!(refusal(format!("payment:{}", "de".repeat(31)))
        .reason
        .is_empty());
}

#[test]
fn android_transfer_allows_only_a_new_file_in_a_private_slot() -> Test {
    let root = tempfile::tempdir()?;
    let h = host(root.path())?;
    fs::create_dir_all(&h.places.profile)?;
    fs::create_dir_all(&h.places.guard_root)?;
    let slot = tempfile::Builder::new().prefix("transfer-").tempdir_in(root.path())?;
    let name = "grinsight-profile.gst";
    let file = slot.path().join(name);
    let allowed = |p: &Path| file::android_destination(p, &h.places).is_ok();
    assert!(allowed(&file));
    let mut with_old_guard = h.places.clone();
    with_old_guard.previous_guard_root = Some(slot.path().to_owned());
    assert!(file::android_destination(&file, &with_old_guard).is_err());
    for bad in [
        root.path().join(name),
        h.places.profile.join(name),
        h.places.guard_root.join(name),
        slot.path().join("other.gst"),
        slot.path().join("..").join(name),
        slot.path().join("transfer-ABC123").join(name),
        root.path().join("transfer-ABC123").join(name),
    ] {
        assert!(!allowed(&bad));
    }
    let foreign = tempfile::Builder::new().prefix("transfer-").tempdir()?;
    assert!(!allowed(&foreign.path().join(name)));
    let wrong = root.path().join("transfer-ABC.12");
    fs::create_dir(&wrong)?;
    assert!(!allowed(&wrong.join(name)));
    #[cfg(unix)]
    {
        let link = root.path().join("transfer-YYyy44");
        std::os::unix::fs::symlink(slot.path(), &link)?;
        assert!(!allowed(&link.join(name)));
    }
    fs::write(&file, b"existing")?;
    assert!(!allowed(&file));
    assert_eq!(fs::read(&file)?, b"existing");
    Ok(())
}

#[test]
fn transfer_locked_wrong_owner_repeated_or_short_password_and_private_path() -> Test {
    let tmp = tempfile::tempdir()?;
    let mut h = host(tmp.path())?;
    let path = tmp.path().join("do-not-echo.gst");
    assert_eq!(
        call(&mut h, EXPORT, args(&path))?.pointer("/error/message"),
        Some(&json!("locked"))
    );
    opened(&mut h)?;
    for (old, new, repeat) in [
        (OWNER, OWNER, OWNER),
        (OWNER, PASSWORD, OWNER),
        (OWNER, "short", "short"),
        ("do-not-echo", PASSWORD, PASSWORD),
    ] {
        let reply = call(
            &mut h,
            EXPORT,
            json!({"password":old,"new_password":new,"repeat_password":repeat,"path":path}),
        )?;
        assert!(reply.get("error").is_some() && !path.exists());
    }
    assert!(file::destination(&tmp.path().join("profile").join("inside.gst"), &h.places).is_err());
    assert!(file::destination(&tmp.path().join("bad.txt"), &h.places).is_err());
    assert!(file::destination(Path::new(r"\\server\share\x.gst"), &h.places).is_err());
    assert!(call(&mut h, "host.transfer.capture", json!({}))?
        .get("error")
        .is_some());
    h.window_suspended = true;
    assert_eq!(
        call(&mut h, EXPORT, args(&path))?.pointer("/error/message"),
        Some(&json!("locked"))
    );
    assert!(!path.exists());
    Ok(())
}

#[test]
fn transfer_no_partial_file_or_clobber() -> Test {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("move.gst");
    assert!(file::publish(&path, |f| {
        f.write_all(b"incomplete")?;
        Err(std::io::ErrorKind::WriteZero.into())
    })
    .is_err());
    assert_eq!(fs::read_dir(tmp.path())?.count(), 0);
    fs::write(&path, b"already here")?;
    assert!(file::publish(&path, |f| f.write_all(b"new")).is_err());
    assert_eq!(fs::read(path)?, b"already here");
    assert_eq!(fs::read_dir(tmp.path())?.count(), 1);
    Ok(())
}

/// A transfer file is checked with its password without a write: the
/// answer holds the header, the address and counts, each refusal has a code
/// of its own, and neither the file nor the open profile changes.
#[test]
fn a_transfer_file_is_checked_without_a_write_and_every_refusal_is_told_apart() -> Test {
    const VERIFY: &str = "host.profile.verify_transfer";
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let path = dir.join("move.gst");
    let mut h = host(dir)?;
    let check = |h: &mut Host, file: &Path, password: &str| -> Result<Value, String> {
        let reply = call(h, VERIFY, json!({"transfer_password":password,"path":file}))?;
        let text = reply.to_string();
        if [OWNER, PASSWORD, "Ива", "wrong test passphrase"].iter().any(|s| text.contains(s)) {
            return Err("the check returned confidential input".into());
        }
        Ok(reply)
    };
    let refused = |reply: &Value| reply.pointer("/error/message").and_then(Value::as_str).map(str::to_owned);
    assert_eq!(refused(&check(&mut h, &path, PASSWORD)?).as_deref(), Some("locked"));
    opened(&mut h)?;
    ok(&mut h, "paycore.identity.create", json!({}))?;
    let peer = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
    ok(&mut h, "paycore.contacts.set", json!({"key":peer, "name":"Ива"}))?;
    ok(&mut h, EXPORT, args(&path))?;
    let data = fs::read(&path)?;
    let before = ok(&mut h, "paycore.contacts.list", json!({}))?;

    let found = check(&mut h, &path, PASSWORD)?;
    let found = found.get("result").ok_or("the check refused its own file")?;
    assert_eq!(found["bytes"], json!(data.len()));
    assert_eq!((&found["version"], &found["network"]), (&json!("0.5.5"), &json!("automated")));
    assert!(found["created"].as_u64().is_some_and(|at| at > 0) && found["address"].as_str().is_some_and(|a| !a.is_empty()));
    assert_eq!((&found["contacts"], &found["messages"], &found["payments"], &found["messenger"]), (&json!(1), &json!(0), &json!(0), &json!(true)));
    assert_eq!(found.as_object().map(serde_json::Map::len), Some(13), "nothing but the listed fields");
    let same = json!({"contacts":0,"messages":0,"payments":0,"groups":0,"edited":0,"removed":0,"messenger":false,"receiving":false});
    assert_eq!(found["since"], same);

    let other = |name: &str, bytes: &[u8]| -> Result<PathBuf, std::io::Error> {
        let file = dir.join(name);
        fs::write(&file, bytes)?;
        Ok(file)
    };
    let mut flipped = data.clone();
    if let Some(byte) = flipped.get_mut(100) { *byte ^= 1; }
    let mut network = data.clone();
    if let Some(byte) = network.get_mut(17) { *byte = 1; }
    let mut format = data.clone();
    // 1 has a password, 2 is a copy the wallet made by itself
    if let Some(byte) = format.get_mut(16) { *byte = 3; }
    let mut joined = data.clone();
    joined.push(0);
    for (name, bytes, password, code) in [
        ("wrong.gst", data.as_slice(), "wrong test passphrase", "transfer_password_or_damaged"),
        ("short-word.gst", data.as_slice(), "short", "transfer_password"),
        ("flipped.gst", flipped.as_slice(), PASSWORD, "transfer_password_or_damaged"),
        ("network.gst", network.as_slice(), PASSWORD, "transfer_other_network"),
        ("format.gst", format.as_slice(), PASSWORD, "transfer_format"),
        ("cut.gst", data.get(..data.len().saturating_sub(5)).ok_or("fixture")?, PASSWORD, "transfer_damaged"),
        ("joined.gst", joined.as_slice(), PASSWORD, "transfer_damaged"),
        ("text.gst", b"this is not a transfer file, only as long as its header would be!".as_slice(), PASSWORD, "transfer_not_a_file"),
        ("empty.gst", b"".as_slice(), PASSWORD, "transfer_not_a_file"),
    ] {
        let file = other(name, bytes)?;
        assert_eq!(refused(&check(&mut h, &file, password)?).as_deref(), Some(code), "{name}");
    }
    assert_eq!(refused(&check(&mut h, &dir.join("absent.gst"), PASSWORD)?).as_deref(), Some("transfer_read"));
    assert_eq!(refused(&check(&mut h, &other("name.txt", &data)?, PASSWORD)?).as_deref(), Some("transfer_path"));
    assert_eq!(refused(&check(&mut h, dir, PASSWORD)?).as_deref(), Some("transfer_path"));
    assert_eq!(refused(&check(&mut h, Path::new("move.gst"), PASSWORD)?).as_deref(), Some("transfer_path"));
    assert!(call(&mut h, VERIFY, json!({"transfer_password":PASSWORD,"path":path,"extra":1}))?.get("error").is_some());

    // nothing changed: the file, the profile's contacts, and the file can still not be overwritten
    assert_eq!(fs::read(&path)?, data);
    assert_eq!(ok(&mut h, "paycore.contacts.list", json!({}))?, before);

    // a contact and a message after the copy: the check of the same file tells both
    ok(&mut h, "paycore.contacts.set", json!({"key":"c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5", "name":"Ива вторая"}))?;
    ok(&mut h, "paycore.messages.archive", json!({"key":peer, "items":[{"id":"07".repeat(32), "dir":"in", "at":1_800_000_000u64, "text":"Ива пишет"}]}))?;
    let later = check(&mut h, &path, PASSWORD)?;
    let mut grown = same;
    if let Some(fields) = grown.as_object_mut() {
        fields.insert("contacts".into(), json!(1));
        fields.insert("messages".into(), json!(1));
    }
    assert_eq!(later.pointer("/result/since"), Some(&grown));
    assert_eq!(later.pointer("/result/contacts"), Some(&json!(1)), "the file itself is as it was");
    // the comparison is no method of its own
    assert!(call(&mut h, "host.transfer.changes", json!({}))?.get("error").is_some());
    assert_eq!(fs::read(&path)?, data);
    h.window_suspended = true;
    assert_eq!(refused(&check(&mut h, &path, PASSWORD)?).as_deref(), Some("locked"));
    Ok(())
}

#[test]
fn vector_real_host_restart_and_independent_reader() -> Test {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let path = dir.join("move.gst");
    let mut h = host(dir)?;
    let phrase = opened(&mut h)?;
    let key = ok(&mut h, "paycore.identity.create", json!({}))?;
    let peer = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
    ok(
        &mut h,
        "paycore.contacts.set",
        json!({"key":peer, "name":"Ива"}),
    )?;
    ok(&mut h, "host.lock", json!({}))?;
    drop(h);
    fs::write(
        dir.join("ui.txt"),
        "lang=ru\ninterface=flow\nunknown=do-not-echo\n",
    )?;
    fs::write(dir.join("own-nodes.txt"), "https://node.invalid\n")?;
    let mut h = host(dir)?;
    ok(&mut h, "host.unlock", json!({"password":OWNER}))?;
    let response = ok(&mut h, EXPORT, args(&path))?;
    let data = fs::read(&path)?;
    assert!(response == json!({"bytes":data.len()}));
    let doc = reader::read(&data[..], Network::Automated, PASSWORD)
        .map_err(|_| "reader refused vector")?;
    let plain = Zeroizing::new(serde_json::to_string(&doc)?);
    let secrets =
        crate::profile::open(&dir.join("profile"), OWNER.as_bytes(), 10).map_err(|_| "fixture")?;
    let root = Zeroizing::new(hex::encode(&*secrets.root));
    let seed = Zeroizing::new(hex::encode(secrets.seed.as_slice()));
    for forbidden in [OWNER, PASSWORD, &phrase, &root, &seed, "do-not-echo"] {
        assert!(
            !plain.contains(forbidden)
                && !data
                    .windows(forbidden.len())
                    .any(|s| s == forbidden.as_bytes())
        );
    }
    assert!(!data.windows(peer.len()).any(|s| s == peer.as_bytes()));
    assert!(plain.contains("https://node.invalid") && plain.contains("interface=flow"));
    let w = &doc.snapshot.wallet;
    assert!(
        w.contacts.len() == 1
            && w.contacts
                .first()
                .is_some_and(|c| c.key == peer && c.name == "Ива")
    );
    assert!(w
        .nostr
        .as_ref()
        .is_some_and(|n| key.get("public").and_then(Value::as_str) == Some(n.public.as_str())));
    let extra = Zeroizing::new(plain.replacen('{', "{\"extra\":0,", 1));
    assert!(reader::parse(extra.as_bytes(), Network::Automated).is_err());
    for (from, to) in [
        (r#""version":"0.5.5""#, r#""version":"0.5.5A""#),
        (r#""checked":false"#, r#""checked":false,"extra":0"#),
        (r#""checked":false"#, r#""checked":false,"checked":false"#),
        (r#""glaux_invite":null,"#, ""),
    ] {
        assert!(plain.contains(from));
        let bad = Zeroizing::new(plain.replacen(from, to, 1));
        assert!(reader::parse(bad.as_bytes(), Network::Automated).is_err());
    }
    for offset in [0, 16, 17] {
        let mut other = data.clone();
        *other.get_mut(offset).ok_or("header")? ^= 1;
        assert!(reader::read(other.as_slice(), Network::Automated, PASSWORD).is_err());
    }
    let unknown = file::unknown_field_vector(extra.as_bytes(), PASSWORD.as_bytes())
        .map_err(|_| "test envelope")?;
    assert!(reader::read(unknown.as_slice(), Network::Automated, PASSWORD).is_err());
    assert!(reader::parse(plain.as_bytes(), Network::Test).is_err());
    let mut duplicate = data.clone();
    duplicate.extend_from_slice(&data);
    assert!(reader::read(&duplicate[..], Network::Automated, PASSWORD).is_err());
    let short = data.get(..data.len().saturating_sub(1)).ok_or("length")?;
    assert!(reader::read(short, Network::Automated, PASSWORD).is_err());
    assert!(reader::read(&data[..], Network::Test, PASSWORD).is_err());
    let mut corrupt = data.clone();
    *corrupt.get_mut(62).ok_or("body")? ^= 1;
    assert!(reader::read(&corrupt[..], Network::Automated, PASSWORD).is_err());
    assert!(reader::read(&data[..], Network::Automated, "wrong test passphrase").is_err());
    let mut large = data.clone();
    large
        .get_mut(58..62)
        .ok_or("header")?
        .copy_from_slice(&67_108_865u32.to_le_bytes());
    assert!(reader::read(&large[..], Network::Automated, PASSWORD).is_err());
    if let Some(target) = std::env::var_os("GS055_VECTORS") {
        large_archive(doc)?;
        fs::create_dir_all(&target)?;
        let dir = Path::new(&target);
        fs::write(dir.join("automated.gst"), &data)?;
        fs::write(dir.join("damaged.gst"), &corrupt)?;
        fs::write(dir.join("short.gst"), short)?;
        fs::write(dir.join("joined.gst"), &duplicate)?;
        fs::write(dir.join("unknown.gst"), &*unknown)?;
    }
    Ok(())
}

// Stress the document independently of the journal's compaction policy.
// No copy of this large synthetic conversation set goes into the repository.
fn large_archive(mut doc: Document) -> Test {
    use fly_paycore_wallet::{
        transfer::{Contact, Message, MessageState},
        MAX_CONTACTS, MAX_MESSAGES_PER_CONTACT, MAX_MESSAGE_LEN,
    };
    doc.snapshot.wallet.contacts.clear();
    let mut id = 0u64;
    for index in 0..MAX_CONTACTS {
        let key = ed25519_dalek::SigningKey::from_bytes(&[u8::try_from(index)?; 32])
            .verifying_key()
            .to_bytes();
        doc.snapshot.wallet.contacts.push(Contact {
            key: hex::encode(key),
            name: format!("Mail {index}"),
            address: None,
            checked: false,
            chat_only: false,
            glaux_invite: Some("fixture-invite".to_owned()),
        });
        for _ in 0..MAX_MESSAGES_PER_CONTACT {
            id = id.saturating_add(1);
            doc.snapshot.wallet.messages.push(Message {
                contact: hex::encode(key),
                id: format!("{id:064x}"),
                out: false,
                at: id,
                text: "a".repeat(MAX_MESSAGE_LEN),
                state: MessageState::Archived,
            });
        }
    }
    doc.validate(Network::Automated)?;
    let bytes =
        file::seal(&doc, Network::Automated, PASSWORD.as_bytes()).map_err(|_| "large seal")?;
    let recovered =
        reader::read(bytes.as_slice(), Network::Automated, PASSWORD).map_err(|_| "large vector")?;
    assert_eq!(
        recovered.snapshot.wallet.messages.len(),
        usize::try_from(id)?
    );
    println!("large archive {id} messages, {} bytes", bytes.len());
    drop(recovered);
    drop(bytes);
    for message in &mut doc.snapshot.wallet.messages {
        message.text = "\u{1}".repeat(MAX_MESSAGE_LEN);
    }
    let oversized = file::seal(&doc, Network::Automated, PASSWORD.as_bytes());
    assert!(oversized.is_err_and(|e| e.kind == "transfer_limit" && e.reason == "wallet"));
    Ok(())
}

#[test]
#[cfg(feature = "exchange-orkoswap")]
fn transfer_stored_vectors_match_the_reader() -> Test {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/test-vectors/0.5.5");
    for name in ["damaged", "short", "joined", "unknown"] {
        let f = fs::File::open(dir.join(format!("{name}.gst")))?;
        assert!(
            reader::read(f, Network::Automated, PASSWORD).is_err(),
            "{name}"
        );
    }
    for (name, contacts, payments) in [("automated", 1, 0), ("history", 2, 3)] {
        let f = fs::File::open(dir.join(format!("{name}.gst")))?;
        let doc = reader::read(f, Network::Automated, PASSWORD).map_err(|_| "stored vector")?;
        assert_eq!(doc.snapshot.wallet.contacts.len(), contacts);
        assert_eq!(doc.snapshot.wallet.payments.len(), payments);
    }
    Ok(())
}

#[test]
fn vector_full_profile_verifies_each_payment_and_module() -> Test {
    let tmp = tempfile::tempdir()?;
    let mut h = host(tmp.path())?;
    h.setup.after_create = Some(fixture::seed);
    let phrase = opened(&mut h)?;
    ok(&mut h, "host.lock", json!({}))?;
    let secrets =
        crate::profile::open(&h.places.profile, OWNER.as_bytes(), 10).map_err(|_| "fixture")?;
    crate::board::Service::new(&h.places, &secrets).seed_transfer_test()?;
    #[cfg(feature = "exchange-orkoswap")]
    crate::exchange::Service::new(&h.places, &secrets).seed_transfer_test()?;
    drop(secrets);
    drop(h);
    let mut h = host(tmp.path())?;
    ok(&mut h, "host.unlock", json!({"password":OWNER}))?;
    let path = tmp.path().join("history.gst");
    let response = ok(&mut h, EXPORT, args(&path))?;
    let data = fs::read(&path)?;
    assert!(response == json!({"bytes":data.len()}));
    let mut doc =
        reader::read(data.as_slice(), Network::Automated, PASSWORD).map_err(|_| "full profile")?;
    let plain = Zeroizing::new(serde_json::to_string(&doc)?);
    for forbidden in [
        OWNER,
        PASSWORD,
        phrase.as_str(),
        "excluded-group-envelope",
        "excluded-payment-envelope",
    ] {
        assert!(!plain.contains(forbidden));
    }
    assert!(plain.contains("fixture-invite") && plain.contains("Фото") && plain.contains("архив"));
    #[cfg(feature = "exchange-orkoswap")]
    assert!(plain.contains("local-test-token") && plain.contains(&"01".repeat(16)));
    let wallet = &mut doc.snapshot.wallet;
    assert_eq!(wallet.groups.len(), 1);
    assert_eq!(wallet.kept.len(), 1);
    assert_eq!(wallet.contact_links.len(), 1);
    assert_eq!(wallet.payments.len(), 3);
    for (amount, via_contact, proof) in [
        (100_000_000, true, true),
        (200_000_000, false, true),
        (300_000_000, false, false),
    ] {
        let p = wallet
            .payments
            .iter()
            .find(|p| p.amount == amount)
            .ok_or("missing payment")?;
        assert!(
            p.contact.is_some() == via_contact && p.proof.is_some() == proof && p.fee.is_some()
        );
    }
    let p = wallet
        .payments
        .iter_mut()
        .find(|p| p.proof.is_some())
        .ok_or("proof")?;
    p.amount = 1;
    assert!(doc.validate(Network::Automated).is_err());
    if let Some(target) = std::env::var_os("GS055_VECTORS") {
        fs::create_dir_all(&target)?;
        fs::write(Path::new(&target).join("history.gst"), data)?;
    }
    Ok(())
}

/// A profile moved without its guard: the exchange state stays unreadable for
/// good, and the owner can still take everything else along.
#[test]
#[cfg(feature = "exchange-orkoswap")]
fn a_profile_without_its_exchange_witness_is_saved_once_the_owner_confirms() -> Test {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("moved.gst");
    let mut h = host(tmp.path())?;
    opened(&mut h)?;
    let instance = h.runner.as_ref().ok_or("wallet")?.instance;
    ok(&mut h, "host.lock", json!({}))?;
    let witness = crate::session::guard_path(&h.places, &instance)?.join("exchange-state").join("state.bin");
    fs::remove_file(&witness)?;
    ok(&mut h, "host.unlock", json!({"password":OWNER}))?;
    let refusal = call(&mut h, EXPORT, args(&path))?;
    assert_eq!(refusal.pointer("/error/message"), Some(&json!("transfer_exchange_unreadable")));
    assert!(!path.exists());
    let mut confirmed = args(&path);
    confirmed.as_object_mut().ok_or("params")?.insert("without_exchange".into(), json!(true));
    ok(&mut h, EXPORT, confirmed)?;
    let doc = reader::read(fs::read(&path)?.as_slice(), Network::Automated, PASSWORD).map_err(|_| "moved profile")?;
    assert!(doc.snapshot.exchange.is_none());
    assert!(!witness.exists(), "the old state is not trusted again");
    Ok(())
}

#[test]
fn transfer_refuses_open_payment_without_a_file() -> Test {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("blocked.gst");
    let mut h = host(tmp.path())?;
    h.setup.after_create = Some(|c, k, extra| {
        fixture::seed(c, k, extra)?;
        c.send_prepare(400_000_000, 0, None, false)
            .map_err(|_| "prepare")?;
        Ok(())
    });
    opened(&mut h)?;
    let refusal = call(&mut h, EXPORT, args(&path))?;
    assert_eq!(
        refusal.pointer("/error/message"),
        Some(&json!("transfer_pending"))
    );
    assert!(refusal
        .pointer("/error/data/reason")
        .and_then(Value::as_str)
        .is_some_and(|s| s.starts_with("payment:") && s.len() == 40));
    assert!(!path.exists());
    Ok(())
}

#[test]
fn transfer_refuses_inbox_and_unfinished_order_after_restart_without_a_file() -> Test {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("blocked.gst");
    let mut h = host(tmp.path())?;
    opened(&mut h)?;
    let instance = h.runner.as_ref().ok_or("wallet")?.instance;
    let base = crate::session::glaux_dir(&h.places.profile, &instance).join("glaux-mail-v1");
    let id = "ab".repeat(32);
    fs::create_dir_all(base.join("inbox"))?;
    fs::create_dir_all(base.join("replies"))?;
    let letter = base.join("inbox").join(format!("{id}.pending"));
    fs::write(&letter, b"fixture")?;
    let refusal = call(&mut h, EXPORT, args(&path))?;
    assert_eq!(
        refusal.pointer("/error/data/reason"),
        Some(&json!(format!("mail:{id}")))
    );
    assert!(!path.exists());
    #[cfg(feature = "exchange-orkoswap")]
    {
        ok(&mut h, "host.lock", json!({}))?;
        fs::rename(&letter, letter.with_extension("done"))?;
        let secrets =
            crate::profile::open(&h.places.profile, OWNER.as_bytes(), 10).map_err(|_| "fixture")?;
        crate::exchange::Service::new(&h.places, &secrets).pending_transfer_test()?;
        ok(&mut h, "host.unlock", json!({"password":OWNER}))?;
        let refusal = call(&mut h, EXPORT, args(&path))?;
        assert_eq!(
            refusal.pointer("/error/data/reason"),
            Some(&json!("exchange:order"))
        );
        assert!(!path.exists());
    }
    Ok(())
}

/// The words and a copy make a new profile with the contacts, the
/// messages and the history. Every refusal leaves no profile, and a profile
/// that exists is never touched.
#[test]
fn a_copy_restores_a_new_profile_whole_and_never_touches_an_existing_one() -> Test {
    const RESTORE: &str = "host.profile.restore_transfer";
    let tmp = tempfile::tempdir()?;
    let old = tmp.path().join("old");
    let path = tmp.path().join("move.gst");
    let mut h = host(&old)?;
    h.setup.after_create = Some(fixture::seed);
    let phrase = opened(&mut h)?;
    fs::write(old.join("ui.txt"), "lang=ru\ntint=aurora\nunknown=do-not-echo\n")?;
    fs::write(old.join("own-nodes.txt"), "https://node.invalid\n")?;
    ok(&mut h, EXPORT, args(&path))?;
    let data = fs::read(&path)?;
    let first = reader::read(data.as_slice(), Network::Automated, PASSWORD).map_err(|_| "copy")?;

    let request = |words: &str, file: &Path, password: &str| {
        json!({"password":OWNER,"network":"automated","mnemonic":words,
            "transfer_password":password,"transfer_path":file})
    };
    let kind = |reply: &Value| reply.pointer("/error/message").and_then(Value::as_str).map(str::to_owned);
    // the wallet that made the copy is open here: nothing replaces it
    let before = ok(&mut h, "paycore.contacts.list", json!({}))?;
    assert_eq!(kind(&call(&mut h, RESTORE, request(&phrase, &path, PASSWORD))?).as_deref(), Some("profile_exists"));
    assert_eq!(ok(&mut h, "paycore.contacts.list", json!({}))?, before);
    ok(&mut h, "host.lock", json!({}))?;
    drop(h);

    let new = tmp.path().join("new");
    let mut h = host(&new)?;
    let mut flipped = data.clone();
    if let Some(byte) = flipped.get_mut(100) { *byte ^= 1; }
    let mut network = data.clone();
    if let Some(byte) = network.get_mut(17) { *byte = 1; }
    let bad = tmp.path().join("flipped.gst");
    fs::write(&bad, flipped)?;
    let foreign = tmp.path().join("network.gst");
    fs::write(&foreign, network)?;
    let stranger = grin_keychain::mnemonic::from_entropy(&[7; 32]).map_err(|_| "words")?;
    for (words, file, password, code) in [
        (phrase.as_str(), &path, "wrong test passphrase", "transfer_password_or_damaged"),
        (phrase.as_str(), &bad, PASSWORD, "transfer_password_or_damaged"),
        (phrase.as_str(), &foreign, PASSWORD, "transfer_other_network"),
        (stranger.as_str(), &path, PASSWORD, "transfer_other_wallet"),
        ("not twelve words", &path, PASSWORD, "bad_mnemonic"),
    ] {
        let reply = call(&mut h, RESTORE, request(words, file, password))?;
        assert_eq!(kind(&reply).as_deref(), Some(code));
        let text = reply.to_string();
        assert!(![OWNER, PASSWORD, "Ива", phrase.as_str()].iter().any(|s| text.contains(s)));
        assert!(!crate::profile::exists(&h.places.profile), "{code} left a profile");
        let wallets = fs::read_dir(&h.places.profile).map(|d| d.filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).count()).unwrap_or(0);
        assert_eq!(wallets, 0, "{code} left a wallet");
    }

    let taken = ok(&mut h, RESTORE, request(&phrase, &path, PASSWORD))?;
    assert_eq!(taken, json!({"contacts":2,"messages":2,"payments":3,"groups":1,"unsent":0,"automatic_left":0,"window":["lang=ru","tint=aurora"]}));
    assert_eq!(fs::read(&path)?, data);
    // the window's lines are handed over, nothing of the network is written
    for name in ["ui.txt", "own-nodes.txt"] {
        assert!(!new.join(name).exists(), "{name}");
    }
    ok(&mut h, "host.unlock", json!({"password":OWNER}))?;
    let history = ok(&mut h, "paycore.history", json!({"paged":true}))?;
    assert_eq!(history.get("past").and_then(Value::as_array).map(Vec::len), Some(3));
    assert_eq!(history.get("sends"), Some(&json!([])));
    assert_eq!(ok(&mut h, "paycore.contacts.list", json!({}))?.as_array().map(Vec::len), before.as_array().map(Vec::len));

    // what the restored wallet saves is what it was given; coins come from the chain
    let again = tmp.path().join("again.gst");
    ok(&mut h, EXPORT, args(&again))?;
    let second = reader::read(fs::read(&again)?.as_slice(), Network::Automated, PASSWORD).map_err(|_| "second copy")?;
    let mut was = serde_json::to_value(&first.snapshot.wallet)?;
    let now = serde_json::to_value(&second.snapshot.wallet)?;
    assert_eq!(now.get("unrecorded"), Some(&json!([])));
    if let Some(fields) = was.as_object_mut() { fields.insert("unrecorded".into(), json!([])); }
    assert!(was == now, "the second copy differs from the first");

    // and it is kept: closed and opened again
    ok(&mut h, "host.lock", json!({}))?;
    drop(h);
    let mut h = host(&new)?;
    ok(&mut h, "host.unlock", json!({"password":OWNER}))?;
    let history = ok(&mut h, "paycore.history", json!({}))?;
    assert_eq!(history.get("past").and_then(Value::as_array).map(Vec::len), Some(3));
    assert_eq!(kind(&call(&mut h, RESTORE, request(&phrase, &path, PASSWORD))?).as_deref(), Some("profile_exists"));
    Ok(())
}
