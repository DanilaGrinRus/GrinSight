//! What is wrong, what was, and the errors of this session. A trouble has a
//! history, so this is the one part of the library that remembers: between
//! `trouble.reset` at the opening of a wallet and the next one. Nothing of it
//! is written anywhere.

use crate::calls::{list, text, Answer};
use fly_safe_display::foreign_line;
use fly_ui_rules::errors::Log;
use fly_ui_rules::trouble::{restart_offered, troubles, Helper, Journal, Kind, Signs, Trouble, Watch};
use serde_json::{json, Value};
use std::sync::Mutex;

/// The most lines of the history of the connections.
const MOVES: usize = 120;

/// A part of the connection that changed its state.
struct Move { at: u64, part: &'static str, tone: &'static str, detail: String }

#[derive(Default)]
struct Memory { journal: Journal, watch: Watch, log: Log, moves: Vec<Move> }

static MEMORY: Mutex<Option<Memory>> = Mutex::new(None);

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    let mut held = MEMORY.lock().map_err(|_| "internal")?;
    if name == "reset" {
        *held = None;
        return Ok(Value::Null);
    }
    held.get_or_insert_with(Memory::default).answer(name, args)
}

fn is(value: &Value, path: &str) -> bool { value.pointer(path).and_then(Value::as_bool) == Some(true) }
fn count(value: &Value, path: &str) -> Option<u64> { value.pointer(path).and_then(Value::as_u64) }
fn clean(value: Option<&Value>, most: usize) -> String { value.and_then(Value::as_str).map(|said| foreign_line(said, most).text).unwrap_or_default() }

fn helper(part: Option<&Value>, words: usize) -> Helper {
    let Some(part) = part else { return Helper::default() };
    Helper {
        configured: is(part, "/configured"), phase: clean(part.get("phase"), 160), error: clean(part.get("error"), 160), problem: clean(part.get("problem"), words),
        starts: count(part, "/starts").unwrap_or(0), failures: count(part, "/failures").unwrap_or(0),
    }
}

/// The answers of one look, as the Slint window reads them in `live/view.rs`.
fn signs(args: &Value) -> Signs {
    let nothing = Value::Null;
    let of = |key: &str| args.get(key).unwrap_or(&nothing);
    let (status, info, chain, point, search) = (of("status"), of("info"), of("chain"), of("checkpoint"), of("search"));
    let onion = of("onion");
    let mut tor = helper(Some(onion), 160);
    tor.configured = is(status, "/onion/configured");
    let route_direct = status.pointer("/connection/way").and_then(Value::as_str) == Some("direct");
    let standing = fly_ui_rules::chain::Standing::read(chain);
    const STEPS: [&str; 6] = ["peer", "headers", "state", "blocks", "quorum", "wallet"];
    Signs {
        answered: status.is_object(), history_read: args.get("history_read").and_then(Value::as_bool), contacts_read: args.get("contacts_read").and_then(Value::as_bool),
        anchor_failed: match (point.pointer("/gpu_point/state").and_then(Value::as_str), point.pointer("/gpu_point/error_kind")) {
            (Some("error"), Some(kind)) if kind.as_str() == Some("storage") => Some(true),
            (Some("current" | "advancing" | "rebasing" | "catching_up" | "awaiting_overlap" | "checking"), Some(Value::Null)) => Some(false),
            _ => None,
        },
        archive_failed: point.get("archive_storage_error").and_then(Value::as_bool),
        chain: helper(status.get("chain"), 700), transport: helper(status.get("transport"), 160), transport_notice: clean(status.pointer("/transport/notice"), 160),
        onion: tor,
        onion_failed: list(onion, "sends").iter().filter(|send| send.get("state").and_then(Value::as_str) == Some("failed")).map(|send| clean(send.get("reason"), 200)).collect(),
        auto_receive_error: clean(info.get("auto_receive_error"), 160),
        wallet_info_answered: matches!(info.get("auto_receive_error"), Some(Value::Null | Value::String(_))),
        branch_budget_exceeded: is(info, "/branch_budget_exceeded"), keys_used_elsewhere: is(info, "/keys_used_elsewhere"), coin_returned: is(info, "/coin_returned"), storage_stopped: is(info, "/storage_stopped"),
        copy_stopped: is(status, "/copy_stopped"),
        tor_off: is(args, "/tor_off") || route_direct, nostr_off: is(args, "/nostr_off"), legacy_bridges_unreadable: false,
        no_space: space(point).is_some(), verified: count(point, "/genesis_progress/verified"),
        status_answered: standing.state.is_some(), wallet_height: standing.wallet, selected_height: standing.selected, state: standing.state,
        steps: STEPS.map(|step| point.get("sync_phases")?.get(step)?.get("elapsed_ms")?.as_u64()),
        search: search.get("state").and_then(Value::as_str).map(|state| (state.to_owned(), count(search, "/next"), count(search, "/pieces").unwrap_or(0))),
        peers: point.get("peer_discovery").and_then(|peers| Some((peers.get("connected")?.as_u64()?, peers.get("tor")?.as_bool()?))),
        clock_wrong: is(point, "/peer_discovery/clock_wrong"),
        stricter_ended: is(point, "/stricter_check_ended"),
    }
}

