//! Live, explicitly opted-in regression for two disposable wallets.
//! The peers exchange public contact cards over GlauxMail. Invitations
//! go over Tor for existing contacts, or are handed over as text for new
//! contacts. No SAM fixture or public Grin node.
use super::live_nostr_payment::network_wait;
use super::*;

struct Party {
    name: &'static str,
    nostr: Value,
    address: Value,
    card: String,
    i2p: String,
    glaux: Value,
}

impl Party {
    fn new(host: &mut Proc, name: &'static str) -> TestResult<Self> {
        let identity = host.ok("paycore.identity.create", json!({}))?;
        let address = host.ok("paycore.address", json!({}))?;
        let npub = identity["npub"].as_str().checked()?;
        let grin = address["slatepack"].as_str().checked()?;
        let card = format!("grinsight:contact?v=1&n={name}&k={npub}&a={grin}");
        Ok(Self {
            name,
            nostr: identity["public"].clone(),
            address: address["address"].clone(),
            card,
            i2p: String::new(),
            glaux: Value::Null,
        })
    }

    fn add_nostr(&self, host: &mut Proc) -> TestResult {
        host.ok(
            "paycore.contacts.set",
            json!({
                "name":self.name, "key":self.nostr, "address":self.address
            }),
        )?;
        Ok(())
    }

    fn link(&self, host: &mut Proc) -> TestResult {
        let list = host.ok("paycore.contacts.list", json!({}))?;
        let g = list["contacts"]
            .as_array()
            .checked()?
            .iter()
            .find(|c| c["key"] == self.glaux)
            .checked()?;
        let linked = host.ok(
            "paycore.contacts.link",
            json!({
                "nostr":self.nostr, "glaux":self.glaux, "linked":true,
                "nostr_address":self.address, "glaux_address":g["address"]
            }),
        )?;
        assert_eq!(linked["linked"], true);
        Ok(())
    }

    fn check_contacts(&self, host: &mut Proc, linked: bool) -> TestResult {
        let route = if self.i2p.is_empty() { "direct" } else { "i2p" };
        let book = host.ok("paycore.contacts.list", json!({}))?;
        let rows = book["contacts"].as_array().checked()?;
        assert_eq!(rows.len(), if self.glaux.is_null() { 1 } else { 2 });
        for c in rows {
            if linked {
                let other = if c["key"] == self.glaux {
                    &self.nostr
                } else {
                    &self.glaux
                };
                assert!(&c["linked_key"] == other);
            } else {
                assert!(c["linked_key"].is_null());
            }
        }
        assert!(rows.iter().any(|c| c["key"] == self.nostr
            && c["transport"] == "nostr"
            && c["address"] == self.address
            && c["chat_only"] != true));
        if self.glaux.is_null() {
            return Ok(());
        }
        assert!(rows.iter().any(|c| c["key"] == self.glaux
            && c["transport"] == "glaux"
            && c["glaux_route"] == route));
        Ok(())
    }

    // Exercise the host RPC using only the card delivered in the GlauxMail
    // conversation. No access to the sender's profile or preloaded Nostr key.
    fn import_received(host: &mut Proc, text: &str) -> TestResult {
        use bech32::FromBase32;
        let query = text.strip_prefix("grinsight:contact?").checked()?;
        let fields: std::collections::BTreeMap<_, _> =
            url::form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect();
        assert_eq!(fields.get("v").checked()?, "1");
        let (hrp, encoded, variant) = bech32::decode(fields.get("a").checked()?).checked()?;
        assert_eq!(hrp, "tgrin");
        assert_eq!(variant, bech32::Variant::Bech32);
        let address: [u8; 32] = Vec::<u8>::from_base32(&encoded)
            .checked()?
            .try_into()
            .checked()?;
        let before = host.ok("paycore.contacts.list", json!({}))?;
        let rows = before["contacts"].as_array().checked()?;
        assert_eq!(rows.len(), 1);
        assert!(rows.first().checked()?["transport"] == "glaux");
        let reply = host.ok(
            "paycore.contacts.add",
            json!({
                "name":fields.get("n").checked()?, "npub":fields.get("k").checked()?,
                "address":hex::encode(address)
            }),
        )?;
        assert_eq!(reply["added"], true);
        Ok(())
    }

