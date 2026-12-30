//! The copy the wallet renews by itself (ADR-080), on real wallet processes.
use super::*;
use std::fs;

const PASSWORD: &str = "isolated copy by itself";
const BOB: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

fn name(host: &mut Proc, name: &str) -> TestResult {
    host.ok("paycore.contacts.set", json!({"key":BOB,"name":name}))?;
    Ok(())
}

/// Ask for a copy now and wait until the wallet is done with it.
fn copied(host: &mut Proc) -> TestResult<Value> {
    host.ok("host.copies.now", json!({}))?;
    std::thread::sleep(Duration::from_millis(300));
    let mut said = Value::Null;
    wait_for("the copy", || {
        said = host.ok("host.copies.status", json!({}))?;
        Ok(said["working"] == false && (!said["at"].is_null() || !said["problem"].is_null()))
    })?;
    Ok(said)
}

fn files(folder: &std::path::Path) -> TestResult<Vec<PathBuf>> {
    let mut found: Vec<_> = fs::read_dir(folder).checked()?.filter_map(Result::ok).map(|entry| entry.path()).collect();
    found.sort();
    Ok(found)
}

#[test]
fn a_copy_is_renewed_by_itself_and_given_back_for_the_words() -> TestResult {
    let t = Temp::new("copies")?;
    let folder = t.0.join("chosen");
    fs::create_dir(&folder).checked()?;
    let mut host = Proc::start(HOST_TEST, &t.0, "p", None)?;
    let phrase = create(&mut host, PASSWORD, &[])?;
    host.ok("host.unlock", json!({"password":PASSWORD}))?;
    host.ok("paycore.identity.create", json!({}))?;
    name(&mut host, "Bob")?;
    let said = host.ok("host.copies.status", json!({}))?;
    assert_eq!((&said["available"], &said["folder"], &said["at"]), (&json!(true), &Value::Null, &Value::Null));
    assert!(files(&folder)?.is_empty(), "nothing is written before a folder is chosen");
    // the wallet's own folder, and what is no folder
    for wrong in [t.0.join("p"), t.0.join("none"), PathBuf::from("relative")] {
        assert_eq!(host.kind("host.copies.choose", json!({"folder":wrong}))?, "transfer_path", "{wrong:?}");
    }
    host.ok("host.copies.choose", json!({"folder":folder}))?;
    let said = copied(&mut host)?;
    assert_eq!((&said["problem"], &said["unfinished"]), (&Value::Null, &json!(0)));
    let file = files(&folder)?.pop().checked()?;
    assert_eq!(file.file_name().and_then(|n| n.to_str()), said["file"].as_str());
    let first = fs::read(&file).checked()?;
    let checked = host.ok("host.profile.verify_transfer", json!({"path":file}))?;
    assert_eq!((&checked["contacts"], &checked["unfinished"], &checked["since"]["contacts"]), (&json!(1), &json!(0), &json!(0)));

    // nothing changed: the file stays as it is; a change: it is renewed
    copied(&mut host)?;
    assert_eq!(fs::read(&file).checked()?, first);
    name(&mut host, "Robert")?;
    copied(&mut host)?;
    let second = fs::read(&file).checked()?;
    assert!(second != first && files(&folder)?.len() == 1);
    // the choice outlives a restart, and a missing file is written again
    assert_eq!(host.end()?.0, 0);
    fs::remove_file(&file).checked()?;
    let mut host = Proc::start(HOST_TEST, &t.0, "p", None)?;
    host.ok("host.unlock", json!({"password":PASSWORD}))?;
    copied(&mut host)?;
    assert!(file.exists());
    let _ = host.end()?;

    // other words do not open it and leave no profile behind
    let mut other = Proc::start(HOST_TEST, &t.0, "other", None)?;
    let foreign = create(&mut other, PASSWORD, &[])?;
    let _ = other.end()?;
    let mut new = Proc::start(HOST_TEST, &t.0, "new", None)?;
    let back = |phrase: &str| json!({"password":PASSWORD,"network":"automated","mnemonic":phrase,"transfer_path":file});
    assert_eq!(new.kind("host.profile.restore_transfer", back(&foreign))?, "transfer_words_or_damaged");
    assert_eq!(new.status()?["profile"], "none");
    // the words alone are enough
    let taken = new.ok("host.profile.restore_transfer", back(&phrase))?;
    assert_eq!((&taken["contacts"], &taken["unfinished"]), (&json!(1), &json!(0)));
    new.ok("host.unlock", json!({"password":PASSWORD}))?;
    assert_eq!(new.ok("paycore.contacts.list", json!({}))?["contacts"][0]["name"], "Robert");
    // the restored wallet does not write over the copy it came from
    let kept = fs::read(&file).checked()?;
    new.ok("host.copies.choose", json!({"folder":folder}))?;
    assert_eq!(copied(&mut new)?["problem"], Value::Null);
    assert_eq!((files(&folder)?.len(), fs::read(&file).checked()?), (2, kept));

    // a file of somebody else in its place is left alone and said
    let own = folder.join(copied(&mut new)?["file"].as_str().checked()?);
    fs::write(&own, b"notes of the owner").checked()?;
    assert_eq!(copied(&mut new)?["problem"], "copy_foreign");
    assert_eq!(fs::read(&own).checked()?, b"notes of the owner");
    // so is a folder that went away
    fs::rename(&folder, t.0.join("moved")).checked()?;
    assert_eq!(copied(&mut new)?["problem"], "copy_folder");
    fs::rename(t.0.join("moved"), &folder).checked()?;
    fs::remove_file(&own).checked()?;
    assert_eq!(copied(&mut new)?["problem"], Value::Null);
    // switched off, it writes no more
    fs::remove_file(&own).checked()?;
    assert_eq!(new.ok("host.copies.choose", json!({"folder":null}))?["folder"], Value::Null);
    new.ok("host.copies.now", json!({}))?;
    std::thread::sleep(Duration::from_millis(800));
    assert!(!own.exists());
    Ok(())
}

