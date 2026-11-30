//! The selected tip, end to end: the program against a node with a real
//! chain behind it and against "public nodes" that listen on this
//! computer over TLS and say what the test tells them to. Run with
//! `cargo test --features test-net`.
#![cfg(feature = "test-net")]
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, CheckedError, TestResult};

mod kit;

#[test]
fn external_automated_origin_cannot_change_either_public_networks_release() -> TestResult {
    let dir = kit::Temp::new("release-origin-isolation")?;
    for net in [fly_chain_headers::Net::Main, fly_chain_headers::Net::Test] {
        let original = fly_chain::starting_point(net, &dir.0).checked()?;
        std::fs::write(dir.0.join(fly_chain::TEST_START_FILE), b"foreign test record").checked()?;
        std::fs::write(dir.0.join(fly_chain::TEST_ORIGIN_FILE), b"invalid local release origin").checked()?;
        let observed = fly_chain::starting_point(net, &dir.0).checked()?;
        assert_eq!(observed.record, original.record);
        assert_eq!(observed.kind, original.kind);
        assert_ne!(observed.record.as_slice(), b"foreign test record");
        std::fs::remove_file(dir.0.join(fly_chain::TEST_START_FILE)).checked()?;
        std::fs::remove_file(dir.0.join(fly_chain::TEST_ORIGIN_FILE)).checked()?;
    }
    Ok(())
}

use fly_chain::accept::{MEMORY_FILE, TEST_ROOTS_FILE, TEST_SOURCES_FILE};
use fly_chain::{OWN_POINT_FILE, TEST_START_FILE};
use fly_chain_headers::checkpoint;
use fly_chain_headers::origin::Origin;
use fly_chain_headers::testkit::TestChain;
use fly_chain_headers::{hash_bytes, Net};
use fly_chain_state::testkit::Source;
use fly_chain_tips::memory::Memory;
use fly_paycore_chain_pipe::{Config, PipeChain};
use fly_paycore_chain_port::{ChainFeed, Level, Status, Tip};
use grin_core::core::BlockHeader;
use kit::{follow, point, select, wait_for, Node, Temp, FLY};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn clock() -> TestResult<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH).checked()?.as_secs())
}

/// A public node of the test: answers the question about the tip with the
/// header it was last told to name, or hangs up if it was told nothing;
/// and the question about a height with the header at that height of the
/// chain it was given, or of the one it was told to lie about.
struct Operator {
    port: u16,
    says: Arc<Mutex<Option<BlockHeader>>>,
    chain: Arc<Mutex<Vec<BlockHeader>>>,
    /// Seconds its clock is off.
    clock_off: Arc<AtomicI64>,
    asked: Arc<AtomicUsize>,
}

impl Operator {
    fn start() -> TestResult<Operator> {
        let chain = vec![CertificateDer::from_pem_slice(include_bytes!("../../tips/tests/certs/localhost.pem")).checked()?];
        let key = PrivateKeyDer::from_pem_slice(include_bytes!("../../tips/tests/certs/localhost.key")).checked()?;
        let config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .checked()?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .checked()?;
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").checked()?;
        let operator = Operator {
            port: listener.local_addr().checked()?.port(),
            says: Arc::new(Mutex::new(None)),
            chain: Arc::new(Mutex::new(Vec::new())),
            clock_off: Arc::new(AtomicI64::new(0)),
            asked: Arc::new(AtomicUsize::new(0)),
        };
        let (says, clock_off, asked) = (operator.says.clone(), operator.clock_off.clone(), operator.asked.clone());
        let chain = operator.chain.clone();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let Ok(socket) = socket else { continue };
                let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
                let Ok(connection) = ServerConnection::new(config.clone()) else { continue };
                let mut tls = StreamOwned::new(connection, socket);
                let mut question = Vec::new();
                let mut chunk = [0u8; 1024];
                let whole = loop {
                    match tls.read(&mut chunk) {
                        Ok(0) | Err(_) => break false,
                        Ok(n) => match chunk.get(..n) {
                            Some(bytes) => question.extend_from_slice(bytes),
                            None => break false,
                        },
                    }
                    if question.ends_with(br#""id":1}"#) {
                        break true;
                    }
                };
                let text = String::from_utf8_lossy(&question).into_owned();
                let body = if let Some((_, rest)) = text.split_once(r#""method":"get_header","params":["#) {
                    let Some((height, _)) = rest.split_once(',') else { continue };
                    let Ok(height) = height.parse::<usize>() else { continue };
                    let Ok(headers) = chain.lock() else { return };
                    let Some(header) = headers.get(height).cloned() else { continue };
                    let hash: String = hash_bytes(&header).iter().map(|b| format!("{b:02x}")).collect();
                    format!(
                        r#"{{"id":1,"jsonrpc":"2.0","result":{{"Ok":{{"hash":"{hash}","height":{},"previous":"{hash}","total_difficulty":{},"version":5}}}}}}"#,
                        header.height,
                        header.pow.total_difficulty.to_num()
                    )
                } else {
                    let Ok(named) = says.lock().map(|named| named.clone()) else { return };
                    let (true, Some(header)) = (whole, named) else { continue };
                    asked.fetch_add(1, Ordering::SeqCst);
                    let hash: String = hash_bytes(&header).iter().map(|b| format!("{b:02x}")).collect();
                    format!(
                        r#"{{"id":1,"jsonrpc":"2.0","result":{{"Ok":{{"height":{},"last_block_pushed":"{hash}","prev_block_to_last":"{hash}","total_difficulty":{}}}}}}}"#,
                        header.height,
                        header.pow.total_difficulty.to_num()
                    )
                };
                let date = clock().ok().and_then(|now| now.checked_add_signed(clock_off.load(Ordering::SeqCst)))
                    .and_then(fly_chain_tips::date::write);
                let Some(date) = date else { continue };
                let answer = format!("HTTP/1.1 200 OK\r\nDate: {date}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                let _ = tls.write_all(answer.as_bytes());
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        });
        Ok(operator)
    }
    fn say(&self, header: &BlockHeader) -> TestResult {
        *self.says.lock().checked()? = Some(header.clone());
        Ok(())
    }
}

