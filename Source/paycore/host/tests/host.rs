//! The host as the interface meets it: a process, lines of JSON in and out.
//! Two hosts, each with its own stand-in transport process, exchange a
//! payment; nothing is shared between the four processes but the "relay"
//! directory of the stand-ins.
//! Run with `cargo test --features test-chain`.
#![cfg(feature = "test-chain")]
#[path = "../../../test-support/checked_with_errors.rs"]
mod checked;
use checked::{Checked, CheckedError, TestFailure, TestResult};

#[path = "host/profile_recovery.rs"]
mod profile_recovery;

#[path = "host/archive_handoff.rs"]
mod archive_handoff;

#[path = "host/receive_replay.rs"]
mod receive_replay;

#[path = "host/glaux_i2p.rs"]
mod glaux_i2p;

#[path = "host/tor_profiles.rs"]
mod tor_profiles;

#[path = "host/glaux_udp.rs"]
mod glaux_udp;

#[path = "host/invoice_recovery.rs"]
mod invoice_recovery;

#[path = "host/chat_requests.rs"]
mod chat_requests;

#[path = "host/request_payment.rs"]
mod request_payment;

#[path = "host/routes.rs"]
mod routes;

#[path = "host/pending_send.rs"]
mod pending_send;

#[path = "host/chain_choice.rs"]
mod chain_choice;

#[path = "host/session.rs"]
mod session;

#[path = "host/messenger.rs"]
mod messenger;

#[path = "host/transport_payments.rs"]
mod transport_payments;

#[path = "host/program_input.rs"]
mod program_input;

#[path = "host/chain_payments.rs"]
mod chain_payments;

#[path = "host/live_network.rs"]
mod live_network;

trait FixtureJson {
    fn get_or_null(&self, index: impl serde_json::value::Index) -> &Value;
}

fn seen_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            seen_under(&path, out);
        } else if path.file_name().is_some_and(|n| n == "tor-bridges.seen") {
            out.push(path);
        }
    }
}