fn all(from: &std::path::Path, to: &std::path::Path) -> TestResult {
    fs::create_dir_all(to).checked()?;
    for entry in fs::read_dir(from).checked()?.filter_map(Result::ok) {
        let there = to.join(entry.file_name());
        if entry.path().is_dir() { all(&entry.path(), &there)?; } else { fs::copy(entry.path(), there).checked()?; }
    }
    Ok(())
}

/// The disk was lost and an older backup of the profile put back: it is the
/// same wallet, and the copy in the folder holds more than it does.
#[test]
fn an_older_profile_does_not_take_the_place_of_a_fuller_copy() -> TestResult {
    let t = Temp::new("copies-back")?;
    let folder = t.0.join("chosen");
    fs::create_dir(&folder).checked()?;
    let mut host = Proc::start(HOST_TEST, &t.0, "p", None)?;
    create(&mut host, PASSWORD, &[])?;
    host.ok("host.unlock", json!({"password":PASSWORD}))?;
    host.ok("paycore.identity.create", json!({}))?;
    name(&mut host, "Bob")?;
    host.ok("host.copies.choose", json!({"folder":folder}))?;
    let file = folder.join(copied(&mut host)?["file"].as_str().checked()?);
    assert_eq!(host.end()?.0, 0);
    all(&t.0.join("p"), &t.0.join("backup"))?;

    let mut host = Proc::start(HOST_TEST, &t.0, "p", None)?;
    host.ok("host.unlock", json!({"password":PASSWORD}))?;
    host.ok("paycore.contacts.set", json!({"key":"c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5","name":"Eve"}))?;
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(copied(&mut host)?["kept"], Value::Null, "its own older copy is renewed in place");
    assert_eq!((files(&folder)?.len(), host.end()?.0), (1, 0));
    let fuller = fs::read(&file).checked()?;

    fs::remove_dir_all(t.0.join("p")).checked()?;
    all(&t.0.join("backup"), &t.0.join("p"))?;
    let mut host = Proc::start(HOST_TEST, &t.0, "p", None)?;
    host.ok("host.unlock", json!({"password":PASSWORD}))?;
    let said = copied(&mut host)?;
    let kept = folder.join(said["kept"].as_str().checked()?);
    assert_eq!((fs::read(&kept).checked()?, files(&folder)?.len(), &said["problem"]), (fuller, 2, &Value::Null));
    assert_eq!(host.ok("host.profile.verify_transfer", json!({"path":kept}))?["contacts"], 2);
    // once is enough
    name(&mut host, "Robert")?;
    copied(&mut host)?;
    assert_eq!((files(&folder)?.len(), &host.status()?["copy_stopped"]), (2, &json!(false)));
    Ok(())
}

