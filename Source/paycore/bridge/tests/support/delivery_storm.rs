//! Many payments through a bad network and ordinary habits, on a virtual clock.
//! The wallets, journals and bridges are the real ones; only the relay, the
//! network and time are simulated. Losing a payment is counted, not a failure
//! of the test. Paying twice, changing a sealed message or a wrong balance is.
//!
//! GS_STORM_RUNS sets the number of payments per line (4 by default, so
//! that an ordinary test run stays short; the counts quoted in the plan
//! were made with 1000). The two "IF SECRET SURVIVES" lines are ignored
//! by default: they model a rule the wallet does not have.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]
use super::*;

const DAY: u64 = 86_400;
const START: u64 = 1_000;
const TODAY: u64 = 15 * 60;
const WEEK: u64 = 7 * DAY;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn between(&mut self, low: u64, high: u64) -> u64 {
        low + self.next() % (high - low + 1)
    }
    fn chance(&mut self, permille: u64) -> bool {
        self.next() % 1000 < permille
    }
}

struct Message {
    id: [u8; 32],
    from: [u8; 32],
    to: [u8; 32],
    text: String,
    until: u64,
}
struct Air {
    now: u64,
    window: u64,
    rng: Rng,
    loss: u64,
    ack_loss: u64,
    repeat: u64,
    online: [bool; 2],
    stored: Vec<Message>,
    next_id: u64,
}
struct BoxState {
    side: usize,
    me: [u8; 32],
    air: Rc<RefCell<Air>>,
    done: BTreeSet<[u8; 32]>,
    round: BTreeSet<[u8; 32]>,
    replies: BTreeMap<[u8; 32], Envelope>,
}
#[derive(Clone)]
struct StormPost(Rc<RefCell<BoxState>>);

impl Mailbox for StormPost {
    fn seal(&mut self, to: &[u8; 32], text: &str) -> Result<Envelope, String> {
        let s = self.0.borrow();
        let mut air = s.air.borrow_mut();
        air.next_id += 1;
        let mut id = [0xA5; 32];
        id[..8].copy_from_slice(&air.next_id.to_le_bytes());
        Ok(Envelope { event_id: id, bytes: pack(&s.me, to, text), expires_at: air.now + air.window })
    }
    fn publish(&mut self, e: &Envelope) -> Published {
        let s = self.0.borrow();
        let mut air = s.air.borrow_mut();
        if air.now >= e.expires_at { return Published::Expired; }
        if !air.online[s.side] { return Published::Busy; }
        let loss = air.loss;
        if air.rng.chance(loss) { return Published::Unknown; }
        let Ok((from, to, text)) = unpack(&e.bytes) else { return Published::Unknown };
        let known = air.stored.iter().find(|m| m.id == e.event_id).map(|m| m.text == text && m.to == to);
        assert_ne!(known, Some(false), "a sealed message changed");
        if known.is_none() {
            air.stored.push(Message { id: e.event_id, from, to, text, until: e.expires_at });
        }
        let ack_loss = air.ack_loss;
        if air.rng.chance(ack_loss) { Published::Unknown } else { Published::Accepted }
    }
    fn next_incoming(&mut self) -> Option<Incoming> {
        let mut s = self.0.borrow_mut();
        let found = {
            let mut air = s.air.borrow_mut();
            if !air.online[s.side] { return None; }
            let again = air.repeat;
            let again = air.rng.chance(again);
            let now = air.now;
            let next = air.stored.iter()
                .find(|m| m.to == s.me && m.until > now && !s.round.contains(&m.id)
                    && (again || !s.done.contains(&m.id)))
                .map(|m| (m.id, m.from, m.text.clone()));
            next
        };
        match found {
            Some((id, from, text)) => {
                s.round.insert(id);
                Some(Incoming { id, from, text })
            }
            None => {
                s.round.clear();
                None
            }
        }
    }
    fn incoming_info(&mut self, id: &[u8; 32]) -> Result<(bool, Option<u64>), String> {
        Ok((self.0.borrow().replies.contains_key(id), None))
    }
    fn resend_reply(&mut self, id: &[u8; 32]) -> Option<Published> {
        let saved = self.0.borrow().replies.get(id).cloned()?;
        Some(self.publish(&saved))
    }
    fn reply(&mut self, id: &[u8; 32], text: &str) -> Published {
        if let Some(p) = self.resend_reply(id) { return p; }
        let to = {
            let s = self.0.borrow();
            let air = s.air.borrow();
            air.stored.iter().find(|m| m.id == *id).map(|m| m.from)
        };
        let Some(to) = to else { return Published::Unknown };
        let Ok(envelope) = self.seal(&to, text) else { return Published::Unknown };
        self.0.borrow_mut().replies.insert(*id, envelope.clone());
        self.publish(&envelope)
    }
    fn done(&mut self, id: &[u8; 32]) {
        self.0.borrow_mut().done.insert(*id);
    }
    fn finish_incoming(&mut self, id: &[u8; 32]) -> Result<(), String> {
        self.done(id);
        Ok(())
    }
}

