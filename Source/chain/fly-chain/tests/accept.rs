//! When the tip is called selected: the rules of `accept`, without a
//! network. The chain, the clock, the connected nodes and the news of the
//! asking are made up here; the file of what is kept between runs is real.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

use fly_chain::accept::{own_nodes, Accept, Ask, Block, Facts, History, Setup, Surveyed, ASK_GAP, ASK_GAP_MAX, MAX_OWN_NODES, MEMORY_FILE, OWN_NODES_FILE};
use fly_chain_tips::generation::Verdict;
use fly_chain_tips::memory::Memory;
use fly_chain_tips::time::Stamp;
use fly_chain_tips::{Asker, Said, Source};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

struct Dir(PathBuf);

impl Dir {
    fn new() -> TestResult<Dir> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("fly-chain-accept-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst));
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).checked()?;
        Ok(Dir(path))
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Seconds since 1970 at the start of every test's world.
const T0: u64 = 1_795_392_000;
const START: u64 = 1000;

fn five() -> Vec<Source> {
    ["a", "b", "c", "d", "e"]
        .iter()
        .zip([1u32, 2, 3, 4, 4])
        .map(|(name, network)| Source::listed(&name.to_uppercase(), Some(network), &format!("{name}.example")))
        .collect()
}

fn setup() -> Setup {
    Setup {
        sources: five(),
        asker: Asker::new().ok(),
        least_groups: 3,
        own: 0,
        own_refused: 0,
    }
}

/// The user's own nodes: read from a file in the data directory, one
/// address a line, comments and empty lines passed over; what is not an
/// address of a node, a node named twice and one too many are counted as
/// refused. Each is asked like the listed ones and is never a voice of its
/// own: no operator, no network. They come after the listed ones, and
/// without the file there are none.
#[test]
fn the_users_own_nodes() -> TestResult {
    let dir = Dir::new()?;
    assert_eq!(own_nodes(&dir.0), (Vec::new(), 0));
    std::fs::write(
        dir.0.join(OWN_NODES_FILE),
        "# my nodes\n\nhttps://node.example\n  https://other.example:3443/v2/foreign  \nhttp://plain.example\nhttps://user@node.example\nhttps://node.example\nhttps://third.example\nhttps://fourth.example\nhttps://fifth.example\n",
    )
    .checked()?;
    let (nodes, refused) = own_nodes(&dir.0);
    let names: Vec<(&str, u16)> = nodes.iter().map(|n| (n.host.as_str(), n.port)).collect();
    assert_eq!(names, vec![("node.example", 443), ("other.example", 3443), ("third.example", 443), ("fourth.example", 443)]);
    assert_eq!(nodes.len(), MAX_OWN_NODES);
    assert_eq!(refused, 4, "plain http, a user name, a node named twice, one too many");
    assert!(nodes.iter().all(|n| n.asn.is_none() && n.group.is_empty()));
    assert!(!(*nodes.get(0).checked()?).independent_of(five().get(0).checked()?) && !(*five().get(0).checked()?).independent_of(nodes.get(0).checked()?));
    // the setup of a real network: the list, then the user's
    let main = Setup::of(fly_chain_headers::Net::Main, &dir.0);
    let listed = fly_chain_tips::source::mainnet().len();
    assert_eq!((main.sources.len(), main.own, main.own_refused), (listed + 4, 4, 4));
    assert_eq!((*main.sources.get(listed).checked()?).host, "node.example");
    // a file far too long is read only so far
    std::fs::write(dir.0.join(OWN_NODES_FILE), format!("https://node.example\n{}\nhttps://late.example\n", "#".repeat(5000))).checked().checked()?;
    assert_eq!(own_nodes(&dir.0).0.len(), 1);
    Ok(())
}

fn nodes(count: u8) -> Vec<IpAddr> {
    (0..count).map(|i| IpAddr::from([51, 80u8.saturating_add(i), 0, 1])).collect()
}

/// A made-up world: a chain of blocks a minute apart, a moment and a
/// clock that move together, and connected nodes.
struct World {
    blocks: Vec<Block>,
    history: History,
    base: Instant,
    /// Seconds since the world's start.
    at: u64,
    /// How far this computer's clock is off, in seconds.
    clock_off: i64,
    peers: Vec<IpAddr>,
    caught_up: bool,
}

impl World {
    /// A chain of `count` blocks whose tip was mined just now.
    fn new(count: u64) -> TestResult<World> {
        let mut world = World {
            blocks: Vec::new(),
            history: History::default(),
            base: Instant::now(),
            at: 0,
            clock_off: 0,
            peers: nodes(3),
            caught_up: true,
        };
        for i in 0..count {
            let age = count.checked_sub(1).and_then(|last| last.checked_sub(i))
                .and_then(|blocks| blocks.checked_mul(60)).checked()?;
            world.blocks.push(block(START.checked_add(i).checked()?, 0, T0.checked_sub(age).checked()?));
        }
        world.look()?;
        Ok(world)
    }
    fn look(&mut self) -> TestResult {
        let blocks = &self.blocks;
        let at = |height: u64| blocks.iter().find(|b| b.said.height == height).copied();
        self.history.refresh(START, blocks.last().checked()?.said.height, |h| at(h).map(|b| b.said.hash), at);
        Ok(())
    }
    fn tip(&self) -> TestResult<Said> {
        Ok(self.blocks.last().checked()?.said)
    }
    /// A minute passes and a block comes.
    fn mine(&mut self) -> TestResult<Said> {
        self.at = self.at.checked_add(60).checked()?;
        let height = self.tip()?.height.checked_add(1).checked()?;
        self.blocks.push(block(height, 0, T0.checked_add(self.at).checked()?));
        self.look()?;
        self.tip()
    }
    fn pass(&mut self, seconds: u64) -> TestResult {
        self.at = self.at.checked_add(seconds).checked()?;
        Ok(())
    }
    fn facts(&self) -> TestResult<Facts<'_>> {
        Ok(Facts {
            history: &self.history,
            start: (START, (*self.blocks.get(0).checked()?).time),
            caught_up: self.caught_up,
            peers: &self.peers,
            now: self.base.checked_add(Duration::from_secs(self.at)).checked()?,
            clock_ms: T0.checked_add(self.at).and_then(|time| time.checked_add_signed(self.clock_off))
                .and_then(|time| time.checked_mul(1000)).checked()?,
        })
    }
    /// The times two or more sources wrote on answers given just now.
    fn stamps(&self, sources: &[usize]) -> TestResult<Vec<Stamp>> {
        let now = self.base.checked_add(Duration::from_secs(self.at)).checked()?;
        let date = T0.checked_add(self.at).and_then(|date| date.checked_sub(1)).checked()?;
        let sent = now.checked_sub(Duration::from_millis(900)).checked()?;
        let got = now.checked_sub(Duration::from_millis(700)).checked()?;
        Ok(sources
            .iter()
            .map(|source| Stamp {
                source: *source,
                date,
                sent,
                got,
            })
            .collect())
    }
    fn news(&self, ask: &Ask, verdict: Verdict, over: bool) -> TestResult<Surveyed> {
        Ok(Surveyed {
            id: ask.generation.id(),
            verdict,
            claims: Vec::new(),
            confirms: Vec::new(),
            stamps: self.stamps(&[0, 1, 2])?,
            late: false,
            over,
        })
    }
}