/// Closed right after its copy came into place, the wallet knows the file for
/// its own the next time. Deleted, it leaves nothing of the copies' choice.
#[test]
fn a_copy_finished_while_closing_is_not_taken_for_another_wallets() -> TestResult {
    let t = Temp::new("copies-closing")?;
    let folder = t.0.join("chosen");
    fs::create_dir(&folder).checked()?;
    let mut host = Proc::start(HOST_TEST, &t.0, "p", None)?;
    create(&mut host, PASSWORD, &[])?;
    host.ok("host.unlock", json!({"password":PASSWORD}))?;
    host.ok("paycore.identity.create", json!({}))?;
    name(&mut host, "Bob")?;
    host.ok("host.copies.choose", json!({"folder":folder}))?;
    let file = folder.join(copied(&mut host)?["file"].as_str().checked()?);
    for (turn, label) in ["Robert", "Rob"].into_iter().enumerate() {
        std::thread::sleep(Duration::from_millis(1100));
        let before = fs::read(&file).checked()?;
        name(&mut host, label)?;
        host.ok("host.copies.now", json!({}))?;
        wait_for("the file", || Ok(fs::read(&file).is_ok_and(|now| now != before)))?;
        assert_eq!(host.end()?.0, 0);
        host = Proc::start(HOST_TEST, &t.0, "p", None)?;
        host.ok("host.unlock", json!({"password":PASSWORD}))?;
        std::thread::sleep(Duration::from_millis(1100));
        name(&mut host, &format!("{label} again"))?;
        let said = copied(&mut host)?;
        assert_eq!((&said["kept"], files(&folder)?.len()), (&Value::Null, 1), "{turn}");
    }
    let _ = host.end()?;
    Ok(())
}

#[test]
fn an_unfinished_payment_does_not_hold_the_copy_back() -> TestResult {
    let t = Temp::new("copies-open")?;
    let folder = t.0.join("chosen");
    fs::create_dir(&folder).checked()?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let peer = chain.peer()?;
    let mut host = Proc::with_chain(HOST_TEST, &t.0, "p", None, &peer)?;
    let funds = create(&mut host, PASSWORD, &[])?;
    host.ok("host.unlock", json!({"password":PASSWORD}))?;
    chain.mine(11, BlockFacts { outputs: vec![coin(&funds, 5 * GRIN, 0)?], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("funds", || Ok(host.spendable()? != "0"))?;
    host.ok("paycore.send.prepare", json!({"amount":GRIN.to_string()}))?;
    let file_password = "synthetic-transfer-password";
    assert_eq!(host.kind("host.profile.export_transfer", json!({"password":PASSWORD,"new_password":file_password,
        "repeat_password":file_password,"path":folder.join("move.gst")}))?, "transfer_pending");
    host.ok("host.copies.choose", json!({"folder":folder}))?;
    let said = copied(&mut host)?;
    assert_eq!((&said["problem"], &said["unfinished"]), (&Value::Null, &json!(1)));
    let file = files(&folder)?.pop().checked()?;
    let checked = host.ok("host.profile.verify_transfer", json!({"path":file}))?;
    assert_eq!((&checked["payments"], &checked["unfinished"]), (&json!(0), &json!(1)));
    Ok(())
}

/// Nothing could open a copy whose words nobody has.
#[test]
fn there_is_no_copy_before_the_words_are_written_down() -> TestResult {
    let t = Temp::new("copies-words")?;
    let folder = t.0.join("chosen");
    fs::create_dir(&folder).checked()?;
    let mut host = Proc::start(HOST_TEST, &t.0, "p", None)?;
    host.ok("host.profile.create", json!({"password":PASSWORD,"network":"automated","require_backup_confirmation":true}))?;
    host.ok("host.unlock", json!({"password":PASSWORD}))?;
    assert_eq!(host.kind("host.copies.choose", json!({"folder":folder}))?, "words_first");
    assert!(files(&folder)?.is_empty());
    Ok(())
}