/// How much free space the check needs and how much there is, in bytes.
fn space(point: &Value) -> Option<(u64, u64)> {
    let (required, available) = (count(point, "/bootstrap_space/required")?, count(point, "/bootstrap_space/available")?);
    (available < required).then_some((required, available))
}

/// Bytes as GB with two places: the need rounded up, what is there rounded down.
fn gigabytes(hundredths: u64) -> String { format!("{}.{:02}", hundredths.checked_div(100).unwrap_or(0), hundredths.checked_rem(100).unwrap_or(0)) }

impl Memory {
    fn answer(&mut self, name: &str, args: &Value) -> Answer {
        let now = count(args, "/now").ok_or("bad_call");
        match name {
            "look" => Ok(self.look(now?, args)),
            // what came of a payment or a message that was asked for
            "command" => {
                let kind = match text(args, "kind")? { "payment" => Kind::PaymentCommand, "message" => Kind::MessageSend, _ => return Err("bad_call") };
                self.journal.operation(now?, kind, is(args, "/failed"));
                Ok(Value::Null)
            }
            "note" => Ok(json!(self.log.note(now?, text(args, "source")?, text(args, "text")?))),
            "log" => Ok(Value::Array(self.log.newest().map(|line| json!({ "source": line.source, "text": line.text, "first": line.first, "last": line.last, "count": line.count })).collect())),
            _ => Err("unknown_call"),
        }
    }

    fn look(&mut self, now: u64, args: &Value) -> Value {
        let signs = signs(args);
        let offline = is(args, "/offline");
        let mut current = troubles(&signs);
        // since when, as its detail: the words of one stall do not change while it lasts
        current.extend(self.watch.observe(now, &signs, offline).into_iter().map(|stall| Trouble { kind: stall.kind, detail: stall.since.to_string() }));
        if offline { current.push(Trouble { kind: Kind::OfflineConnection, detail: String::new() }); }
        if is(args, "/fallback") { current.push(Trouble { kind: Kind::RelayProbeFallback, detail: String::new() }); }
        self.journal.note_observed(now, &current, &signs);
        self.watch_moves(now, &signs, args.pointer("/checkpoint/peer_discovery"), args.get("services").unwrap_or(&Value::Null));
        let named = |trouble: &Trouble| {
            let since = matches!(trouble.kind, Kind::NoPeers | Kind::AddressQuiet | Kind::SyncStalled).then(|| trouble.detail.parse::<u64>().ok()).flatten();
            json!({ "kind": trouble.kind.code(), "detail": if since.is_some() { "" } else { trouble.detail.as_str() }, "since": since })
        };
        let entries: Vec<Value> = self.journal.recent().map(|entry| {
            let mut row = named(&entry.trouble);
            if let Some(fields) = row.as_object_mut() {
                fields.insert("at".into(), json!(entry.at));
                fields.insert("open".into(), json!(entry.open));
                fields.insert("needs_owner".into(), json!(entry.told));
                fields.insert("mending".into(), json!(entry.mending()));
                fields.insert("restart".into(), json!(entry.open && restart_offered(entry.trouble.kind)));
            }
            row
        }).collect();
        let free = args.get("checkpoint").and_then(space);
        json!({
            "active": self.journal.active_count(), "headline": self.journal.headline().map(Kind::code), "entries": entries,
            "fresh": self.journal.take_fresh().iter().map(named).collect::<Vec<_>>(), "services": self.journal.services,
            "report": self.journal.report().iter().map(|row| json!({ "kind": row.kind.code(), "first": row.first_at, "last": row.last_at, "resolved": row.resolved_at, "episodes": row.episodes,
                "command": row.kind.is_command() })).collect::<Vec<_>>(),
            "space": free.map(|(required, available)| json!([gigabytes(required.div_ceil(10_000_000)), gigabytes(available.checked_div(10_000_000).unwrap_or(0))])),
            "moves": self.moves.iter().rev().map(|step| json!({ "at": step.at, "part": step.part, "tone": step.tone, "detail": step.detail })).collect::<Vec<_>>(),
        })
    }