fn block(height: u64, branch: u8, time: u64) -> Block {
    let mut hash = [branch; 32];
    hash[..8].copy_from_slice(&height.to_le_bytes());
    Block {
        said: Said {
            height,
            hash,
            total_difficulty: height.saturating_mul(100).saturating_add(u64::from(branch)),
        },
        time,
    }
}

const CONFIRMED: Verdict = Verdict::Confirmed { by: (0, 1) };

fn no_quorum() -> Verdict {
    Verdict::NoQuorum {
        answered: 1,
        needed: 3,
        confirming: 1,
    }
}

/// Public P2P headers remain available. Exercise the two independent HTTPS
/// inputs on first open and after a process restart with an existing time floor.
#[test]
fn public_source_loss_on_new_and_previously_selected_profile() -> TestResult {
    for previously_selected in [false, true] {
        for (quorum, time) in [(false, true), (true, false), (false, false)] {
            let dir = Dir::new()?;
            let mut world = if previously_selected {
                let (world, previous) = confirmed_world(&dir)?;
                drop(previous);
                world
            } else {
                World::new(200)?
            };
            let mut accept = Accept::open(setup(), &dir.0);
            let ask = accept.tend(&world.facts()?).checked()?;
            assert_eq!(ask.generation.id(), if previously_selected { 2 } else { 1 });
            let mut news = world.news(&ask, if quorum { CONFIRMED } else { no_quorum() }, true)?;
            if !time {
                news.stamps.clear();
            }
            accept.took(&news, &world.facts()?);
            accept.tend(&world.facts()?);
            assert_eq!(accept.selected(), None);
            let facts = world.facts()?;
            assert_eq!(accept.confirmed_time(facts.now, facts.clock_ms).is_some(), time);
            let reason = accept.note().checked()?;
            assert!(if time { reason.contains("did not confirm the tip") } else { reason.contains("time is not confirmed") },
                    "quorum={quorum}, time={time}, previously_selected={previously_selected}: {reason}");
            world.pass(ASK_GAP_MAX.as_secs())?;
            let ask = accept.tend(&world.facts()?).checked()?;
            accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
            accept.tend(&world.facts()?);
            assert_eq!(accept.selected(), Some(world.tip()?));
        }
    }
    Ok(())
}

/// Goes through the first asking of a fresh program: asked, confirmed.
fn confirmed_world(dir: &Dir) -> TestResult<(World, Accept)> {
    let world = World::new(200)?;
    let mut accept = Accept::open(setup(), &dir.0);
    let ask = accept.tend(&world.facts()?).checked()?;
    accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.selected(), Some(world.tip()?));
    Ok((world, accept))
}