/// Seconds from the start of the payment: when the program is open, and when
/// it is open but has no network.
#[derive(Default, Clone)]
struct Habits {
    open: Vec<(u64, u64)>,
    offline: Vec<(u64, u64)>,
}
impl Habits {
    fn always() -> Self {
        Habits { open: vec![(0, u64::MAX)], offline: vec![] }
    }
    fn within(spans: &[(u64, u64)], t: u64) -> bool {
        spans.iter().any(|(from, to)| (*from..*to).contains(&t))
    }
    fn next_open(&self, t: u64) -> u64 {
        self.open.iter().filter(|(_, to)| *to > t).map(|(from, _)| (*from).max(t)).min().unwrap_or(u64::MAX)
    }
}
struct Case {
    sender: Habits,
    recipient: Habits,
    loss: u64,
    ack_loss: u64,
    horizon: u64,
    /// What if the one-time signing secret outlived a closed wallet? The closed
    /// sender is kept in memory here and does nothing until it is opened again.
    secret_survives: bool,
}
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
enum End {
    Signed(u64),
    SenderClosed,
    RequestExpired,
    ReplyExpired,
    StillWaiting,
}

fn storm_ports(w: &Wallet, post: &StormPost) -> Ports {
    let mut ports = w.ports();
    ports.mailbox = Some(Box::new(post.clone()));
    ports
}
fn set_product_pauses(w: &mut Wallet) -> TestResult {
    w.b()?.set_publish_retry(fly_paycore_bridge::PUBLISH_RETRY_FIRST, fly_paycore_bridge::PUBLISH_RETRY_MAX);
    Ok(())
}
fn reopen(w: &mut Wallet, post: &StormPost) -> TestResult {
    let (core, report) = Core::open(
        w.sim.dir(), w.sim.guard(), &RootKey::new([0x42; 32]), identity(w.seed), kc(w.seed)?, 3,
    ).checked()?;
    assert!(!report.recovered);
    w.b = Some(Bridge::new(core, storm_ports(w, post)));
    set_product_pauses(w)
}

fn pay(case: &Case, window: u64, seed: u64) -> TestResult<End> {
    let World { mut a, mut b, mut chain, .. } = world(true)?;
    let air = Rc::new(RefCell::new(Air {
        now: START, window, rng: Rng(seed | 1), loss: case.loss, ack_loss: case.ack_loss, repeat: 100,
        online: [true; 2], stored: vec![], next_id: 0,
    }));
    let post = |side: usize, me: [u8; 32]| StormPost(Rc::new(RefCell::new(BoxState {
        side, me, air: air.clone(), done: BTreeSet::new(), round: BTreeSet::new(), replies: BTreeMap::new(),
    })));
    let posts = [post(0, contact(1)?), post(1, contact(2)?)];
    for (w, p) in [(&mut a, &posts[0]), (&mut b, &posts[1])] {
        drop(w.b.take());
        reopen(w, p)?;
    }
    let base = Instant::now();
    let set_time = |w: &Wallet, t: u64| {
        w.clock.set(Some(START + t));
        w.monotonic.set(Some(base + Duration::from_secs(t)));
    };
    set_time(&a, 0);
    let amount = 2 * GRIN;
    let before = a.b()?.core().balance().spendable;
    let sent = prepare_auto(&mut a, 2, amount, true)?;
    let op: [u8; 16] = unhex(sent.get("op").and_then(Value::as_str).checked()?)?.try_into().checked()?;

    let mut t = 0;
    let mut signed = None;
    let mut ended = None;
    while t < case.horizon {
        air.borrow_mut().now = START + t;
        let habits = [&case.sender, &case.recipient];
        let mut any = false;
        for (side, w) in [&mut a, &mut b].into_iter().enumerate() {
            let open = Habits::within(&habits[side].open, t);
            air.borrow_mut().online[side] = open && !Habits::within(&habits[side].offline, t);
            set_time(w, t);
            if !open && side == 0 && case.secret_survives { continue; }
            if !open {
                // an unsigned payment does not survive this, whatever comes later
                if side == 0 && w.b.is_some() { ended = Some(End::SenderClosed); }
                drop(w.b.take());
                continue;
            }
            any = true;
            if w.b.is_none() { reopen(w, &posts[side])?; }
            if side == 0 { w.rpc("paycore.delivery.pump", json!({}))?.checked()?; }
            w.rpc("paycore.delivery.receive", json!({}))?.checked()?;
        }
        if let Some(wallet) = a.b.as_ref() {
            if wallet.core().send_status(&op) == Some(fly_paycore_wallet::SendStatus::Finalized) {
                assert_eq!(wallet.core().signatures_made(), 1, "signed more than once");
                signed = Some(t);
                break;
            }
        }
        // once every sealed message is out of its window, nothing can arrive
        if ended.is_none() && t >= window {
            let state = posts[1].0.borrow();
            let last = state.replies.values().map(|e| e.expires_at).max();
            ended = match last {
                None => Some(End::RequestExpired),
                Some(until) if until <= START + t => Some(End::ReplyExpired),
                Some(_) => None,
            };
        }
        if ended.is_some() { break; }
        t = if any { t + if t < 600 { 5 } else { 30 } } else {
            case.sender.next_open(t).min(case.recipient.next_open(t)).max(t + 1)
        };
    }

    for (w, p) in [(&mut a, &posts[0]), (&mut b, &posts[1])] {
        if w.b.is_none() { reopen(w, p)?; }
    }
    let requests = air.borrow().stored.iter().filter(|m| m.to == contact(2).unwrap_or_default()).count();
    let replies = air.borrow().stored.iter().filter(|m| m.to == contact(1).unwrap_or_default()).count();
    assert!(requests <= 1 && replies <= 1, "one payment became several messages");
    let Some(at) = signed else {
        assert_eq!(b.b()?.core().balance().spendable, 0);
        assert!(a.b()?.core().balance().reserved >= amount, "an unfinished payment lost its reserve");
        let end = ended.unwrap_or(End::StillWaiting);
        if end == End::SenderClosed {
            assert!(a.b()?.core().send_session_expired(&op), "the wallet could still have signed");
        }
        return Ok(end);
    };
    let result = a.rpc("paycore.send.result", json!({"op": hex(&op)}))?.checked()?;
    let tx = unhex(result.get("tx").and_then(Value::as_str).checked()?)?;
    chain.mine(&tx, &mut [&mut a, &mut b])?;
    chain.empty(4, &mut [&mut a, &mut b])?;
    assert_eq!(b.b()?.core().balance().spendable, amount, "the recipient was credited a wrong sum");
    let after = a.b()?.core().balance();
    assert_eq!(after.reserved, 0);
    assert!(after.spendable < before - amount && after.spendable > before - amount - GRIN, "the sender paid a wrong sum");
    Ok(End::Signed(at))
}