#[test]
fn old_connection_migrates_once_and_never_grants_direct_access() -> TestResult {
    let bundled: Value = serde_json::from_str(include_str!("../../../ui/app/tor/pt_config.json")).checked()?;
    let preset = |name: &str| -> TestResult<String> {
        let lines = bundled.get_or_null("bridges").get_or_null(name).as_array().checked()?.iter()
            .map(|line| line.as_str().checked()).collect::<TestResult<Vec<_>>>()?;
        Ok(format!("# GrinSight: {name}\n{}\n", lines.join("\n")))
    };
    let own = "# GrinSight: own\r\nBridge 192.0.2.1:443 D9918820074DF4B2A4C0C09A8DFF822B843335AF\r\n";
    let tunnel_line = "webtunnel [2001:db8::1]:443 D9918820074DF4B2A4C0C09A8DFF822B843335AF url=https://bridge.example/path";
    let named_tunnel = format!("# GrinSight: webtunnel\n{tunnel_line}\n");
    let old_own = format!("# GrinSight: own\n{tunnel_line}\n");
    let snowflake = preset("snowflake")?;
    let obfs4 = preset("obfs4")?;
    let old_direct = r#"{"relay":"wss://first.example","direct_chat":true,"payments_without_tor":true}"#;
    let old_proxy = r#"{"relay":"wss://first.example","direct_chat":false,"socks_proxy":"127.0.0.1:9050"}"#;
    let password = "isolated synthetic migration fixture";
    for (name, tor, raw, wrong, expected, warning, relay) in [
        ("plain", "on", "", false, "tor", Value::Null, old_direct),
        ("saved-obfs4", "on", obfs4.as_str(), false, "obfs4", Value::Null, old_proxy),
        ("saved-snowflake", "on", snowflake.as_str(), false, "snowflake", Value::Null, old_direct),
        ("own", "on", own, false, "own", Value::Null, old_proxy),
        ("saved-webtunnel", "on", named_tunnel.as_str(), false, "webtunnel", Value::Null, old_proxy),
        ("own-webtunnel", "on", old_own.as_str(), false, "own", Value::Null, old_proxy),
        ("previous-direct", "off", snowflake.as_str(), false, "pending", json!("previous_direct"), old_proxy),
        ("bad-bridge", "on", "not a bridge line\n", true, "pending", json!("unreadable_bridges"), old_direct),
        ("unreadable-bridge", "on", "", true, "pending", json!("unreadable_bridges"), old_direct),
    ] {
        let t = Temp::new(name)?;
        let base = &t.0;
        let route_path = base.join("connection-route.json");
        let mut old = Proc::start(HOST, base, "profile", None)?;
        old.ok("host.profile.create", json!({"network":"test", "password":password}))?;
        drop(old);
        // A product-strength vault with the layout of 0.4.8B, which had no
        // unified route file. The test host's reduced KDF cannot open here.
        std::fs::remove_file(&route_path).checked()?;
        std::fs::write(base.join("ui.txt"), format!("lang=en\ndirect=on\ntor={tor}\n")).checked()?;
        std::fs::write(base.join("nostr-route.json"), relay).checked()?;
        let legacy = base.join("tor-bridges.txt");
        if name == "unreadable-bridge" {
            std::fs::create_dir(&legacy).checked()?;
        } else if !raw.is_empty() {
            std::fs::write(&legacy, raw).checked()?;
        }
        let start = || Proc::with_chain(HOST, base, "profile", Some("wss://default.example"), "fixture.invalid");
        let mut host = start()?;
        let status = host.status()?;
        let connection = status.get_or_null("connection");
        assert_eq!(connection.get_or_null("way"), expected, "{name}");
        assert_eq!(connection.get_or_null("asked"), expected != "pending", "{name}");
        assert_eq!(connection.get_or_null("migration"), &warning, "{name}");
        assert_eq!(connection.get_or_null("bridges"), if wrong || expected == "pending" { "" } else { raw }, "{name}");
        assert_eq!(connection.get_or_null("relay"), "wss://first.example", "{name}");
        assert!(connection.get_or_null("checked").is_null());
        assert!(connection.get_or_null("direct_consent").is_null());
        assert_eq!(status.get_or_null("direct_post"), false);
        assert_eq!(status.get_or_null("transport").get_or_null("direct_chat"), false);
        assert_eq!(status.get_or_null("transport").get_or_null("socks_chat"), false);
        let saved = std::fs::read(&route_path).checked()?;
        // Old settings change while both upgraded hosts still use the saved record.
        std::fs::write(base.join("ui.txt"), "tor=off\n").checked()?;
        let mut again = start()?;
        assert_eq!(again.status()?.get_or_null("connection"), connection);
        assert_eq!(std::fs::read(&route_path).checked()?, saved);
        host.ok("host.unlock", json!({"password":password}))?;
        if expected == "pending" {
            assert_eq!(host.status()?.get_or_null("chain").get_or_null("starts"), 0);
            assert!(host.call("host.connection", json!({"action":"direct","consent":false}))?.is_err());
            let selected = host.ok("host.connection", json!({"action":"direct","consent":true}))?;
            assert_eq!(selected.get_or_null("way"), "direct");
            assert!(selected.get_or_null("migration").is_null());
            assert!(selected.get_or_null("direct_consent").as_u64().is_some());
            assert_eq!(again.status()?.get_or_null("connection").get_or_null("way"), "direct");
        } else {
            wait_for("chain started over the imported route", || Ok(host.chain_phase()? == "ready"))?;
        }
    }
    Ok(())
}

impl FixtureJson for Value {
    fn get_or_null(&self, index: impl serde_json::value::Index) -> &Value {
        self.get(index).unwrap_or(&Value::Null)
    }
}

