//! People who add each other by a one-time link: whole host processes, a folder
//! in place of the relay, a chain that the test writes. The password is given at
//! the door and nowhere else.
use super::*;

const PASSWORD: &str = "asked at the door";

struct Town {
    temp: Temp,
    chain: Chain,
}

impl Town {
    fn new(tag: &str) -> TestResult<Self> {
        let temp = Temp::new(tag)?;
        let preferences = json!({"direct_chat":true,"relay":"","payments_without_tor":true,"socks_proxy":""});
        std::fs::write(temp.0.join("nostr-route.json"), preferences.to_string()).checked()?;
        let chain = Chain::new(&temp.0)?;
        chain.old(0, 1, Vec::new())?;
        Ok(Self { temp, chain })
    }

    /// The wallet of `name`, open.
    fn open(&self, name: &str) -> TestResult<Proc> {
        let mut host = self.start(name)?;
        host.ok("host.unlock", json!({"password":PASSWORD}))?;
        wait_for("the relay", || Ok(host.phase()? == "ready"))?;
        Ok(host)
    }

    fn start(&self, name: &str) -> TestResult<Proc> {
        let mut command = host_command(HOST_TEST, &self.temp.0, name);
        command.arg("--chain").arg(CHAIN).arg("--chain-peer").arg(self.chain.peer()?).arg("--chain-no-tor")
            .arg("--transport").arg(STUB).arg("--relay").arg(self.temp.relay()?)
            .env("GRINSIGHT_TEST_BOOK", "1");
        Proc::spawn(command)
    }

    /// A new wallet whose owner has not said a name yet. Answers with its recovery phrase.
    fn settle(&self, name: &str) -> TestResult<(Proc, String)> {
        let mut host = self.start(name)?;
        let phrase = create(&mut host, PASSWORD, &[])?;
        host.ok("host.unlock", json!({"password":PASSWORD}))?;
        host.ok("paycore.identity.create", json!({}))?;
        wait_for("the relay and the time", || {
            Ok(host.phase()? == "ready" && host.ok("paycore.wallet.chain_status", json!({}))?["confirmed_time"].as_u64().is_some())
        })?;
        // the chain has to have said what it checks: a loaded computer takes its time
        host.ok("paycore.receive.set_auto", json!({"on":true}))?;
        Ok((host, phrase))
    }

    /// The requests and the answers to them that lie at the relay.
    fn letters(&self) -> usize {
        let mut found = Vec::new();
        let _ = files(&self.temp.0.join("relay"), &mut found);
        found.iter().filter(|(path, _)| path.extension().is_some_and(|x| x == "invite")).count()
    }
}

/// The name is asked once: the second link of the same owner needs none.
fn share(host: &mut Proc, name: &str) -> TestResult<String> {
    assert_eq!(host.ok("host.contact_v2.share", json!({"purpose":"link"}))?, json!({"state":"name"}));
    assert_eq!(host.ok("host.contact_v2.share", json!({"purpose":"link","name":name}))?["state"], "ready");
    let shared = host.ok("host.contact_v2.share", json!({"purpose":"link"}))?;
    assert_eq!((&shared["state"], &shared["name"], &shared["lasts"]), (&json!("ready"), &json!(name), &json!(7 * 86400)));
    Ok(shared["link"].as_str().checked()?.to_owned())
}

/// The guest: opened the link, pressed "Add".
fn add(host: &mut Proc, link: &str, name: &str) -> TestResult {
    let before = contacts(host)?;
    let asked = host.ok("host.contact_v2.add", json!({"link":link,"confirm_add":true,"introduce":true}))?;
    assert_eq!(asked, json!({"added":false,"state":"name"}));
    assert_eq!(contacts(host)?, before, "nobody is added until the name is said");
    let added = host.ok("host.contact_v2.add", json!({"link":link,"confirm_add":true,"introduce":true,"name":name}))?;
    assert_eq!((&added["new"], &added["queued"]), (&json!(true), &json!(true)));
    Ok(())
}

fn requests(host: &mut Proc) -> TestResult<Value> {
    host.ok("host.chat_requests", json!({"action":"status"}))
}

