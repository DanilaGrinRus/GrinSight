//! A real synchronization with public Mainnet nodes, in an empty directory of
//! its own. No wallet and no keys. A wallet finds the block of a point on a
//! chain it has checked, and then brings the coins of today in balance with it.
//! The point is the built-in one, with its honest receipt.
use crate::feed::Feed;
use fly_chain_headers::Net;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{atomic::{AtomicBool, Ordering}, Arc},
    time::{Duration, Instant},
};

fn until_ready(root: &Path, limit: Duration, mut step: impl FnMut(&str)) -> Result<(Value, Duration, bool), String> {
    use fly_paycore_chain_port::ChainFeed;
    let stop = Arc::new(AtomicBool::new(false));
    let sending = crate::Sending { tor_off: true, ..Default::default() };
    let (view, events, thread) = crate::start(
        Net::Main, Net::Main.genesis_hash(), root.to_owned(), Vec::new(), sending, stop.clone())?;
    let mut feed = Feed::new(view.clone(), events);
    let (began, mut told, mut waited, mut last) = (Instant::now(), Instant::now(), false, String::new());
    let outcome = loop {
        std::thread::sleep(Duration::from_millis(200));
        let now = view.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(why) = now.failed {
            break Err(why);
        }
        let status: Value = feed.checkpoint_control(r#"{"action":"status"}"#).ok()
            .and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        let point = &status["gpu_point"];
        let in_force = point["state"] == "current";
        waited |= point["state"] == "catching_up";
        if !in_force && feed.status().is_some_and(|status| status.selected.is_some()) {
            break Err("a tip was given to the wallet without a point in force".into());
        }
        let label = [&point["state"], &point["m5"]["phase"], &point["m5"]["reason"], &point["m5"]["sum_status"]]
            .map(|part| part.as_str().unwrap_or("-")).join(" ");
        if label != last {
            step(&label);
            last = label;
        }
        if told.elapsed() > Duration::from_secs(20) {
            told = Instant::now();
            println!("{:>5} s headers={} peers={} point={} kernels={}/{} sum={} archive={} problem={}",
                began.elapsed().as_secs(), now.height, now.peers, point["state"], point["m5"]["phase"],
                point["m5"]["reason"], point["m5"]["sum_status"], point["m5"]["archive_height"],
                now.problem.as_deref().unwrap_or("-"));
        }
        if in_force && point["m5"]["sum_status"] == "verified" && !now.gpu_basis_pending {
            break Ok((status, began.elapsed(), waited));
        }
        if began.elapsed() > limit {
            break Err(format!("not ready in {limit:?}: {point}"));
        }
    };
    stop.store(true, Ordering::Relaxed);
    drop(feed);
    thread.join().map_err(|_| "the node panicked")?;
    outcome
}

/// The product as it is given out: the receipt that is built in, and nothing
/// else to begin with.
#[test]
#[ignore = "talks to public Mainnet nodes and downloads the state of the chain"]
fn the_built_in_point_is_taken_from_an_empty_folder() -> Result<(), String> {
    let point = base_point::BasePoint::open(super::point::BUILT_IN.ok_or("no point is built in")?).map_err(|e| e.to_string())?;
    from_an_empty_folder(point.height())
}

fn from_an_empty_folder(height: u64) -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let minutes = |n: u64| Duration::from_secs(n * 60);
    let (first, took, waited) = until_ready(dir.path(), minutes(35), |_| {})?;
    let point = &first["gpu_point"];
    println!("ready in {took:?}: {point}");
    assert!(waited, "the point had to wait for the headers");
    assert_eq!(point["proof_height"], height);
    assert!(point["selected_start_height"].as_u64() < point["proof_height"].as_u64());
    assert!(point["m5"]["sum_height"].as_u64() > point["proof_height"].as_u64());
    assert_eq!(point["m5"]["sum_hash"], point["m5"]["selected_hash"]);

    let (again, took, _) = until_ready(dir.path(), minutes(15), |_| {})?;
    println!("ready after a restart in {took:?}");
    assert!(again["gpu_point"]["m5"]["sum_height"].as_u64() >= point["m5"]["sum_height"].as_u64());
    Ok(())
}

/// A folder with the chain data of a real 0.6.6; it is copied, never opened.
const OLD: &str = "GRINSIGHT_PROFILE_066";
const CHILD: &str = "GRINSIGHT_UPGRADE_CHILD";

