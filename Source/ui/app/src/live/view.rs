//! What the window is drawn from: one read of the host (`View`), the history cache and the
//! test fixtures that stand in for it.

use super::*;

/// What the screens show, gathered off the window's thread.
#[derive(Default)]
pub(super) struct View {
    /// Local read time for display only. Never substitute it for confirmed_time.
    pub(super) local_read_at: Option<u64>,
    pub(super) chat_requests: Option<Value>,
    pub(super) history_loaded: bool,
    pub(super) history_at_tip: Option<bool>,
    /// Where the wallet process keeps the rollback guards, as it says.
    pub(super) guard_dir: String,
    pub(super) storage_shared: Option<bool>,
    pub(super) short_password: Option<bool>,
    pub(super) glaux: Option<glaux::Status>,
    pub(super) testnet: Option<bool>,
    pub(super) balance: Option<(u64, u64, u64, bool)>,
    pub(super) signing_wait: SigningWait,
    pub(super) address: Option<String>,
    pub(super) npub: Option<String>,
    /// What the synchronisation block and the list of troubles are made of.
    pub(super) sync: crate::sync::Facts,
    pub(super) transport_line: String,
    pub(super) transport_ready: bool,
    pub(super) transport_proxy: String,
    pub(super) connection: Option<connection::HostStatus>,
    pub(super) sends: Vec<SendRow>,
    /// Amount, abandoned, status, slate id.
    pub(super) incoming: Vec<IncomingRow>,
    pub(super) received: Vec<ReceivedRow>,
    /// Own money that came with no record of a payment.
    pub(super) found: Vec<FoundRow>,
    /// 0.5.2B-ref: money of these words spent elsewhere: (block, value, outputs).
    pub(super) spent_elsewhere: Vec<(u64, u64, u64)>,
    /// 0.5.9: payments brought in from a transfer file.
    pub(super) past: Vec<PastRow>,
    /// The wallet's unspent outputs (K195), and what is marked "not to be spent".
    pub(super) outputs: Vec<OutRow>,
    /// 0.5.2B-ref: new outputs take the standard keys m/0/0/n now.
    pub(super) standard_ready: bool,
    pub(super) kept: u64,
    /// Confirmations after which an incoming payment is "received", as the wallet goes by.
    pub(super) k_conf: u64,
    /// The wallet's block when the payments were listed.
    pub(super) history_tip: Option<u64>,
    pub(super) contacts: Vec<ContactRec>,
    pub(super) links: contact_routes::Links,
    /// Contacts whose person moved to another identity: their address is not paid.
    pub(super) moved: std::collections::BTreeSet<String>,
    pub(super) reach: HashMap<String, channel_health::Reach>,
    pub(super) contacts_known: bool,
    pub(super) auto_on: Option<bool>,
    /// Payments that arrived at the wallet's address through Tor and wait
    /// for a yes or a no: the name the window gives each, and its text.
    pub(super) onion_asks: Vec<(String, String)>,
    /// 0.6.1: the same payments by their number and sum, for the till.
    pub(super) onion_sums: Vec<(u64, u64)>,
    /// Payouts taken by themselves: whether on, from which sum, and whether they can be taken now.
    pub(super) payouts: Option<(bool, u64, bool)>,
    /// The till accepts payments of its orders by itself: whether on, and whether it can now.
    pub(super) till_auto: Option<(bool, bool)>,
    /// What a block costs the network, by the chain that was checked.
    pub(super) difficulty: Option<u64>,
    /// Payments sent to an address over Tor whose outcome is not a held
    /// reply: the operation, whether it failed, and why.
    pub(super) onion_sends: Vec<(String, bool, String)>,
    pub(super) summaries: Option<Vec<ConversationSummary>>,
    /// 0.5.3 (N3): the group conversations gathered from all conversations
    pub(super) groups: Option<Vec<super::groups::Group>>,
    /// The open conversation: (dir is out, at, text, state).
    pub(super) chat: Option<(String, Vec<Said>)>,
    /// Incoming watermark from the same RPC result as the conversation rows.
    pub(super) chat_received: Option<u64>,
}

#[derive(Clone)]
pub(super) struct ConversationSummary {
    pub(super) preview: Option<(u64, String)>,
    pub(super) key: String,
    pub(super) count: u64,
    pub(super) last_at: u64,
    pub(super) received: Option<u64>,
    pub(super) revision: Option<String>,
}

impl ConversationSummary {
    pub(super) fn read(value: &Value) -> Option<Self> {
        Some(Self {
            key: text(value, "key")?,
            count: value.get("count")?.as_u64()?,
            last_at: value.get("last_at")?.as_u64()?,
            preview: None,
            received: value.get("received_in_session").and_then(Value::as_u64),
            revision: text(value, "revision"),
        })
    }
}

pub(super) fn network_value(name: Option<&str>) -> Option<bool> {
    match name {
        Some("main") => Some(false),
        Some("test") => Some(true),
        _ => None,
    }
}