fn contacts(host: &mut Proc) -> TestResult<Vec<Value>> {
    Ok(host.ok("paycore.contacts.list", json!({}))?["contacts"].as_array().checked()?.clone())
}

fn person(host: &mut Proc, name: &str) -> TestResult<Option<Value>> {
    Ok(contacts(host)?.into_iter().find(|c| c["name"] == name))
}

fn proved(host: &mut Proc, name: &str) -> TestResult<bool> {
    Ok(person(host, name)?.is_some_and(|c| c["proof"] == "link" && !c["address"].is_null()))
}

fn pays_without_a_question(from: &mut Proc, to: &mut Proc, name: &str) -> TestResult {
    let whom = person(from, name)?.checked()?;
    let payment = from.ok("paycore.send.prepare", json!({"amount":GRIN.to_string(),"deliver_to":whom["key"]}))?;
    let op = json!({"op":payment["op"]});
    wait_for("the answer to the payment", || Ok(from.ok("paycore.send.status", op.clone())?["reply_held"] == true))?;
    assert!(!to.events.lock().checked()?.iter().any(|e| e.pointer("/params/event/kind") == Some(&json!("needs_approval"))));
    Ok(())
}

/// Acceptance of the decision: two taps of the guest, none of the host, no
/// password, and the two wallets are never online together.
#[test]
fn two_wallets_that_never_meet_online_add_each_other_by_a_one_time_link() -> TestResult {
    let mut town = Town::new("personal-link")?;
    let (mut anna, phrase) = town.settle("Anna")?;
    let link = share(&mut anna, "Anna")?;
    assert_eq!(anna.end()?.0, 0);

    let (mut boris, _) = town.settle("Boris")?;
    let before = town.letters();
    add(&mut boris, &link, "Boris")?;
    // the address is there at once; until Anna answers it is only the word of the link
    let waiting = person(&mut boris, "Anna")?.checked()?;
    assert!(!waiting["address"].is_null() && waiting["address_claimed"] == true && waiting.get("proof").is_none());
    wait_for("the request at the relay", || Ok(town.letters() > before))?;
    assert_eq!(boris.end()?.0, 0);

    let before = town.letters();
    let mut anna = town.open("Anna")?;
    wait_for("Boris to be added by himself", || proved(&mut anna, "Boris"))?;
    let status = requests(&mut anna)?;
    assert_eq!(status["introductions"], json!([]), "nothing is asked");
    assert_eq!(status["doubts"], json!([]));
    assert_eq!(status["welcomed"].as_array().checked()?.len(), 1);
    assert_eq!((&status["welcomed"][0]["name"], &status["welcomed"][0]["how"], &status["welcomed"][0]["invited"]),
        (&json!("Boris"), &json!("link"), &json!(true)));
    assert_eq!(person(&mut anna, "Boris")?.checked()?["checked"], false, "nobody compared the words");
    let key = status["welcomed"][0]["key"].clone();
    let seen = anna.ok("host.chat_requests", json!({"action":"welcomed","key":"ab".repeat(32)}))?;
    assert_eq!(seen["welcomed"].as_array().checked()?.len(), 1, "somebody else was seen");
    anna.ok("host.chat_requests", json!({"action":"welcomed","key":key}))?;
    wait_for("the reply at the relay", || Ok(town.letters() > before))?;
    assert_eq!(anna.end()?.0, 0);

    let mut boris = town.open("Boris")?;
    wait_for("the reply of Anna", || proved(&mut boris, "Anna"))?;
    assert_eq!((contacts(&mut boris)?.len(), requests(&mut boris)?["introductions"].clone()), (1, json!([])));

    // now both are here: after a restart all is as it was, and money is taken without a question
    let mut anna = town.open("Anna")?;
    assert!(proved(&mut anna, "Boris")?);
    assert!(requests(&mut boris)?["welcomed"][0]["invited"] == false && proved(&mut boris, "Anna")?);
    assert_eq!((contacts(&mut anna)?.len(), requests(&mut anna)?["welcomed"].clone()), (1, json!([])));
    town.chain.mine(11, BlockFacts { outputs: vec![coin(&phrase, 8 * GRIN, 0)?], ..BlockFacts::default() })?;
    town.chain.empty(12)?;
    wait_for("the money of Anna", || Ok(anna.spendable()? == (8 * GRIN).to_string()))?;
    pays_without_a_question(&mut anna, &mut boris, "Boris")?;
    // Boris has read the words with Anna, and they are not the same: all of it is off at once
    let anna_id = person(&mut boris, "Anna")?.checked()?["person_id"].clone();
    let words = boris.ok("host.contact_v2.words", json!({"id":anna_id}))?["words"].clone();
    boris.ok("host.contact_v2.compare", json!({"id":anna_id,"words":words,"confirmed":false}))?;
    assert!(!proved(&mut boris, "Anna")?);
    Ok(())
}

