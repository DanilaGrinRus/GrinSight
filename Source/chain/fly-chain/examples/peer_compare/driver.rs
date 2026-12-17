use super::{start_wallet, Event, Sending};
use fly_chain_headers::Net;
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(super) fn run(
    mut args: impl Iterator<Item = String>,
    mut complete: impl FnMut() -> bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let tor = match args.next().as_deref() {
        Some("tor") => true,
        Some("direct") => false,
        _ => return Err("expected tor or direct".into()),
    };
    let seconds = args
        .next()
        .ok_or("missing duration")?
        .parse::<u64>()?
        .clamp(30, 1800);
    let observe = args
        .next()
        .ok_or("missing observation duration")?
        .parse::<u64>()?
        .clamp(15, seconds);
    let dir = Path::new("public-grin-comparison");
    let marker = dir.join("isolated-lab");
    if !dir.try_exists()? {
        fs::create_dir(dir)?;
        fs::write(&marker, b"public-only-v1")?;
    }
    if !dir.symlink_metadata()?.is_dir() || fs::read(marker)? != b"public-only-v1" {
        return Err("not a lab".into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let net = Net::Main;
    let started = Instant::now();
    println!(
        "{}",
        json!({"unix_ms":SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),"tor":tor,"observe":observe,"seconds":seconds})
    );
    let sending = Sending {
        sync_over_tor: tor,
        tor_off: !tor,
        ..Default::default()
    };
    let (view, events, worker) = start_wallet(
        net,
        net.genesis_hash(),
        dir.canonicalize()?,
        vec![],
        sending,
        None,
        stop.clone(),
    )?;
    let mut last = Value::Null;
    let mut next = 0;
    let mut began = None;
    let mut status = Value::Null;
    let mut msg = None;
    let mut ask_at = Instant::now();
    let mut finished = "timeout";
    loop {
        thread::sleep(Duration::from_millis(200));
        let now = Instant::now();
        let t = started.elapsed().as_millis() as u64;
        if let Some(rx) = msg.as_ref() {
            let channel: &mpsc::Receiver<Result<String, String>> = rx;
            match channel.try_recv() {
                Ok(Ok(raw)) => {
                    let value: Value = serde_json::from_str(&raw)?;
                    let summary = &value["peer_discovery"];
                    // The initial proof loader answers status without any active network.
                    if !summary.is_null()
                        && (summary["tor"] != tor || summary.get("addresses").is_some())
                    {
                        finished = "route_error";
                        break;
                    }
                    status = summary.clone();
                    msg = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                _ => {
                    msg = None;
                    status = Value::Null;
                }
            }
        }
        if msg.is_none() && now >= ask_at {
            let (reply, rx) = mpsc::sync_channel(1);
            if events
                .try_send(Event::CheckpointControl {
                    request: json!({"action":"status","peer_addresses":false}).to_string(),
                    reply,
                })
                .is_ok()
            {
                msg = Some(rx);
            }
            ask_at = now + Duration::from_millis(450);
        }
        let v = view.lock().map_err(|_| "view closed")?.clone();
        let (selected, clock) = v.selection();
        let phase = &status["survey"]["phase"];
        let mut row = json!({"ready":v.ready,"h":v.height,"hash":v.hash.iter().map(|b|format!("{b:02x}")).collect::<String>(),"best":v.best_seen,
            "peers":v.peers,"caught":v.caught_up,"state":v.state.as_ref().map(|s|s.height),
            "blocks":v.blocks.as_ref().map(|s|s.height),"selected":selected,"clock":clock.is_some(),
            "notice":v.problem.is_some(),"failed":v.failed.is_some(),"p":status});
        if row != last || t >= next {
            last = row.clone();
            row["ms"] = json!(t);
            row["rx"] = json!(v.diagnostic_traffic().3);
            println!("{row}");
            io::stdout().flush()?;
            next = t + 5000;
        }
        if v.failed.is_some() || worker.is_finished() {
            finished = "failed";
            break;
        }
        if phase.is_string() && phase != "waiting" && status["survey"]["height"] == v.height {
            began.get_or_insert(t);
        }
        if began.is_some_and(|s| t >= s + observe * 1000) && complete() {
            finished = "observed";
            break;
        }
        if t >= seconds * 1000 {
            break;
        }
    }
    stop.store(true, Ordering::Release);
    worker.join().map_err(|_| "worker failed")?;
    println!(
        "{}",
        json!({"end":finished,"ms":started.elapsed().as_millis()})
    );
    if finished == "failed" || finished == "route_error" {
        return Err(finished.into());
    }
    Ok(())
}