pub(super) fn view_address(key: Option<[u8; 32]>, testnet: Option<bool>) -> Option<String> {
    Some(address_of_key(&key?, testnet?))
}

/// `known`: the network this session already learned from the host, kept
/// when one status answer is missing (a timeout must not blank or flip the
/// addresses); a status answer that names the network always wins.
pub(super) fn gather(client: &Client, chat: Option<String>, known: Option<bool>, opening: bool,
                     mut receipt: Option<Value>) -> View {
    let mut view = gather_from(chat, known, opening, |method, params| {
        // Login just read this host's storage permissions and configuration.
        // Consume that exact answer once. Retries and full reads ask again.
        if opening && method == "host.status" {
            if let Some(status) = receipt.take() {
                return Ok(status);
            }
        }
        client.call(method, params, QUICK)
    });
    // Ask for the local invitation status even on the first unlocked view.
    // A card opened immediately must offer the same opt-in as one opened later.
    if !opening || view.balance.is_some() {
        view.chat_requests = client.call("host.chat_requests", json!({"action":"status"}), QUICK).ok();
    }
    view
}

pub(super) fn snapshot_read<T>(host_answered: bool, result: &Result<T, CallError>) -> Option<bool> {
    if !host_answered { return None; }
    match result {
        Ok(_) => Some(true),
        Err(CallError::Rpc { name, .. }) if matches!(name.as_str(), "locked" | "busy" | "no_profile") => None,
        Err(_) => Some(false),
    }
}

/// Read a frozen host snapshot completely before displaying any part of it.
pub(super) fn read_history(call: &mut impl FnMut(&str, Value) -> Result<Value, CallError>) -> Result<Value, CallError> {
    let mut full = call("paycore.history", json!({"paged":true}))?;
    if !full.get("sends").is_some_and(Value::is_array) { return Err(CallError::Gone); }
    let mut cursors = std::collections::BTreeSet::new();
    loop {
        let cursor = match full.get("next_cursor") {
            None | Some(Value::Null) => break,
            Some(Value::String(cursor)) if !cursor.is_empty() => cursor.as_str(),
            _ => return Err(CallError::Gone),
        };
        if !cursors.insert(cursor.to_owned()) { return Err(CallError::Gone); }
        let mut next = call("paycore.history", json!({"paged":true,"cursor":cursor}))?;
        for key in ["sends","incoming","found","received_from"] {
            let list = full.get_mut(key).and_then(Value::as_array_mut).ok_or(CallError::Gone)?;
            let more = next.get_mut(key).and_then(Value::as_array_mut).ok_or(CallError::Gone)?;
            list.append(more);
        }
        // only a wallet restored from a transfer file has these
        if let Some(more) = next.get_mut("past").and_then(Value::as_array_mut) {
            full.get_mut("past").and_then(Value::as_array_mut).ok_or(CallError::Gone)?.append(more);
        }
        *full.get_mut("next_cursor").ok_or(CallError::Gone)? = next.get_mut("next_cursor").ok_or(CallError::Gone)?.take();
    }
    Ok(full)
}

#[test]
pub(super) fn a_failed_history_continuation_does_not_look_like_an_empty_snapshot() {
    let partial = json!({"sends":[{"op":"first"}],"incoming":[],"found":[],"received_from":[],"next_cursor":"cursor"});
    let result = read_history(&mut |_, args| {
        if args.get("cursor").is_some() { Err(CallError::Timeout) } else { Ok(partial.clone()) }
    });
    assert!(result.is_err());
    let malformed = json!({"sends":[{"op":"first"}],"next_cursor":5});
    assert!(read_history(&mut |_, _| Ok(malformed.clone())).is_err());
    // a page may lack the past payments altogether; what is there is joined
    let page = |past: Option<&str>, cursor: Value| {
        let mut page = json!({"sends":[],"incoming":[],"found":[],"received_from":[],"next_cursor":cursor});
        if let (Some(op), Some(fields)) = (past, page.as_object_mut()) { fields.insert("past".into(), json!([{"op":op}])); }
        page
    };
    let joined = read_history(&mut |_, args| Ok(if args.get("cursor").is_some() { page(Some("b"), Value::Null) } else { page(Some("a"), json!("cursor")) }));
    assert_eq!(joined.ok().and_then(|h| h.get("past").and_then(Value::as_array).map(Vec::len)), Some(2));
    let none = read_history(&mut |_, args| Ok(if args.get("cursor").is_some() { page(None, Value::Null) } else { page(None, json!("cursor")) }));
    assert!(none.is_ok_and(|h| h.get("past").is_none()));
    let mut cache = None;
    let mut previous = View { history_loaded:true, ..View::default() };
    previous.sends.push(SendRow { op:"first".into(), ..SendRow::default() });
    HistoryCache::update(&mut cache, &mut previous);
    let mut failed = View::default();
    HistoryCache::update(&mut cache, &mut failed);
    assert_eq!(failed.sends.first().map(|s| s.op.as_str()), Some("first"));
    assert_eq!(failed.history_at_tip, Some(false));
    let mut other_session = View::default();
    HistoryCache::update(&mut None, &mut other_session);
    assert!(other_session.sends.is_empty());
}

