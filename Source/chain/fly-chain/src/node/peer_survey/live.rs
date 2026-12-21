//! Separate opt-in timing run. Neither a wallet decision nor a source for the node.
//! Read only the tail of the isolated live node's public header journal.
use super::*;
use crate::{
    accept::{survey, Ask, Setup},
    net::Route,
    node::{book::Book, clock_ms, seed_names},
};
use fly_chain_tips::generation::{Generation, Pace, Verdict};
use std::{fs, path::Path, thread};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Cold starts can keep the journal under the selected checkpoint. Do not
// choose by directory order if the lab contains more than one generation.
fn journal(dir: &Path) -> Result<std::path::PathBuf> {
    let mut paths = vec![dir.join("headers.dat")];
    let points = dir.join("gpu-point");
    if points.try_exists()? && points.symlink_metadata()?.is_dir() {
        for entry in fs::read_dir(points)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && entry.file_name().to_string_lossy().starts_with("selected-")
            {
                paths.push(entry.path().join("headers.dat"));
            }
        }
    }
    let mut file = None;
    for path in paths {
        if path.try_exists()? && path.symlink_metadata()?.is_file() && file.replace(path).is_some() {
            return Err("ambiguous lab journal".into());
        }
    }
    file.ok_or_else(|| "missing journal".into())
}

#[test]
fn lab_journal_requires_one_header_generation() -> Result<()> {
    let lab = tempfile::tempdir()?;
    let dir = lab.path();
    assert!(journal(dir).is_err());
    let selected = dir.join("gpu-point").join("selected-a");
    fs::create_dir_all(&selected)?;
    let nested = selected.join("headers.dat");
    fs::write(&nested, [])?;
    assert_eq!(journal(dir)?, nested);
    let old = dir.join("headers.dat");
    fs::write(&old, [])?;
    assert!(journal(dir).is_err());
    fs::remove_file(nested)?;
    assert_eq!(journal(dir)?, old);
    Ok(())
}

fn snapshot(dir: &Path) -> Result<Vec<BlockHeader>> {
    let bytes = fs::read(journal(dir)?)?;
    let mut raw = bytes.get(49..).ok_or("missing journal")?;
    let mut last = std::collections::VecDeque::new();
    while !raw.is_empty() {
        let n = u16::from_le_bytes(raw.get(..2).ok_or("short")?.try_into()?) as usize;
        let data = raw.get(2..2 + n).ok_or("incomplete")?;
        if last.len() == 65 {
            last.pop_front();
        }
        last.push_back(data);
        raw = &raw[2 + n..];
    }
    let tail = last
        .into_iter()
        .map(fly_chain_headers::read_header)
        .collect::<Option<Vec<_>>>()
        .ok_or("header")?;
    if tail.len() != 65
        || !tail.windows(2).all(|w| {
            w[0].height.checked_add(1) == Some(w[1].height)
                && hash_bytes(&w[0]) == w[1].prev_hash.as_bytes()
                && w[0].pow.total_difficulty < w[1].pow.total_difficulty
        })
    {
        return Err("non-contiguous".into());
    }
    Ok(tail)
}