#[test]
fn nothing_is_selected_before_public_nodes_are_asked() -> TestResult {
    let dir = Dir::new()?;
    let world = World::new(200)?;
    let mut accept = Accept::open(setup(), &dir.0);
    assert_eq!((accept.selected(), accept.confirmed_time(world.facts()?.now, world.facts()?.clock_ms)), (None, None));
    assert_eq!(accept.note().as_deref(), Some("public nodes have not been asked yet"));

    // The first look at a caught-up chain starts an asking, for exactly
    // the tip, with a number that is on the disk already.
    let ask = accept.tend(&world.facts()?).checked()?;
    assert_eq!((ask.generation.id(), *ask.generation.tip()), (1, world.tip()?));
    assert_eq!(ask.generation.sources().len(), 5);
    assert_eq!(ask.recent.len(), 64);
    assert_eq!((*ask.recent.get(0).checked()?), (*world.blocks.get(198).checked()?).said);
    assert_eq!(Memory::open(&dir.0.join(MEMORY_FILE)).checked()?.generation(), 1);
    assert_eq!(accept.selected(), None);
    // While it is out, nothing more is started, however long it takes.
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.note().as_deref(), Some("asking public nodes about the tip"));
    let mut world = world;
    world.pass(ASK_GAP_MAX.as_secs())?;
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.note().as_deref(), Some("asking public nodes about the tip"));

    // Two answers in: a quorum, and a time. The tip is selected at once,
    // before the last source is heard.
    accept.took(&world.news(&ask, CONFIRMED, false)?, &world.facts()?);
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.selected(), Some(world.tip()?));
    assert_eq!(accept.note(), None);
    let facts = world.facts()?;
    assert_eq!(accept.confirmed_time(facts.now, facts.clock_ms), Some(T0 + ASK_GAP_MAX.as_secs() - 1));
    assert!(!accept.caveat());
    assert_eq!(accept.signs().map(|signs| signs.fired()), Some(false));
    assert_eq!(accept.signs_note(), None);
    Ok(())
}

/// An asking that could not be started (no thread for it) is not waited
/// for: no news of it can come. The tip is not said to be "asked about",
/// the same tip is asked about again after the usual pause - without a new
/// block - and the next asking is given no more and no less time than the
/// first.
#[test]
fn an_asking_that_could_not_start_is_not_waited_for() -> TestResult {
    let dir = Dir::new()?;
    let mut world = World::new(200)?;
    let mut accept = Accept::open(setup(), &dir.0);
    let mut seen = None;
    let started = accept.tend_and_start(&world.facts()?, |ask| {
        seen = Some((ask.generation.id(), *ask.generation.tip(), ask.generation.deadline()));
        Err("no thread")
    });
    assert_eq!(started, Err("no thread"));
    let (id, tip, deadline) = seen.checked()?;
    assert_eq!((id, tip), (1, world.tip()?));
    assert_eq!(accept.selected(), None);

    // Before the pause is over nothing is started, and nothing is said to
    // be going on.
    world.pass(ASK_GAP.as_secs() - 1)?;
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.note().as_deref(), Some("the time is not confirmed yet"));

    // After it the same tip is asked about, under a new number.
    world.pass(1)?;
    let ask = accept.tend(&world.facts()?).checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "the same tip is asked about again")))?;
    assert_eq!((ask.generation.id(), *ask.generation.tip()), (2, tip));
    assert_eq!(ask.generation.deadline() - world.facts()?.now, deadline - world.base, "the sources are not blamed");

    // An asking that did start is waited for as before.
    let mut started = false;
    world.pass(ASK_GAP_MAX.as_secs())?;
    assert_eq!(accept.tend_and_start(&world.facts()?, |_| -> Result<(), ()> { started = true; Ok(()) }), Ok(()));
    assert!(!started, "the second asking is still out");
    assert_eq!(accept.note().as_deref(), Some("asking public nodes about the tip"));
    accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.selected(), Some(world.tip()?));
    Ok(())
}

#[test]
fn a_tip_built_on_a_confirmed_one_needs_no_asking_while_no_sign_is_up() -> TestResult {
    let dir = Dir::new()?;
    let (mut world, mut accept) = confirmed_world(&dir)?;
    for _ in 0..30 {
        let tip = world.mine()?;
        assert!(accept.tend(&world.facts()?).is_none());
        assert_eq!(accept.selected(), Some(tip));
    }
    assert_eq!(Memory::open(&dir.0.join(MEMORY_FILE)).checked()?.generation(), 1);
    Ok(())
}

#[test]
fn while_a_sign_is_up_every_tip_needs_its_own_quorum() -> TestResult {
    let dir = Dir::new()?;
    let (mut world, mut accept) = confirmed_world(&dir)?;
    // The nodes are now all of one network.
    world.peers = nodes(1);
    // The tip a quorum named stays selected.
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.selected(), Some(world.tip()?));
    assert_eq!(accept.signs_note().as_deref(), Some("connected to nodes of fewer than three networks"));
    // A new tip is not, until public nodes named it.
    let tip = world.mine()?;
    let ask = accept.tend(&world.facts()?).checked()?;
    assert_eq!((accept.selected(), *ask.generation.tip()), (None, tip));
    accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.selected(), Some(tip));

    // The other signs: a tip half an hour old, and an hour that thinned.
    world.peers = nodes(3);
    world.pass(29 * 60)?;
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.signs_note(), None);
    world.pass(2 * 60)?;
    let ask = accept.tend(&world.facts()?);
    assert!(ask.is_none(), "the tip a quorum named needs no second one");
    assert_eq!(accept.signs_note().as_deref(), Some("the tip is old, few blocks in the last hour"));
    assert_eq!(accept.selected(), Some(tip));
    Ok(())
}

