//! Opt-in end-to-end test with a second Rust workspace's wallet binary.
//! Only the host's test-network switch and password KDF cost differ here.
//! Passing --chain replaces all stand-in ports with the real chain process.
use crate::checked::{Checked, TestFailure, TestResult};

use super::{kit, Operator, TEST_ROOTS_FILE, TEST_SOURCES_FILE};
use fly_chain_state::testkit::{Source, PAID_SEED};
use grin_core::consensus::REWARD;
use grin_core::core::KernelFeatures;
use grin_core::libtx::{build, proof::ProofBuilder};
use grin_keychain::{mnemonic, ExtKeychain, Keychain};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Arc, RwLock};
use std::time::{Duration, Instant};

const FEE: u32 = 15_000_000;
const PAYMENT: u64 = 1_000_000_000;

struct Host {
    child: Child,
    input: Option<ChildStdin>,
    output: mpsc::Receiver<Value>,
    next_id: u64,
}
impl Host {
    fn start(base: &Path, name: &str, peers: &[kit::Node]) -> TestResult<Host> {
        Self::start_from("FLY_AUTOMATED_HOST", base, name, peers)
    }

    fn start_from(binary_env: &str, base: &Path, name: &str, peers: &[kit::Node]) -> TestResult<Host> {
        let exe = std::env::var_os(binary_env).checked()
            .map_err(|error| TestFailure::new(format_args!("set {binary_env} to the test host binary: {error}")))?;
        let mut cmd = Command::new(exe);
        cmd.arg("--profile")
            .arg(base.join(name))
            .arg("--guard-dir")
            .arg(base.join(format!("{name}-guard")))
            .arg("--chain")
            .arg(kit::FLY)
            .arg("--chain-no-tor");
        for node in peers {
            cmd.arg("--chain-peer").arg(node.addr.to_string());
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .checked()?;
        let input = child.stdin.take();
        let stream = child.stdout.take().checked()?;
        let (to, output) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                    break;
                };
                if msg.get("id").is_some() && to.send(msg).is_err() {
                    break;
                }
            }
        });
        Ok(Host {
            child,
            input,
            output,
            next_id: 0,
        })
    }

    fn call(&mut self, name: &str, args: Value) -> TestResult<Value> {
        self.next_id = self.next_id.checked_add(1).checked()?;
        let req = json!({"jsonrpc":"2.0","id":self.next_id,"method":name,"params":args});
        let input = self.input.as_mut().checked()?;
        writeln!(input, "{req}").checked()?;
        input.flush().checked()?;
        let mut got = self
            .output
            .recv_timeout(Duration::from_secs(20))
            .checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "wallet reply")))?;
        assert_eq!((*got.get("id").checked()?), self.next_id);
        assert!(
            got.get("result").is_some(),
            "{name} returned error {}",
            (*(*got.get("error").checked()?).get("message").checked()?)
        );
        Ok(got.get_mut("result").checked()?.take())
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        drop(self.input.take());
        let started = Instant::now();
        while self.child.try_wait().ok() == Some(None) && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        if self.child.try_wait().ok() == Some(None) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

// Bind only the loopback TLS fixtures and their CA to the instance before
// its first unlock. A freshly created journal directory exposes the instance
// suffix without opening the vault, reading a key, or injecting any state.
fn sources(profile: &Path, operators: &[Operator]) -> TestResult {
    let journal = std::fs::read_dir(profile)
        .checked()?
        .filter_map(Result::ok)
        .find_map(|entry| {
            entry
                .file_name()
                .to_str()?
                .strip_prefix("wallet-")
                .map(str::to_owned)
        })
        .checked()?;
    let dir = profile.join(format!("chain-{journal}"));
    std::fs::create_dir_all(&dir).checked()?;
    fly_paycore_chain_port::bootstrap::schedule(&dir, fly_chain_headers::Net::Automated.tag()).checked()?;
    let registry: String = operators
        .iter()
        .enumerate()
        .map(|(i, op)| format!("https://localhost:{} Operator-{i} {}\n", op.port, i.saturating_add(1)))
        .collect();
    std::fs::write(dir.join(TEST_SOURCES_FILE), registry).checked()?;
    std::fs::write(
        dir.join(TEST_ROOTS_FILE),
        include_bytes!("../../../tips/tests/certs/ca.pem"),
    )
    .checked()?;
    Ok(())
}