#[test]
#[ignore = "explicit live comparison on an isolated public journal only"]
fn timed_public_rounds() -> Result<()> {
    let tor = match std::env::var("GS_COMPARE")?.as_str() {
        "tor" => true,
        "direct" => false,
        _ => return Err("route".into()),
    };
    let dir = Path::new("public-grin-comparison");
    if !dir.symlink_metadata()?.is_dir() || fs::read(dir.join("isolated-lab"))? != b"public-only-v1"
    {
        return Err("not a lab".into());
    }
    let net = Net::Main;
    net.enter();
    let (names, _) = seed_names(net, &[]);
    let setup = Setup::of(net, dir);
    assert_eq!(setup.own, 0);
    let boot = Instant::now();
    let route = if tor {
        let base = tempfile::tempdir_in(".")?.keep();
        Route::probe_tor(
            base.canonicalize()?,
            fly_chain_tor::TorBridges::parse("").map_err(|_| "bridges")?,
            Duration::from_secs(180),
        )
        .map_err(|_| "tor bootstrap")?
    } else {
        Route::Native
    };
    let asker = route.asker(setup.asker.ok_or("secure transport")?);
    println!("BOOT {}", boot.elapsed().as_millis());
    let mut pace = Pace::default();
    for id in 1..=5u64 {
        let book = Book::open_scope(dir, net, tor, &names, true, Instant::now());
        let pool = book.survey(&[], &route, Instant::now(), POOL);
        let addrs = destinations(&pool, id as usize, net, |buf| {
            getrandom::getrandom(buf).is_ok()
        });
        if addrs.is_empty() {
            return Err("empty pool".into());
        }
        let tail = snapshot(dir)?;
        let tip = tail.last().ok_or("tip")?.clone();
        let said = |h: &BlockHeader| Said {
            height: h.height,
            hash: hash_bytes(h),
            total_difficulty: h.pow.total_difficulty.to_num(),
        };
        let recent = tail.iter().rev().skip(1).map(said).collect();
        let wanted = said(&tip);
        let target = Target { net, tip };
        let req = Request {
            target: target.clone(),
            base: None,
            fallback: None,
            locator: hash_bytes(&tail[60]),
            tail: tail[61..].to_vec(),
        };
        let sources = setup.sources.clone();
        let began = Instant::now();
        let epoch = clock_ms();
        let generation = Generation::open(
            id,
            wanted,
            sources.clone(),
            began,
            pace.within(),
            setup.least_groups,
        );
        let ask = Ask {
            generation,
            recent,
            asker: asker.clone(),
        };
        let api = thread::spawn(move || {
            net.enter();
            let (mut first, mut threshold, mut clock, mut decision) = (None, None, None, None);
            let (mut confirmed, mut late, mut n, mut claims) = (false, false, 0, 0);
            survey(ask, |news| {
                let ms = began.elapsed().as_millis();
                n = news.stamps.len();
                if n > 0 {
                    first.get_or_insert(ms);
                }
                let time = fly_chain_tips::time::confirm(
                    &news.stamps,
                    &sources,
                    Instant::now(),
                    clock_ms(),
                    0,
                )
                .is_ok();
                let ok = matches!(news.verdict, Verdict::Confirmed { .. });
                if time {
                    clock.get_or_insert(ms);
                }
                if ok {
                    threshold.get_or_insert(ms);
                }
                claims = news.claims.len();
                confirmed = time && ok && claims == 0;
                if confirmed {
                    decision.get_or_insert(ms);
                }
                late = news.late;
                true
            });
            (
                json!({"first":first,"quorum":threshold,"time":clock,"pass":decision,"final":confirmed,"done":began.elapsed().as_millis(),"stamps":n,"claims":claims}),
                confirmed,
                late,
            )
        });
        let mut round = Round {
            request: Arc::new(req),
            pending: addrs,
            started: began,
            until: began + Duration::from_secs(if tor { 40 } else { 24 }),
            jobs: vec![],
            attempted: 0,
            result: Observations::default(),
        };
        let (mut first, mut threshold) = (None, None);
        loop {
            let now = Instant::now();
            round.poll(now);
            round.launch(now, &route, &pool);
            if round.result.peers > 0 {
                first.get_or_insert(began.elapsed().as_millis());
            }
            if round.result.groups >= PEER_GROUPS_MIN {
                threshold.get_or_insert(began.elapsed().as_millis());
            }
            if round.phase(now) != "checking" {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        let done = began.elapsed().as_millis();
        let phase = round.phase(Instant::now());
        let a = &round.result;
        let (api, confirmed, late) = api.join().map_err(|_| "api")?;
        pace.after(confirmed, late);
        let stable = snapshot(dir).is_ok_and(|v| v.last() == Some(&target.tip));
        println!(
            "ROUND {}",
            json!({"id":id,"unix_ms":epoch,"tor":tor,"height":wanted.height,
          "hash":wanted.hash.iter().map(|b|format!("{b:02x}")).collect::<String>(),"stable":stable,
          "api":api,"p":{"pool":pool.len(),"attempted":round.attempted,"first":first,"three":threshold,
          "done":done,"phase":phase,"groups":a.groups,"fail":a.failed,"timeout":a.timeouts,"ahead":a.ahead,"behind":a.behind,"conflict":a.conflicts}})
        );
        if id < 5 {
            thread::sleep(Duration::from_secs(45).saturating_sub(began.elapsed()));
        }
    }
    Ok(())
}