    /// One line for each change of a part, the last state of which is compared
    /// even when another part changed in between.
    fn watch_moves(&mut self, now: u64, signs: &Signs, peers: Option<&Value>, services: &Value) {
        if !signs.answered { return; }
        let process = |part: &Helper| match part.phase.as_str() {
            _ if !part.configured => "off",
            "ready" if part.problem.is_empty() => "ready",
            "starting" => "working",
            "" | "none" => "",
            _ => "trouble",
        };
        let mut chain = signs.chain.clone();
        chain.problem.clear(); // a working chain process describes its whole state there
        let tor = match signs.onion.phase.as_str() {
            _ if signs.tor_off || !signs.onion.configured => "off",
            "listening" => "ready",
            "up" | "starting" => "working",
            "failed" => "trouble",
            _ => "",
        };
        let route = |part: &str| peers.filter(|_| part == "nodes").map(|peers| {
            format!("{}/{} · {}", count(peers, "/connected").unwrap_or(0), count(peers, "/known").unwrap_or(0), if is(peers, "/tor") { "Tor" } else { "IP" })
        }).unwrap_or_default();
        let nodes = match signs.peers { Some((0, _)) => "working", Some(_) => "ready", None => "" };
        for (part, tone) in [("chain", process(&chain)), ("messages", if signs.nostr_off { "off" } else { process(&signs.transport) }), ("address", tor), ("nodes", nodes),
            ("board", service(services.get("board"))), ("exchange", service(services.get("exchange"))), ("mail", mail(services.get("mail")))] {
            if tone.is_empty() || self.moves.iter().rev().find(|step| step.part == part).is_some_and(|step| step.tone == tone) { continue; }
            self.moves.push(Move { at: now, part, tone, detail: route(part) });
            if self.moves.len() > MOVES { self.moves.remove(0); }
        }
    }
}

/// The board or the exchange, by its own status; empty while it is not known.
fn service(status: Option<&Value>) -> &'static str {
    let Some(status) = status.filter(|status| status.is_object() && is(status, "/available")) else { return "" };
    if !is(status, "/enabled") { return "off"; }
    match status.get("phase").and_then(Value::as_str).unwrap_or_default() {
        "ready" => "ready",
        "starting" | "consent" => "working",
        "" => "",
        _ => "trouble",
    }
}