#[test]
fn a_tip_that_left_the_confirmed_chain() -> TestResult {
    let dir = Dir::new()?;
    let (mut world, mut accept) = confirmed_world(&dir)?;
    let named = world.tip()?;
    // The chain turns: the last three blocks are replaced by others.
    world.pass(60)?;
    let keep = world.blocks.len() - 3;
    world.blocks.truncate(keep);
    for _ in 0..4 {
        let height = world.tip()?.height + 1;
        world.blocks.push(block(height, 7, T0 + world.at));
    }
    world.look()?;
    assert!(!world.history.holds(&named));
    let ask = accept.tend(&world.facts()?).checked()?;
    assert_eq!((accept.selected(), *ask.generation.tip()), (None, world.tip()?));
    assert_eq!(ask.generation.id(), 2);
    Ok(())
}

#[test]
fn a_claim_of_more_stands_until_its_block_is_verified() -> TestResult {
    let dir = Dir::new()?;
    let (mut world, mut accept) = confirmed_world(&dir)?;
    world.peers = nodes(1);
    let tip = world.mine()?;
    let ask = accept.tend(&world.facts()?).checked()?;
    // Three sources name the tip; a fourth names a block further.
    let further = block(tip.height + 1, 0, T0 + world.at + 60).said;
    let mut news = world.news(&ask, Verdict::Ahead, true)?;
    news.claims = vec![("d.example".to_string(), further)];
    accept.took(&news, &world.facts()?);
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.selected(), None);
    assert_eq!(accept.note().as_deref(), Some("public node d.example names more work than is verified here"));
    // It is on the disk: a restart does not make it go away.
    assert!(Memory::open(&dir.0.join(MEMORY_FILE)).checked()?.claims().blocks());

    // Another asking confirms the tip by its own count: still blocked.
    world.pass(ASK_GAP_MAX.as_secs())?;
    let ask = accept.tend(&world.facts()?).checked()?;
    accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), None);

    // The block arrives and is verified: the claim is settled.
    world.peers = nodes(3);
    let got = world.mine()?;
    assert_eq!(got, further);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), Some(got));
    assert!(!Memory::open(&dir.0.join(MEMORY_FILE)).checked()?.claims().blocks());

    // A claim of a block the program already holds is no claim.
    let mut news = world.news(&ask, CONFIRMED, true)?;
    news.id = 999;
    news.claims = vec![("e.example".to_string(), got)];
    accept.took(&news, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), Some(got));
    Ok(())
}

// SECURITY PROBE (audit 16.12.2026): report-09 A1. One source names block X
// at height h+1; the chain then grows on a rival X' of the same height, so
// X never enters the verified chain. Every later asking confirms the tip
// (the same source included). Prints, minute by minute, whether a tip is
// selected and why not. Asserts nothing about good or bad.
#[test]
fn sec_probe_claim_of_a_block_that_was_orphaned() -> TestResult {
    let dir = Dir::new()?;
    let (mut world, mut accept) = confirmed_world(&dir)?;
    world.peers = nodes(1);
    let tip = world.mine()?;
    let ask = accept.tend(&world.facts()?).checked()?;
    let orphan = block(tip.height + 1, 0, T0 + world.at + 60).said;
    let mut news = world.news(&ask, Verdict::Ahead, true)?;
    news.claims = vec![("d.example".to_string(), orphan)];
    accept.took(&news, &world.facts()?);
    accept.tend(&world.facts()?);
    world.peers = nodes(3);
    println!("PROBE claim noted at minute 0: selected={:?} note={:?}", accept.selected().map(|s| s.height), accept.note());
    let mut first_selected = None;
    let mut askings = 0;
    for minute in 1..=65u64 {
        // the rival branch: X' at the orphan's height, then blocks on it
        world.at += 60;
        let height = world.tip()?.height + 1;
        world.blocks.push(block(height, 7, T0 + world.at));
        world.look()?;
        if let Some(ask) = accept.tend(&world.facts()?) {
            // every source, d.example among them, confirms the tip now
            askings += 1;
            accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
            accept.tend(&world.facts()?);
        }
        let selected = accept.selected();
        if selected.is_some() && first_selected.is_none() { first_selected = Some(minute); }
        if [1, 2, 5, 10, 20, 29, 30, 31, 32, 33, 60, 61, 62, 63, 65].contains(&minute) {
            println!("PROBE minute {minute}: tip height={} holds(orphan)={} selected={:?} caveat={} note={:?} claim on disk blocks={}",
                world.tip()?.height, world.history.holds(&orphan), selected.map(|s| s.height), accept.caveat(), accept.note(),
                Memory::open(&dir.0.join(MEMORY_FILE)).checked()?.claims().blocks());
        }
    }
    println!("PROBE askings answered 'confirmed' meanwhile: {askings}; first minute with a selected tip: {first_selected:?}");
    Ok(())
}