    fn add_glaux(&mut self, host: &mut Proc, invite: &str) -> TestResult {
        let preview = host.ok("host.glaux.preview", json!({"invite":invite}))?;
        if self.i2p.is_empty() {
            let endpoint: std::net::SocketAddr =
                preview["endpoint"].as_str().checked()?.parse().checked()?;
            assert!(endpoint.ip().is_loopback());
        } else {
            assert!(invite.starts_with("glaux5:"));
            assert!(preview["endpoint"] == self.i2p);
        }
        let contact = host.ok(
            "host.glaux.add",
            json!({
                "name":format!("{} GlauxMail", self.name), "invite":invite, "endpoint":preview["endpoint"]
            }),
        )?;
        self.glaux = contact["key"].clone();
        assert!(self.glaux.is_string() && self.glaux != self.nostr);
        Ok(())
    }
}

fn check_tor(host: &mut Proc) -> TestResult {
    let status = host.status()?;
    for field in [
        "/tor_off",
        "/transport/direct_chat",
        "/transport/socks_chat",
        "/transport/payments_without_tor",
    ] {
        assert_eq!(status.pointer(field), Some(&json!(false)), "{field}");
    }
    assert_eq!(status["transport"]["phase"], "ready");
    Ok(())
}

fn tor_ready(a: &mut Proc, b: &mut Proc) -> TestResult {
    network_wait("two native Tor mailboxes", 240, || {
        Ok(a.phase()? == "ready" && b.phase()? == "ready")
    })?;
    check_tor(a)?;
    check_tor(b)
}

fn i2p_ready(a: &mut Proc, b: &mut Proc, alice: &mut Party, bob: &mut Party) -> TestResult {
    for (host, person) in [(a, alice), (b, bob)] {
        let mut prev = Value::Null;
        network_wait(&format!("{} embedded I2P", person.name), 1100, || {
            let status = host.ok("host.glaux.status", json!({}))?;
            assert_eq!(status["enabled"], true);
            assert_eq!(status["route"], "i2p");
            for key in ["listen", "advertise", "outside_udp"] {
                assert!(status[key] == "");
            }
            if prev != status["i2p_state"] {
                prev = status["i2p_state"].clone();
                println!("{} I2P state {prev}", person.name);
            }
            if prev != "ready" {
                return Ok(false);
            }
            let address = status["i2p"].as_str().checked()?;
            assert!(!address.is_empty());
            if person.i2p.is_empty() {
                person.i2p = address.to_owned();
            }
            assert!(person.i2p == address, "I2P destination changed on restart");
            Ok(true)
        })?;
    }
    Ok(())
}

// Read the recipient's own history, not the sender's relay receipt.
fn incoming(host: &mut Proc, key: &Value, text: &str) -> TestResult<Option<String>> {
    let list = host.ok("paycore.messages.list", json!({"key":key}))?;
    let mut found = list["messages"]
        .as_array()
        .checked()?
        .iter()
        .filter(|m| m["dir"] == "in" && m["text"] == text);
    let result = found
        .next()
        .and_then(|m| m["text"].as_str())
        .map(str::to_owned);
    assert!(found.next().is_none(), "duplicate message");
    Ok(result)
}

fn exchange(
    from: &mut Proc,
    to: &mut Proc,
    dest: &Value,
    source: &Value,
    text: &str,
    label: &str,
    limit: u64,
) -> TestResult<String> {
    assert!(incoming(to, source, text)?.is_none());
    from.ok("paycore.messages.send", json!({"key":dest, "text":text}))?;
    let mut received = None;
    let mut progress = Instant::now();
    network_wait(label, limit, || {
        received = incoming(to, source, text)?;
        if received.is_none() && progress.elapsed() >= Duration::from_secs(60) {
            let list = from.ok("paycore.messages.list", json!({"key":dest}))?;
            let sent = list["messages"]
                .as_array()
                .checked()?
                .iter()
                .find(|m| m["dir"] == "out" && m["text"] == text)
                .checked()?;
            println!("Waiting for {label}, outgoing state {}", sent["state"]);
            for host in [&mut *from, &mut *to] {
                let state = host.ok("host.glaux.status", json!({}))?;
                println!(
                    "I2P {} problem={} inbox_issue={}",
                    state["i2p_state"],
                    !state["problem"].is_null(),
                    !state["inbox_issue"].is_null()
                );
            }
            progress = Instant::now();
        }
        Ok(received.is_some())
    })?;
    received.checked()
}

