//! What the network center says: the answers of one look go through the table of
//! `fly_ui_rules::center`, as they do in the other window (`ui/app/src/center.rs`).
//! It remembers the payments of this opening and how the services did; nothing of
//! it is written anywhere, and nothing is asked of the network here.

use crate::calls::{list, Answer};
use fly_ui_rules::center::{self, Action, Chain, Change, Facts, Headline, Payments, Standing, State, Tone, Touched};
use fly_ui_rules::quality::{Seen, Track};
use fly_ui_rules::{countries, peers, trouble};
use serde_json::{json, Map, Value};
use std::sync::Mutex;

const SERVICES: [&str; 6] = ["Grin", "Tor", "GlauxMail", "Nostr", "Board", "OrkoSwap"];
const COLUMNS: usize = 60;

#[derive(Default)]
struct Memory { began: Option<u64>, tracks: [Track; 6], payments: Payments, changes: Vec<Change>, lost: Vec<Value>, seen: Value, nodes: Value }

static MEMORY: Mutex<Option<Memory>> = Mutex::new(None);

pub(crate) fn answer(name: &str, args: &Value, testnet: bool) -> Answer {
    if name == "land" {
        let (width, height, path) = countries::land();
        return Ok(json!({ "width": width, "height": height, "path": path }));
    }
    let mut held = MEMORY.lock().map_err(|_| "internal")?;
    if name == "reset" {
        *held = None;
        return Ok(Value::Null);
    }
    let memory = held.get_or_insert_with(Memory::default);
    match name {
        "look" => memory.look(args, testnet),
        "nodes" => Ok(memory.nodes(args)),
        "quality" => memory.quality(args),
        "report" => memory.report(args),
        _ => Err("unknown_call"),
    }
}

fn word(value: &Value, path: &str) -> String { value.pointer(path).and_then(Value::as_str).unwrap_or_default().to_owned() }
fn is(value: &Value, path: &str) -> bool { value.pointer(path).and_then(Value::as_bool) == Some(true) }
fn count(value: &Value, path: &str) -> Option<u64> { value.pointer(path).and_then(Value::as_u64) }

fn code(state: State) -> &'static str {
    match state {
        State::Unknown => "unknown", State::Off => "off", State::Paused => "paused", State::Checking => "checking", State::Ready => "ready", State::Failed => "failed",
    }
}

fn chain(args: &Value) -> Chain {
    let said = fly_ui_rules::chain::Standing::read(args.get("chain").unwrap_or(&Value::Null));
    if !args.get("status").is_some_and(Value::is_object) || said.state.is_none() { return Chain::Unknown; }
    // none is connected, none is being tried, and the last attempt failed
    if let Some(peers) = args.pointer("/checkpoint/peer_discovery").filter(|peers| peers.is_object()) {
        if count(peers, "/connected") == Some(0) && count(peers, "/pending").unwrap_or(0) == 0 && !is(peers, "/resolving")
            && peers.get("last_failure").is_some_and(|failure| !failure.is_null()) { return Chain::NoNodes; }
    }
    if is(args, "/calm") { return Chain::Ready; }
    match (said.wallet, said.selected) {
        (Some(done), Some(tip)) if tip > done => Chain::Behind(tip.saturating_sub(done)),
        _ => Chain::Checking,
    }
}

/// The Tor of the address. `none`: it is not started yet.
fn tor(args: &Value) -> (State, State) {
    let status = args.get("status").unwrap_or(&Value::Null);
    let way = word(status, "/connection/way");
    if !status.is_object() || way == "pending" { return (State::Unknown, State::Unknown); }
    if is(args, "/tor_off") || way == "direct" || !is(status, "/onion/configured") { return (State::Off, State::Off); }
    match word(args, "/onion/phase").as_str() {
        "listening" => (State::Ready, State::Ready),
        "up" => (State::Ready, State::Checking),
        "starting" | "none" => (State::Checking, State::Checking),
        "" => (State::Unknown, State::Unknown),
        _ => (State::Failed, State::Failed),
    }
}