fn runs() -> u64 {
    std::env::var("GS_STORM_RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(4)
}
/// For each window: its length, how many payments were signed, how many were made.
fn measure(name: &str, make: impl Fn(&mut Rng) -> Case) -> TestResult<Vec<(u64, usize, u64)>> {
    let mut totals = vec![];
    for (label, window) in [("15min", TODAY), ("7days", WEEK)] {
        let n = runs();
        let mut ends = vec![];
        for run in 0..n {
            // the same people and the same weather for both windows
            let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (run + 1).wrapping_mul(0xD134_2543_DE82_EF95));
            for _ in 0..8 { rng.next(); }
            let case = make(&mut rng);
            ends.push(pay(&case, window, rng.next())?);
        }
        let mut times: Vec<u64> = ends.iter().filter_map(|e| if let End::Signed(t) = e { Some(*t) } else { None }).collect();
        times.sort_unstable();
        let at = |part: usize| times.get((times.len().saturating_sub(1)) * part / 100).copied();
        let count = |end: End| ends.iter().filter(|e| **e == end).count();
        println!(
            "STORM|{name}|{label}|runs={n}|signed={}|p50={:?}|p95={:?}|max={:?}|sender_closed={}|request_expired={}|reply_expired={}|waiting={}",
            times.len(), at(50), at(95), times.last(),
            count(End::SenderClosed), count(End::RequestExpired), count(End::ReplyExpired), count(End::StillWaiting),
        );
        totals.push((window, times.len(), n));
    }
    Ok(totals)
}
fn outages(rng: &mut Rng, until: u64) -> Vec<(u64, u64)> {
    let (mut t, mut out) = (0, vec![]);
    while t < until {
        let from = t + rng.between(30, 600);
        let to = from + rng.between(20, 240);
        out.push((from, to));
        t = to;
    }
    out
}