fn announce(chain: &Arc<RwLock<Source>>, nodes: &[kit::Node], operators: &[Operator]) -> TestResult {
    let headers = chain.read().checked()?.headers();
    for op in operators {
        *op.chain.lock().checked()? = headers.clone();
        op.say(headers.last().checked()?)?;
    }
    for node in nodes {
        node.set(&headers)?;
        node.announce()?;
    }
    Ok(())
}

fn with_funded_wallets(
    label: &str,
    payer_binary: &str,
    run: impl FnOnce(Host, Host, &Path, &Arc<RwLock<Source>>, &[kit::Node], &[Operator]) -> TestResult,
) -> TestResult {
    // An ordinary, legacy m/0/0/7 output was created BEFORE the archive.
    // Both that block and its source coinbase are mined and validated by Grin.
    let mut production = Source::thin(14);
    production.grow_paying(1);
    production.grow(3);
    let kc = ExtKeychain::from_seed(&PAID_SEED, false).checked()?;
    let parts = [
        build::coinbase_input(REWARD, ExtKeychain::derive_key_id(2, 1, 15, 0, 0)),
        build::output(
            REWARD - u64::from(FEE),
            ExtKeychain::derive_key_id(3, 0, 0, 7, 0),
        ),
    ];
    let funding = build::transaction(
        KernelFeatures::Plain { fee: FEE.into() },
        &parts,
        &kc,
        &ProofBuilder::new(&kc),
    )
    .checked()?;
    production.mine_with(&[funding]);
    production.grow(21);
    assert_eq!(production.archive().height, 20);
    production.compact();
    let source = Arc::new(RwLock::new(production));
    let nodes = [
        kit::Node::with_state(&source)?,
        kit::Node::with_state(&source)?,
    ];
    let operators = (0..5).map(|_| Operator::start()).collect::<TestResult<Vec<_>>>()?;
    announce(&source, &nodes, &operators)?;
    let dir = kit::Temp::new(label)?;
    let mut payer = Host::start_from(payer_binary, &dir.0, "payer", &nodes)?;
    let mut recipient = Host::start(&dir.0, "recipient", &nodes)?;
    payer.call("host.profile.restore", json!({"network":"automated","password":"fixture-only","mnemonic":mnemonic::from_entropy(&PAID_SEED).checked()?}))?;
    recipient.call(
        "host.profile.create",
        json!({"network":"automated","password":"fixture-only"}),
    )?;
    sources(&dir.0.join("payer"), &operators)?;
    sources(&dir.0.join("recipient"), &operators)?;
    for wallet in [&mut payer, &mut recipient] {
        wallet.call("host.unlock", json!({"password":"fixture-only"}))?;
        kit::wait_for(
            "local blocks and the independently surveyed local tip",
            || Ok(wallet.call("paycore.wallet.chain_status", json!({}))?.get("selected_height").checked()? == 40),
        )?;
    }
    kit::wait_for(
        "one archived legacy output belonging to the restored wallet",
        || Ok({
            let search = payer.call("paycore.search.status", json!({}))?;
            search.get("state").checked()? == "done" && search.get("found").checked()? == 1
        }),
    )?;
    assert_eq!(
        (*payer.call("paycore.wallet.chain_status", json!({}))?["balance"].clone().get("spendable").checked()?),
        (REWARD - u64::from(FEE)).to_string()
    );
    assert!(
        nodes.iter().any(|node| node
            .served
            .answered
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0),
        "the portable chain process obtained actual archive segments"
    );
    run(payer, recipient, &dir.0, &source, &nodes, &operators)
}