/// The guest gives another link of the same person: the request goes again with
/// it. And whoever the guest has removed does not come back by answering.
#[test]
fn another_link_reaches_the_host_and_a_removed_person_does_not_return() -> TestResult {
    let town = Town::new("another-link")?;
    let (mut anna, _) = town.settle("Anna")?;
    let (dead, good) = (share(&mut anna, "Anna")?, anna.ok("host.contact_v2.share", json!({"purpose":"link"}))?["link"].as_str().checked()?.to_owned());
    let (mut boris, _) = town.settle("Boris")?;
    // the first link was revoked before Boris opened it
    let cards = requests(&mut anna)?["cards"].as_array().checked()?.clone();
    let used: Vec<_> = cards.iter().filter(|c| c["purpose"] == "link").map(|c| c["id"].clone()).collect();
    for id in used.iter().take(used.len().saturating_sub(1)) { anna.ok("host.chat_requests", json!({"action":"revoke","id":id}))?; }
    add(&mut boris, &dead, "Boris")?;
    std::thread::sleep(Duration::from_secs(3));
    assert!(person(&mut anna, "Boris")?.is_none());
    boris.ok("host.contact_v2.add", json!({"link":good,"confirm_add":true,"introduce":true}))?;
    wait_for("Boris by the second link", || proved(&mut anna, "Boris"))?;

    let (mut clara, _) = town.settle("Clara")?;
    let link = anna.ok("host.contact_v2.share", json!({"purpose":"link"}))?["link"].as_str().checked()?.to_owned();
    assert_eq!(anna.end()?.0, 0);
    add(&mut clara, &link, "Clara")?;
    let key = person(&mut clara, "Anna")?.checked()?["key"].clone();
    std::thread::sleep(Duration::from_secs(2));
    clara.ok("paycore.contacts.remove", json!({"key":key}))?;
    let mut anna = town.open("Anna")?;
    wait_for("Clara at Anna", || proved(&mut anna, "Clara"))?;
    wait_for("the answer of Anna", || Ok(requests(&mut clara)?["introductions"].as_array().checked()?.len() == 1))?;
    std::thread::sleep(Duration::from_secs(2));
    assert!(person(&mut clara, "Anna")?.is_none(), "she waits among the requests");
    Ok(())
}