#[test]
fn storm_1_both_open_and_a_good_network() -> TestResult {
    let totals = measure("both open, good network", |_| Case {
        sender: Habits::always(), recipient: Habits::always(), loss: 0, ack_loss: 0, horizon: 3_600, secret_survives: false,
    })?;
    // neither loss nor outages may lose a payment while both wallets stay open
    for (_, signed, made) in totals { assert_eq!(signed, usize::try_from(made).unwrap_or(usize::MAX)); }
    Ok(())
}
#[test]
fn storm_2_both_open_and_a_bad_network() -> TestResult {
    let totals = measure("both open, 30% lost, outages", |rng| Case {
        sender: Habits { offline: outages(rng, 7_200), ..Habits::always() },
        recipient: Habits { offline: outages(rng, 7_200), ..Habits::always() },
        loss: 300, ack_loss: 150, horizon: 7_200, secret_survives: false,
    })?;
    // neither loss nor outages may lose a payment while both wallets stay open
    for (_, signed, made) in totals { assert_eq!(signed, usize::try_from(made).unwrap_or(usize::MAX)); }
    Ok(())
}
#[test]
fn storm_3_the_recipient_opens_later() -> TestResult {
    for (name, low, high) in [
        ("recipient opens in 1-10 min", 60, 600),
        ("recipient opens in 10-30 min", 600, 1_800),
        ("recipient opens in 1-12 h", 3_600, 43_200),
    ] {
        let totals = measure(name, |rng| Case {
            sender: Habits::always(),
            recipient: Habits { open: vec![(rng.between(low, high), u64::MAX)], offline: vec![] },
            loss: 50, ack_loss: 50, horizon: DAY, secret_survives: false,
        })?;
        // the week's window: a recipient who comes later still gets the payment,
        // as long as the sender has kept the wallet open
        for (window, signed, made) in totals {
            if window == WEEK { assert_eq!(signed, usize::try_from(made).unwrap_or(usize::MAX), "{name}"); }
        }
    }
    Ok(())
}
#[test]
fn storm_4_the_sender_locks_before_the_reply() -> TestResult {
    measure("sender locks at 1-5 min, recipient opens in 5-14 min", |rng| {
        let closes = rng.between(60, 300);
        Case {
            sender: Habits { open: vec![(0, closes), (closes + 120, u64::MAX)], offline: vec![] },
            recipient: Habits { open: vec![(rng.between(300, 840), u64::MAX)], offline: vec![] },
            loss: 50, ack_loss: 50, horizon: 7_200, secret_survives: false,
        }
    }).map(|_| ())
}
#[test]
fn storm_5_the_recipient_restarts_again_and_again() -> TestResult {
    measure("recipient restarts every 10-60 s, bad network", |rng| {
        let (mut open, mut t) = (vec![], 0);
        while t < 7_200 {
            let to = t + rng.between(10, 60);
            open.push((t, to));
            t = to + rng.between(5, 30);
        }
        Case { sender: Habits::always(), recipient: Habits { open, offline: vec![] }, loss: 300, ack_loss: 300, horizon: 7_200, secret_survives: false }
    }).map(|_| ())
}
#[test]
fn storm_6_two_people_who_look_in_now_and_then() -> TestResult {
    let visits = |rng: &mut Rng, first: u64| {
        let (mut open, mut t) = (vec![], first);
        while t < 2 * DAY {
            let to = t + rng.between(180, 1_200);
            open.push((t, to));
            t = to + rng.between(1_200, 21_600);
        }
        Habits { open, offline: vec![] }
    };
    measure("both look in for 3-20 min every 0.3-6 h", |rng| {
        let first = rng.between(0, 14_400);
        Case { sender: visits(rng, 0), recipient: visits(rng, first), loss: 50, ack_loss: 50, horizon: 2 * DAY, secret_survives: false }
    }).map(|_| ())
}
#[test]
#[ignore = "models a signing secret that outlives a closed wallet; the wallet has no such rule"]
fn storm_7_the_same_lock_if_the_secret_survived() -> TestResult {
    measure("IF SECRET SURVIVES: sender locks at 1-5 min, recipient opens in 5-14 min", |rng| {
        let closes = rng.between(60, 300);
        Case {
            sender: Habits { open: vec![(0, closes), (closes + 120, u64::MAX)], offline: vec![] },
            recipient: Habits { open: vec![(rng.between(300, 840), u64::MAX)], offline: vec![] },
            loss: 50, ack_loss: 50, horizon: 7_200, secret_survives: true,
        }
    }).map(|_| ())
}
#[test]
#[ignore = "models a signing secret that outlives a closed wallet; the wallet has no such rule"]
fn storm_8_the_same_two_people_if_the_secret_survived() -> TestResult {
    let visits = |rng: &mut Rng, first: u64| {
        let (mut open, mut t) = (vec![], first);
        while t < 2 * DAY {
            let to = t + rng.between(180, 1_200);
            open.push((t, to));
            t = to + rng.between(1_200, 21_600);
        }
        Habits { open, offline: vec![] }
    };
    measure("IF SECRET SURVIVES: both look in for 3-20 min every 0.3-6 h", |rng| {
        let first = rng.between(0, 14_400);
        Case { sender: visits(rng, 0), recipient: visits(rng, first), loss: 50, ack_loss: 50, horizon: 2 * DAY, secret_survives: true }
    }).map(|_| ())
}