use fly_paycore_bridge::chain_pipe::wire::encode_block;
use fly_paycore_bridge::chain_port::{BlockFacts, OutputFact};
use fly_paycore_keys::path::KeyPath;
use grin_core::core::hash::Hashed;
use grin_core::core::Transaction;
use grin_core::global::{self, ChainTypes};
use grin_core::libtx::proof::{self, ProofBuilder};
use grin_core::ser;
use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HOST: &str = env!("CARGO_BIN_EXE_fly-paycore-host");
const HOST_TEST: &str = env!("CARGO_BIN_EXE_fly-paycore-host-test");
const STUB: &str = env!("CARGO_BIN_EXE_host-mailbox-stub");
const CHAIN: &str = env!("CARGO_BIN_EXE_host-chain-stub");
const ONION: &str = env!("CARGO_BIN_EXE_host-onion-stub");
const GRIN: u64 = 1_000_000_000;
/// A valid transport key that is nobody's in these tests.
const SOMEBODY: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

struct Temp(PathBuf);
impl Temp {
    fn new(tag: &str) -> TestResult<Temp> {
        let mut r = [0u8; 8];
        getrandom::getrandom(&mut r).checked()?;
        let p = std::env::temp_dir().join(format!("fly-host-{tag}-{}", u64::from_le_bytes(r)));
        std::fs::create_dir_all(p.join("relay")).checked()?;
        Ok(Temp(p))
    }
    fn relay(&self) -> TestResult<String> {
        Ok(format!("dir:{}", self.0.join("relay").to_str().checked()?))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
    answers: Receiver<TestResult<Value>>,
    events: Arc<Mutex<Vec<Value>>>,
    next_id: u64,
}
impl Proc {
    /// Start a host on the profile `name` under `base`.
    fn start(program: &str, base: &Path, name: &str, relay: Option<&str>) -> TestResult<Proc> {
        let mut command = Command::new(program);
        command
            .arg("--profile")
            .arg(base.join(name))
            .arg("--guard-dir")
            .arg(base.join(format!("{name}-guard")));
        if let Some(relay) = relay {
            command.arg("--transport").arg(STUB).arg("--relay").arg(relay);
        }
        Proc::spawn(command)
    }
    /// Start a host with a stand-in Tor process for payments to its address.
    fn with_onion(program: &str, base: &Path, name: &str) -> TestResult<Proc> {
        let mut command = Command::new(program);
        command
            .arg("--profile")
            .arg(base.join(name))
            .arg("--guard-dir")
            .arg(base.join(format!("{name}-guard")))
            .arg("--onion")
            .arg(ONION);
        Proc::spawn(command)
    }
    /// As [`Proc::with_onion`], with the file of Tor bridges the user chose.
    fn with_onion_and_bridges(program: &str, base: &Path, name: &str, bridges: &Path) -> TestResult<Proc> {
        let mut command = Command::new(program);
        command
            .arg("--profile")
            .arg(base.join(name))
            .arg("--guard-dir")
            .arg(base.join(format!("{name}-guard")))
            .arg("--onion")
            .arg(ONION)
            .arg("--tor-bridges")
            .arg(bridges);
        Proc::spawn(command)
    }
    /// Start a host whose chain is a stand-in chain process told `peer`.
    fn with_chain(program: &str, base: &Path, name: &str, relay: Option<&str>, peer: &str) -> TestResult<Proc> {
        Self::with_chain_helper(program, Path::new(CHAIN), base, name, relay, peer)
    }