#[test]
#[ignore = "cross-workspace test: set FLY_AUTOMATED_HOST to the local fly-paycore-host-test executable"]
fn old_phrase_genesis_restore_and_payment() -> TestResult {
    with_funded_wallets("wallet-genesis-payment", "FLY_AUTOMATED_HOST",
        |mut payer, mut recipient, _, source, nodes, operators| {
            let prepared = payer.call("paycore.send.prepare", json!({"amount":PAYMENT.to_string()}))?;
            let balance = payer.call("paycore.wallet.chain_status", json!({}))?["balance"].clone();
            assert_eq!(balance["reserved"], (REWARD - u64::from(FEE)).to_string());
            payer.call("paycore.send.cancel", json!({"op":prepared["op"]}))?;
            let balance = payer.call("paycore.wallet.chain_status", json!({}))?["balance"].clone();
            assert_eq!(balance["reserved"], "0");
            assert_eq!(balance["spendable"], (REWARD - u64::from(FEE)).to_string());
            manual_payment(&mut payer, &mut recipient, source, nodes, operators)
        })
}

fn manual_payment(
    payer: &mut Host, recipient: &mut Host, source: &Arc<RwLock<Source>>, nodes: &[kit::Node], operators: &[Operator],
) -> TestResult {
    let intent = payer.call(
        "paycore.send.prepare",
        json!({"amount":PAYMENT.to_string()}),
    )?;
    let reply = recipient.call("paycore.receive.draft", json!({"slate":(*intent.get("slate").checked()?)}))?;
    let signed = payer.call(
        "paycore.send.finalize",
        json!({"op":(*intent.get("op").checked()?),"slate":(*reply.get("slate").checked()?)}),
    )?;
    confirm_wallet_payment(payer, recipient, &intent["op"], &signed, source, nodes, operators)
}

fn confirm_wallet_payment(
    payer: &mut Host, recipient: &mut Host, op: &Value, signed: &Value,
    source: &Arc<RwLock<Source>>, nodes: &[kit::Node], operators: &[Operator],
) -> TestResult {
    kit::wait_for("transaction received over local P2P", || Ok({
        nodes.iter().try_fold(false, |seen, n| -> TestResult<bool> { Ok(seen || n.stems()? > 0 || n.pooled()? > 0) })?
    }))?;
    let mut received = None;
    for node in nodes {
        received = node.served.stems.lock().checked()?.first().cloned();
        if received.is_none() {
            received = node.served.pool.lock().checked()?.first().cloned();
        }
        if received.is_some() {
            break;
        }
    }
    let received = received.checked()?;
    let raw = grin_core::ser::ser_vec(&received, grin_core::ser::ProtocolVersion::local()).checked()?;
    assert!(
        Some(kit::hex(&raw).as_str()) == (*signed.get("tx").checked()?).as_str(),
        "node received the exact signed transaction"
    );
    source.write().checked()?.mine_with(&[received]);
    announce(source, nodes, operators)?;
    kit::wait_for("wallet recognizes its kernel in the verified block", || Ok({
        payer.call("paycore.send.status", json!({"op":op}))?.get("state").checked()? == "confirmed"
    }))?;
    kit::wait_for("the recipient finds its output", || Ok({
        recipient.call("paycore.wallet.chain_status", json!({}))?["balance"].clone().get("spendable").checked()? == &PAYMENT.to_string()
    }))?;
    Ok(())
}