fn mail(status: Option<&Value>) -> &'static str {
    let Some(status) = status.filter(|status| status.is_object()) else { return "" };
    if !is(status, "/enabled") { return "off"; }
    if status.get("problem").and_then(Value::as_str).is_some_and(|said| !said.is_empty()) { return "trouble"; }
    if status.get("route").and_then(Value::as_str) == Some("i2p") && status.get("i2p_state").and_then(Value::as_str) != Some("ready") { "working" } else { "ready" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(now: u64, more: Value) -> Value {
        let mut args = json!({ "now": now, "status": { "chain": { "configured": true, "phase": "ready", "starts": 1 }, "transport": { "configured": true, "phase": "ready" }, "onion": { "configured": true } },
            "onion": { "phase": "listening" }, "info": { "auto_receive_error": null } });
        if let (Some(args), Some(more)) = (args.as_object_mut(), more.as_object()) { args.extend(more.clone()); }
        args
    }

    #[test]
    fn a_wallet_without_tor_has_no_trouble_with_tor() {
        let mut memory = Memory::default();
        let status = json!({ "connection": { "way": "direct" }, "chain": { "configured": true, "phase": "ready" }, "onion": { "configured": true } });
        let seen = memory.look(10, &args(10, json!({ "status": status, "onion": { "phase": "failed" } })));
        assert_eq!((seen["active"].as_u64(), &seen["headline"], seen["entries"].as_array().map(Vec::len)), (Some(0), &Value::Null, Some(0)));
        assert!(seen["moves"].as_array().is_some_and(|moves| moves.iter().any(|step| step["part"] == "address" && step["tone"] == "off")));
    }

    /// The same steps as `TroubleTests` of the Swift package.
    #[test]
    fn the_owner_hears_of_tor_for_the_address_after_five_minutes() {
        let mut memory = Memory::default();
        let mut look = |now: u64, phase: &str| memory.look(now, &args(now, json!({ "onion": { "phase": phase } })));
        let kinds = |seen: &Value| seen["fresh"].as_array().into_iter().flatten().filter_map(|row| row["kind"].as_str().map(str::to_owned)).collect::<Vec<_>>();
        let first = look(1_000, "failed");
        assert_eq!((&first["headline"], first["active"].as_u64(), &first["entries"][0]["mending"]), (&Value::Null, Some(0), &json!(true)));
        assert_eq!(kinds(&first), ["address_tor"]);
        for now in (1_030..1_300).step_by(30) {
            let still = look(now, "failed");
            assert_eq!((&still["headline"], kinds(&still).len()), (&Value::Null, 0), "{now}");
        }
        let lasting = look(1_300, "failed");
        assert_eq!((lasting["headline"].as_str(), lasting["active"].as_u64(), kinds(&lasting).len()), (Some("address_tor"), Some(1), 0));
        let over = look(1_303, "listening");
        assert_eq!((over["active"].as_u64(), &over["report"][0]["resolved"]), (Some(0), &json!(1_303)));
    }

    #[test]
    fn services_have_a_history_too() {
        let mut memory = Memory::default();
        let with = |phase: &str| args(1, json!({ "services": { "board": { "available": true, "enabled": true, "phase": phase }, "exchange": { "available": true, "enabled": false }, "mail": null } }));
        memory.look(1, &with("starting"));
        memory.look(2, &with("ready"));
        let seen = memory.look(3, &with("ready"));
        let of = |part: &str| seen["moves"].as_array().into_iter().flatten().filter(|step| step["part"] == part).filter_map(|step| step["tone"].as_str()).collect::<Vec<_>>();
        assert_eq!((of("board"), of("exchange"), of("mail")), (vec!["ready", "working"], vec!["off"], vec![]));
    }

    #[test]
    fn a_stall_is_named_with_the_time_it_began() {
        let mut memory = Memory::default();
        let quiet = |now| args(now, json!({ "onion": { "phase": "starting" } }));
        memory.look(1_000, &quiet(1_000));
        let seen = memory.look(1_700, &quiet(1_700));
        assert_eq!((seen["headline"].as_str(), &seen["entries"][0]["since"], &seen["entries"][0]["detail"]), (Some("address_quiet"), &json!(1_000), &json!("")));
        assert_eq!(seen["fresh"].as_array().map(Vec::len), Some(1));
        let seen = memory.look(1_710, &quiet(1_710));
        assert_eq!((seen["fresh"].as_array().map(Vec::len), seen["entries"].as_array().map(Vec::len)), (Some(0), Some(1)), "one wait is one trouble");
        let seen = memory.look(1_720, &args(1_720, json!({})));
        assert_eq!((seen["active"].as_u64(), &seen["entries"][0]["open"], &seen["report"][0]["resolved"]), (Some(0), &json!(false), &json!(1_720)));
    }

    #[test]
    fn missing_space_is_said_with_numbers_that_do_not_flatter() {
        let mut memory = Memory::default();
        let seen = memory.look(1, &args(1, json!({ "checkpoint": { "bootstrap_space": { "required": 10_000_000_001_u64, "available": 9_999_999_999_u64 } } })));
        assert_eq!((seen["headline"].as_str(), &seen["space"]), (Some("disk_space"), &json!(["10.01", "9.99"])));
    }

    #[test]
    fn what_a_helper_says_is_cleaned_and_errors_are_counted() {
        let mut memory = Memory::default();
        let seen = memory.look(1, &args(1, json!({ "status": { "chain": { "configured": true, "phase": "down", "error": "a\u{202e}b\nc" } } })));
        assert!(seen["entries"][0]["detail"].as_str().is_some_and(|said| !said.contains(['\u{202e}', '\n'])));
        assert_eq!(memory.answer("note", &json!({ "now": 1, "source": "Send", "text": "No" })), Ok(json!(true)));
        assert_eq!(memory.answer("note", &json!({ "now": 2, "source": "Send", "text": "No" })), Ok(json!(true)));
        assert_eq!(memory.answer("log", &json!({})).map(|log| log[0]["count"].clone()), Ok(json!(2)));
        assert_eq!(memory.answer("command", &json!({ "now": 3, "kind": "payment", "failed": true })), Ok(Value::Null));
        assert_eq!(memory.look(4, &args(4, json!({})))["headline"], "payment_command", "only another try ends it");
    }
}