#[derive(Clone)]
pub(super) struct HistoryCache {
    pub(super) sends: Vec<SendRow>,
    pub(super) incoming: Vec<IncomingRow>,
    pub(super) received: Vec<ReceivedRow>,
    pub(super) found: Vec<FoundRow>,
    pub(super) spent_elsewhere: Vec<(u64, u64, u64)>,
    pub(super) past: Vec<PastRow>,
    pub(super) tip: Option<u64>,
    pub(super) confirmations: u64,
}

impl HistoryCache {
    pub(super) fn update(cache: &mut Option<Self>, view: &mut View) {
        if view.history_loaded {
            *cache = Some(Self { sends: view.sends.clone(), incoming: view.incoming.clone(),
                received: view.received.clone(), found: view.found.clone(), spent_elsewhere: view.spent_elsewhere.clone(), past: view.past.clone(),
                tip: view.history_tip, confirmations: view.k_conf });
        } else if let Some(saved) = cache {
            view.sends.clone_from(&saved.sends);
            view.incoming.clone_from(&saved.incoming);
            view.received.clone_from(&saved.received);
            view.found.clone_from(&saved.found);
            view.spent_elsewhere.clone_from(&saved.spent_elsewhere);
            view.past.clone_from(&saved.past);
            view.history_tip = saved.tip;
            view.history_at_tip = Some(false);
            view.k_conf = saved.confirmations;
        }
        // The cached position is useful, but an old block or expiry is not
        // evidence after a failed read or a conflicting selection.
        if !view.history_loaded || view.history_at_tip != Some(true)
            || view.sync.state.as_deref() != Some("at_tip") || view.sync.selected_height != view.history_tip
        {
            for row in &mut view.received {
                if row.receipt != Receipt::Manual { row.receipt = Receipt::Unknown; }
            }
        }
    }
}