/// The link came into other hands as well. Whoever is first, the first is put
/// on hold and the owner is asked once.
#[test]
fn two_people_with_one_link_are_one_question_and_no_automatic_payment() -> TestResult {
    for whose in ["first", "second", "neither"] {
        let town = Town::new(&format!("one-link-{whose}"))?;
        let (mut anna, _) = town.settle("Anna")?;
        let link = share(&mut anna, "Anna")?;
        let (mut boris, _) = town.settle("Boris")?;
        add(&mut boris, &link, "Boris")?;
        wait_for("the first", || proved(&mut anna, "Boris"))?;
        let (mut clara, _) = town.settle("Clara")?;
        add(&mut clara, &link, "Clara")?;
        wait_for("the question", || Ok(requests(&mut anna)?["doubts"].as_array().checked()?.len() == 1))?;
        let doubt = requests(&mut anna)?["doubts"][0].clone();
        assert_eq!((&doubt["people"][0]["name"], &doubt["people"][1]["name"]), (&json!("Boris"), &json!("Clara")));
        assert!(!proved(&mut anna, "Boris")? && person(&mut anna, "Clara")?.is_none());
        let who = match whose { "first" => doubt["people"][0]["key"].clone(), "second" => doubt["people"][1]["key"].clone(), _ => json!("nobody") };
        let answer = json!({"action":"whose","id":doubt["id"],"who":who,"shown":2});
        let status = anna.ok("host.chat_requests", answer.clone())?;
        assert_eq!(status["doubts"], json!([]));
        assert!(anna.call("host.chat_requests", answer)?.is_err(), "one question, one answer");
        match whose {
            "first" => {
                wait_for("Boris again", || proved(&mut anna, "Boris"))?;
                assert!(person(&mut anna, "Clara")?.is_none());
                assert_eq!(requests(&mut anna)?["introductions"], json!([]));
            }
            "second" => {
                wait_for("Clara", || proved(&mut anna, "Clara"))?;
                assert!(!proved(&mut anna, "Boris")? && person(&mut anna, "Boris")?.is_some());
            }
            _ => {
                assert!(!proved(&mut anna, "Boris")? && person(&mut anna, "Clara")?.is_none());
                assert_eq!(requests(&mut anna)?["introductions"].as_array().checked()?.len(), 1, "Clara may still be let in by hand");
                let waiting = anna.ok("host.contact_v2.inbox", json!({}))?["incoming"][0].clone();
                let taken = anna.ok("host.contact_v2.decide", json!({"id":waiting["id"],"link":waiting["link"],"accept":true}))?;
                assert_eq!((&taken["accepted"], &taken["connected"]), (&json!(true), &json!(true)));
                assert!(person(&mut anna, "Clara")?.checked()?.get("proof").is_none(), "one press lets a person in and proves nothing");
            }
        }
    }
    Ok(())
}

/// Behind a locked window the wallet takes nobody. A removed person is not
/// proved any more when added again without a new link.
#[test]
fn nobody_is_taken_behind_a_locked_window_and_a_removed_person_proves_nothing() -> TestResult {
    let town = Town::new("locked-window")?;
    let (mut anna, _) = town.settle("Anna")?;
    let link = share(&mut anna, "Anna")?;
    let (mut boris, _) = town.settle("Boris")?;
    anna.ok("host.window.suspend", json!({}))?;
    let before = town.letters();
    add(&mut boris, &link, "Boris")?;
    wait_for("the request at the relay", || Ok(town.letters() > before))?;
    std::thread::sleep(Duration::from_secs(4));
    anna.ok("host.unlock", json!({"password":PASSWORD}))?;
    let status = requests(&mut anna)?;
    assert!(status["welcomed"].as_array().checked()?.is_empty() || proved(&mut anna, "Boris")?);
    wait_for("Boris after the window is open", || proved(&mut anna, "Boris"))?;
    let boris_there = person(&mut anna, "Boris")?.checked()?;
    anna.ok("paycore.contacts.remove", json!({"key":boris_there["key"]}))?;
    std::thread::sleep(Duration::from_secs(3));
    anna.ok("paycore.contacts.add", json!({"key":boris_there["key"],"name":"Boris","chat_only":true,"address":boris_there["address"]}))?;
    std::thread::sleep(Duration::from_secs(2));
    assert!(!proved(&mut anna, "Boris")?);
    Ok(())
}