// The Tor of the payments starts with the first of them: before one has failed
// only its chances are known. That the chain is read directly gives no right to
// publish directly.
fn publish(args: &Value, tor: State) -> State {
    let status = args.get("status").unwrap_or(&Value::Null);
    if !status.is_object() { return State::Unknown; }
    if !is(status, "/chain/configured") { return State::Off; }
    if trouble::not_sent(&word(status, "/chain/problem")).is_some() { return State::Failed; }
    if is(args, "/tor_off") || word(status, "/connection/way") == "direct" { return State::Ready; }
    match tor { State::Failed | State::Off => State::Unknown, other => other }
}

fn mail(args: &Value) -> State {
    let Some(mail) = args.pointer("/services/mail").filter(|mail| mail.is_object()) else { return State::Unknown };
    if is(args, "/status/connection/glaux_paused") { return State::Paused; }
    if !is(mail, "/enabled") { return State::Off; }
    if !word(mail, "/problem").is_empty() { return State::Failed; }
    let i2p = word(mail, "/i2p_state");
    if i2p == "ready" || (word(mail, "/route") != "i2p" && word(mail, "/punch") == "ready") { return State::Ready; }
    if matches!(i2p.as_str(), "unavailable" | "error" | "key_error") { State::Failed } else { State::Checking }
}

fn relays(args: &Value) -> State {
    let status = args.get("status").unwrap_or(&Value::Null);
    if !status.is_object() || word(status, "/connection/way") == "pending" { return State::Unknown; }
    if is(args, "/nostr_off") || !is(status, "/transport/configured") { return State::Off; }
    match word(status, "/transport/phase").as_str() {
        "ready" => if word(status, "/transport/problem").is_empty() { State::Ready } else { State::Failed },
        "starting" | "none" => State::Checking,
        "" => State::Unknown,
        _ => State::Failed,
    }
}

/// The board or the exchange, by its own status. Nothing: this copy has none.
fn market(args: &Value, name: &str) -> Option<State> {
    let said = args.get("services")?.get(name).filter(|said| said.is_object())?;
    if said.get("available").and_then(Value::as_bool) == Some(false) { return None; }
    if !is(said, "/enabled") { return Some(State::Off); }
    Some(match word(said, "/phase").as_str() {
        // a relay of the board was asked and has not answered yet
        "ready" if said.get("feed_read").and_then(Value::as_bool) == Some(false) => State::Checking,
        "ready" => State::Ready,
        "starting" => State::Checking,
        "unavailable" | "down" | "failed" => State::Failed,
        _ => State::Unknown,
    })
}

/// Where a line of the history stands, by the code of its state.
fn standing(row: &Value) -> Option<Standing> {
    if matches!(row.get("kind").and_then(Value::as_str), Some("past" | "elsewhere")) { return None; }
    Some(match row.get("state").and_then(Value::as_str)? {
        "in_block" | "proved_at_least" | "found_by" | "proved" | "settled" | "gaining" | "received" | "preliminary" => Standing::InBlock,
        "cancelled" | "abandoned" | "key_reused" => Standing::Over,
        "reading_history" | "awaits_chain" | "catching_up" | "rechecking" => Standing::Unclear,
        "prepared" | "awaits_owner" | "awaits_wallet" | "in_network" | "signed" | "with_issuer" | "not_in_block" | "auto_waiting" | "auto_expired" => Standing::Waiting,
        // one that was signed away or cut short: the owner is asked to look
        _ => Standing::Review,
    })
}

fn seen(state: State) -> Seen {
    match state {
        State::Unknown => Seen::Unseen, State::Off | State::Paused => Seen::Off, State::Checking => Seen::Checking, State::Ready => Seen::Up, State::Failed => Seen::Down,
    }
}

