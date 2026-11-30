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
        let exe = std::env::var_os("FLY_AUTOMATED_HOST")
            .checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "build fly-paycore-host-test and set FLY_AUTOMATED_HOST")))?;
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

#[test]
#[ignore = "cross-workspace test: set FLY_AUTOMATED_HOST to the local fly-paycore-host-test executable"]
fn old_phrase_genesis_restore_and_payment() -> TestResult {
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
    let dir = kit::Temp::new("wallet-genesis-payment")?;
    let mut payer = Host::start(&dir.0, "payer", &nodes)?;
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
        (*payer.call("paycore.balance", json!({}))?.get("spendable").checked()?),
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
    let intent = payer.call(
        "paycore.send.prepare",
        json!({"amount":PAYMENT.to_string()}),
    )?;
    let reply = recipient.call("paycore.receive.draft", json!({"slate":(*intent.get("slate").checked()?)}))?;
    let signed = payer.call(
        "paycore.send.finalize",
        json!({"op":(*intent.get("op").checked()?),"slate":(*reply.get("slate").checked()?)}),
    )?;
    kit::wait_for("transaction received over local P2P", || Ok({
        nodes.iter().try_fold(false, |seen, n| -> TestResult<bool> { Ok(seen || n.stems()? > 0 || n.pooled()? > 0) })?
    }))?;
    let mut received = None;
    for node in &nodes {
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
    announce(&source, &nodes, &operators)?;
    kit::wait_for("wallet recognizes its kernel in the verified block", || Ok({
        payer.call("paycore.send.status", json!({"op":intent.get("op").checked()?}))?.get("state").checked()? == "confirmed"
    }))?;
    kit::wait_for("the recipient finds its output", || Ok({
        recipient.call("paycore.balance", json!({}))?.get("spendable").checked()? == &PAYMENT.to_string()
    }))?;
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