    fn with_chain_helper(
        program: &str,
        helper: &Path,
        base: &Path,
        name: &str,
        relay: Option<&str>,
        peer: &str,
    ) -> TestResult<Proc> {
        let mut command = Command::new(program);
        command
            .arg("--profile")
            .arg(base.join(name))
            .arg("--guard-dir")
            .arg(base.join(format!("{name}-guard")))
            .arg("--chain")
            .arg(helper)
            .arg("--chain-peer")
            .arg(peer);
        if let Some(relay) = relay {
            command.arg("--transport").arg(STUB).arg("--relay").arg(relay);
        }
        Proc::spawn(command)
    }
    fn chain_phase(&mut self) -> TestResult<String> {
        Ok(self.status()?.get_or_null("chain").get_or_null("phase").as_str().checked()?.to_string())
    }
    fn tip(&mut self) -> TestResult<Value> {
        Ok(self.ok("paycore.info", json!({}))?.get_or_null("tip_height").clone())
    }
    fn spendable(&mut self) -> TestResult<String> {
        Ok(self.ok("paycore.balance", json!({}))?.get_or_null("spendable").as_str().checked()?.to_string())
    }
    fn spawn(mut command: Command) -> TestResult<Proc> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .checked()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().checked()?;
        let (tx, answers) = mpsc::channel();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let v: Value = match line.checked().and_then(|line| serde_json::from_str(&line).checked()) {
                    Ok(value) => value,
                    Err(error) => { let _ = tx.send(Err(error)); return; }
                };
                if v.get("id").is_some() {
                    let _ = tx.send(Ok(v));
                } else {
                    match sink.lock().checked() {
                        Ok(mut events) => events.push(v),
                        Err(error) => { let _ = tx.send(Err(error)); return; }
                    }
                }
            }
        });
        Ok(Proc {
            child,
            stdin,
            answers,
            events,
            next_id: 0,
        })
    }
    fn send(&mut self, line: &str) -> TestResult<()> {
        let stdin = self.stdin.as_mut().checked()?;
        stdin.write_all(line.as_bytes()).checked()?;
        stdin.write_all(b"\n").checked()?;
        stdin.flush().checked()
    }

    /// Send one line as it is and wait for the answer.
    fn raw(&mut self, line: &str) -> TestResult<Value> {
        self.send(line)?;
        // a request may wait behind a round of delivery through a slow network
        self.answers.recv_timeout(Duration::from_secs(180))
            .map_err(|error| TestFailure::new(format_args!("waiting for an answer: {error}")))?
    }
    fn call(&mut self, method: &str, params: Value) -> TestResult<Result<Value, Value>> {
        self.next_id = self.next_id.checked_add(1).checked()?;
        let id = self.next_id;
        let v = self.raw(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string())?;
        assert_eq!((*v.get_or_null("id")), id, "answers come in the order of the requests");
        Ok(match v.get("result") {
            Some(x) => Ok(x.clone()),
            None => Err(v.get_or_null("error").clone()),
        })
    }
    fn ok(&mut self, method: &str, params: Value) -> TestResult<Value> {
        self.call(method, params)?
            .map_err(|error| TestFailure::new(format_args!("{method} failed: {error}")))
    }
    fn kind(&mut self, method: &str, params: Value) -> TestResult<String> {
        match self.call(method, params)? {
            Ok(_) => Err(TestFailure::new(format_args!("{method} unexpectedly succeeded"))),
            Err(e) => {
                assert_eq!((*e.get_or_null("message")), (*(*e.get_or_null("data")).get_or_null("kind")));
                Ok(e.get_or_null("message").as_str().checked()?.to_string())
            }
        }
    }
    fn status(&mut self) -> TestResult<Value> {
        self.ok("host.status", json!({}))
    }
    fn phase(&mut self) -> TestResult<String> {
        Ok(self.status()?.get_or_null("transport").get_or_null("phase").as_str().checked()?.to_string())
    }
    /// Close the host's input and return its exit code and what it wrote
    /// to standard error.
    fn end(mut self) -> TestResult<(i32, String)> {
        drop(self.stdin.take());
        let out = self.child.wait_with_output().checked()?;
        Ok((out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stderr).into_owned()))
    }
}