impl Memory {
    /// Seconds of this opening, by a clock that does not jump (`clock`, milliseconds).
    fn since(&mut self, args: &Value) -> Result<u64, &'static str> {
        let clock = count(args, "/clock").ok_or("bad_call")? / 1000;
        Ok(clock.saturating_sub(*self.began.get_or_insert(clock)))
    }

    fn look(&mut self, args: &Value, testnet: bool) -> Answer {
        let now = self.since(args)?;
        let unix = count(args, "/now").ok_or("bad_call")?;
        let (process, address) = tor(args);
        let (mail, relays) = (mail(args), relays(args));
        let (board, exchange) = (market(args, "board"), market(args, "exchange"));
        // the whole list, those the owner has hidden too: a hidden payment has not vanished
        if let Some(history) = args.get("history").filter(|history| history.is_object()) {
            let view = crate::view::history(&json!({ "history": history, "now": unix, "catching_up": is(args, "/catching_up") }))?;
            let rows: Vec<(String, Standing, bool)> = list(&view, "rows").iter()
                .filter_map(|row| Some((row.get("id")?.as_str()?.to_owned(), standing(row)?, is(row, "/incoming")))).collect();
            self.payments.look(unix, count(&view, "/tip"), rows.iter().map(|(id, at, _)| (id.clone(), *at)));
            // paying again is a danger only where the owner has paid: those come first
            let gone: Vec<&str> = self.payments.lost().collect();
            let mut lost = Vec::new();
            for incoming in [false, true] {
                lost.extend(rows.iter().filter(|(id, _, came)| *came == incoming && gone.contains(&id.as_str())).map(|(id, _, came)| json!({ "id": id, "incoming": came })));
            }
            self.lost = lost;
        }
        let returned = self.lost.iter().any(|row| !is(row, "/incoming"));
        let facts = Facts { returned, chain: chain(args), address, words_first: is(args, "/words_due"), publish: publish(args, process), mail, relays };
        let peers = args.pointer("/checkpoint/peer_discovery");
        let nodes = match peers.and_then(|peers| count(peers, "/connected")) {
            Some(n) if n > 0 => Seen::Up,
            Some(_) if facts.chain == Chain::NoNodes => Seen::Down,
            Some(_) => Seen::Checking,
            None => Seen::Unseen,
        };
        for (track, state) in self.tracks.iter_mut().zip([nodes, seen(process), seen(mail), seen(relays), seen(board.unwrap_or(State::Unknown)), seen(exchange.unwrap_or(State::Unknown))]) { track.look(now, state); }
        let touched = match self.payments.touched(&self.changes) {
            Touched::Lost => "lost",
            _ if facts.chain != Chain::Ready => "checking",
            Touched::No => "no", Touched::Checking => "checking", Touched::Unknown => "unknown",
        };
        let said = center::verdict(&facts);
        let standing = fly_ui_rules::chain::Standing::read(args.get("chain").unwrap_or(&Value::Null));
        self.seen = json!({
            "headline": match said.headline {
                Headline::Returned => "returned", Headline::NoNodes => "no_nodes", Headline::Behind(_) => "behind", Headline::Checking => "checking",
                Headline::NoPublishing => "no_publishing", Headline::ByHand => "by_hand", Headline::NoAddress => "no_address", Headline::NoContacts => "no_contacts",
                Headline::Ready => "ready", Headline::CanPay => "can_pay", Headline::Unknown => "unknown",
            },
            "left": if let Headline::Behind(left) = said.headline { Some(left) } else { None },
            "action": match said.action {
                Action::Payment => "payment", Action::Nodes => "nodes", Action::Chain => "chain", Action::Tor => "tor", Action::Delivery => "delivery",
                Action::Words => "words", Action::Check => "check",
            },
            "tone": match said.tone { Tone::Good => "good", Tone::Quiet => "quiet", Tone::Trouble => "trouble" },
            "grin": match facts.chain { Chain::Ready => "ready", Chain::NoNodes => "failed", Chain::Unknown => "unknown", _ => "checking" },
            "tor": code(process), "address": code(address), "publish": code(facts.publish), "mail": code(mail), "relays": code(relays),
            "board": board.map(code), "exchange": exchange.map(code), "mail_route": word(args, "/services/mail/route"),
            "contacts": code(center::contacts(mail, relays)), "words_first": facts.words_first,
            "checked": standing.selected, "wallet": standing.wallet, "nodes": peers.and_then(|peers| count(peers, "/connected")),
            "touched": touched, "lost": self.lost, "testnet": testnet,
        });
        Ok(self.seen.clone())
    }

    /// One answer about the nodes gives their heights, the changes of branch, the
    /// pace of the blocks and the countries. What an older chain process does not
    /// say is null, and that is not a zero.
    fn nodes(&mut self, args: &Value) -> Value {
        let data = args.get("data").unwrap_or(&Value::Null);
        let rows = peers::sorted(list(data, "rows"), 0);
        let (heights, silent) = center::heights(rows.iter().map(|peer| peer.height));
        let switches = data.pointer("/watch/switches").filter(|switches| count(switches, "/total").is_some());
        let changes: Vec<(Change, Value)> = switches.map(|switches| list(switches, "last")).unwrap_or_default().iter().filter_map(|row| {
            let (shared, removed, added, at) = (count(row, "/shared")?, count(row, "/removed")?, count(row, "/added")?, count(row, "/seen")?);
            let (old, new) = (shared.checked_add(removed)?, shared.checked_add(added)?);
            Some((Change { seen: at, old, new }, json!({ "at": at, "shared": shared, "removed": removed, "added": added, "before": old, "after": new })))
        }).collect();
        self.changes = changes.iter().map(|(change, _)| *change).collect();
        let pace = data.pointer("/watch/pace").filter(|pace| !list(pace, "spans").is_empty());
        self.nodes = json!({
            "median": center::median(rows.iter().filter_map(|peer| peer.delay)),
            "heights": heights.into_iter().map(|(height, nodes)| json!([height, nodes])).collect::<Vec<_>>(), "silent": silent,
            "forks": switches.map(|switches| json!({
                "total": count(switches, "/total"), "deepest": count(switches, "/deepest").unwrap_or(0), "since": count(switches, "/since"),
                "last": changes.into_iter().map(|(_, row)| row).collect::<Vec<_>>(),
            })),
            "pace": pace.map(|pace| {
                // the time in a header is the miner's word: it may even go back
                let spans: Vec<u64> = list(pace, "spans").iter().map(|span| span.as_i64().and_then(|span| u64::try_from(span).ok()).unwrap_or(0)).collect();
                json!({ "longest": spans.iter().max(), "usual": center::median(spans.iter().copied()), "spans": spans,
                    "from": count(pace, "/from"), "to": count(pace, "/to"), "time": count(pace, "/time"), "difficulty": count(pace, "/difficulty") })
            }),
            "places": places(data.get("countries"), args.get("language").and_then(Value::as_str).unwrap_or("en")),
        });
        self.nodes.clone()
    }

    fn quality(&mut self, args: &Value) -> Answer {
        let now = self.since(args)?;
        let period = match count(args, "/period") { Some(seconds) if seconds > 0 => seconds, _ => now.max(1) };
        Ok(json!({ "period": period, "rows": SERVICES.iter().zip(&self.tracks).map(|(name, track)| {
            let told = track.told(now, period);
            json!({ "name": name, "breaks": told.breaks, "down": told.down, "broken": told.broken, "cut": told.cut, "ago": told.since_up,
                "cells": track.columns(now, period, COLUMNS).into_iter().map(|cell| match cell {
                    Seen::Unseen => "unseen", Seen::Off => "off", Seen::Checking => "checking", Seen::Up => "up", Seen::Down => "down" }).collect::<Vec<_>>() })
        }).collect::<Vec<_>>() }))
    }

    /// Written field by field: nothing the host or a service said in its own words
    /// gets here, so there is nothing to search for secrets afterwards.
    fn report(&mut self, args: &Value) -> Answer {
        use std::fmt::Write as _;
        let now = self.since(args)?;
        let (looked, nodes) = (&self.seen, &self.nodes);
        let number = |value: &Value, path: &str| count(value, path).map_or_else(|| "no data".to_owned(), |n| n.to_string());
        let at = |value: &Value, path: &str| count(value, path).map_or_else(|| "no data".to_owned(), time);
        let state = |key: &str| match looked.get(key).and_then(Value::as_str) {
            Some("off") => "off", Some("paused") => "held by the profile", Some("checking") => "checking", Some("ready") => "ready", Some("failed") => "unavailable", _ => "no data",
        };
        let version: String = args.get("version").and_then(Value::as_str).unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')).take(20).collect();
        let mut out = format!("GrinSight {version}\n{}\nNetwork: {}\n", at(args, "/now"), if is(looked, "/testnet") { "Testnet" } else { "Mainnet" });
        let _ = writeln!(out, "\nChain\nheaders checked: {}\nhistory checked: {}\ntime of the last block: {}\nnodes connected: {}\nmedian response, ms: {}",
            number(looked, "/checked"), number(looked, "/wallet"), at(nodes, "/pace/time"), number(looked, "/nodes"), number(nodes, "/median"));
        if let Some(places) = nodes.get("places").filter(|places| places.is_object()) {
            let _ = writeln!(out, "countries of nodes: {}, inside Tor: {}, not known: {}", list(places, "rows").len(), number(places, "/onion"), number(places, "/other"));
        }
        for group in list(nodes, "heights") { let _ = writeln!(out, "nodes at {}: {}", number(group, "/0"), number(group, "/1")); }
        if let Some(forks) = nodes.get("forks").filter(|forks| forks.is_object()) {
            let _ = writeln!(out, "changes of branch since {}: {}, deepest {}", at(forks, "/since"), number(forks, "/total"), number(forks, "/deepest"));
            for fork in list(forks, "last") {
                let _ = writeln!(out, "{}  shared {}  off {}  on {}", at(fork, "/at"), number(fork, "/shared"), number(fork, "/removed"), number(fork, "/added"));
            }
        } else { out.push_str("changes of branch: no data\n"); }
        let _ = writeln!(out, "\nServices\nGlauxMail: {}\nNostr: {}\npublishing: {}", state("mail"), state("relays"), state("publish"));
        let _ = writeln!(out, "\nQuality over {}", lasted(now));
        for (name, track) in SERVICES.iter().zip(&self.tracks) {
            let told = track.told(now, now.max(1));
            let _ = writeln!(out, "{name}: breaks {}, without connection {}, last answer {}", told.breaks, lasted(told.down),
                told.since_up.map_or_else(|| "never".into(), |ago| format!("{} ago", lasted(ago))));
        }
        Ok(json!(out))
    }
}

