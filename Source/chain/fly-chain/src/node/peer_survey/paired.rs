//! Opt-in Mainnet experiment. This module exists only in the unit-test binary.
use super::*;
use crate::{
    accept::{survey, Ask, Setup},
    adapter::Event,
    node::clock_ms,
    start_wallet, Sending,
};
use fly_chain_tips::generation::{Generation, Pace, Verdict};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
    thread,
};

#[path = "../../../examples/peer_compare/driver.rs"]
mod driver;

static RUN: OnceLock<bool> = OnceLock::new();
static PAIRED: OnceLock<Instant> = OnceLock::new();
static DONE: AtomicBool = AtomicBool::new(false);

#[test]
#[ignore = "public chain only, isolated directory, explicit GS_COMPARE and GS_API"]
fn connected_public() -> Result<(), Box<dyn std::error::Error>> {
    let route = std::env::var("GS_COMPARE")?;
    let api = match std::env::var("GS_API")?.as_str() {
        "off" => false,
        "on" => true,
        _ => return Err("GS_API".into()),
    };
    if std::path::Path::new("public-grin-comparison").try_exists()? {
        return Err("cold start requires an empty lab".into());
    }
    RUN.set(api).map_err(|_| "already running")?;
    if !api {
        crate::accept::ISOLATED_NO_API.store(true, Ordering::Release);
    }
    let setup = Setup::of(Net::Main, std::path::Path::new("public-grin-comparison"));
    assert_eq!(api, !setup.sources.is_empty());
    assert_eq!(api, setup.asker.is_some());
    println!(
        "{}",
        json!({"api_sources":setup.sources.len(),"api_client":setup.asker.is_some()})
    );
    let mut observed = false;
    driver::run(
        [route, "1200".to_string(), "230".to_string()].into_iter(),
        || {
            if !api {
                observed = true;
                return true;
            }
            let at = PAIRED.get_or_init(|| {
                println!("{}", json!({"paired_begin":clock_ms()}));
                Instant::now()
            });
            observed = DONE.load(Ordering::Acquire);
            observed || at.elapsed() > Duration::from_secs(330)
        },
    )?;
    if !observed {
        return Err("public comparison timed out before observations completed".into());
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Trial {
    count: u64,
    start: Option<Instant>,
    first: Option<u128>,
    three: Option<u128>,
    reported: bool,
    p_done: bool,
    api_done: bool,
    stable: bool,
    pace: Pace,
    api: Option<thread::JoinHandle<(Value, bool, bool)>>,
}
impl Trial {
    pub(super) fn active(&self) -> bool {
        PAIRED.get().is_some()
    }
    pub(super) fn allow(&self, now: Instant) -> bool {
        self.count < 5
            && self.start.is_none_or(|at| {
                self.api_done
                    && self.p_done
                    && now.saturating_duration_since(at) >= Duration::from_secs(45)
            })
    }
    pub(super) fn tick(&mut self, round: Option<&Round>, target: Option<&Target>, now: Instant) {
        let Some(start) = self.start else { return };
        let ms = now.saturating_duration_since(start).as_millis();
        let same = round.filter(|r| r.started == start && Some(&r.request.target) == target);
        self.stable &= same.is_some();
        if !self.p_done {
            if let Some(r) = same {
                let a = &r.result;
                if a.groups > 0 {
                    self.first.get_or_insert(ms);
                }
                if a.groups >= PEER_GROUPS_MIN {
                    self.three.get_or_insert(ms);
                }
                let phase = r.phase(now);
                if phase != "checking" {
                    println!(
                        "{}",
                        json!({"trial":self.count,"p":{"attempted":r.attempted,"reused":a.reused,"reused_matches":a.reused_matches,
                     "first":self.first,"three":self.three,"done":ms,"phase":phase,"groups":a.groups,"fail":a.failed,"timeout":a.timeouts,"ahead":a.ahead,"behind":a.behind,"conflict":a.conflicts}})
                    );
                    self.p_done = true;
                }
            } else {
                println!(
                    "{}",
                    json!({"trial":self.count,"p":{"phase":"cancelled","done":ms}})
                );
                self.p_done = true;
            }
        }
        if self.api.as_ref().is_some_and(|t| t.is_finished()) {
            if let Some(Ok((data, confirmed, late))) = self.api.take().map(|t| t.join()) {
                self.pace.after(confirmed, late);
                println!("{}", json!({"trial":self.count,"api":data}));
                self.api_done = true;
            }
        }
        if self.api_done && self.p_done && self.start.is_some() && !self.reported {
            println!("{}", json!({"trial":self.count,"stable":self.stable}));
            self.reported = true;
            if self.count == 5 {
                DONE.store(true, Ordering::Release);
            }
        }
    }

    pub(super) fn begin(
        &mut self,
        round: &Round,
        chain: &HeaderChain,
        route: &crate::net::Route,
        dir: &std::path::Path,
    ) {
        if !self.active() {
            return;
        }
        let net = round.request.target.net;
        let tip = &round.request.target.tip;
        let setup = Setup::of(net, dir);
        let Some(asker) = setup.asker else { return };
        let asker = route.asker(asker);
        let said = |h: &BlockHeader| Said {
            height: h.height,
            hash: hash_bytes(h),
            total_difficulty: h.pow.total_difficulty.to_num(),
        };
        let recent = (tip.height.saturating_sub(64)..tip.height)
            .rev()
            .filter_map(|h| chain.header_at(h).ok().flatten().as_ref().map(said))
            .collect();
        let wanted = said(tip);
        self.count = self.count.saturating_add(1);
        self.first = None;
        self.three = None;
        self.stable = true;
        self.api_done = false;
        self.p_done = false;
        self.reported = false;
        let id = self.count;
        let began = round.started;
        self.start = Some(began);
        let sources = setup.sources;
        let pace = &self.pace;
        println!(
            "{}",
            json!({"trial":id,"unix_ms":clock_ms(),"height":wanted.height,
        "hash":wanted.hash.iter().map(|b|format!("{b:02x}")).collect::<String>()})
        );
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

        self.api = Some(api);
    }
}