// A4.11: a source names block X above the tip; the chain grows on a rival,
// so X is never held. When the same source later names exactly the tip, and
// the tip is no less than what it named, its claim stops blocking and stays
// as a caveat. Another source's word, or a tip that is still less than the
// claim, changes nothing.
#[test]
fn a_source_that_later_names_the_tip_takes_its_own_claim_back() -> TestResult {
    // (how far above the tip the block named is, who names the tip next, released)
    for (above, who, released) in [(1, "a.example", false), (2, "d.example", false), (1, "D.example", true)] {
        let dir = Dir::new()?;
        let (mut world, mut accept) = confirmed_world(&dir)?;
        world.peers = nodes(1);
        let tip = world.mine()?;
        let ask = accept.tend(&world.facts()?).checked()?;
        let orphan = block(tip.height + above, 0, T0 + world.at + 60).said;
        let mut news = world.news(&ask, Verdict::Ahead, true)?;
        news.claims = vec![("d.example".to_string(), orphan)];
        accept.took(&news, &world.facts()?);
        accept.tend(&world.facts()?);
        world.peers = nodes(3);
        assert_eq!(accept.selected(), None);
        // the rival of the same height as the first block above the tip
        world.at += 60;
        let height = world.tip()?.height + 1;
        world.blocks.push(block(height, 7, T0 + world.at));
        world.look()?;
        assert!(!world.history.holds(&orphan));
        let ask = accept.tend(&world.facts()?).checked()?;
        let mut news = world.news(&ask, CONFIRMED, true)?;
        news.confirms = vec![who.to_string()];
        accept.took(&news, &world.facts()?);
        accept.tend(&world.facts()?);
        let memory = Memory::open(&dir.0.join(MEMORY_FILE)).checked()?;
        if released {
            assert_eq!((accept.selected(), accept.caveat()), (Some(world.tip()?), true), "{above} {who}");
            assert!(!memory.claims().blocks() && memory.claims().caveat());
        } else {
            assert_eq!(accept.selected(), None, "{above} {who}");
            assert!(memory.claims().blocks());
        }
    }
    Ok(())
}

#[test]
fn a_claim_nobody_settles_expires_into_a_caveat() -> TestResult {
    let dir = Dir::new()?;
    let (mut world, mut accept) = confirmed_world(&dir)?;
    let nowhere = block(world.tip()?.height + 5, 9, T0).said;
    // News of an asking long over is ignored.
    let stray = Surveyed {
        id: 77,
        verdict: Verdict::Ahead,
        claims: vec![("c.example".to_string(), nowhere)],
        confirms: Vec::new(),
        stamps: Vec::new(),
        late: true,
        over: true,
    };
    accept.took(&stray, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), Some(world.tip()?));
    assert!(!Memory::open(&dir.0.join(MEMORY_FILE)).checked()?.claims().blocks());
    world.peers = nodes(1);
    world.mine()?;
    let ask = accept.tend(&world.facts()?).checked()?;
    let mut timely = world.news(&ask, CONFIRMED, true)?;
    timely.claims = stray.claims;
    accept.took(&timely, &world.facts()?);
    world.peers = nodes(3);
    accept.tend(&world.facts()?);
    assert_eq!((accept.selected(), accept.caveat()), (None, false));
    // Twenty-nine minutes on it still blocks; after half an hour it is a
    // caveat on a tip that is selected again.
    for _ in 0..29 {
        world.mine()?;
        accept.tend(&world.facts()?);
        assert_eq!(accept.selected(), None);
    }
    world.mine()?;
    world.mine()?;
    accept.tend(&world.facts()?);
    assert_eq!((accept.selected(), accept.caveat()), (Some(world.tip()?), true));
    // And half an hour later the caveat is gone.
    for _ in 0..31 {
        world.mine()?;
        accept.tend(&world.facts()?);
    }
    assert_eq!((accept.selected(), accept.caveat()), (Some(world.tip()?), false));
    Ok(())
}

#[test]
fn restarting_keeps_both_claim_windows_paused_until_time_returns() -> TestResult {
    let dir = Dir::new()?;
    let (mut world, mut accept) = confirmed_world(&dir)?;
    let said = block(9001, 9, T0).said;
    world.peers = nodes(1);
    world.mine()?;
    let ask = accept.tend(&world.facts()?).checked()?;
    let mut news = world.news(&ask, Verdict::Ahead, true)?;
    news.claims = vec![("c.example".into(), said)];
    accept.took(&news, &world.facts()?);
    world.peers = nodes(3);
    for expired in [false, true] {
        drop(accept);
        world.pass(7200)?;
        accept = Accept::open(setup(), &dir.0);
        let ask = accept.tend(&world.facts()?).ok_or("expected survey")?;
        accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
        accept.tend(&world.facts()?);
        let memory = Memory::open(&dir.0.join(MEMORY_FILE)).map_err(|_| "read failed")?;
        assert_eq!((memory.claims().blocks(), memory.claims().caveat()), (!expired, expired));
        world.pass(1860)?;
        accept.tend(&world.facts()?);
    }
    let memory = Memory::open(&dir.0.join(MEMORY_FILE)).map_err(|_| "read failed")?;
    assert!(!memory.claims().blocks() && !memory.claims().caveat());
    Ok(())
}