/// Shared before the words were written down, the card has no address. After
/// that the next link has it, with nothing for the owner to do.
#[test]
fn the_address_goes_into_the_card_once_the_words_are_written_down() -> TestResult {
    let town = Town::new("address-later")?;
    let mut anna = town.start("Anna")?;
    let made = anna.ok("host.profile.create", json!({"password":PASSWORD,"network":"automated","require_backup_confirmation":true}))?;
    let words: Vec<String> = made["mnemonic"].as_str().checked()?.split_whitespace().map(str::to_owned).collect();
    assert_eq!(anna.ok("host.unlock", json!({"password":PASSWORD}))?["words_due"], true);
    anna.ok("paycore.identity.create", json!({}))?;
    wait_for("the relay and the time of Anna", || Ok(anna.phase()? == "ready" && !anna.ok("paycore.wallet.chain_status", json!({}))?["confirmed_time"].is_null()))?;
    let first = share(&mut anna, "Anna")?;
    let longer = |link: &str| link.len() > first.len();
    let again = anna.ok("host.contact_v2.share", json!({"purpose":"link"}))?["link"].as_str().checked()?.to_owned();
    assert!(!longer(&again), "still without an address");
    // the owner's last word about the address counts, and is kept until then
    let card = |anna: &mut Proc, grin: bool| -> TestResult<Value> {
        let shown = anna.ok("host.contact_v2.show", json!({"audience":"personal"}))?;
        anna.ok("host.contact_v2.issue", json!({"name":"Anna","relays":shown["relays"],"audience":"personal","include_i2p":false,"include_grin":grin,"confirm_upgrade":false}))?;
        anna.ok("host.contact_v2.show", json!({"audience":"personal"}))
    };
    let without = card(&mut anna, false)?;
    assert_eq!((&without["include_grin"], &without["address_waits"]), (&json!(false), &Value::Null));
    let with = card(&mut anna, true)?;
    assert_eq!((&with["include_grin"], &with["address_waits"], &with["state"]), (&json!(true), &json!(true), &json!("ready")));
    // Clara has added her already, by the card without the address
    let (mut clara, _) = town.settle("Clara")?;
    add(&mut clara, &first, "Clara")?;
    wait_for("Clara at Anna", || proved(&mut anna, "Clara"))?;
    wait_for("the answer of Anna", || Ok(person(&mut clara, "Anna")?.is_some_and(|p| p["proof"] == "link")))?;
    assert!(person(&mut clara, "Anna")?.checked()?["address"].is_null());
    let said = |n: usize| -> TestResult<String> { Ok(format!("{n} {}", words.get(n.checked_sub(1).checked()?).checked()?)) };
    anna.ok("host.profile.complete_backup", json!({"password":PASSWORD,"words":format!("{} {} {}", said(3)?, said(11)?, said(24)?)}))?;
    // She is told by itself, with nothing asked on either side, and goes on
    // knowing who Anna is; also when Anna is started anew in between
    assert_eq!(anna.end()?.0, 0);
    let mut anna = town.open("Anna")?;
    let own = anna.ok("paycore.address", json!({}))?["address"].clone();
    wait_for("the address at Clara", || Ok(person(&mut clara, "Anna")?.is_some_and(|p| p["address"] == own && p["level"] == 2)))?;
    assert_eq!((&requests(&mut clara)?["introductions"], contacts(&mut clara)?.len()), (&json!([]), 1));
    let after = anna.ok("host.contact_v2.share", json!({"purpose":"link"}))?["link"].as_str().checked()?.to_owned();
    assert!(longer(&after), "32 bytes more: the address");
    let (mut boris, _) = town.settle("Boris")?;
    add(&mut boris, &after, "Boris")?;
    wait_for("the address of Anna", || Ok(person(&mut boris, "Anna")?.is_some_and(|p| p["address"] == own)))?;
    Ok(())
}

/// The words were compared and differ. That outlives the wallet, "Details
/// match" is not said either, and the same link with a changed card does not
/// bring the trust back.
#[test]
fn words_that_differ_are_remembered_and_the_link_does_not_help() -> TestResult {
    let town = Town::new("words-differ")?;
    let (mut anna, _) = town.settle("Anna")?;
    let link = share(&mut anna, "Anna")?;
    let (mut boris, _) = town.settle("Boris")?;
    add(&mut boris, &link, "Boris")?;
    wait_for("Boris", || proved(&mut anna, "Boris"))?;
    let there = person(&mut anna, "Boris")?.checked()?;
    assert_eq!((&there["level"], &there["automatic"]), (&json!(2), &json!(true)));
    anna.ok("paycore.contacts.check", json!({"key":there["key"],"on":false}))?;
    let level = |anna: &mut Proc| -> TestResult<Value> { let p = person(anna, "Boris")?.checked()?; Ok(json!([p["level"], p["automatic"]])) };
    assert_eq!(level(&mut anna)?, json!([0, false]));
    assert_eq!(anna.end()?.0, 0);
    let mut anna = town.open("Anna")?;
    assert_eq!(level(&mut anna)?, json!([0, false]));
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(level(&mut anna)?, json!([0, false]));
    // they read the words again, and now they are the same
    anna.ok("paycore.contacts.check", json!({"key":there["key"],"on":true}))?;
    // The mark is of the working contact, not of the card: payments are still asked about
    assert_eq!(level(&mut anna)?, json!([4, false]));
    Ok(())
}