fn funds(host: &mut Proc) -> TestResult<u64> {
    host.spendable()?.parse().checked()
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Channel {
    Nostr,
    Glaux,
    Onion,
}

fn payment(
    chain: &mut Chain,
    from: &mut Proc,
    to: &mut Proc,
    dest: &Party,
    n: u8,
    channel: Channel,
) -> TestResult {
    check_tor(from)?;
    check_tor(to)?;
    let amount = GRIN + u64::from(n) * 1_000_000;
    let sent = funds(from)?;
    let received = funds(to)?;
    let old = chain.posted()?;
    assert_eq!(old.len(), usize::from(n - 1));
    let start = Instant::now();
    let mut params = json!({"amount":amount.to_string(), "proof_to":dest.address});
    if channel != Channel::Onion {
        params["deliver_to"] = if channel == Channel::Nostr {
            dest.nostr.clone()
        } else {
            dest.glaux.clone()
        };
        params["auto_finalize"] = json!(true);
    }
    let offer = from.ok("paycore.send.prepare", params)?;
    let op = json!({"op":offer["op"]});
    if channel == Channel::Onion {
        network_wait("both address listeners", 240, || {
            Ok(
                from.ok("paycore.onion.status", json!({}))?["phase"] == "listening"
                    && to.ok("paycore.onion.status", json!({}))?["phase"] == "listening",
            )
        })?;
        let review = from.ok("paycore.send.review", op.clone())?;
        assert!(review["slate_id"].is_string());
        assert_eq!(
            from.ok("paycore.onion.send", op.clone())?["state"],
            "posted"
        );
        // The address protocol does not authenticate the claimed sender.
        // Approve only this test offer, even when the sender is in the book.
        network_wait("approve the matching Tor request", 150, || {
            let status = to.ok("paycore.onion.status", json!({}))?;
            let Some(ask) = status["asks"]
                .as_array()
                .checked()?
                .iter()
                .find(|ask| ask["slate_id"] == review["slate_id"])
            else {
                let state = from.ok("paycore.onion.status", json!({}))?;
                if state["sends"]
                    .as_array()
                    .checked()?
                    .iter()
                    .any(|s| s["op"] == offer["op"] && s["state"] == "failed")
                {
                    return Err(TestFailure::new(format_args!(
                        "onion delivery failed for {n}"
                    )));
                }
                return Ok(false);
            };
            assert_eq!(ask["amount"], amount.to_string());
            assert_eq!(ask["known_sender"], false);
            let answer = to.ok(
                "paycore.onion.accept",
                json!({"id":ask["id"], "slate_id":ask["slate_id"]}),
            )?;
            assert_eq!(answer["reply_queued"], true);
            Ok(true)
        })?;
        network_wait("reply to the selected Grin address", 180, || {
            Ok(from.ok("paycore.send.status", op.clone())?["reply_held"] == true)
        })?;
        let signed = from.ok("paycore.send.finalize_held", op.clone())?;
        assert!(!signed["payment_proof"].is_null());
        from.ok("paycore.send.broadcast", op.clone())?;
    }
    network_wait(
        &format!(
            "payment {n} to {} signed after {channel:?} reply",
            dest.name
        ),
        240,
        || Ok(chain.posted()?.len() > old.len()),
    )?;
    let posted = chain.posted()?;
    assert_eq!(posted.len(), old.len() + 1);
    let raw = posted.iter().find(|tx| !old.contains(tx)).checked()?;
    let block = block_of(raw)?;
    let tx: Transaction = ser::deserialize_default(&mut raw.as_slice()).checked()?;
    tx.validate(grin_core::core::transaction::Weighting::AsTransaction)
        .checked()?;
    let height = chain.mine(12 + n, block)?;
    let debit = amount.checked_add(tx.fee()).checked()?;
    let left = sent.checked_sub(debit).checked()?;
    network_wait("sender confirmed and both balances reconciled", 60, || {
        Ok(
            from.ok("paycore.send.status", op.clone())?["state"] == "confirmed"
                && from.tip()? == height
                && to.tip()? == height
                && funds(from)? == left
                && funds(to)? == received + amount,
        )
    })?;
    assert_eq!(chain.posted()?.len(), usize::from(n));
    println!(
        "PASS payment {n} block {height}, amount {amount}, fee {}, total {:.1}s",
        tx.fee(),
        start.elapsed().as_secs_f64()
    );
    Ok(())
}

#[test]
#[ignore = "requires public I2P and encrypted Nostr events via Arti, synthetic funds only"]
fn two_wallets_over_tor_with_glaux_and_restart() -> TestResult {
    run_pair(Scenario::Existing)
}

#[test]
#[ignore = "requires public I2P and encrypted Nostr events via Arti, synthetic funds only"]
fn new_contacts_from_glaux_cards_over_tor_and_restart() -> TestResult {
    run_pair(Scenario::New)
}

#[test]
#[ignore = "two local GlauxMail listeners, public Nostr and two Grin addresses over Tor, synthetic funds only"]
fn linked_contacts_pay_on_each_channel_before_and_after_restart() -> TestResult {
    run_pair(Scenario::Linked)
}

#[test]
#[ignore = "public Tor, GlauxMail on loopback, synthetic funds only"]
fn tor_restart_with_local_glaux() -> TestResult {
    run_pair(Scenario::Local)
}

#[test]
#[ignore = "public Tor and I2P startup after local GlauxMail, synthetic funds only"]
fn tor_restart_during_i2p_startup() -> TestResult {
    run_pair(Scenario::StartI2p)
}

#[test]
#[ignore = "public Tor and encrypted Nostr events, no GlauxMail, synthetic funds only"]
fn tor_without_glaux_control() -> TestResult {
    run_pair(Scenario::NostrOnly)
}

#[derive(PartialEq)]
enum Scenario {
    NostrOnly,
    Existing,
    New,
    Local,
    Linked,
    StartI2p,
}

fn run_pair(scenario: Scenario) -> TestResult {
    let existing = matches!(scenario, Scenario::Existing | Scenario::NostrOnly);
    let with_glaux = scenario != Scenario::NostrOnly;
    let linked = scenario == Scenario::Linked;
    let local = matches!(
        scenario,
        Scenario::Local | Scenario::StartI2p | Scenario::Linked
    );
    assert_eq!(
        std::env::var("GRINSIGHT_LIVE_TOR_GLAUX").as_deref(),
        Ok("1")
    );
    let mailbox = std::env::var("GRINSIGHT_AUDIT_MAILBOX").checked()?;
    let t = Temp::new("tor-glaux")?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let peer = chain.peer()?;
    let open = |name: &str| -> TestResult<Proc> {
        let mut cmd = Command::new(HOST_TEST);
        if linked {
            cmd.arg("--onion")
                .arg(std::env::var("GRINSIGHT_AUDIT_ONION").checked()?);
        }
        cmd.arg("--profile")
            .arg(t.0.join(name))
            .arg("--guard-dir")
            .arg(t.0.join(format!("{name}-guard")))
            .arg("--chain")
            .arg(CHAIN)
            .arg("--chain-peer")
            .arg(&peer)
            .arg("--transport")
            .arg(&mailbox)
            .arg("--relay")
            .arg("wss://relay.floonet.dev")
            .env_remove("GRINSIGHT_TEST_SAM_PORT");
        // I2P diagnostics keep writing throughout bootstrap and retries.
        // Drain stderr so the OS pipe cannot block a long-running router.
        let mut host = Proc::spawn(cmd)?;
        let diagnostics = host.child.stderr.take().checked()?;
        let label = name.to_owned();
        std::thread::spawn(move || {
            // Only numerical progress. Do not forward arbitrary stderr or addresses.
            use std::io::{BufRead, BufReader};
            let mut last = None;
            for line in BufReader::new(diagnostics).lines().map_while(Result::ok) {
                if let Some(n) = line
                    .strip_prefix("I2P signed bootstrap entries=")
                    .and_then(|s| s.parse::<usize>().ok())
                {
                    println!("I2P {label} bootstrap entries={n}");
                    last = None;
                }
                let Some((connected, rest)) = line
                    .strip_prefix("I2P connected=")
                    .and_then(|s| s.split_once(" tunnels="))
                else {
                    continue;
                };
                let Some((built, failed)) = rest.split_once(" failed=") else {
                    continue;
                };
                let (Ok(peers), Ok(tunnels), Ok(errors)) = (
                    connected.parse::<usize>(),
                    built.parse::<usize>(),
                    failed.parse::<usize>(),
                ) else {
                    continue;
                };
                if last.is_none_or(|at: Instant| at.elapsed() >= Duration::from_secs(60)) {
                    println!("I2P {label} peers={peers} tunnels={tunnels} failed={errors}");
                    last = Some(Instant::now());
                }
            }
        });
        Ok(host)
    };
    let mut a = open("a")?;
    let mut b = open("b")?;
    let pa = create(&mut a, "isolated alice", &[])?;
    let pb = create(&mut b, "isolated bob", &[])?;
    let unlock = |a: &mut Proc, b: &mut Proc| -> TestResult {
        a.ok("host.unlock", json!({"password":"isolated alice"}))?;
        b.ok("host.unlock", json!({"password":"isolated bob"}))?;
        Ok(())
    };
    unlock(&mut a, &mut b)?;
    wait_for("anchors", || {
        Ok(a.tip()? == Chain::ANCHOR && b.tip()? == Chain::ANCHOR)
    })?;
    chain.mine(
        11,
        BlockFacts {
            outputs: vec![coin(&pa, 8 * GRIN, 0)?, coin(&pb, 8 * GRIN, 0)?],
            ..BlockFacts::default()
        },
    )?;
    chain.empty(12)?;
    wait_for("local funds", || {
        Ok(funds(&mut a)? == 8 * GRIN && funds(&mut b)? == 8 * GRIN)
    })?;
    let mut alice = Party::new(&mut a, "Alice")?;
    let mut bob = Party::new(&mut b, "Bob")?;
    if existing {
        alice.add_nostr(&mut b)?;
        bob.add_nostr(&mut a)?;
    }
    for host in [&mut a, &mut b] {
        host.ok("paycore.receive.set_auto", json!({"on":true}))?;
        if !with_glaux {
            assert_eq!(host.ok("host.glaux.status", json!({}))?["enabled"], false);
            continue;
        }
        if local {
            let socket = std::net::TcpListener::bind("127.0.0.1:0").checked()?;
            let addr = socket.local_addr().checked()?.to_string();
            drop(socket);
            host.ok(
                "host.glaux.configure",
                json!({
                    "enabled":true,"route":"direct","listen":addr,"advertise":addr,"beside_tor":true
                }),
            )?;
            continue;
        }
        host.ok(
            "host.glaux.configure",
            json!({"enabled":true,"route":"i2p","listen":""}),
        )?;
    }
    if existing {
        tor_ready(&mut a, &mut b)?;
    }
    if with_glaux {
        if !local {
            i2p_ready(&mut a, &mut b, &mut alice, &mut bob)?;
        }
        let ca = a.ok("host.glaux.issue", json!({"days":1}))?;
        let cb = b.ok("host.glaux.issue", json!({"days":1}))?;
        if existing {
            let ia = exchange(
                &mut a,
                &mut b,
                &bob.nostr,
                &alice.nostr,
                ca["invite"].as_str().checked()?,
                "A to B GlauxMail invitation via Tor",
                180,
            )?;
            alice.add_glaux(&mut b, &ia)?;
            let ib = exchange(
                &mut b,
                &mut a,
                &alice.nostr,
                &bob.nostr,
                cb["invite"].as_str().checked()?,
                "B to A GlauxMail invitation via Tor",
                180,
            )?;
            bob.add_glaux(&mut a, &ib)?;
            alice.check_contacts(&mut b, false)?;
            bob.check_contacts(&mut a, false)?;
        } else {
            alice.add_glaux(&mut b, ca["invite"].as_str().checked()?)?;
            bob.add_glaux(&mut a, cb["invite"].as_str().checked()?)?;
            println!("PASS only GlauxMail invitations shared as text");
        }
        let card_a = exchange(
            &mut a,
            &mut b,
            &bob.glaux,
            &alice.glaux,
            &alice.card,
            "A to B contact card via GlauxMail",
            730,
        )?;
        let card_b = exchange(
            &mut b,
            &mut a,
            &alice.glaux,
            &bob.glaux,
            &bob.card,
            "B to A contact card via GlauxMail",
            730,
        )?;
        if !existing {
            Party::import_received(&mut b, &card_a)?;
            Party::import_received(&mut a, &card_b)?;
            println!("PASS both Nostr contacts added from received cards");
            if linked {
                alice.link(&mut b)?;
                bob.link(&mut a)?;
                println!("PASS linked both pairs of endpoints");
            }
            tor_ready(&mut a, &mut b)?;
        }
    }

    let mut failed_chat = None;
    let per_round = if linked { 6 } else { 2 };
    for n in [1, 1 + per_round] {
        let stage = if n == 1 {
            "after exchange"
        } else {
            "after restart"
        };
        println!("Checking {stage} without importing any contacts again");
        alice.check_contacts(&mut b, linked)?;
        bob.check_contacts(&mut a, linked)?;
        check_tor(&mut a)?;
        check_tor(&mut b)?;
        let forward = exchange(
            &mut a,
            &mut b,
            &bob.nostr,
            &alice.nostr,
            &format!("A {stage}"),
            "A to B Tor chat",
            180,
        );
        let reverse = exchange(
            &mut b,
            &mut a,
            &alice.nostr,
            &bob.nostr,
            &format!("B {stage}"),
            "B to A Tor chat",
            180,
        );
        for result in [forward, reverse] {
            if let Err(error) = result {
                println!("FAIL {error}");
                failed_chat = Some(error);
            }
        }
        for (i, &channel) in [Channel::Nostr, Channel::Glaux, Channel::Onion]
            .iter()
            .take(usize::from(per_round / 2))
            .enumerate()
        {
            let first = n + 2 * (i as u8);
            payment(&mut chain, &mut a, &mut b, &bob, first, channel)?;
            payment(&mut chain, &mut b, &mut a, &alice, first + 1, channel)?;
        }
        if n == 1 {
            if let Some(error) = failed_chat.take() {
                return Err(error);
            }
            if scenario == Scenario::StartI2p {
                for host in [&mut a, &mut b] {
                    host.ok(
                        "host.glaux.configure",
                        json!({"enabled":true,"route":"i2p","listen":""}),
                    )?;
                }
            }
            let balances = (funds(&mut a)?, funds(&mut b)?);
            assert_eq!(a.end()?.0, 0);
            assert_eq!(b.end()?.0, 0);
            println!("PASS both wallet processes exited");
            a = open("a")?;
            b = open("b")?;
            unlock(&mut a, &mut b)?;
            tor_ready(&mut a, &mut b)?;
            assert_eq!((funds(&mut a)?, funds(&mut b)?), balances);
            if with_glaux {
                assert!(incoming(&mut a, &bob.glaux, &bob.card)?.is_some());
                assert!(incoming(&mut b, &alice.glaux, &alice.card)?.is_some());
            }
            assert!(incoming(&mut a, &bob.nostr, "B after exchange")?.is_some());
            assert!(incoming(&mut b, &alice.nostr, "A after exchange")?.is_some());
            println!("PASS balances and chat histories persisted");
            for host in [&mut a, &mut b] {
                let status = host.ok("host.glaux.status", json!({}))?;
                if !with_glaux {
                    assert_eq!(status["enabled"], false);
                }
                println!("I2P at Nostr restart check: {}", status["i2p_state"]);
            }
        } else if with_glaux && scenario != Scenario::StartI2p {
            // A slow GlauxMail reconnection must not gate the Nostr checks.
            if !local {
                i2p_ready(&mut a, &mut b, &mut alice, &mut bob)?;
                println!("PASS original GlauxMail destinations restored");
            }
            exchange(
                &mut a,
                &mut b,
                &bob.glaux,
                &alice.glaux,
                "A reconnected",
                "GlauxMail A to B after restart",
                730,
            )?;
            exchange(
                &mut b,
                &mut a,
                &alice.glaux,
                &bob.glaux,
                "B reconnected",
                "GlauxMail B to A after restart",
                730,
            )?;
        }
    }
    assert_eq!(chain.posted()?.len(), usize::from(2 * per_round));
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    if let Some(error) = failed_chat {
        return Err(error);
    }
    Ok(())
}