#[test]
fn choosing_a_listed_node_as_preferred_keeps_one_survey_seat() -> TestResult {
    let dir = Dir::new()?;
    let net = fly_chain_headers::Net::Main;
    let source = fly_chain_tips::source::mainnet().into_iter().next().checked()?;
    std::fs::write(dir.0.join(OWN_NODES_FILE), format!("https://{}\n", source.host)).checked()?;
    let setup = Setup::of(net, &dir.0);
    assert_eq!(setup.sources.iter().filter(|s| s.host == source.host && s.port == source.port).count(), 1);
    assert!(setup.sources.iter().any(|s| s == &source));
    Ok(())
}

#[test]
fn a_quorum_counts_only_for_the_tip_it_was_asked_about() -> TestResult {
    let dir = Dir::new()?;
    let mut world = World::new(200)?;
    let mut accept = Accept::open(setup(), &dir.0);
    let ask = accept.tend(&world.facts()?).checked()?;
    // A block comes before the answers do.
    let tip = world.mine()?;
    accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
    // The quorum named a block that is no longer the tip: not counted.
    // A new asking is started for the new tip.
    let again = accept.tend(&world.facts()?).checked()?;
    assert_eq!((accept.selected(), *again.generation.tip()), (None, tip));
    assert_eq!(again.generation.id(), 2);
    // News of the first asking changes nothing now.
    accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), None);
    accept.took(&world.news(&again, CONFIRMED, true)?, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), Some(tip));

    // The same when the program notices the new block before any news of
    // the asking: the asking of the old tip is dropped and the new tip is
    // asked about at once.
    world.peers = nodes(1);
    world.mine()?;
    world.pass(ASK_GAP.as_secs())?;
    let first = accept.tend(&world.facts()?).checked()?;
    // The next block comes a second later.
    world.pass(1)?;
    let height = world.tip()?.height + 1;
    world.blocks.push(block(height, 0, T0 + world.at));
    world.look()?;
    let tip = world.tip()?;
    let second = accept.tend(&world.facts()?).checked()?;
    assert_eq!((*second.generation.tip(), second.generation.id()), (tip, first.generation.id() + 1));
    Ok(())
}

#[test]
fn a_later_answer_takes_the_confirmation_away() -> TestResult {
    let dir = Dir::new()?;
    let world = World::new(200)?;
    let mut accept = Accept::open(setup(), &dir.0);
    let ask = accept.tend(&world.facts()?).checked()?;
    accept.took(&world.news(&ask, CONFIRMED, false)?, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), Some(world.tip()?));
    let mut world = world;
    let further = block(world.tip()?.height + 1, 0, T0).said;
    let mut news = world.news(&ask, Verdict::Ahead, true)?;
    news.claims = vec![("e.example".to_string(), further)];
    accept.took(&news, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), None);
    // The block comes and settles the claim. The quorum that was taken
    // away does not come back with it: public nodes are asked again.
    assert_eq!(world.mine()?, further);
    let again = accept.tend(&world.facts()?).checked()?;
    assert_eq!((accept.selected(), *again.generation.tip()), (None, further));
    Ok(())
}

#[test]
fn own_node_address_is_accepted_only_as_a_complete_line() -> TestResult {
    let dir = Dir::new()?;
    let prefix = "https://first.example\n#";
    let visible = "https://node.example";
    let pad = 4096usize.checked_sub(prefix.len()).and_then(|v| v.checked_sub(1))
        .and_then(|v| v.checked_sub(visible.len())).ok_or("fixture length")?;
    let text = format!("{prefix}{}\n{visible}", "x".repeat(pad));
    assert_eq!(text.len(), 4096);
    std::fs::write(dir.0.join(OWN_NODES_FILE), &text).checked()?;
    assert_eq!(own_nodes(&dir.0).0.len(), 2);
    std::fs::write(dir.0.join(OWN_NODES_FILE), format!("{text}.internal.example\n")).checked()?;
    let (nodes, refused) = own_nodes(&dir.0);
    assert_eq!(nodes.iter().map(|node| node.host.as_str()).collect::<Vec<_>>(), vec!["first.example"]);
    assert_eq!(refused, 1);
    Ok(())
}