struct World {
    source: Arc<RwLock<Source>>,
    node: Node,
    operators: Vec<Operator>,
    data: Temp,
}

impl World {
    /// A chain of 40 blocks on a node, and five public nodes of four
    /// networks that all name its tip.
    fn new(tag: &str) -> TestResult<World> {
        let source = Source::thin(40);
        source.compact();
        let source = Arc::new(RwLock::new(source));
        let node = Node::with_state(&source)?;
        let data = Temp::new(tag)?;
        let record = TestChain::from_headers(source.read().checked()?.headers()).record(14);
        std::fs::write(data.0.join(TEST_START_FILE), record).checked()?;
        let operators = (0..5).map(|_| Operator::start()).collect::<TestResult<Vec<_>>>()?;
        let listed: String = operators
            .iter()
            .zip([1, 2, 3, 4, 4])
            .enumerate()
            .map(|(i, (operator, network))| format!("https://localhost:{} Operator-{i} {network}\n", operator.port))
            .collect();
        std::fs::write(data.0.join(TEST_SOURCES_FILE), listed).checked()?;
        std::fs::write(data.0.join(TEST_ROOTS_FILE), include_bytes!("../../tips/tests/certs/ca.pem")).checked()?;
        let world = World {
            source,
            node,
            operators,
            data,
        };
        world.all_say(40)?;
        for operator in &world.operators {
            *operator.chain.lock().checked()? = world.source.read().checked()?.headers();
        }
        Ok(world)
    }
    fn header(&self, height: usize) -> TestResult<BlockHeader> {
        Ok((*self.source.read().checked()?.headers().get(height).checked()?).clone())
    }
    fn tip(&self, height: usize) -> TestResult<Tip> {
        Ok(Tip {
            height: height as u64,
            hash: hash_bytes(&self.header(height)?),
        })
    }
    fn all_say(&self, height: usize) -> TestResult {
        let header = self.header(height)?;
        for operator in &self.operators {
            operator.say(&header)?;
        }
        Ok(())
    }
    /// The chain grows by a block; the node has it and tells.
    fn grow(&self) -> TestResult {
        self.source.write().checked()?.grow(1);
        self.show()?;
        Ok(())
    }
    fn show(&self) -> TestResult {
        self.node.set(&self.source.read().checked()?.headers())?;
        self.node.announce()?;
        Ok(())
    }
    fn program(&self) -> TestResult<PipeChain> {
        self.program_at(&self.data.0, vec![self.node.addr.to_string()])
    }
    fn program_at(&self, data: &std::path::Path, peers: Vec<String>) -> TestResult<PipeChain> {
        self.program_at_with_point(data, peers, None)
    }
    fn program_at_with_point(&self, data: &std::path::Path, peers: Vec<String>, own_point_digest: Option<[u8; 32]>) -> TestResult<PipeChain> {
        let config = Config {
            network: 3,
            genesis: Net::Automated.genesis_hash(),
            data_dir: data.to_str().checked()?.to_string(),
            peers,
            start_timeout_secs: 30,
            direct_post: false,
            tor_off: false,
            tor_bridges: String::new(),
            own_point_digest,
        };
        Ok(PipeChain::spawn(std::path::Path::new(FLY), &config, Duration::from_secs(10)).checked()?)
    }
    fn asked(&self) -> usize {
        self.operators.iter().map(|o| o.asked.load(Ordering::SeqCst)).sum()
    }
}

fn selected(chain: &mut PipeChain, tip: Tip) -> bool {
    chain.status().is_some_and(|s| s.selected == Some(tip))
}