pub(super) fn gather_from(
    chat: Option<String>,
    known: Option<bool>,
    opening: bool,
    mut call: impl FnMut(&str, Value) -> Result<Value, CallError>,
) -> View {
    // named before the first question: a lock during any of them ends this read
    let opening_read = super::groups::opening();
    let mut view = View { testnet: known, ..View::default() };
    view.glaux = call("host.glaux.status", json!({})).ok().and_then(glaux::Status::read);
    view.sync.tor_off = crate::tor_off();
    view.sync.nostr_off = crate::nostr_off();
    if let Ok(info) = call("paycore.info", json!({})) {
        view.sync.wallet_info_answered = matches!(info.get("auto_receive_error"), Some(Value::Null | Value::String(_)));
        view.sync.branch_budget_exceeded = info.get("branch_budget_exceeded").and_then(Value::as_bool).unwrap_or(false);
        view.sync.keys_used_elsewhere = info.get("keys_used_elsewhere").and_then(Value::as_bool).unwrap_or(false);
        view.sync.auto_receive_error = text(&info, "auto_receive_error")
            .map(|reason| foreign_line(&reason, 160).text).unwrap_or_default();
        view.auto_on = match info.get("auto_receive_since") {
            Some(Value::Null) => Some(false),
            Some(value) if value.as_u64().is_some() => Some(true),
            _ => None,
        };
    }
    if let Ok(sum) = call("paycore.messages.summary", json!({})) {
        view.summaries = sum.get("conversations").and_then(Value::as_array)
            .and_then(|rows| rows.iter().map(ConversationSummary::read).collect());
        // Keep the contact order and unread counters on the first paint.
        // Opening an uncached conversation list requires one RPC per chat.
        // read_wallet starts a full refresh as soon as this snapshot is drawn.
        if let Some(summaries) = view.summaries.as_mut().filter(|_| !opening) {
            let choices = sum.get("group_choices").unwrap_or(&Value::Null);
            view.groups = Some(super::groups::gather_from(opening_read, summaries, choices, &mut call));
        }
    }
    if let Some(key) = chat {
        if let Ok(list) = call("paycore.messages.list", json!({ "key": key })) {
            if let Some(list) = apart::MessageList::read(&list) {
                view.chat_received = list.received;
                view.chat = Some((key, list.lines));
            }
        }
    }
    if let Ok(status) = call("host.status", json!({})) {
        view.connection = status.get("connection").and_then(connection::HostStatus::read);
        if let Some(route) = &view.connection {
            view.sync.tor_off = route.direct();
        }
        let part = |name: &str| {
            let p = status.get(name);
            let word = |key: &str| p.and_then(|p| p.get(key)).and_then(Value::as_str).map(|s| foreign_line(s, 160).text).unwrap_or_default();
            crate::sync::Part {
                configured: p.and_then(|p| p.get("configured")).and_then(Value::as_bool).unwrap_or(false),
                phase: word("phase"),
                error: word("error"),
                problem: word("problem"),
                starts: p.and_then(|p| p.get("starts")).and_then(Value::as_u64).unwrap_or(0),
                failures: p.and_then(|p| p.get("failures")).and_then(Value::as_u64).unwrap_or(0),
            }
        };
        view.sync.answered = true;
        view.guard_dir = status.get("guard_dir").and_then(Value::as_str).map(str::to_string).unwrap_or_default();
        view.storage_shared = status.get("profile_storage_shared").and_then(Value::as_bool);
        view.short_password = status.get("short_password").and_then(Value::as_bool);
        view.sync.chain = part("chain");
        // the chain process describes its whole state: room for all of it
        view.sync.chain.problem = status.get("chain").and_then(|c| c.get("problem")).and_then(Value::as_str).map(|s| foreign_line(s, 700).text).unwrap_or_default();
        view.sync.transport = part("transport");
        view.sync.transport_notice = status.pointer("/transport/notice").and_then(Value::as_str).map(|s| foreign_line(s, 160).text).unwrap_or_default();
        view.sync.problem_channel = match status.pointer("/transport/problem_channel").and_then(Value::as_str) {
            Some(role @ ("payments" | "chat")) => role.into(),
            _ => String::new(),
        };
        view.sync.payments_without_tor = status.pointer("/transport/payments_without_tor").and_then(Value::as_bool).unwrap_or(false);
        view.sync.socks_chat = status.pointer("/transport/socks_chat").and_then(Value::as_bool).unwrap_or(false);
        view.sync.direct_chat = status.pointer("/transport/direct_chat").and_then(Value::as_bool).unwrap_or(false);
        if view.sync.socks_chat {
            view.transport_proxy = status.pointer("/transport/route_settings/socks_proxy").and_then(Value::as_str).unwrap_or("").to_owned();
        }
        view.sync.onion.configured = status.get("onion").and_then(|o| o.get("configured")).and_then(Value::as_bool).unwrap_or(false);
        view.testnet = network_value(status.get("network").and_then(Value::as_str)).or(known);
        let transport = status.get("transport");
        let phase = |part: Option<&Value>| part.and_then(|p| p.get("phase")).and_then(Value::as_str).unwrap_or("none").to_string();
        let configured = transport.and_then(|t| t.get("configured")).and_then(Value::as_bool).unwrap_or(false);
        view.transport_line = if !configured {
            tr("Message delivery is not set up — payments go by hand (Slatepack)", "Доставка сообщений не настроена — платежи передаются вручную (Slatepack)").into()
        } else {
            view.transport_ready = phase(transport) == "ready" && !view.sync.payment_hindered()
                && ((!view.sync.direct_chat && !view.sync.socks_chat && !view.sync.tor_off) || !crate::sync::non_tor_payment_route(&view.sync).is_empty());
            match phase(transport).as_str() {
                "ready" if view.sync.socks_chat => "SOCKS5".into(),
                "ready" if view.sync.direct_chat => tr("Direct chat", "Прямой чат").into(),
                "ready" => tr("Messages go over Tor", "Сообщения идут через Tor").into(),
                "starting" => tr("Message delivery is starting", "Связь для сообщений поднимается").into(),
                _ => tr("Message delivery does not work — see the log", "Связь для сообщений не работает — посмотрите журнал").into(),
            }
        };
    }
    if view.sync.onion.configured {
        if let Ok(onion) = call("paycore.onion.status", json!({})) {
            view.sync.onion.phase = text(&onion, "phase").unwrap_or_default();
            // the words are the Tor process's and may quote another wallet
            view.sync.onion.problem = text(&onion, "problem").map(|s| foreign_line(&s, 160).text).unwrap_or_default();
            for send in onion.get("sends").and_then(Value::as_array).into_iter().flatten() {
                let failed = text(send, "state").as_deref() == Some("failed");
                let why = text(send, "reason").map(|s| tor_reason(&foreign_line(&s, 200).text)).unwrap_or_default();
                if failed {
                    view.sync.onion_failed.push(why.clone());
                }
                view.onion_sends.push((text(send, "op").unwrap_or_default(), failed, why));
            }
            view.payouts = onion.get("payouts").map(|told| (
                told.get("on").and_then(Value::as_bool) == Some(true),
                nano(field(told, "min_amount")),
                told.get("ready").and_then(Value::as_bool) == Some(true),
            ));
            view.till_auto = onion.get("payouts").map(|told| (
                told.get("till").and_then(Value::as_bool) == Some(true),
                told.get("ready").and_then(Value::as_bool) == Some(true),
            ));
            for ask in onion.get("asks").and_then(Value::as_array).into_iter().flatten() {
                if let (Some(id), Some(slate)) = (ask.get("id").and_then(Value::as_u64), text(ask, "slate")) {
                    view.onion_asks.push((format!("{TOR_ASK}{id}"), slate));
                    if let Some(sum) = ask.get("amount").and_then(Value::as_str).and_then(|sum| sum.parse().ok()) {
                        view.onion_sums.push((id, sum));
                    }
                }
            }
        }
    }
    if let Ok(a) = call("paycore.address", json!({})) {
        view.address = view_address(a.get("address").and_then(Value::as_str).and_then(hex32), view.testnet);
    }
    if let Ok(id) = call("paycore.identity.get", json!({})) {
        view.npub = text(&id, "npub");
    }
    let mut cursor = None;
    let mut chain_cursor = None;
    if let Ok(c) = call("paycore.wallet.chain_status", json!({})) {
        cursor = c.get("verified_cursor").cloned();
        view.signing_wait = SigningWait::read(&c);
        // The wallet serializes one RPC with its sync rounds. A second
        // balance request can cross a block, a rollback or a reservation.
        view.balance = c.get("balance").and_then(|b| {
            let amount = |name: &str| b.get(name)?.as_str()?.parse::<u64>().ok();
            Some((amount("spendable")?, amount("reserved")?, amount("immature")?, b.get("incomplete")?.as_bool()?))
        });
        view.kept = c.get("balance").and_then(|b| b.get("kept")?.as_str()?.parse::<u64>().ok()).unwrap_or(0);
        view.sync.state = text(&c, "state");
        view.sync.status_answered = view.sync.state.is_some();
        view.sync.confirmed_time = c.get("confirmed_time").and_then(Value::as_u64);
        view.sync.k_conf = c.get("k_conf").and_then(Value::as_u64);
        view.sync.wallet_height = c.get("tip_height").and_then(Value::as_u64);
        view.sync.selected_height = c.get("selected_height").and_then(Value::as_u64)
            .filter(|_| view.sync.confirmed_time.is_some());
        // Incomplete or older replies cannot authorize a positive badge.
        if view.sync.state.as_deref() == Some("at_tip") && (view.sync.selected_height.is_none()
            || view.sync.wallet_height != view.sync.selected_height) {
            view.sync.state = Some("behind".into());
        }
    }
    // read_wallet discards an opening snapshot without a balance and retries it.
    if opening && view.balance.is_none() {
        return view;
    }
    // The chain process answers this one itself, and while it applies its
    // kept blocks at a start it answers nothing. The balance above is the
    // wallet's own record and does not wait for it; the first read of an
    // opening leaves this question out altogether (0.4.9B).
    if !opening {
        if let Ok(status) = call("paycore.chain.checkpoint_control", json!({"request":{"action":"status","peer_addresses":true}})) {
            view.sync.sync_phases = status.get("sync_phases").and_then(crate::sync::phase_summary);
            view.sync.sync_steps = status.get("sync_phases").and_then(crate::sync::phase_steps);
            view.sync.peer_discovery = status.get("peer_discovery").and_then(crate::sync::PeerDiscovery::read);
            view.sync.genesis = crate::sync::GenesisDetails::read(&status);
            view.sync.maturity = crate::sync::MaturityDetails::read(&status);
            view.sync.checkpoint = checkpoint::Summary::read(&status);
            chain_cursor = status.get("verified_cursor").cloned();
            view.difficulty = status.pointer("/mining/difficulty").and_then(Value::as_u64);
        }
    }
    if let Ok(s) = call("paycore.search.status", json!({})) {
        let count = |key: &str| s.get(key).and_then(Value::as_u64);
        view.sync.search = text(&s, "state").map(|state| crate::sync::Search {
            state,
            next: count("next"),
            pieces: count("pieces").unwrap_or(0),
            found: count("found").unwrap_or(0),
            gone: count("gone").unwrap_or(0),
        });
    }
    // K190: the owner's number of confirmations for "received" is told to
    // the wallet whenever the wallet goes by another one
    let mut history = read_history(&mut call);
    let wanted = crate::confirmations();
    if let (Ok(h), true) = (&history, wanted != 0) {
        if h.get("k_conf").and_then(Value::as_u64) != Some(wanted) && call("paycore.settings.confirmations", json!({ "count": wanted })).is_ok() {
            history = read_history(&mut call);
        }
    }
    view.sync.history_read = snapshot_read(view.sync.answered, &history);
    if let Ok(h) = history {
        view.history_loaded = true;
        view.history_at_tip = h.get("at_tip").and_then(Value::as_bool);
        view.k_conf = h.get("k_conf").and_then(Value::as_u64).unwrap_or(0);
        view.history_tip = h.get("tip_height").and_then(Value::as_u64);
        for send in h.get("sends").and_then(Value::as_array).into_iter().flatten() {
            view.sends.push(SendRow {
                op: text(send, "op").unwrap_or_default(),
                state: text(send, "state").unwrap_or_default(),
                amount: nano(field(send, "amount")),
                fee: nano(field(send, "fee")),
                reserved: send.get("reserved").and_then(Value::as_str).and_then(|s| s.parse().ok()),
                held: send.get("reply_held").and_then(Value::as_bool) == Some(true),
                invoice: send.get("invoice").and_then(Value::as_bool) == Some(true),
                locked: send.get("locked").and_then(Value::as_bool) == Some(true),
                session_expired: send.get("session_expired").and_then(Value::as_bool) == Some(true),
                to: text(send, "deliver_to"),
                orkoswap: send.get("service").and_then(Value::as_str) == Some("OrkoSwap"),
                kernel_height: send.get("kernel_height").and_then(Value::as_u64),
                kernel_excess: text(send, "kernel_excess"),
                kernel_from_history: send.get("kernel_from_history").and_then(Value::as_bool) == Some(true),
                kernel_height_bound: send.get("kernel_height_bound").and_then(Value::as_bool) == Some(true),
                can_close_signing: send.get("can_close_signing").and_then(Value::as_bool) == Some(true),
                can_return_interrupted: send.get("can_return_interrupted").and_then(Value::as_bool) == Some(true),
                kernel_history_bytes: send.get("kernel_history_bytes").and_then(Value::as_u64),
                kernel_history_uncovered: send.get("kernel_history_uncovered").and_then(Value::as_bool) == Some(true),
                kernel_history_reading: send.get("kernel_history_reading").and_then(Value::as_bool) == Some(true),
                signed: send.get("signed").and_then(Value::as_bool) == Some(true),
                made: send.get("made_height").and_then(Value::as_u64),
                slate_id: text(send, "slate_id").unwrap_or_default(),
                replaces: text(send, "replaces"),
                replaced_by: text(send, "replaced_by"),
                direct: send.get("direct").and_then(Value::as_bool) == Some(true),
                delivery: text(send, "delivery"),
                delivery_until: send.get("delivery_expires_at").and_then(Value::as_u64),
                manual_reply: send.get("reply_needs_signature").and_then(Value::as_bool) == Some(true),
                broadcast_accepted: send.get("broadcast_accepted").and_then(Value::as_bool) == Some(true),
                broadcast_pending: send.get("broadcast_pending").and_then(Value::as_bool) == Some(true),
                auto_finalizing_seconds: send.get("auto_finalizing_seconds").and_then(Value::as_u64),
            });
        }
        // K196: the owner's word about small outputs is told to the wallet
        // whenever the wallet goes by another one (it keeps it in memory)
        if h.get("gather").and_then(Value::as_bool).is_some_and(|told| told != crate::gather()) {
            let _ = call("paycore.settings.gather", json!({ "on": crate::gather() }));
        }
        for inc in h.get("incoming").and_then(Value::as_array).into_iter().flatten() {
            view.incoming.push(IncomingRow {
                value: nano(field(inc, "amount")),
                orkoswap: inc.get("service").and_then(Value::as_str) == Some("OrkoSwap"),
                fee: inc.get("fee").and_then(Value::as_str).and_then(|s| s.parse().ok()),
                abandoned: inc.get("abandoned").and_then(Value::as_bool).unwrap_or(false),
                key_reused: inc.get("key_reused").and_then(Value::as_bool) == Some(true),
                rechecking: inc.get("rechecking").and_then(Value::as_bool) == Some(true),
                session_expired: inc.get("session_expired").and_then(Value::as_bool) == Some(true),
                can_close_signing: inc.get("can_close_signing").and_then(Value::as_bool) == Some(true),
                signature_unknown: inc.get("signature_unknown").and_then(Value::as_bool) == Some(true),
                status: text(inc, "status").unwrap_or_default(),
                slate_id: text(inc, "slate_id").unwrap_or_default(),
                kernel_height: inc.get("kernel_height").and_then(Value::as_u64),
                found_by: inc.get("found_by_height").and_then(Value::as_u64),
                found_settled: inc.get("found_settled").and_then(Value::as_bool) == Some(true),
                kernel_excess: text(inc, "kernel_excess"),
                reply_kept: inc.get("reply_kept").and_then(Value::as_bool) == Some(true),
                request_kept: inc.get("request_kept").and_then(Value::as_bool) == Some(true),
                invoice: inc.get("invoice").and_then(Value::as_bool) == Some(true),
                made: inc.get("made_height").and_then(Value::as_u64),
                from: text(inc, "from"),
            });
        }
        for got in h.get("received_from").and_then(Value::as_array).into_iter().flatten() {
            view.received.push(ReceivedRow {
                slate_id: text(got, "slate_id").unwrap_or_default(),
                from: text(got, "from").unwrap_or_default(),
                value: nano(field(got, "amount")),
                at: got.get("at").and_then(Value::as_u64).unwrap_or(0),
                receipt: Receipt::read(got),
            });
        }
        // The first view cannot sign. Coin selection needs the full check
        // and its output list, which follow immediately in the second read.
        let outputs = if opening { None } else { call("paycore.outputs.list", json!({})).ok() };
        if let Some(o) = outputs {
            view.standard_ready = o.get("standard_ready").and_then(Value::as_bool) == Some(true);
            for out in o.get("outputs").and_then(Value::as_array).into_iter().flatten() {
                view.outputs.push(OutRow {
                    commit: text(out, "commit").unwrap_or_default(),
                    value: nano(field(out, "amount")),
                    height: out.get("height").and_then(Value::as_u64).unwrap_or(0),
                    state: text(out, "state").unwrap_or_default(),
                    kept: out.get("kept").and_then(Value::as_bool) == Some(true),
                    main_account: out.get("main_account").and_then(Value::as_bool),
                    key_index: out.get("key_index").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()),
                });
            }
        }
        for found in h.get("found").and_then(Value::as_array).into_iter().flatten() {
            view.found.push(FoundRow {
                commit: text(found, "commit").unwrap_or_default(),
                value: nano(field(found, "amount")),
                height: found.get("height").and_then(Value::as_u64).unwrap_or(0),
                by_search: found.get("by_search").and_then(Value::as_bool) == Some(true),
                coinbase: found.get("coinbase").and_then(Value::as_bool) == Some(true),
                payout: found.get("automatic").and_then(Value::as_bool) == Some(true),
            });
        }
        for past in h.get("past").and_then(Value::as_array).into_iter().flatten() {
            view.past.push(PastRow {
                op: text(past, "op").unwrap_or_default(),
                slate_id: text(past, "slate_id").unwrap_or_default(),
                incoming: past.get("incoming").and_then(Value::as_bool) == Some(true),
                invoice: past.get("invoice").and_then(Value::as_bool) == Some(true),
                value: nano(field(past, "amount")),
                fee: past.get("fee").filter(|fee| !fee.is_null()).map(nano),
                contact: text(past, "contact"),
                excess: text(past, "excess"),
                height: past.get("height").and_then(Value::as_u64),
                height_bound: past.get("height_bound").and_then(Value::as_bool) == Some(true),
            });
        }
        for spent in h.get("spent_elsewhere").and_then(Value::as_array).into_iter().flatten() {
            view.spent_elsewhere.push((
                spent.get("height").and_then(Value::as_u64).unwrap_or(0),
                nano(field(spent, "amount")),
                spent.get("outputs").and_then(Value::as_u64).unwrap_or(0),
            ));
        }
    }
    let contacts = call("paycore.contacts.list", json!({})).and_then(|mut reply| {
        match reply.get_mut("contacts").map(Value::take) {
            Some(Value::Array(contacts)) => Ok(contacts),
            _ => Err(CallError::Gone),
        }
    });
    view.sync.contacts_read = snapshot_read(view.sync.answered, &contacts);
    if let Ok(contacts) = contacts {
        view.contacts_known = true;
        for contact in &contacts {
            let glaux = match contact.get("transport") {
                None => false,
                Some(kind) if kind.as_str() == Some("nostr") => false,
                Some(kind) if kind.as_str() == Some("glaux") => true,
                _ => continue,
            };
            let Some(glaux_route) = super::glaux::Route::read(contact.get("glaux_route").filter(|_| glaux)) else {
                continue;
            };
            let raw_name = text(contact, "name").unwrap_or_default();
            let key = text(contact, "key").unwrap_or_default();
            if !key.is_empty() {
                if let Some(other) = text(contact, "linked_key") {
                    view.links.insert(key.clone(), other);
                }
                if let Some(samples) = channel_health::Reach::read(contact, glaux) {
                    view.reach.insert(key.clone(), samples);
                }
            }
            if contact.get("person_moved").and_then(Value::as_bool) == Some(true) {
                view.moved.insert(key.clone());
            }
            view.contacts.push(ContactRec {
                key,
                npub: text(contact, "npub").map(|key| foreign_line(&key, 80).text).unwrap_or_default(),
                shown: foreign_line(&raw_name, NAME_CHARS).text,
                raw_name,
                glaux,
                glaux_route,
                // Legacy records predate v2 permissions. A v2 endpoint needs
                // an explicit positive decision from the current profile.
                channel_active: match contact.get("channel_active") {
                    None => contact.get("person_id").is_none(),
                    Some(active) => active.as_bool() == Some(true),
                },
                needs_signed_invite: glaux && contact.get("needs_signed_invite").and_then(Value::as_bool) != Some(false),
                address: view_address(text(contact, "address").as_deref().and_then(hex32), view.testnet),
                checked: contact.get("checked").and_then(Value::as_bool) == Some(true),
                phrase: contact_phrase::Phrase::received(contact.get("phrase")),
            });
        }
    }
    contact_routes::arrange(&mut view);
    if opening && view.balance.is_some() && view.history_loaded && view.sync.wallet_height.is_some() {
        view.local_read_at = Some(chat::unix_now()).filter(|&time| time != 0);
    }
    // The first, nonblocking read can show local history, never a current
    // selection without the matching chain reply. Legacy pairs lack both fields.
    let coherent = match (cursor, chain_cursor) {
        (None, None) => true,
        (Some(wallet), Some(chain)) if wallet == chain => {
            serde_json::from_value::<(u64, [u8; 32])>(wallet)
                .is_ok_and(|(height, _)| Some(height) == view.sync.selected_height
                    && Some(height) == view.sync.wallet_height)
        }
        _ => false,
    };
    if opening || !coherent || !view.sync.checkpoint.kernels_cover(view.sync.selected_height) {
        if view.sync.state.as_deref() == Some("at_tip") {
            view.sync.state = Some("behind".into());
        }
        if view.signing_wait == SigningWait::Ready {
            view.signing_wait = SigningWait::CatchUp;
        }
        view.standard_ready = false;
    }
    view
}