/// How many nodes in which country, and its place on the drawing as a part of it.
fn places(told: Option<&Value>, language: &str) -> Value {
    let Some(told) = told.filter(|told| told.get("nodes").is_some_and(Value::is_object)) else { return Value::Null };
    let (width, height, _) = countries::land();
    let nothing = Map::new();
    let mut unnamed = 0u64;
    let mut rows: Vec<(u64, &str, f32, f32)> = told.get("nodes").and_then(Value::as_object).unwrap_or(&nothing).iter().filter_map(|(code, nodes)| {
        let nodes = nodes.as_u64()?;
        let Some((x, y, name)) = countries::country(code, language) else { unnamed = unnamed.saturating_add(nodes); return None };
        Some((nodes, name, x / width, y / height))
    }).collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    let dated: String = word(told, "/dated").chars().filter(|c| c.is_ascii_digit() || *c == '-').take(10).collect();
    json!({
        "rows": rows.into_iter().map(|(nodes, name, x, y)| json!({ "name": name, "nodes": nodes, "x": x, "y": y })).collect::<Vec<_>>(),
        "onion": count(told, "/onion").unwrap_or(0), "dated": dated,
        "other": count(told, "/local").unwrap_or(0).saturating_add(count(told, "/unknown").unwrap_or(0)).saturating_add(unnamed),
    })
}