/// Two independently opened profiles, two loopback P2P sources, and real
/// sampled proof bytes. The second process keeps the release start installed
/// even after a heavier competing branch is offered.
#[test]
fn another_devices_waypoint_survives_reopen_and_vetoes_a_competing_peer() -> TestResult {
    use fly_chain_headers::proof;
    use serde_json::{json, Value};
    let world = World::new("waypoint-owner")?;
    let recipient = Temp::new("waypoint-recipient")?;
    let transfer = Temp::new("waypoint-package")?;
    let file = transfer.0.join("checkpoint.gshp");
    let headers = world.source.read().checked()?.headers();
    let sample = proof::build(&|height| headers.get(usize::try_from(height).ok()?).cloned(), 14, Net::Automated, proof::POINTS).checked()?;
    std::fs::write(world.data.0.join("start.history"), proof::write(&sample, Net::Automated).checked()?).checked()?;
    // Public fixtures shared by the two instances. No profile or cache is copied.
    for name in [TEST_START_FILE, "start.history", TEST_SOURCES_FILE, TEST_ROOTS_FILE] {
        std::fs::copy(world.data.0.join(name), recipient.0.join(name)).checked()?;
    }
    let control = |pipe: &mut PipeChain, request: Value| -> TestResult<Value> {
        serde_json::from_str(&pipe.checkpoint_control(&request.to_string()).checked()?).checked()
    };
    let mut sender = world.program()?;
    wait_for("sender reaches a publicly selected tip", || Ok(selected(&mut sender, world.tip(40)?)))?;
    let exported = control(&mut sender, json!({"action":"export","file_path":file}))?;
    assert_eq!(exported.get("height").and_then(Value::as_u64), Some(20));
    assert_eq!(exported.get("kind").and_then(Value::as_str), Some("extended"));
    let expected_hash: String = world.tip(20)?.hash.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(exported.get("hash").and_then(Value::as_str), Some(expected_hash.as_str()));
    let receipt = fly_chain::check_exported_pair(Net::Automated, &file).checked()?;
    assert_eq!(receipt.as_json(), exported);
    let verified = std::process::Command::new(FLY).args(["verify-checkpoint","automated"]).arg(&file).output().checked()?;
    assert!(verified.status.success());
    let summary = String::from_utf8(verified.stdout).checked()?;
    assert!(summary.contains(&format!("height=20 hash={expected_hash} samples=420 kind=extended")));
    // A one-byte truncation must be refused independently of the exporter's receipt.
    let broken = transfer.0.join("truncated.gshp");
    let mut bytes = std::fs::read(&file).checked()?;
    bytes.pop().checked()?;
    std::fs::write(&broken, bytes).checked()?;
    let refused = std::process::Command::new(FLY).args(["verify-checkpoint","automated"]).arg(broken).output().checked()?;
    assert!(!refused.status.success());
    drop(sender);

    let other = Node::start(&headers)?;
    let peers = || vec![world.node.addr.to_string(), other.addr.to_string()];
    let mut wallet = world.program_at(&recipient.0, peers())?;
    wait_for("recipient reaches its own selected tip", || Ok(selected(&mut wallet, world.tip(40)?)))?;
    let preview = control(&mut wallet, json!({"action":"preview_waypoint","file_path":file}))?;
    assert_eq!(preview, exported);
    assert!(!recipient.0.join("waypoint-v1").exists());
    let installed = control(&mut wallet, json!({"action":"install_waypoint","file_path":file,"id":exported.get("id")}))?;
    assert_eq!(installed.get("locked").and_then(Value::as_bool), Some(false));
    assert_eq!(control(&mut wallet, json!({"action":"status"}))?.get("waypoint").and_then(Value::as_str), Some("matched"));
    assert!(!recipient.0.join("imported-gshp1-v1").exists());
    drop(wallet);

    let mut wallet = world.program_at(&recipient.0, peers())?;
    wait_for("reopened recipient selects its matching branch", || Ok(selected(&mut wallet, world.tip(40)?)))?;
    let mut branch = TestChain::from_headers(headers).fork_at(18);
    branch.mine_salted(30, 60, 100);
    other.set(&branch.headers)?;
    other.announce()?;
    wait_for("conflicting checked branch blocks wallet selection", || Ok(wallet.status().is_some_and(|s| s.level == Level::WaypointConflict && s.selected.is_none())))?;
    assert!(wallet.problem().is_some_and(|text| text.contains("another device at block 20")));
    assert_eq!(control(&mut wallet, json!({"action":"status"}))?.get("waypoint").and_then(Value::as_str), Some("conflict"));
    assert!(wallet.checkpoint_control(&json!({"action":"export","file_path":transfer.0.join("conflict.gshp")}).to_string()).is_err());
    assert_eq!(control(&mut wallet, json!({"action":"remove_waypoint"}))?.get("removed").and_then(Value::as_bool), Some(true));
    assert!(!recipient.0.join("waypoint-v1").exists());
    assert!(recipient.0.join("waypoint-v1.previous").is_dir());
    Ok(())
}