#[test]
fn opening_without_legacy_cursors_displays_history_but_cannot_authorize_a_signature() {
    for opening in [true, false] {
        let mut outputs = 0;
        let view = gather_from(None, Some(true), opening, |method, _| Ok(match method {
            "paycore.wallet.chain_status" => json!({
                "state":"at_tip", "tip_height":42, "selected_height":42, "confirmed_time":1,
                "signing_wait":null,
                "balance":{"spendable":"7","reserved":"5","immature":"0","incomplete":false}
            }),
            "paycore.history" => json!({"sends":[], "tip_height":42}),
            "paycore.contacts.list" => json!({"contacts":[]}),
            "paycore.outputs.list" => {
                outputs += 1;
                json!({"standard_ready":true, "outputs":[]})
            }
            _ => Value::Null,
        }));
        assert!(view.history_loaded && view.contacts_known);
        assert_eq!(view.local_read_at.is_some(), opening);
        assert_eq!(view.balance, Some((7, 5, 0, false)));
        assert_eq!(outputs, i32::from(!opening));
        assert_eq!(view.standard_ready, !opening);
        if opening {
            assert!(!view.sync.verified_sync());
            assert!(view.signing_wait == SigningWait::CatchUp);
        }
    }
}

#[test]
fn checkpoint_same_height_reorg_does_not_authorize_a_deferred_signature() {
    let wallet = json!((42, [7u8; 32]));
    let read = |opening, other: Value, pending: bool| {
        gather_from(None, Some(false), opening, |method, _| Ok(match method {
            "paycore.wallet.chain_status" => json!({
                "state":"at_tip", "tip_height":42, "selected_height":42, "confirmed_time":1,
                "signing_wait":null, "verified_cursor":wallet,
                "balance":{"spendable":"7","reserved":"5","immature":"0","incomplete":false}
            }),
            "paycore.chain.checkpoint_control" => json!({
                "verified_cursor":other, "ranges":{"required":pending,"ready":false}
            }),
            _ => Value::Null,
        }))
    };
    for view in [
        read(true, wallet.clone(), false),
        read(false, json!((42, [8u8; 32])), false),
        read(false, Value::Null, false),
        read(false, wallet.clone(), true),
    ] {
        assert_eq!(view.sync.state.as_deref(), Some("behind"));
        assert!(view.signing_wait == SigningWait::CatchUp);
        assert_eq!(view.balance, Some((7, 5, 0, false)));
    }
    let valid = read(false, wallet.clone(), false);
    assert!(valid.signing_wait == SigningWait::Ready);
    assert_eq!(valid.sync.state.as_deref(), Some("at_tip"));
}