#[test]
fn no_time_no_tip() -> TestResult {
    let dir = Dir::new()?;
    let mut world = World::new(200)?;
    let mut accept = Accept::open(setup(), &dir.0);
    // A quorum, but only one source wrote a time.
    let ask = accept.tend(&world.facts()?).checked()?;
    let mut news = world.news(&ask, CONFIRMED, true)?;
    news.stamps = world.stamps(&[0])?;
    accept.took(&news, &world.facts()?);
    assert!(accept.tend(&world.facts()?).is_none(), "not asked again before the pause is over");
    assert_eq!(accept.selected(), None);
    assert_eq!(accept.note().as_deref(), Some("the time is not confirmed: too few public nodes answered"));

    // The next asking brings both fresh time and a quorum.
    world.pass(ASK_GAP.as_secs())?;
    let ask = accept.tend(&world.facts()?).checked()?;
    accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), Some(world.tip()?));

    // This computer's clock is set an hour ahead: the time is no longer
    // relied on, and public nodes are asked again.
    world.pass(ASK_GAP.as_secs())?;
    world.clock_off = 3600;
    let ask = accept.tend(&world.facts()?).checked()?;
    assert_eq!(accept.selected(), None);
    // Not while the asking is out either: a quorum without a time is
    // not enough.
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.selected(), None);
    // Their time is where it was; the clock is far from it.
    accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), None);
    assert_eq!(
        accept.note().as_deref(),
        Some("this computer's clock is far from the time of public nodes: check the clock")
    );
    // The clock is set right again.
    world.clock_off = 0;
    world.pass(ASK_GAP_MAX.as_secs())?;
    let ask = accept.tend(&world.facts()?).checked()?;
    accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), Some(world.tip()?));

    // Sources that disagree about the time take it away.
    world.peers = nodes(1);
    let tip = world.mine()?;
    world.pass(ASK_GAP_MAX.as_secs())?;
    let ask = accept.tend(&world.facts()?).checked()?;
    let mut news = world.news(&ask, CONFIRMED, true)?;
    let stamp = news.stamps.get_mut(2).checked()?;
    stamp.date = stamp.date.checked_add(600).checked()?;
    accept.took(&news, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), None);
    assert_eq!(accept.note().as_deref(), Some("the time is not confirmed: public nodes disagree about it"));
    let _ = tip;
    Ok(())
}

#[test]
fn renewing_time_without_quorum_cannot_restore_a_previous_selection() -> TestResult {
    let dir = Dir::new()?;
    let (mut world, mut accept) = confirmed_world(&dir)?;
    world.pass(fly_chain_tips::time::KEPT_FOR.as_secs() + 1)?;
    let ask = accept.tend(&world.facts()?).checked()?;
    assert_eq!(accept.selected(), None);
    for over in [false, true] {
        let news = world.news(&ask, Verdict::NoQuorum { answered: 2, needed: 3, confirming: 0 }, over)?;
        accept.took(&news, &world.facts()?);
        accept.tend(&world.facts()?);
        let facts = world.facts()?;
        assert!(accept.confirmed_time(facts.now, facts.clock_ms).is_some());
        assert_eq!(accept.selected(), None);
    }
    world.pass(ASK_GAP_MAX.as_secs())?;
    let new = accept.tend(&world.facts()?).checked()?;
    accept.took(&world.news(&new, CONFIRMED, true)?, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), Some(world.tip()?));
    Ok(())
}

#[test]
fn the_time_runs_out_after_six_hours() -> TestResult {
    let dir = Dir::new()?;
    let (mut world, mut accept) = confirmed_world(&dir)?;
    for _ in 0..359 {
        world.mine()?;
    }
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.selected(), Some(world.tip()?));
    world.mine()?;
    world.mine()?;
    // Nothing is wrong with the chain; the time has to be confirmed anew.
    let ask = accept.tend(&world.facts()?);
    assert!(ask.is_some());
    assert_eq!(accept.selected(), None);
    let facts = world.facts()?;
    assert_eq!(accept.confirmed_time(facts.now, facts.clock_ms), None);
    Ok(())
}

#[test]
fn rounds_without_a_quorum_come_further_and_further_apart() -> TestResult {
    let dir = Dir::new()?;
    let mut world = World::new(200)?;
    let mut accept = Accept::open(setup(), &dir.0);
    let mut gap = ASK_GAP;
    for round in 0..6 {
        let ask = accept.tend(&world.facts()?).ok_or_else(|| TestFailure::new(format_args!("expected round {round}")))?;
        accept.took(&world.news(&ask, no_quorum(), true)?, &world.facts()?);
        assert!(accept.tend(&world.facts()?).is_none());
        assert_eq!(
            accept.note().as_deref(),
            Some("public nodes did not confirm the tip (1 answered, 3 needed, 1 named it)")
        );
        gap = (gap * 2).min(ASK_GAP_MAX);
        // One second short of the pause nothing is asked.
        world.pass(gap.as_secs() - 1)?;
        assert!(accept.tend(&world.facts()?).is_none(), "round {round}");
        world.pass(1)?;
    }
    assert_eq!(gap, ASK_GAP_MAX);
    // A quorum brings the pause back to the shortest.
    let ask = accept.tend(&world.facts()?).checked()?;
    accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
    world.peers = nodes(1);
    world.mine()?;
    world.pass(ASK_GAP.as_secs())?;
    assert!(accept.tend(&world.facts()?).is_some());
    Ok(())
}