fn at_tip_unselected(chain: &mut PipeChain, tip: Tip) -> Option<Status> {
    chain.status().filter(|s| s.level == Level::AtTip && s.tip == Some(tip) && s.selected.is_none())
}

#[test]
fn the_tip_is_selected_when_public_nodes_name_it() -> TestResult {
    let world = World::new("select")?;
    let mut chain = world.program()?;
    wait_for("the selected tip", || Ok(selected(&mut chain, world.tip(40)?)))?;
    let status = chain.status().checked()?;
    assert_eq!((status.level, status.tip), (Level::AtTip, Some(world.tip(40)?)));
    // The time is the one the public nodes wrote, and it is this
    // computer's; the starting point is a development point.
    let time = status.confirmed_time.checked()?;
    assert!(time <= clock()? && clock()? - time < 20, "{time}");
    assert!(status.provisional);
    let text = chain.problem().checked()?;
    assert!(text.contains("blocks applied to the tip, 40; the tip is confirmed by public nodes"), "{text}");
    // Every one of the five was asked once, and the number of the asking
    // is on the disk.
    assert_eq!(world.asked(), 5);
    assert_eq!(Memory::open(&world.data.0.join(MEMORY_FILE)).checked()?.generation(), 1);
    // The tip a quorum named needs no second asking.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(world.asked(), 5);

    // The chain grows. The public nodes still name the old tip: they are
    // behind, and the new tip is not selected.
    world.grow()?;
    wait_for("the new tip, unselected", || Ok(at_tip_unselected(&mut chain, world.tip(41)?).is_some()))?;
    wait_for("the answer of the public nodes", || Ok({
        chain.problem().is_some_and(|text| text.contains("public nodes did not confirm the tip (5 answered, 3 needed, 0 named it)"))
    }))?;
    assert!(chain.status().checked()?.selected.is_none());
    // They catch up: asked again, and the tip is selected.
    world.all_say(41)?;
    wait_for("the new tip, selected", || Ok(selected(&mut chain, world.tip(41)?)))?;

    // Two of the three networks' nodes go silent: two of five that name
    // the tip are not half the list.
    world.grow()?;
    world.all_say(42)?;
    for operator in world.operators.get(..3).checked()? {
        *operator.says.lock().checked()? = None;
    }
    wait_for("too few answers", || Ok({
        chain.problem().is_some_and(|text| text.contains("(2 answered, 3 needed, 2 named it)"))
    }))?;
    assert!(at_tip_unselected(&mut chain, world.tip(42)?).is_some());
    world.all_say(42)?;
    wait_for("the tip, selected again", || Ok(selected(&mut chain, world.tip(42)?)))?;
    Ok(())
}