fn lasted(seconds: u64) -> String {
    if seconds >= 3600 { format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60) } else { format!("{}:{:02}", seconds / 60, seconds % 60) }
}

/// A time for a report: the day by the count of days since 1970.
fn time(unix: u64) -> String {
    let (mut year, mut days) = (1970u64, unix / 86_400);
    let leap = |year: u64| year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    loop {
        let long = if leap(year) { 366 } else { 365 };
        if days < long || year >= 9999 { break; }
        days = days.saturating_sub(long);
        year = year.saturating_add(1);
    }
    let mut month = 1u64;
    for long in [31, if leap(year) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30] {
        if days < long { break; }
        days = days.saturating_sub(long);
        month = month.saturating_add(1);
    }
    format!("{year:04}-{month:02}-{:02} {:02}:{:02}:{:02} UTC", days.saturating_add(1), unix / 3600 % 24, unix / 60 % 60, unix % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(clock: u64, more: Value) -> Value {
        let mut args = json!({
            "clock": clock * 1000, "now": 1_800_000_000 + clock, "calm": true, "tor_off": false, "nostr_off": false,
            "status": { "connection": { "way": "tor" }, "chain": { "configured": true, "phase": "ready" }, "transport": { "configured": true, "phase": "ready" },
                "onion": { "configured": true }, "words_due": false },
            "chain": { "state": "at_tip", "tip_height": 100, "selected_height": 100, "confirmed_time": 1 }, "onion": { "phase": "listening" },
            "checkpoint": { "peer_discovery": { "connected": 8, "pending": 0, "known": 20 } },
            "services": { "mail": { "enabled": true, "route": "i2p", "i2p_state": "ready" } },
        });
        if let (Some(args), Some(more)) = (args.as_object_mut(), more.as_object()) { args.extend(more.clone()); }
        args
    }

    fn told(more: Value) -> [String; 3] {
        let seen = Memory::default().look(&args(1, more), false).unwrap_or_default();
        ["/headline", "/action", "/tone"].map(|path| word(&seen, path))
    }

    #[test]
    fn the_first_line_is_the_one_of_the_shared_table() {
        assert_eq!(told(json!({})), ["ready", "check", "good"]);
        assert_eq!(told(json!({ "calm": false, "chain": { "state": "behind", "tip_height": 82, "selected_height": 100, "confirmed_time": 1 } })), ["behind", "chain", "quiet"]);
        assert_eq!(told(json!({ "onion": { "phase": "failed" } })), ["no_address", "tor", "trouble"]);
        let status = json!({ "connection": { "way": "direct" }, "chain": { "configured": true }, "transport": { "configured": true, "phase": "ready" }, "onion": { "configured": true } });
        assert_eq!(told(json!({ "status": status })), ["can_pay", "check", "good"], "without Tor is no trouble");
        let alone = json!({ "peer_discovery": { "connected": 0, "pending": 0, "known": 3, "last_failure": "timeout" } });
        assert_eq!(told(json!({ "checkpoint": alone })), ["no_nodes", "nodes", "trouble"]);
        assert_eq!(told(json!({ "status": null })), ["unknown", "check", "quiet"], "a wallet that did not answer");
    }

    #[test]
    fn mail_is_ready_only_when_its_way_is() {
        let of = |mail: Value| code(mail_of(mail));
        fn mail_of(said: Value) -> State { mail(&json!({ "services": { "mail": said } })) }
        assert_eq!(of(Value::Null), "unknown");
        assert_eq!(of(json!({ "enabled": false })), "off");
        assert_eq!(of(json!({ "enabled": true, "route": "i2p", "i2p_state": "starting", "punch": "ready" })), "checking");
        assert_eq!(of(json!({ "enabled": true, "route": "auto", "i2p_state": "starting", "punch": "ready" })), "ready");
        assert_eq!(of(json!({ "enabled": true, "route": "i2p", "i2p_state": "unavailable" })), "failed");
        assert_eq!(code(mail(&json!({ "services": { "mail": { "enabled": true } }, "status": { "connection": { "glaux_paused": true } } }))), "paused");
    }

    #[test]
    fn the_board_and_the_exchange_are_said_by_their_own_status() {
        let of = |said: Value| market(&json!({ "services": { "board": said } }), "board").map(code);
        assert_eq!(of(Value::Null), None);
        assert_eq!(of(json!({ "available": false, "enabled": true })), None);
        assert_eq!(of(json!({ "available": true, "enabled": false, "phase": "off" })), Some("off"));
        assert_eq!(of(json!({ "available": true, "enabled": true, "phase": "ready", "feed_read": false })), Some("checking"));
        assert_eq!(of(json!({ "available": true, "enabled": true, "phase": "ready", "feed_read": true })), Some("ready"));
        assert_eq!(of(json!({ "available": true, "enabled": true, "phase": "unavailable" })), Some("failed"));
        assert_eq!(of(json!({ "available": true, "enabled": true, "phase": "consent" })), Some("unknown"));
    }

    #[test]
    fn a_payment_whose_block_left_is_named_first() {
        let history = |height: Value, state: &str| json!({ "history": { "tip_height": 100, "k_conf": 10, "at_tip": true, "incoming": [], "found": [], "sends": [
            { "op": "a", "state": state, "amount": "1000000000", "fee": "0", "signed": true, "kernel_height": height, "slate_id": "1", "broadcast_accepted": true }] } });
        let mut memory = Memory::default();
        let mut look = |clock: u64, more: Value| memory.look(&args(clock, more), false).unwrap_or_default();
        let fine = look(1, history(json!(90), "confirmed"));
        assert_eq!((word(&fine, "/headline").as_str(), word(&fine, "/touched").as_str()), ("ready", "no"));
        let gone = look(4, history(Value::Null, "finalized"));
        assert_eq!((word(&gone, "/headline").as_str(), word(&gone, "/action").as_str(), word(&gone, "/touched").as_str()), ("returned", "payment", "lost"));
        assert_eq!(gone["lost"], json!([{ "id": "s:a", "incoming": false }]));
        // a look without the history takes nothing back
        let blind = look(7, json!({}));
        assert_eq!((word(&blind, "/headline").as_str(), word(&blind, "/touched").as_str()), ("returned", "lost"));
        assert_eq!(word(&look(10, history(json!(99), "confirmed")), "/headline"), "ready");
    }

    #[test]
    fn what_was_not_said_is_not_a_zero() {
        let mut memory = Memory::default();
        let old = memory.nodes(&json!({ "data": { "rows": [{ "address": "#1", "height": 7, "delay_ms": 90 }] } }));
        assert_eq!((&old["forks"], &old["pace"], &old["places"]), (&Value::Null, &Value::Null, &Value::Null));
        assert_eq!(old["heights"], json!([[7, 1]]));
        let new = memory.nodes(&json!({ "language": "ru", "data": { "rows": [], "countries": { "nodes": { "DE": 3, "ZZ": 2 }, "onion": 1, "local": 1, "unknown": 0, "dated": "2026-12-02" },
            "watch": { "switches": { "total": 1, "deepest": 2, "since": 5, "last": [{ "number": 1, "seen": 9, "shared": 50, "removed": 2, "added": 3 }] },
                "pace": { "spans": [60, -5, 120], "from": 1, "to": 3, "time": 7, "difficulty": 9 } } } }));
        assert_eq!((&new["forks"]["last"][0]["before"], &new["forks"]["last"][0]["after"]), (&json!(52), &json!(53)));
        assert_eq!((&new["pace"]["spans"], &new["pace"]["usual"], &new["pace"]["longest"]), (&json!([60, 0, 120]), &json!(60), &json!(120)));
        assert_eq!((&new["places"]["rows"][0]["nodes"], &new["places"]["other"], new["places"]["rows"].as_array().map(Vec::len)), (&json!(3), &json!(3), Some(1)));
    }

    #[test]
    fn the_report_holds_no_words_of_others() {
        let mut memory = Memory::default();
        let _ = memory.look(&args(1, json!({ "onion": { "phase": "failed", "reason": "grin1secret" } })), true);
        let _ = memory.look(&args(4, json!({})), true);
        let report = memory.report(&json!({ "clock": 9000, "now": 1_798_848_000, "version": "0.7.0 \n" })).unwrap_or_default();
        let report = report.as_str().unwrap_or_default();
        assert!(report.starts_with("GrinSight 0.7.0\n2027-01-02 00:00:00 UTC\nNetwork: Testnet\n"), "{report}");
        assert!(report.contains("Tor: breaks 0") && report.contains("GlauxMail: ready") && !report.contains("grin1"), "{report}");
        let quality = memory.quality(&json!({ "clock": 9000, "period": 0 })).unwrap_or_default();
        assert_eq!((quality["rows"].as_array().map(Vec::len), quality["rows"][0]["cells"].as_array().map(Vec::len)), (Some(6), Some(COLUMNS)));
        assert_eq!((time(0), time(951_782_400)), ("1970-01-01 00:00:00 UTC".into(), "2000-02-29 00:00:00 UTC".into()));
    }
}