/// Every file under `root` by its path and SHA-256.
fn files(root: &Path) -> std::io::Result<BTreeMap<PathBuf, [u8; 32]>> {
    let (mut found, mut open) = (BTreeMap::new(), vec![root.to_owned()]);
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                open.push(path);
            } else {
                let name = path.strip_prefix(root).map_err(std::io::Error::other)?.to_owned();
                found.insert(name, Sha256::digest(std::fs::read(&path)?).into());
            }
        }
    }
    Ok(found)
}

/// Runs in a process of its own, so that it can be killed at any moment.
#[test]
#[ignore = "a part of the trial of the upgrade"]
fn the_node_of_the_upgrade() -> Result<(), String> {
    let Some(root) = std::env::var_os(CHILD) else { return Ok(()) };
    let (status, took, _) = until_ready(Path::new(&root), Duration::from_secs(1200), |label| println!("STEP {label}"))?;
    println!("READY {} ms at block {}", took.as_millis(), status["gpu_point"]["m5"]["sum_height"]);
    Ok(())
}

#[test]
#[ignore = "talks to public Mainnet nodes; needs the chain data of a 0.6.6"]
fn a_profile_of_0_6_6_is_taken_over_through_a_crash_at_every_step() -> Result<(), Box<dyn std::error::Error>> {
    let old = PathBuf::from(std::env::var_os(OLD).ok_or(OLD)?);
    let dir = tempfile::tempdir()?;
    let before = files(&old)?;
    assert!(before.keys().any(|path| path.starts_with("gpu-point")), "no point of 0.6.6 in this folder");
    for path in before.keys() {
        let to = dir.path().join(path);
        std::fs::create_dir_all(to.parent().ok_or("a folder")?)?;
        std::fs::copy(old.join(path), to)?;
    }
    let (began, mut seen, mut ready) = (Instant::now(), BTreeSet::new(), 0);
    // the last two runs are not cut: the first readiness and an ordinary restart
    while ready < 2 {
        assert!(began.elapsed() < Duration::from_secs(2400), "seen: {seen:?}");
        let mut node = Command::new(std::env::current_exe()?)
            .args(["--exact", "--ignored", "--nocapture", "node::base::live::the_node_of_the_upgrade"])
            .env(CHILD, dir.path()).stdout(Stdio::piped()).spawn()?;
        let mut cut = false;
        for line in BufReader::new(node.stdout.take().ok_or("no output")?).lines() {
            let line = line?;
            if let Some(label) = line.strip_prefix("STEP ") {
                if seen.insert(label.to_owned()) {
                    println!("{:>4} s killed at: {label}", began.elapsed().as_secs());
                    node.kill()?;
                    cut = true;
                    break;
                }
            } else if line.starts_with("READY") {
                println!("{:>4} s {line}", began.elapsed().as_secs());
                ready += 1;
            } else {
                println!("     {line}");
            }
        }
        let code = node.wait()?;
        assert!(cut || code.success(), "the node stopped by itself: {code}");
    }
    let after = files(dir.path())?;
    for (path, digest) in &before {
        match after.get(path) {
            Some(now) if now == digest => {}
            other => println!("{} {}", if other.is_some() { "rewritten" } else { "gone" }, path.display()),
        }
    }
    // what only 0.6.6 can read is left as it was, neither used nor removed
    for (path, digest) in before.iter().filter(|(path, _)| path.starts_with("gpu-point")) {
        assert_eq!(after.get(path), Some(digest), "{}", path.display());
    }
    assert_eq!(files(&old)?, before, "the original folder");
    Ok(())
}