#[test]
fn a_public_node_that_names_more() -> TestResult {
    let world = World::new("claim")?;
    let mut chain = world.program()?;
    wait_for("the selected tip", || Ok(selected(&mut chain, world.tip(40)?)))?;

    // The chain grows by two blocks, and the node of the program's
    // connections shows only the first. One public node names the second.
    world.source.write().checked()?.grow(2);
    let headers = world.source.read().checked()?.headers();
    world.node.set(headers.get(..42).checked()?)?;
    world.node.announce()?;
    world.all_say(41)?;
    (*world.operators.get(4).checked()?).say(headers.get(42).checked()?)?;
    wait_for("the claim", || Ok({
        chain.problem().is_some_and(|text| text.contains("public node localhost names more work than is verified here"))
    }))?;
    wait_for("the blocks at the tip", || Ok(at_tip_unselected(&mut chain, world.tip(41)?).is_some()))?;
    // Four public nodes named the tip the program has; it is not selected
    // all the same, now or after more askings.
    std::thread::sleep(Duration::from_secs(6));
    assert!(at_tip_unselected(&mut chain, world.tip(41)?).is_some());
    // The claim is on the disk.
    assert!(Memory::open(&world.data.0.join(MEMORY_FILE)).checked()?.claims().blocks());

    // A restart does not make it go away.
    drop(chain);
    let mut chain = world.program()?;
    wait_for("the program again", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    std::thread::sleep(Duration::from_secs(4));
    assert!(at_tip_unselected(&mut chain, world.tip(41)?).is_some());
    let text = chain.problem().checked()?;
    assert!(text.contains("names more work than is verified here"), "{text}");

    // The block arrives and is verified: the claim is settled, and when
    // the public nodes name the new tip it is selected.
    world.show()?;
    world.all_say(42)?;
    wait_for("the claimed block, selected", || Ok(selected(&mut chain, world.tip(42)?)))?;
    assert!(!Memory::open(&world.data.0.join(MEMORY_FILE)).checked()?.claims().blocks());
    // The numbers of the askings went on over the restart.
    assert!(Memory::open(&world.data.0.join(MEMORY_FILE)).checked()?.generation() >= 3);
    Ok(())
}

#[test]
fn public_nodes_that_disagree_about_the_time() -> TestResult {
    let world = World::new("time")?;
    // One of them is ten minutes ahead.
    (*world.operators.get(2).checked()?).clock_off.store(600, Ordering::SeqCst);
    let mut chain = world.program()?;
    wait_for("the time trouble", || Ok({
        chain.problem().is_some_and(|text| text.contains("the time is not confirmed: public nodes disagree about it"))
    }))?;
    wait_for("the blocks at the tip", || Ok(at_tip_unselected(&mut chain, world.tip(40)?).is_some()))?;
    let status = at_tip_unselected(&mut chain, world.tip(40)?).checked()?;
    assert_eq!(status.confirmed_time, None);
    // Its clock is set right: the time is confirmed and the tip selected.
    (*world.operators.get(2).checked()?).clock_off.store(0, Ordering::SeqCst);
    wait_for("the selected tip", || Ok(selected(&mut chain, world.tip(40)?)))?;
    assert!(chain.status().checked()?.confirmed_time.is_some());
    Ok(())
}

#[test]
fn without_public_nodes_nothing_is_selected() -> TestResult {
    let world = World::new("nobody")?;
    std::fs::remove_file(world.data.0.join(TEST_SOURCES_FILE)).checked()?;
    let mut chain = world.program()?;
    wait_for("the tip", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    std::thread::sleep(Duration::from_secs(2));
    let status = at_tip_unselected(&mut chain, world.tip(40)?).checked()?;
    assert_eq!(status.confirmed_time, None);
    let text = chain.problem().checked()?;
    assert!(text.contains("no public nodes are listed for this network: no tip is confirmed"), "{text}");
    assert_eq!(world.asked(), 0);

    // Public nodes whose authority the program was not given: none of
    // them is an answer.
    let world = World::new("strangers")?;
    std::fs::write(world.data.0.join(TEST_ROOTS_FILE), include_bytes!("../../tips/tests/certs/stranger.pem")).checked()?;
    let mut chain = world.program()?;
    wait_for("no answers", || Ok({
        chain.problem().is_some_and(|text| text.contains("the time is not confirmed: too few public nodes answered"))
    }))?;
    wait_for("the blocks at the tip", || Ok(at_tip_unselected(&mut chain, world.tip(40)?).is_some()))?;
    std::thread::sleep(Duration::from_secs(2));
    assert!(at_tip_unselected(&mut chain, world.tip(40)?).is_some());
    assert_eq!(world.asked(), 0);
    Ok(())
}

#[test]
fn the_program_run_by_hand_says_when_the_tip_is_selected() -> TestResult {
    let world = World::new("by-hand")?;
    let run = select(&world.data, &[world.node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.out.contains("selected: height=40 "), "{}", run.out);
    assert!(run.out.contains("; the tip is confirmed by public nodes"), "{}", run.out);
    let time: u64 = run.field("selected:", "confirmed_time")?.parse().checked()?;
    assert!(time <= clock()? && clock()? - time < 60);

    // With nobody to ask it waits its time out and says why.
    std::fs::remove_file(world.data.0.join(TEST_SOURCES_FILE)).checked()?;
    let run = select(&world.data, &[world.node.addr], 8)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.out.contains("timeout: height=40 "), "{}", run.out);
    assert!(run.out.contains("no public nodes are listed for this network"), "{}", run.out);
    Ok(())
}

/// A release point: made from the verified headers at the height where
/// nodes give their state out, named by public nodes of operators on
/// different networks, written with an origin that vouches for it.
#[test]
fn a_release_point_is_made() -> TestResult {
    let world = World::new("release")?;
    let out = Temp::new("release-out")?;
    let run = point(&world.data, &[world.node.addr], &["--kind", "release", "--out", out.0.to_str().checked()?])?;
    assert_eq!(run.code, 0, "{}", run.out);
    // 40 blocks: the state is given out at 20 on this network
    assert_eq!(run.field("made:", "height")?, "20");
    assert!(run.out.contains("confirmed_by=Operator-0,Operator-1,Operator-2,Operator-3,Operator-4"), "{}", run.out);
    let record = std::fs::read(out.0.join("automated.json")).checked()?;
    let start = checkpoint::check(&record, Net::Automated).checked()?;
    assert_eq!((start.height(), start.hash()), (20, hash_bytes(&world.header(20)?)));
    let origin = Origin::read(&std::fs::read(out.0.join("automated.origin.json")).checked()?).checked()?;
    assert!(origin.vouches_for(&start));
    assert_eq!(origin.confirmed.len(), 5);
    assert!(origin.from.starts_with("headers from the nodes named: 127.0.0.1:"), "{}", origin.from);
    // the record is the one the full range of the Grin code gives
    let mut built: serde_json::Value = serde_json::from_slice(&record).checked()?;
    let mut want = TestChain::from_headers(world.source.read().checked()?.headers()).record_value(20);
    (*want.get_mut("release_time").checked()?) = (*built.get("release_time").checked()?).clone();
    // K202: and the path to the point the program's chain began at
    let base = built.as_object_mut().checked()?.remove("base").checked()?;
    assert!((*base.get("height").checked()?).as_u64().checked()? < 20);
    assert_eq!(built, want);

    // lower, as asked; higher than where the state is given out, refused
    let run = point(&world.data, &[world.node.addr], &["--kind", "release", "--out", out.0.to_str().checked()?, "--height", "18"])?;
    assert_eq!((run.code, run.field("made:", "height")?), (0, "18".to_string()), "{}", run.out);
    let run = point(&world.data, &[world.node.addr], &["--kind", "release", "--out", out.0.to_str().checked()?, "--height", "21"])?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.out.contains("failed: height 21 is above 20, where nodes give their state out now"), "{}", run.out);
    // too close to this program's own point (14)
    let run = point(&world.data, &[world.node.addr], &["--kind", "release", "--out", out.0.to_str().checked()?, "--height", "16"])?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.out.contains("it has to be at least three above this program's starting point (14)"), "{}", run.out);
    Ok(())
}