fn wait_for(what: &str, mut ready: impl FnMut() -> TestResult<bool>) -> TestResult {
    let started = Instant::now();
    while !ready()? {
        if started.elapsed() >= Duration::from_secs(30) {
            return Err(TestFailure::new(format_args!("timed out waiting for {what}")));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
/// The stand-in transports that are alive, by process id.
fn transports(base: &Path) -> TestResult<Vec<u32>> {
    Ok(std::fs::read_dir(base.join("relay"))
        .checked()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "alive"))
        .filter_map(|e| e.path().file_stem()?.to_str()?.parse().ok())
        .collect())
}
fn kill(pid: u32) -> TestResult {
    let done = if cfg!(windows) {
        Command::new("taskkill").args(["/PID", &pid.to_string(), "/F"]).output()
    } else {
        Command::new("kill").args(["-9", &pid.to_string()]).output()
    };
    let done = done.checked()?;
    assert!(
        done.status.success(),
        "could not stop test child {pid}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    Ok(())
}
/// Every file under `dir`, with its content.
fn files(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) -> TestResult {
    for e in std::fs::read_dir(dir).checked()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, out)?;
        } else if let Ok(b) = std::fs::read(&p) {
            out.push((p, b));
        }
    }
    Ok(())
}
fn copy_dir(from: &Path, to: &Path) -> TestResult {
    std::fs::create_dir_all(to).checked()?;
    for e in std::fs::read_dir(from).checked()?.flatten() {
        let (p, t) = (e.path(), to.join(e.file_name()));
        if p.is_dir() {
            copy_dir(&p, &t)?;
        } else {
            std::fs::copy(&p, &t).checked()?;
        }
    }
    Ok(())
}
fn only_dir(base: &Path, prefix: &str) -> TestResult<PathBuf> {
    let mut found = Vec::new();
    for path in std::fs::read_dir(base).checked()?.flatten().map(|e| e.path()) {
        if path.is_dir() && path.file_name().checked()?.to_str().checked()?.starts_with(prefix) {
            found.push(path);
        }
    }
    assert_eq!(found.len(), 1, "{prefix} in {base:?}");
    found.into_iter().next().checked()
}
fn create(p: &mut Proc, password: &str, funds: &[u64]) -> TestResult<String> {
    let funds: Vec<String> = funds.iter().map(u64::to_string).collect();
    let made = p.ok(
        "host.profile.create",
        json!({"password": password, "network": "automated", "test": {"funds": funds}}),
    )?;
    Ok(made.get_or_null("mnemonic").as_str().checked()?.to_string())
}