/// Nodes tell their guests apart by the IP address alone and close a second
/// connection from it. A phone and a computer at home share one address: here
/// a neighbour holds every named node, a new wallet starts, the neighbour goes.
#[test]
#[ignore = "talks to public Mainnet nodes"]
fn a_wallet_finds_nodes_soon_after_a_neighbour_let_them_go() -> Result<(), String> {
    Net::Main.enter();
    let genesis = Net::Main.genesis_hash();
    let named = crate::node::addresses_on(Net::Main, &[], &crate::net::Route::Native);
    let hold = |addr: std::net::SocketAddr| std::thread::spawn(move || {
        Net::Main.enter();
        crate::probe::Session::connect(addr, genesis, 1, 0).ok()
    });
    let held: Vec<_> = named.iter().map(|addr| hold(*addr)).collect::<Vec<_>>()
        .into_iter().filter_map(|worker| worker.join().ok().flatten()).collect();
    println!("the neighbour holds {} of {} named nodes", held.len(), named.len());
    assert!(held.len() >= 3, "too few nodes answer for this trial");

    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let sending = crate::Sending { tor_off: true, ..Default::default() };
    let (view, _events, thread) = crate::start(
        Net::Main, Net::Main.genesis_hash(), dir.path().to_owned(), Vec::new(), sending, stop.clone())?;
    let see = || view.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let (began, mut held, mut told, mut left) = (Instant::now(), Some(held), false, None::<Instant>);
    let outcome = loop {
        std::thread::sleep(Duration::from_millis(500));
        let now = see();
        told |= now.problem.as_deref().is_some_and(|why| why.contains("nodes close the connection"));
        if now.peers > 0 {
            break Ok(left.map(|at| at.elapsed()));
        }
        if left.is_none() && began.elapsed() > Duration::from_secs(45) {
            println!("{:?} without a node, told why: {told}; the neighbour goes", began.elapsed());
            held = None;
            left = Some(Instant::now());
        }
        if left.is_some_and(|at| at.elapsed() > Duration::from_secs(150)) {
            break Err(format!("no node: {:?}", now.problem));
        }
    };
    drop(held);
    stop.store(true, Ordering::Relaxed);
    thread.join().map_err(|_| "the node panicked")?;
    match outcome? {
        None => println!("a node was found beside the neighbour after {:?}, told why: {told}", began.elapsed()),
        Some(after) => println!("the first node {after:?} after the neighbour left, told why: {told}"),
    }
    assert!(told, "the reason was not told");
    Ok(())
}

/// A new wallet that nobody has set up takes a newer point from a node named in
/// the program, and asks nobody once that is switched off, also after a restart.
#[test]
#[ignore = "talks to public Mainnet nodes; needs GRINSIGHT_TRIAL_SOURCES"]
fn a_newer_point_comes_by_itself_from_the_named_nodes() -> Result<(), String> {
    use fly_paycore_chain_port::ChainFeed;
    std::env::var("GRINSIGHT_TRIAL_SOURCES").map_err(|_| "GRINSIGHT_TRIAL_SOURCES names the sources, one in a line")?;
    let built_in = base_point::BasePoint::open(super::point::BUILT_IN.ok_or("no point is built in")?).map_err(|e| e.to_string())?.height();
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let run = |limit: Duration, off: bool, done: &dyn Fn(&Value) -> bool| -> Result<Value, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let sending = crate::Sending { tor_off: true, ..Default::default() };
        let (view, events, thread) = crate::start(Net::Main, Net::Main.genesis_hash(), dir.path().to_owned(), Vec::new(), sending, stop.clone())?;
        let mut feed = Feed::new(view.clone(), events);
        let (began, mut told) = (Instant::now(), None::<Instant>);
        let outcome = loop {
            std::thread::sleep(Duration::from_millis(500));
            if let Some(why) = view.lock().unwrap_or_else(|p| p.into_inner()).failed.clone() {
                break Err(why);
            }
            let mut ask = |request: &str| -> Value {
                feed.checkpoint_control(request).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
            };
            let panel = ask(r#"{"action":"gszkr"}"#);
            if told.is_none_or(|at| at.elapsed() > Duration::from_secs(20)) {
                told = Some(Instant::now());
                println!("{:>5} s point={} tip={} listed={} own={} received={}", began.elapsed().as_secs(),
                    panel["height"], panel["tip"], panel["receive_listed"], panel["receive_from"], panel["received"]);
            }
            if done(&panel) {
                println!("{:>5} s done: point={} tip={} received={}", began.elapsed().as_secs(), panel["height"], panel["tip"], panel["received"]);
                break Ok(if off { ask(r#"{"action":"gszkr","receive_listed":false}"#) } else { panel });
            }
            if began.elapsed() > limit {
                break Err(format!("not in {limit:?}: {panel}"));
            }
        };
        stop.store(true, Ordering::Relaxed);
        drop(feed);
        thread.join().map_err(|_| "the node panicked")?;
        outcome
    };
    let newer = |panel: &Value| panel["height"].as_u64().is_some_and(|height| height > built_in);
    let off = run(Duration::from_secs(2400), true, &newer)?;
    assert_eq!(off["receive_listed"], false);
    assert!(off["received"].as_u64().is_some_and(|bytes| bytes > 0));
    let began = Instant::now();
    let after = run(Duration::from_secs(1200), false, &|panel| newer(panel) && began.elapsed() > Duration::from_secs(90))?;
    assert_eq!((&after["receive_listed"], &after["received"]), (&Value::Bool(false), &serde_json::json!(0)));
    Ok(())
}