/// One public node with another header at that height stops any point;
/// operators of one network do not make a release point, and an own
/// point is written all the same.
#[test]
fn a_point_against_public_nodes() -> TestResult {
    let world = World::new("against")?;
    let out = Temp::new("against-out")?;
    let out_dir = out.0.to_str().checked()?.to_string();
    // the fifth names a header of another branch at 20
    let mut other = world.source.read().checked()?.headers();
    *other.get_mut(20).checked()?.pow.proof.nonces.first_mut().checked()? ^= 1;
    *(*world.operators.get(4).checked()?).chain.lock().checked()? = other;
    for kind in ["release", "own"] {
        let run = point(&world.data, &[world.node.addr], &["--kind", kind, "--out", &out_dir])?;
        assert_eq!(run.code, 1, "{}", run.out);
        assert!(run.out.contains("failed: public nodes name another header at height 20: localhost; no point is written"), "{}", run.out);
        assert!(run.out.contains("said: localhost (Operator-4): ANOTHER header"), "{}", run.out);
    }
    assert_eq!(std::fs::read_dir(&out.0).checked()?.count(), 0);

    // only two answer, both on one network
    *(*world.operators.get(4).checked()?).chain.lock().checked()? = Vec::new();
    for operator in world.operators.get(..3).checked()? {
        *operator.chain.lock().checked()? = Vec::new();
    }
    let run = point(&world.data, &[world.node.addr], &["--kind", "release", "--out", &out_dir])?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.out.contains("a release point needs public nodes of two operators on different networks to name it; 1 named it"), "{}", run.out);
    assert_eq!(std::fs::read_dir(&out.0).checked()?.count(), 0);
    let run = point(&world.data, &[world.node.addr], &["--kind", "own", "--out", &out_dir])?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.out.contains("kind=own confirmed_by=nobody"), "{}", run.out);
    let record = std::fs::read(out.0.join(OWN_POINT_FILE)).checked()?;
    assert_eq!(checkpoint::check(&record, Net::Automated).checked()?.height(), 20);
    Ok(())
}