/// The chain the stand-in chain processes serve: a directory of blocks
/// that the test writes, the way a miner would.
struct Chain {
    dir: PathBuf,
    /// Position the next output gets in the output set.
    next_pos: u64,
    /// Height of the block the chain layer starts from.
    anchor: u64,
}
impl Chain {
    const ANCHOR: u64 = 100;
    fn new(base: &Path) -> TestResult<Chain> {
        let dir = base.join("chain");
        std::fs::create_dir_all(dir.join("blocks")).checked()?;
        let mut anchor = Self::ANCHOR.to_le_bytes().to_vec();
        anchor.extend_from_slice(&[1; 32]);
        std::fs::write(dir.join("anchor"), anchor).checked()?;
        std::fs::write(dir.join("time"), "1000").checked()?;
        std::fs::write(dir.join("k_conf"), "3").checked()?;
        std::fs::write(dir.join("selected"), "").checked()?;
        Ok(Chain { dir, next_pos: 1, anchor: Self::ANCHOR })
    }
    /// The chain layer starts again from a later block: it has no block
    /// below it any more, and still vouches for the block `known` - height
    /// and hash - of the chain it had.
    fn restart_at(&mut self, height: u64, fill: u8, known: (u64, u8)) -> TestResult {
        let mut tip = known.0.to_le_bytes().to_vec();
        tip.extend_from_slice(&[known.1; 32]);
        std::fs::write(self.dir.join("old-known"), tip).checked()?;
        self.cut(self.anchor.checked_add(1).checked()?)?;
        let mut anchor = height.to_le_bytes().to_vec();
        anchor.extend_from_slice(&[fill; 32]);
        let part = self.dir.join("anchor.part");
        std::fs::write(&part, anchor).checked()?;
        std::fs::rename(&part, self.dir.join("anchor")).checked()?;
        self.anchor = height;
        Ok(())
    }
    fn peer(&self) -> TestResult<String> {
        Ok(format!("dir:{}", self.dir.to_str().checked()?))
    }
    fn file(&self, height: u64) -> PathBuf {
        self.dir.join("blocks").join(format!("{height:020}.blk"))
    }
    fn tip(&self) -> u64 {
        let mut height = self.anchor;
        while let Some(next) = height.checked_add(1) {
            if !self.file(next).exists() { break; }
            height = next;
        }
        height
    }
    /// Put a block on top; `fill` makes its hash.
    fn mine(&mut self, fill: u8, mut block: BlockFacts) -> TestResult<u64> {
        block.height = self.tip().checked_add(1).checked()?;
        block.hash = [fill; 32];
        for o in &mut block.outputs {
            o.pos = self.next_pos;
            self.next_pos = self.next_pos.checked_add(1).checked()?;
        }
        // whole or not at all: a chain process never reads half a block
        let part = self.dir.join("block.part");
        std::fs::write(&part, encode_block(&block).checked()?).checked()?;
        std::fs::rename(&part, self.file(block.height)).checked()?;
        Ok(block.height)
    }
    fn empty(&mut self, fill: u8) -> TestResult<u64> {
        self.mine(fill, BlockFacts::default())
    }
    /// Forget the blocks from `height` up, as a reorganisation does.
    fn cut(&self, height: u64) -> TestResult {
        for h in (height..=self.tip()).rev() {
            std::fs::remove_file(self.file(h)).checked()?;
        }
        Ok(())
    }
    fn set(&self, name: &str, text: Option<&str>) -> TestResult {
        match text {
            Some(text) => std::fs::write(self.dir.join(name), text).checked()?,
            None => std::fs::remove_file(self.dir.join(name)).checked()?,
        }
        Ok(())
    }
    /// The chain processes that are alive, by process id.
    fn processes(&self) -> TestResult<Vec<u32>> {
        Ok(std::fs::read_dir(&self.dir)
            .checked()?
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "chain-alive"))
            .filter_map(|e| e.path().file_stem()?.to_str()?.parse().ok())
            .collect())
    }
    /// Outputs from before the chain's first block, unspent: piece `piece`
    /// of `pieces`.
    fn old(&self, piece: u64, pieces: u64, outputs: Vec<OutputFact>) -> TestResult {
        std::fs::create_dir_all(self.dir.join("old")).checked()?;
        let block = BlockFacts { outputs, ..BlockFacts::default() };
        std::fs::write(self.dir.join("old").join(format!("{piece:020}.blk")), encode_block(&block).checked()?).checked()?;
        self.set("old-pieces", Some(&pieces.to_string()))?;
        Ok(())
    }
    /// The transactions handed over for broadcast, in order.
    fn posted(&self) -> TestResult<Vec<Vec<u8>>> {
        let mut found: Vec<PathBuf> = match std::fs::read_dir(self.dir.join("posted")) {
            Ok(d) => d.flatten().map(|e| e.path()).collect(),
            Err(_) => Vec::new(),
        };
        found.sort();
        found.iter().map(|p| std::fs::read(p).checked()).collect()
    }
}
/// An output of the wallet with this recovery phrase, as a block carries it.
fn coin(phrase: &str, amount: u64, index: u32) -> TestResult<OutputFact> {
    let seed = grin_keychain::mnemonic::to_entropy(phrase).checked()?;
    let k = ExtKeychain::from_seed(&seed, true).checked()?;
    let key = KeyPath::Legacy { account: 0, index }.to_identifier();
    let commit = k.commit(amount, &key, SwitchCommitmentType::Regular).checked()?;
    let rp = proof::create(&k, &ProofBuilder::new(&k), amount, &key, SwitchCommitmentType::Regular, commit, None).checked()?;
    Ok(OutputFact { commit: commit.0, proof: rp.proof.get(..rp.plen).checked()?.to_vec(), pos: 0, coinbase: false })
}
/// What a block that includes this transaction carries.
fn block_of(tx: &[u8]) -> TestResult<BlockFacts> {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let tx: Transaction = ser::deserialize_default(&mut &tx[..]).checked()?;
    let inputs: Vec<grin_core::core::CommitWrapper> = tx.inputs().into();
    Ok(BlockFacts {
        outputs: tx
            .outputs()
            .iter()
            .map(|o| OutputFact { commit: o.commitment().0, proof: o.proof_bytes().to_vec(), pos: 0, coinbase: false })
            .collect(),
        inputs: inputs.iter().map(|i| i.commitment().0).collect(),
        kernels: tx.kernels().iter().map(|k| k.excess().0).collect(),
        ..BlockFacts::default()
    })
}