#[test]
fn what_keeps_the_program_from_asking_at_all() -> TestResult {
    // Not at the tip of what the connected nodes have.
    let dir = Dir::new()?;
    let mut world = World::new(200)?;
    world.caught_up = false;
    let mut accept = Accept::open(setup(), &dir.0);
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.note().as_deref(), Some("not at the tip yet"));
    // A tip selected before is not selected while a node claims more.
    let (mut world, mut accept) = confirmed_world(&Dir::new()?)?;
    world.caught_up = false;
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), None);

    // Nobody to ask.
    let mut nobody = setup();
    nobody.sources.clear();
    let world = World::new(200)?;
    let mut accept = Accept::open(nobody, &Dir::new()?.0);
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.note().as_deref(), Some("no public nodes are listed for this network: no tip is confirmed"));
    // No way to reach them.
    let mut unreachable = setup();
    unreachable.asker = None;
    let mut accept = Accept::open(unreachable, &Dir::new()?.0);
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.note().as_deref(), Some("no secure channel to public nodes: no tip is confirmed"));

    // The file of what is kept between runs is damaged.
    let dir = Dir::new()?;
    std::fs::write(dir.0.join(MEMORY_FILE), b"not this program's").checked().checked()?;
    let mut accept = Accept::open(setup(), &dir.0);
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.selected(), None);
    assert_eq!(accept.note().as_deref(), Some("tips.state cannot be read back: no tip is confirmed"));
    assert_eq!(std::fs::read(dir.0.join(MEMORY_FILE)).checked()?, b"not this program's");

    // The number of an asking cannot be written: nothing is asked.
    let dir = Dir::new()?;
    let mut accept = Accept::open(setup(), &dir.0.join("no-such-directory"));
    assert!(accept.tend(&world.facts()?).is_none());
    assert_eq!(accept.note().as_deref(), Some("tips.state cannot be written: no tip is confirmed"));
    Ok(())
}

#[test]
fn time_floor_storage_error_is_visible_to_the_caller() -> TestResult {
    let dir = Dir::new()?;
    let mut world = World::new(200)?;
    let mut accept = Accept::open(setup(), &dir.0);
    let ask = accept.tend(&world.facts()?).ok_or("expected initial survey")?;
    accept.took(&world.news(&ask, CONFIRMED, false)?, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), Some(world.tip()?));
    world.pass(1)?;
    // Local temporary directory models a failed write without changing user permissions.
    let temporary = dir.0.join(format!("{MEMORY_FILE}.new"));
    std::fs::create_dir(&temporary).checked()?;
    accept.took(&world.news(&ask, CONFIRMED, true)?, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.note().as_deref(), Some("tips.state cannot be written: no tip is confirmed"));
    assert!(accept.selected().is_none());
    assert!(accept.confirmed_time(world.facts()?.now, world.facts()?.clock_ms).is_none());
    std::fs::remove_dir(temporary).checked()?;
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), Some(world.tip()?));
    assert!(accept.confirmed_time(world.facts()?.now, world.facts()?.clock_ms).is_some());
    Ok(())
}

#[test]
fn the_history_follows_the_chain() -> TestResult {
    let mut world = World::new(5000)?;
    assert_eq!(world.history.tip().map(|b| b.said), Some(world.tip()?));
    // Only as far back as the signs look.
    assert!(world.history.holds(&world.blocks.get(5000 - 2881).checked()?.said));
    assert!(!world.history.holds(&world.blocks.get(5000 - 2882).checked()?.said));
    assert_eq!(world.history.recent().len(), 64);
    assert_eq!((*world.history.recent().get(63).checked()?), (*world.blocks.get(5000 - 65).checked()?).said);
    // A turn of the chain: the blocks that were replaced are gone from it.
    let old = (*world.blocks.get(4990).checked()?).said;
    world.blocks.truncate(4990);
    world.blocks.push(block(START + 4990, 5, T0));
    world.look()?;
    assert!(!world.history.holds(&old) && world.history.holds(&world.tip()?));
    assert!(world.history.holds(&world.blocks.get(4989).checked()?.said));
    // A short chain is held whole.
    let short = World::new(3)?;
    assert!(short.history.holds(&short.blocks.get(0).checked()?.said));
    assert_eq!(short.history.recent().len(), 2);
    Ok(())
}

#[test]
fn a_time_before_one_confirmed_earlier() -> TestResult {
    let dir = Dir::new()?;
    let (mut world, mut accept) = confirmed_world(&dir)?;
    assert!(Memory::open(&dir.0.join(MEMORY_FILE)).checked()?.floor_ms() > (T0 - 5) * 1000);
    // This computer's clock and the public nodes both go a day back.
    world.pass(ASK_GAP.as_secs())?;
    world.clock_off = -86_400;
    let ask = accept.tend(&world.facts()?).checked()?;
    let mut news = world.news(&ask, CONFIRMED, true)?;
    for stamp in &mut news.stamps {
        stamp.date -= 86_400;
    }
    accept.took(&news, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), None);
    assert_eq!(accept.note().as_deref(), Some("public nodes name a time before one confirmed earlier"));
    // After a restart too: the earlier time is on the disk.
    let mut accept = Accept::open(setup(), &dir.0);
    world.pass(ASK_GAP_MAX.as_secs())?;
    let ask = accept.tend(&world.facts()?).checked()?;
    let mut news = world.news(&ask, CONFIRMED, true)?;
    for stamp in &mut news.stamps {
        stamp.date -= 86_400;
    }
    accept.took(&news, &world.facts()?);
    accept.tend(&world.facts()?);
    assert_eq!(accept.selected(), None);
    assert_eq!(accept.note().as_deref(), Some("public nodes name a time before one confirmed earlier"));
    Ok(())
}