#[cfg(all(feature = "layout-audit", any(test, feature = "qa-tools")))]
pub(crate) fn audit_contacts_list_timeout(app: &App) -> bool {
    let Some(client) = client() else { return false };
    let view = gather_from(None, with(|f| f.testnet), false, |method, params| {
        if method == "paycore.contacts.list" { Err(CallError::Timeout) } else { client.call(method, params, QUICK) }
    });
    apply(app, view);
    true
}

#[cfg(test)]
pub(crate) fn auto_receive_fixture(app: &App, info: Option<Value>) {
    let view = gather_from(None, None, false, |method, _| match (method, &info) {
        ("paycore.info", Some(info)) => Ok(info.clone()),
        _ => Err(CallError::Timeout),
    });
    apply(app, view);
}

#[cfg(test)]
pub(crate) fn refresh_balance_fixture(app: &App, available: bool) {
    apply(app, View {
        balance: available.then_some((123_000_000_000, 0, 0, false)),
        sync: crate::sync::Facts {
            answered: true,
            chain: crate::sync::Part { configured: true, phase: "ready".into(), ..Default::default() },
            state: Some("at_tip".into()), wallet_height: Some(10), selected_height: Some(10),
            confirmed_time: Some(1_800_000_000), status_answered: true, ..Default::default()
        },
        ..View::default()
    });
}

pub(super) fn contact_name(contacts: &[ContactRec], key: &str) -> Option<String> {
    contacts.iter().find(|c| c.key == key).map(|c| c.shown.clone())
}