#[test]
#[ignore = "run by the mailbox integration test with its local relay"]
fn funded_contact_uses_the_real_mailbox_and_confirms_both_wallets() -> TestResult {
    let t = Temp::new("funded-contact-local")?;
    let mailbox = std::env::var("GRINSIGHT_AUDIT_MAILBOX").checked()?;
    let relay = std::env::var("GRINSIGHT_AUDIT_RELAY").checked()?;
    let port = relay.strip_prefix("ws://127.0.0.1:").checked()?.parse::<u16>().checked()?;
    assert_ne!(port, 0);
    let proxy = std::env::var("GRINSIGHT_AUDIT_SOCKS_PORT").ok()
        .map(|port| port.parse::<u16>()).transpose().checked()?;
    check_nostr_contact_payment(&t, &mailbox, &relay, proxy)
}

fn check_nostr_contact_payment(t: &Temp, mailbox: &str, relay: &str, socks: Option<u16>) -> TestResult {
    let preferences = json!({"direct_chat":socks.is_none(),"relay":"","payments_without_tor":true,
        "socks_proxy":socks.map_or_else(String::new, |port| format!("127.0.0.1:{port}"))});
    std::fs::write(t.0.join("nostr-route.json"), preferences.to_string()).checked()?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, Vec::new())?;
    let peer = chain.peer()?;
    let host = |name: &str| {
        let mut command = Command::new(HOST_TEST);
        command.arg("--profile").arg(t.0.join(name))
            .arg("--guard-dir").arg(t.0.join(format!("{name}-guard")))
            .arg("--chain").arg(CHAIN).arg("--chain-peer").arg(&peer).arg("--chain-no-tor")
            .arg("--transport").arg(mailbox).arg("--relay").arg(relay);
        Proc::spawn(command)
    };
    let mut a = host("a")?;
    let mut b = host("b")?;
    let phrase_a = create(&mut a, "password of a", &[])?;
    create(&mut b, "password of b", &[])?;
    a.ok("host.unlock", json!({"password":"password of a"}))?;
    b.ok("host.unlock", json!({"password":"password of b"}))?;
    wait_for("both chains", || Ok(a.tip()? == Chain::ANCHOR && b.tip()? == Chain::ANCHOR))?;
    chain.mine(11, BlockFacts { outputs: vec![coin(&phrase_a, 8 * GRIN, 0)?], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("a has checked funds", || Ok(a.spendable()? == (8 * GRIN).to_string()))?;
    let address_a = a.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let address_b = b.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let key_a = a.ok("paycore.identity.create", json!({}))?.get_or_null("public").clone();
    let key_b = b.ok("paycore.identity.create", json!({}))?.get_or_null("public").clone();
    a.ok("paycore.contacts.set", json!({"key":key_b,"name":"b","address":address_b}))?;
    b.ok("paycore.contacts.set", json!({"key":key_a,"name":"a","address":address_a}))?;
    let manual = mailbox != STUB && std::env::var_os("GRINSIGHT_AUDIT_MANUAL").is_some();
    b.ok("paycore.receive.set_auto", json!({"on":!manual}))?;
    wait_for("both transport processes", || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;
    assert_eq!((*(*a.status()?.get_or_null("transport")).get_or_null("payments_without_tor")), true);
    assert_eq!(a.status()?.pointer("/transport/socks_chat"), Some(&json!(socks.is_some())));
    assert!(a.call("paycore.send.prepare", json!({"amount":GRIN.to_string(),"auto_finalize":true}))?.is_err());

    chain.set("selected", None)?;
    assert!((*a.ok("paycore.chain.status", json!({}))?.get_or_null("selected_height")).is_null());
    let payment = a.ok("paycore.send.prepare", json!({
        "amount":GRIN.to_string(), "deliver_to":key_b, "proof_to":address_b, "auto_finalize":true
    }))?;
    let op = json!({"op":(*payment.get_or_null("op"))});
    if manual {
        let approval = |wallet: &Proc| -> TestResult<Value> {
            let mut result = None;
            wait_for("manual approval", || {
                result = wallet.events.lock().checked()?.iter()
                    .filter_map(|e| e.pointer("/params/event"))
                    .find(|e| e.get_or_null("kind") == "needs_approval")
                    .cloned();
                Ok(result.is_some())
            })?;
            result.checked()
        };
        let first = approval(&b)?;
        assert_eq!(first.get_or_null("amount"), &json!(GRIN.to_string()));
        assert!(chain.posted()?.is_empty());
        assert_eq!(b.end()?.0, 0);
        b = host("b")?;
        b.ok("host.unlock", json!({"password":"password of b"}))?;
        let again = approval(&b)?;
        assert_eq!(first.get_or_null("slate_id"), again.get_or_null("slate_id"));
        let s2 = b.ok("paycore.receive.draft", json!({"slate":again.get_or_null("slate")}))?;
        let reply = b.ok("paycore.delivery.reply", json!({
            "id":again.get_or_null("id"), "slate":s2.get_or_null("slate")
        }))?;
        assert!(reply.get_or_null("sent") == true || reply.get_or_null("stored") == true);
        println!("Manual approval after receiver restart, same payment");
    }
    wait_for("encrypted reply held until there is a selected chain", || {
        Ok((*a.ok("paycore.send.status", op.clone())?.get_or_null("reply_held")) == true)
    })?;
    let status = a.ok("paycore.send.status", op.clone())?;
    assert_eq!((*status.get_or_null("state")), "prepared");
    assert_eq!((*status.get_or_null("delivery")), "relay_accepted");
    assert!(chain.posted()?.is_empty());
    assert_eq!(b.spendable()?, "0");
    if mailbox == STUB {
        check_file_mail_encryption(t, &key_a, &key_b, &mut a, &mut b)?;
    }

    chain.set("selected", Some(""))?;
    wait_for("automatic finalization", || Ok((*a.ok("paycore.send.status", op.clone())?.get_or_null("state")) == "finalized"))?;
    wait_for("signed bytes handed to the chain layer", || Ok(!chain.posted()?.is_empty()))?;
    let posted = chain.posted()?;
    assert_eq!(posted.len(), 1);
    let signed = a.ok("paycore.send.result", op.clone())?;
    assert_eq!((*signed.get_or_null("tx")), posted.first().checked()?.iter().map(|b| format!("{b:02x}")).collect::<String>());
    assert_eq!(b.spendable()?, "0", "a relay ACK does not confirm payment");
    chain.mine(13, block_of(posted.first().checked()?)?)?;
    wait_for("recipient verifies the output in a block", || Ok(b.spendable()? == GRIN.to_string()))?;
    wait_for("sender verifies the transaction in a block", || Ok((*a.ok("paycore.send.status", op.clone())?.get_or_null("state")) == "confirmed"))?;
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}

fn check_file_mail_encryption(t: &Temp, key_a: &Value, key_b: &Value, a: &mut Proc, b: &mut Proc) -> TestResult {
    // The fixture carries each Slatepack through a file-based mailbox. Even
    // with that outer transport removed, only the intended wallet can read it.
    let mut transfers = 0;
    for entry in std::fs::read_dir(t.0.join("relay")).checked()?.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "msg") {
            continue;
        }
        let wire = std::fs::read(path).checked()?;
        let target = wire.get(64..96).checked()?.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let slate = std::str::from_utf8(wire.get(96..).checked()?).checked()?;
        let (recipient, other) = if key_a.as_str() == Some(&target) { (&mut *a, &mut *b) } else {
            assert_eq!(key_b.as_str(), Some(target.as_str()));
            (&mut *b, &mut *a)
        };
        assert!(other.call("paycore.slate.read", json!({"slate":slate}))?.is_err());
        assert!(recipient.call("paycore.slate.read", json!({"slate":slate}))?.is_ok());
        transfers += 1;
    }
    assert_eq!(transfers, 2, "one request and one reply");
    Ok(())
}

#[path = "support/live_nostr_payment.rs"]
mod live_nostr_payment;

#[path = "support/live_tor_glaux.rs"]
mod live_tor_glaux;