#[test]
#[ignore = "requires matching wallet hosts and the isolated automated Grin chain"]
fn addressed_request_survives_receiver_restart_and_settles_once() -> TestResult {
    with_funded_wallets("wallet-addressed-request", "FLY_AUTOMATED_HOST",
        |mut payer, mut recipient, dir, source, nodes, operators| {
            let address = payer.call("paycore.address", json!({}))?["slatepack"].clone();
            let request = recipient.call("paycore.request.issue", json!({"payer":address,"amount":PAYMENT.to_string()}))?;
            let review = payer.call("paycore.request.review", json!({"request":request["request"]}))?;
            let approval = json!({"request":request["request"],"max_amount":review["amount"],"max_fee":review["fee"]});
            let pay = payer.call("paycore.request.pay", approval.clone())?;
            assert_eq!(pay["request_id"], request["request_id"]);
            let message = json!({"slate":pay["slate"]});
            let reopen = || -> TestResult<Host> {
                let mut host = Host::start(dir, "recipient", nodes)?;
                host.call("host.unlock", json!({"password":"fixture-only"}))?;
                Ok(host)
            };
            drop(recipient);
            recipient = reopen()?;
            let first = recipient.call("paycore.request.receive", message.clone())?;
            drop(recipient);
            recipient = reopen()?;
            let retry = recipient.call("paycore.request.receive", message)?;
            assert_eq!(first["slate"], retry["slate"]);
            let params = json!({"op":pay["op"],"slate":retry["slate"]});
            let signed = payer.call("paycore.send.finalize", params.clone())?;
            assert_eq!(payer.call("paycore.send.finalize", params)?["tx"], signed["tx"]);
            confirm_wallet_payment(&mut payer, &mut recipient, &pay["op"], &signed, source, nodes, operators)?;
            assert_eq!(payer.call("paycore.wallet.chain_status", json!({}))?["balance"].clone()["reserved"], "0");
            assert_eq!(payer.call("paycore.request.pay", approval)?["op"], pay["op"]);
            let history = payer.call("paycore.history", json!({}))?;
            assert_eq!(history["sends"].as_array().checked()?.len(), 1);
            println!("recipient reopened before S1 and after S2; payer sent one transaction to a Grin peer; recipient credited {PAYMENT} nanogrin; payer reserve=0");
            Ok(())
        })
}