/// A legacy file is moved aside while the diagnostic keeps its usual start.
#[test]
fn a_legacy_file_point_is_retired_without_replacing_the_start() -> TestResult {
    let world = World::new("retired-file-point")?;
    let headers = world.source.read().checked()?.headers();
    let run = follow(&world.data, &[world.node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.out.contains("start: height=14 (development starting point: nobody vouches for it)"), "{}", run.out);
    let unmarked = TestChain::from_headers(headers).record(17);
    let old = world.data.0.join(OWN_POINT_FILE);
    std::fs::write(&old, &unmarked).checked()?;
    let run = follow(&world.data, &[world.node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.out.contains("start: height=14 (development starting point: nobody vouches for it)"), "{}", run.out);
    let archive = world.data.0.join("retired-points-v1");
    let first = std::fs::read_dir(&archive).checked()?.next().checked()?.checked()?;
    assert_eq!(std::fs::read(first.path().join(OWN_POINT_FILE)).checked()?, unmarked);
    assert!(!old.exists());

    let foreign = fly_chain_headers::baked_point(Net::Test).checked()?.record;
    std::fs::write(&old, foreign).checked()?;
    let run = follow(&world.data, &[world.node.addr], 10)?;
    assert_eq!(run.code, 2, "{}", run.out);
    assert!(run.out.contains("the previous starting point belongs to another network"), "{}", run.out);
    assert_eq!(std::fs::read(&old).checked()?, foreign);
    assert_eq!(std::fs::read_dir(&archive).checked()?.count(), 1);
    Ok(())
}

/// K188: the wallet asks the program for a starting point made from the
/// chain it follows. None is made on top of a point nobody vouches for,
/// none while the tip is not confirmed by public nodes, none that would
/// not be three above the point the program started from. When one is
/// made it precedes the current archive by enough blocks for coinbase
/// maturity. It passes the startup check and can collect the current archive.
#[test]
fn the_wallet_is_given_a_point_made_from_the_chain_it_follows() -> TestResult {
    let world = World::new("wallet-point")?;
    let headers = || world.source.read().checked().map(|source| source.headers());
    // from the development point: the tip is selected, provisionally
    let mut chain = world.program()?;
    wait_for("the selected tip", || Ok(selected(&mut chain, world.tip(40)?)))?;
    assert!(chain.status().checked()?.provisional);
    let why = chain.point().checked_error()?;
    assert!(why.contains("provisional: nobody vouches for the point this program started from"), "{why}");
    drop(chain);

    // From a vouched fixture start at 17: archive 20 minus the maturity window.
    // A new point would be at the same height while the tip is 40.
    use fly_chain_headers::origin::{Confirmed, Kind};
    let base_record = TestChain::from_headers(headers()?).record(17);
    let base = checkpoint::check(&base_record, Net::Automated).checked()?;
    let origin = Origin::of(Kind::Release, &base, 1, "local test fixture",
        vec![Confirmed { group: "first".into(), host: "a.invalid".into(), asn: 64512 },
             Confirmed { group: "second".into(), host: "b.invalid".into(), asn: 64513 }]);
    std::fs::write(world.data.0.join(TEST_START_FILE), &base_record).checked()?;
    std::fs::write(world.data.0.join(fly_chain::TEST_ORIGIN_FILE), origin.write().checked()?).checked()?;
    let mut chain = world.program()?;
    wait_for("the selected tip", || Ok(selected(&mut chain, world.tip(40)?)))?;
    assert!(!chain.status().checked()?.provisional);
    let why = chain.point().checked_error()?;
    assert!(why.starts_with("no new starting point can be made yet: it would be at block 17") && why.contains("started from (17); the tip is 40"), "{why}");

    // the chain grows by twenty; the public nodes are behind
    world.source.write().checked()?.grow(20);
    world.show()?;
    wait_for("the new tip, unselected", || Ok(at_tip_unselected(&mut chain, world.tip(60)?).is_some()))?;
    let why = chain.point().checked_error()?;
    assert!(why.contains("only when the tip is confirmed by public nodes"), "{why}");
    assert!(chain.alive(), "a refusal is an answer");

    // they catch up
    world.all_say(60)?;
    wait_for("the new tip, selected", || Ok(selected(&mut chain, world.tip(60)?)))?;
    let before = clock()?;
    let record = chain.point().checked()?;
    let start = checkpoint::check(&record, Net::Automated).checked()?;
    assert_eq!((start.height(), start.hash()), (37, hash_bytes(&world.header(37)?)));
    let mut made: serde_json::Value = serde_json::from_slice(&record).checked()?;
    let time = (*made.get("release_time").checked()?).as_u64().checked()?;
    assert!(time >= before && time <= clock()?, "{time}");
    let expected = TestChain::from_headers(headers()?).record_value(37);
    (*made.get_mut("release_time").checked()?) = (*expected.get("release_time").checked()?).clone();
    // K202: the point carries the path to the one the program began at
    let base = made.as_object_mut().checked()?.remove("base").checked()?;
    assert_eq!((*base.get("height").checked()?).as_u64(), Some(17));
    assert_eq!(start.track.target(), 17);
    assert_eq!(made, expected);
    // asking changed nothing: the program goes on from the point it had
    assert_eq!(std::fs::read(world.data.0.join(TEST_START_FILE)).checked()?, base_record);
    assert!(selected(&mut chain, world.tip(60)?));
    drop(chain);

    // The synthetic host passes the digest of the exact locally-made record.
    use grin_core::{core::hash::HashWriter, ser::Writer};
    let mut hash = HashWriter::default();
    hash.write_fixed_bytes(&record).checked()?;
    let mut digest = [0; 32];
    hash.finalize(&mut digest);
    let marked = serde_json::json!({"record":std::str::from_utf8(&record).checked()?,
        "mac":"validated by the test host"});
    std::fs::write(world.data.0.join("owned-point-v1.json"), serde_json::to_vec(&marked).checked()?).checked()?;
    assert!(world.program().is_err());
    let mut chain = world.program_at_with_point(&world.data.0, vec![world.node.addr.to_string()], Some(digest))?;
    wait_for("the selected tip from the new point", || Ok(selected(&mut chain, world.tip(60)?)))?;
    assert!(!chain.status().checked()?.provisional);
    let detail = chain.problem().checked()?;
    assert!(detail.contains("starting point made by this wallet from its verified chain (37)"), "{detail}");
    Ok(())
}

/// A node the user listed as their own is asked about the tip like the
/// listed ones, but is no voice of its own. Half the list and more names
/// the tip - the user's node and two operators of one network - and the
/// tip is not selected: there are no two independent voices. An operator
/// of another network joins them, and it is. A line of the file that
/// names no node is said.
#[test]
fn the_users_own_node_is_asked_but_is_no_voice() -> TestResult {
    let world = World::new("own-node")?;
    let mine = Operator::start()?;
    mine.say(&world.header(40)?)?;
    std::fs::write(
        world.data.0.join(fly_chain::accept::OWN_NODES_FILE),
        format!("https://localhost:{}\nnot an address\n", mine.port),
    )
    .checked()?;
    // of the listed, the two of network 4 name the tip; the one of
    // network 1 answers too - so the time is confirmed - but is a block behind
    for operator in world.operators.get(1..3).checked()? {
        *operator.says.lock().checked()? = None;
    }
    (*world.operators.get(0).checked()?).say(&world.header(39)?)?;
    let mut chain = world.program()?;
    wait_for("the own node to be asked", || Ok(mine.asked.load(Ordering::SeqCst) >= 1))?;
    wait_for("the blocks at the tip", || Ok(at_tip_unselected(&mut chain, world.tip(40)?).is_some()))?;
    std::thread::sleep(Duration::from_secs(3));
    wait_for("the verdict", || Ok(chain.problem().is_some_and(|text| text.contains("(4 answered, 3 needed, 3 named it)"))))?;
    assert!(at_tip_unselected(&mut chain, world.tip(40)?).is_some(), "three named it, and no two of them are independent");
    let text = chain.problem().checked()?;
    assert!(text.contains("1 line(s) of own-nodes.txt name no node"), "{text}");
    // an operator of another network answers: selected
    (*world.operators.get(0).checked()?).say(&world.header(40)?)?;
    wait_for("the selected tip", || Ok(selected(&mut chain, world.tip(40)?)))?;
    Ok(())
}

#[path = "kit/autonomous_wallet.rs"]
mod autonomous_wallet;


/// Drives the real Windows Settings window with two independent, empty profiles.
/// The Slint driver supplies filenames in place of the OS dialog only.
#[cfg(windows)]
#[test]
#[ignore = "requires separately built layout-audit UI test binary and test host"]
fn windows_settings_waypoint_on_two_test_wallets() -> TestResult {
    use fly_chain_headers::proof;
    let ui = std::env::var_os("FLY_TEST_CHECKPOINT_UI").checked()?;
    let host = std::env::var_os("FLY_TEST_CHECKPOINT_HOST").checked()?;
    let binary = std::env::var_os("FLY_TEST_CHAIN_EXEC").unwrap_or_else(|| std::ffi::OsString::from(FLY));
    let world = World::new("settings-fixture")?;
    let headers = world.source.read().checked()?.headers();
    let sample = proof::build(&|height| headers.get(usize::try_from(height).ok()?).cloned(),
        14, Net::Automated, proof::POINTS).checked()?;
    std::fs::write(world.data.0.join("start.history"),proof::write(&sample,Net::Automated).checked()?).checked()?;
    if let Some(suite) = std::env::var_os("FLY_TEST_CHECKPOINT_HOST_SUITE") {
        let host_test = std::process::Command::new(suite)
            .args(["--ignored","--exact","host_keeps_sampled_exports_without_installing_them_as_a_starting_point","--nocapture"])
            .env("FLY_TEST_IMPORT_CHAIN",&binary).env("FLY_TEST_CHECKPOINT_FIXTURE",&world.data.0)
            .output().checked()?;
        assert!(host_test.status.success() && String::from_utf8_lossy(&host_test.stdout).contains("1 passed"),
            "{} {}",String::from_utf8_lossy(&host_test.stdout),String::from_utf8_lossy(&host_test.stderr));
    }
    let done = std::process::Command::new(ui)
        .args(["--ignored","--exact","live::checkpoint::windows_acceptance::two_profiles_use_the_same_verified_waypoint","--nocapture"])
        .env("FLY_TEST_CHECKPOINT_HOST",host).env("FLY_TEST_CHECKPOINT_CHAIN",&binary)
        .env("FLY_TEST_CHECKPOINT_FIXTURE",&world.data.0).env("FLY_TEST_CHECKPOINT_PEER",world.node.addr.to_string())
        .output().checked()?;
    assert!(done.status.success() && String::from_utf8_lossy(&done.stdout).contains("1 passed"),
        "{} {}",String::from_utf8_lossy(&done.stdout),String::from_utf8_lossy(&done.stderr));
    Ok(())
}