#[test]
#[ignore = "requires FLY_LEGACY_REFUND_HOST built from 0.5.5 and the current FLY_AUTOMATED_HOST"]
fn previously_signed_refund_is_accounted_for_after_upgrade() -> TestResult {
    use grin_core::core::{CommitWrapper, Transaction};
    use sha2::{Digest, Sha256};

    fn host_digest(name: &str) -> TestResult<[u8; 32]> {
        let mut binary = std::fs::File::open(std::env::var_os(name).checked()?).checked()?;
        let mut digest = Sha256::new();
        std::io::copy(&mut binary, &mut digest).checked()?;
        Ok(digest.finalize().into())
    }

    fn transaction(reply: &Value) -> TestResult<Transaction> {
        let bytes = grin_util::from_hex(reply["tx"].as_str().checked()?).checked()?;
        grin_core::ser::deserialize_default(&mut &bytes[..]).checked()
    }

    // A copy of today's host under a different name is not an upgrade.
    assert_ne!(host_digest("FLY_LEGACY_REFUND_HOST")?, host_digest("FLY_AUTOMATED_HOST")?);
    for refund_wins in [true, false] {
        with_funded_wallets("wallet-invoice-conflict", "FLY_LEGACY_REFUND_HOST", |mut payer, mut issuer, dir, source, nodes, operators| {
            let i1 = issuer.call("paycore.invoice.issue", json!({"amount":PAYMENT}))?;
            let review = payer.call("paycore.invoice.review", json!({"slate":i1["slate"]}))?;
            let i2 = payer.call("paycore.invoice.pay", json!({
                "slate":i1["slate"], "max_amount":PAYMENT, "max_fee":review["fee"],
            }))?;
            let signed = issuer.call("paycore.invoice.finalize", json!({"slate_id":i1["slate_id"],"slate":i2["slate"]}))?;
            let quote = payer.call("paycore.invoice.return", json!({"op":i2["op"],"plan":true}))?;
            assert_eq!(quote["replaces"], i2["op"]);
            assert_eq!(quote["inputs"], 1);
            let refund = payer.call("paycore.invoice.return", json!({"op":i2["op"],"quote":quote}))?;
            assert_ne!(refund["op"], i2["op"]);
            assert_eq!(refund["fee"], quote["fee"]);
            assert_eq!(refund["amount"], quote["amount"]);
            drop(payer);
            let mut payer = Host::start(dir, "payer", nodes)?;
            payer.call("host.unlock", json!({"password":"fixture-only"}))?;
            kit::wait_for("upgraded payer retains one reserve", || {
                let state = payer.call("paycore.wallet.chain_status", json!({}))?["balance"].clone();
                Ok(state["reserved"] == (REWARD - u64::from(FEE)).to_string() && state["spendable"] == "0")
            })?;
            let stored_i2 = payer.call("paycore.send.result", json!({"op":i2["op"]}))?;
            assert_eq!(stored_i2["tx"], "");
            assert!(stored_i2["slate"] == i2["slate"], "the signed I2 must survive the upgrade");
            let stored_refund = payer.call("paycore.send.result", json!({"op":refund["op"]}))?;
            assert_eq!(stored_refund["tx"], refund["tx"]);
            let payment_tx = transaction(&signed)?;
            let refund_tx = transaction(&stored_refund)?;
            let inputs: Vec<CommitWrapper> = payment_tx.inputs().into();
            assert_eq!(inputs.len(), 1);
            assert_eq!(Vec::<CommitWrapper>::from(refund_tx.inputs()), inputs);
            let input = inputs.first().checked()?.commitment();
            assert_eq!(quote["commitments"], json!([kit::hex(&input.0)]));
            let (winner, loser) = if refund_wins { (refund_tx, payment_tx) } else { (payment_tx, refund_tx) };
            // Either wallet may already have published before the upgrade.
            // Mine the bytes received by a peer, without requiring a second post.
            let mut received = None;
            kit::wait_for("winning transaction arrives from the wallet over local P2P", || {
                for node in nodes {
                    for pool in [&node.served.stems, &node.served.pool] {
                        if let Some(tx) = pool.lock().checked()?.iter().find(|tx| *tx == &winner) {
                            received = Some(tx.clone());
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            })?;
            let received = received.checked()?;
            let raw = grin_core::ser::ser_vec(&received, grin_core::ser::ProtocolVersion::local()).checked()?;
            let expected = if refund_wins { &refund } else { &signed };
            assert_eq!(kit::hex(&raw), expected["tx"].as_str().checked()?);
            {
                let mut local = source.write().checked()?;
                local.chain.validate_tx(&received).checked()?;
                local.chain.validate_tx(&loser).checked()?;
                local.mine_with(&[received]);
                assert!(matches!(local.chain.validate_tx(&loser),
                    Err(grin_chain::Error::AlreadySpent(commit)) if commit == input));
            }
            announce(source, nodes, operators)?;
            let expected_in = if refund_wins { 0 } else { PAYMENT };
            let fee: u64 = if refund_wins { &refund["fee"] } else { &review["fee"] }
                .as_str().checked()?.parse().checked()?;
            let remaining = REWARD - u64::from(FEE) - expected_in - fee;
            kit::wait_for("wallets account for precisely the winner and its fee", || {
                let a = payer.call("paycore.wallet.chain_status", json!({}))?["balance"].clone();
                let b = issuer.call("paycore.wallet.chain_status", json!({}))?["balance"].clone();
                Ok(a["spendable"] == remaining.to_string() && a["reserved"] == "0" && b["spendable"] == expected_in.to_string())
            })?;
            let (won, lost) = if refund_wins { (&refund, &i2) } else { (&i2, &refund) };
            for (send, state) in [(won, "confirmed"), (lost, "dead")] {
                let status = payer.call("paycore.send.status", json!({"op":send["op"]}))?;
                assert_eq!(status["state"], state);
                assert_eq!(status["reserve"], false);
            }
            println!("refund_wins={refund_wins}: local Grin chain rejected the other transaction as AlreadySpent; payer={remaining}, issuer={expected_in}, fee={fee} nanogrin");
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
#[ignore = "requires the matching FLY_AUTOMATED_HOST test build for an isolated wallet"]
fn a_wallet_saves_its_verified_point_and_reopens_from_it() -> TestResult {
    use super::{World, TEST_START_FILE};
    use fly_chain_headers::{checkpoint, origin::{Confirmed, Kind, Origin}, Net};

    let net = Net::Automated;
    let world = World::new("owned-point-reopen")?;
    let files = kit::Temp::new("owned-point-wallet")?;
    let name = "wallet";
    let profile = files.0.join(name);
    let record = std::fs::read(world.data.0.join(TEST_START_FILE)).checked()?;
    let point = checkpoint::check(&record, net).checked()?;
    let origin = Origin::of(Kind::Release, &point, 1, "local chain fixture",
        vec![Confirmed { group: "first operator".into(), host: "a.invalid".into(), asn: 64512 },
             Confirmed { group: "second operator".into(), host: "b.invalid".into(), asn: 64513 }]);
    let peers = (0..4).map(|_| kit::Node::with_state(&world.source)).collect::<TestResult<Vec<_>>>()?;
    let password = json!({"password":"isolated point test"});
    let mut host = Host::start(&files.0, name, &peers)?;
    host.call("host.profile.create", json!({"network":"automated","password":"isolated point test"}))?;
    let suffix = std::fs::read_dir(&profile).checked()?.filter_map(Result::ok)
        .find_map(|entry| entry.file_name().to_str()?.strip_prefix("wallet-").map(str::to_owned))
        .checked()?;
    let chain = profile.join(format!("chain-{suffix}"));
    std::fs::create_dir_all(&chain).checked()?;
    std::fs::write(chain.join(TEST_START_FILE), &record).checked()?;
    std::fs::write(chain.join(fly_chain::TEST_ORIGIN_FILE), origin.write().checked()?).checked()?;
    for name in [TEST_SOURCES_FILE, TEST_ROOTS_FILE] {
        std::fs::copy(world.data.0.join(name), chain.join(name)).checked()?;
    }

    let wait_at_tip = |host: &mut Host| kit::wait_for("wallet reaches the selected block 40", || {
        let status = host.call("paycore.wallet.chain_status", json!({}))?;
        Ok(status.get("selected_height") == Some(&json!(40)) && status.get("tip_height") == Some(&json!(40)))
    });
    let start_kind = |host: &mut Host| -> TestResult<String> {
        let status = host.call("paycore.chain.checkpoint_control", json!({"request":{"action":"status"}}))?;
        Ok(status.get("origin").and_then(Value::as_str).checked()?.to_owned())
    };
    host.call("host.unlock", password.clone())?;
    wait_at_tip(&mut host)?;
    assert_eq!(start_kind(&mut host)?, "release");
    let saved = host.call("host.make_own_point", json!({}))?;
    assert_eq!(saved, json!({"saved":true,"height":17}));
    let local_path = chain.join("owned-point-v1.json");
    let snapshot = std::fs::read(&local_path).checked()?;
    let saved: Value = serde_json::from_slice(&snapshot).checked()?;
    let raw = saved.get("record").and_then(Value::as_str).checked()?;
    assert_eq!(checkpoint::check(raw.as_bytes(), net).checked()?.height(), 17);
    drop(host);

    let mut reopened = Host::start(&files.0, name, &peers)?;
    reopened.call("host.unlock", password)?;
    wait_at_tip(&mut reopened)?;
    assert_eq!(start_kind(&mut reopened)?, "own");
    assert_eq!(std::fs::read(&local_path).checked()?, snapshot);
    assert_eq!(std::fs::read(chain.join(TEST_START_FILE)).checked()?, record);
    Ok(())
}

#[test]
#[ignore = "Windows phase benchmark requires FLY_AUTOMATED_HOST, a test host restricted to isolated profiles"]
fn ordinary_sync_phase_matrix() -> TestResult {
    use super::{World, TEST_START_FILE};
    use fly_chain_headers::{proof, Net};
    use std::sync::atomic::Ordering;

    let world = World::new("phase-matrix")?;
    let files = kit::Temp::new("phase-wallets")?;
    use fly_chain_headers::origin::{Confirmed, Kind, Origin};
    let record = std::fs::read(world.data.0.join(TEST_START_FILE)).checked()?;
    let point = fly_chain_headers::checkpoint::check(&record, Net::Automated).checked()?;
    let origin = Origin::of(Kind::Release, &point, 1, "local chain fixture",
        vec![Confirmed { group: "first operator".into(), host: "a.invalid".into(), asn: 64512 },
             Confirmed { group: "second operator".into(), host: "b.invalid".into(), asn: 64513 }]);
    std::fs::write(world.data.0.join(fly_chain::TEST_ORIGIN_FILE),origin.write().checked()?).checked()?;
    let headers = world.source.read().checked()?.headers();
    let sample = proof::build(
        &|h| headers.get(usize::try_from(h).ok()?).cloned(),
        14,
        Net::Automated,
        proof::POINTS,
    )
    .checked()?;
    let history = files.0.join("public-history.proof");
    std::fs::write(&history, proof::write(&sample, Net::Automated).checked()?).checked()?;
    let peers = (0..4)
        .map(|_| kit::Node::with_state(&world.source))
        .collect::<TestResult<Vec<_>>>()?;
    for origin in ["fixture-release", "retired-import"] {
        let profile = files.0.join(origin);
        for kind in ["cold", "reopen"] {
            let archive_responses = || peers.iter()
                .map(|node| node.served.answered.load(Ordering::Relaxed))
                .sum::<usize>();
            let before = archive_responses();
            let mut host = Host::start(&files.0, origin, &peers)?;
            if kind == "cold" {
                host.call(
                    "host.profile.create",
                    json!({"network":"automated","password":"isolated phase test"}),
                )?;
                let suffix = std::fs::read_dir(&profile)
                    .checked()?
                    .filter_map(Result::ok)
                    .find_map(|f| {
                        f.file_name()
                            .to_str()?
                            .strip_prefix("wallet-")
                            .map(str::to_owned)
                    })
                    .checked()?;
                let chain_dir = profile.join(format!("chain-{suffix}"));
                std::fs::create_dir_all(&chain_dir).checked()?;
                for name in [TEST_START_FILE, fly_chain::TEST_ORIGIN_FILE, TEST_SOURCES_FILE, TEST_ROOTS_FILE] {
                    std::fs::copy(world.data.0.join(name), chain_dir.join(name)).checked()?;
                }
                if origin == "retired-import" {
                    let legacy = chain_dir.join("imported-gshp1-v1");
                    std::fs::create_dir(&legacy).checked()?;
                    std::fs::copy(world.data.0.join(TEST_START_FILE), legacy.join("checkpoint.json")).checked()?;
                    std::fs::copy(&history, legacy.join("history.proof")).checked()?;
                }
            }
            let started = Instant::now();
            host.call("host.unlock", json!({"password":"isolated phase test"}))?;
            let mut row = Value::Null;
            kit::wait_for("wallet acknowledged selected block 40", || {
                let c = host.call("paycore.wallet.chain_status", json!({}))?;
                if c.get("state").and_then(Value::as_str) != Some("at_tip")
                    || c.pointer("/balance/incomplete") != Some(&json!(false))
                    || c.get("tip_height") != Some(&json!(40))
                    || c.get("selected_height") != Some(&json!(40))
                {
                    return Ok(false);
                }
                row = host.call(
                    "paycore.chain.checkpoint_control",
                    json!({"request":{"action":"status"}}),
                )?;
                Ok(row
                    .pointer("/sync_phases/wallet/elapsed_ms")
                    .and_then(Value::as_u64)
                    .is_some())
            })?;
            assert_eq!(row.get("origin").and_then(Value::as_str), Some("release"));
            if origin == "retired-import" && kind == "cold" {
                let slot = std::path::Path::new(row.get("retired_points").and_then(Value::as_str).checked()?);
                assert_eq!(
                    std::fs::read(slot.join("imported-gshp1-v1/history.proof")).checked()?,
                    std::fs::read(&history).checked()?,
                );
                let said = host.call(
                    "paycore.chain.checkpoint_control",
                    json!({"request":{"action":"ack_retired_points"}}),
                )?;
                assert_eq!(said.get("cleared"), Some(&json!(true)));
            } else {
                assert_eq!(row.get("retired_points"), Some(&Value::Null));
            }
            let served = archive_responses().checked_sub(before).checked()?;
            assert_eq!(served == 0, kind == "reopen", "only a cold start should request archive segments");
            let phases = row.get("sync_phases").checked()?;
            for key in ["peer", "headers", "state", "blocks", "quorum", "wallet"] {
                assert!(
                    phases
                        .get(key)
                        .and_then(|v| v.get("peers"))
                        .and_then(Value::as_u64)
                        .is_some(),
                    "{key}: {phases}"
                );
            }
            println!(
                "PHASES {}",
                json!({"origin":origin,"run":kind,"wallet_from_unlock_ms":started.elapsed().as_millis(),
                "phases":phases,"archive_responses":served})
            );
        }
    }
    Ok(())
}
