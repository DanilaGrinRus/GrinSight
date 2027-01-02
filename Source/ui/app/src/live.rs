//! The real wallet behind the screens: `fly-paycore-host` over JSON-RPC.
//!
//! Passwords and the words of a wallet are taken from the fields, written
//! into one request and wiped here; Slint keeps its own copy of what was
//! typed until the field is cleared, which this code cannot wipe. Everything
//! shown is asked of the host again every few seconds. Host calls run on
//! worker threads; what they bring back is put into the window on the
//! window's thread, where the state of the open windows (`Flow`) lives.
//!
//! The signing window follows О10: the amount and the fee come from the
//! wallet's own operation, the recipient is named only by О8, nothing the
//! other side wrote is shown but a checked name.

use crate::ui::{App, ChatLine, Contact, Op, OpLine, Waiting};
use crate::{fill, fill_common, model, name, note, tr};
use fly_host_link::{CallError, Client, Host};
use fly_safe_display::{address, address_of_key, amount, foreign_line, foreign_text, key_of_address, parse_amount, recipient, AmountError, Recipient, MESSAGE_CHARS, NAME_CHARS};
use fly_ui_rules::chain::SigningWait;
use fly_ui_rules::payment::{confirmations, hidden, op_time, to_self, FoundRow, FoundState, IncomingRow, IncomingState, Need, PastRow, Return, SendRow, SendState, Tone};
use serde_json::{json, Value};
use slint::{ComponentHandle, Model, SharedString, Timer, TimerMode};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

pub(crate) mod apart;
pub(crate) mod address_book;
mod connection;

pub(crate) use connection::release_recipe;
#[cfg(not(target_os = "android"))]
pub(crate) fn show_file(file: &std::path::Path) -> bool { checkpoint::show_file(file) }
pub(crate) fn selected_release_route() -> Option<bool> { release_recipe().map(|(direct, _)| direct) }
mod glaux;
mod marketplace;
mod modules_apart;
mod payment_diagnostics;
mod payment_steps;
mod tx_observation;
mod file_actions;
use file_actions::wire_files;
#[cfg(test)]
use file_actions::begin_export;
#[cfg(any(test, target_os = "android"))]
use file_actions::finish_export;
mod tor_status;
use tor_status::{tor_ask, tor_reason, tor_step, TOR_ASK};
#[cfg(any(test, feature = "qa-tools"))]
pub(crate) use marketplace::wire_composer_helpers;
#[cfg(any(test, feature = "qa-tools"))]
pub(crate) use marketplace::sweep_shown;
mod other_coins;
mod table;
pub(crate) mod miner;
pub(crate) mod till;
pub(crate) mod deals;
mod card_ui;
mod book;
mod contact_phrase;
mod contact_routes;
mod channel_health;
#[cfg(target_os = "android")]
mod payment_notice;
pub(crate) mod checkpoint;
pub(crate) mod peers;
mod gszkr;
mod previous_chain;
mod storage_access;
#[cfg(not(target_os = "android"))]
pub(crate) mod profiles;
mod send_fee;
mod contact_payment;
mod payment_request;
#[cfg(test)]
mod freshness_tests;
mod messages;
mod view;
mod chain_status;
mod apply_view;
mod chat;
mod sheets;
mod more;
mod password_change;
mod copies;
pub(crate) mod idle_lock;
mod transfer_file;
#[cfg(target_os = "android")]
pub(crate) use transfer_file::sweep_copies;
mod network;
mod wallet_open;
mod host;
mod command_bar;
mod new_wallet;
mod groups;
mod chat_requests;
mod find_people;
mod meet;
mod words_first;
pub(crate) mod locked_money;
mod notices;
mod status;
#[cfg(test)]
pub(crate) use marketplace::wire_board_rows;
pub(crate) use self::messages::*;
use self::view::*;
pub(crate) use self::chain_status::*;
pub(crate) use self::apply_view::*;
pub(crate) use self::chat::*;
use self::sheets::*;
use self::more::*;
pub(crate) use self::network::*;
use self::wallet_open::*;
pub(crate) use self::host::*;
pub(crate) use self::command_bar::*;
#[cfg(test)]
pub(crate) use self::view::{auto_receive_fixture, refresh_balance_fixture};
#[cfg(all(feature = "layout-audit", any(test, feature = "qa-tools")))]
pub(crate) use self::view::audit_contacts_list_timeout;

const QUICK: Duration = Duration::from_secs(10);
/// Maximum balance reads after unlock before reporting a timeout.
const OPEN_TRIES: u8 = 10;
/// Opening, creating or restoring a profile runs scrypt (128 MB, a second
/// or more on a slow machine).
const SLOW: Duration = Duration::from_secs(120);
/// Signing may wait for the chain process (up to 30 s) before it answers.
const SIGN: Duration = Duration::from_secs(60);
const REFRESH: Duration = Duration::from_secs(3);
/// Notifications kept between two refreshes; more are dropped (the host
/// offers an unanswered incoming payment again on the next round).
const MAX_NOTES: usize = 64;

#[derive(Clone)]
pub(crate) struct HostNote {
    received: Instant,
    data: Value,
    in_opening: bool,
}

impl From<Value> for HostNote {
    fn from(data: Value) -> Self {
        Self { received: crate::clock::now(), data, in_opening: true }
    }
}

type Notes = Arc<Mutex<VecDeque<HostNote>>>;

/// Keeps the host process and the refresh timer alive.
pub struct Live {
    _timer: Timer,
    _opening_timer: Timer,
}

thread_local! {
    /// The wallet process of this window; replaced when it is started again
    /// with other arguments, dropped (and so locked) with the window.
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

impl Drop for Live {
    fn drop(&mut self) {
        connection::leave(None);
        end_session(None);
        HOST.with(|h| drop(h.borrow_mut().take()));
    }
}

/// The text a line of "All payments" can show again.
#[derive(Clone, Debug, PartialEq, Eq)]
enum OpRef {
    /// A payment prepared by hand that waits for the recipient's reply.
    Send(String),
    /// An incoming payment this wallet answered: the reply is kept (K191).
    Reply(String),
    /// A payment this wallet signed: its final text is kept (K191).
    /// `waiting`: signed and not in a block yet.
    Signed { op: String, waiting: bool, stopped: bool },
    /// An unconfirmed incoming payment or request. A saved reply or local
    /// invoice can be displayed again.
    Waiting { slate: String, reply: bool, invoice: bool },
    None,
}

impl OpRef {
    /// Whether the line has a text to show again: only then the sign for
    /// it is drawn.
    fn shows(&self) -> bool {
        !matches!(self, OpRef::None | OpRef::Waiting { reply: false, invoice: false, .. })
    }

    fn cancels(&self) -> bool {
        matches!(self, OpRef::Send(_) | OpRef::Waiting { .. })
    }
}

/// A contact as the wallet stores it, cleaned for showing.
#[derive(Clone)]
struct ContactRec {
    key: String,
    npub: String,
    shown: String,
    raw_name: String,
    /// This contact uses a pinned GlauxMail transport (I2P, direct, or both).
    glaux: bool,
    channel_active: bool,
    needs_signed_invite: bool,
    glaux_route: glaux::Route,
    /// The contact's wallet address (`grin1…`), when one is stored.
    address: Option<String>,
    /// K199: the owner compared the check code with this contact.
    checked: bool,
    phrase: contact_phrase::Phrase,
}

/// What the send window passes for "over Tor, to a grin1 address"; a
/// contact is its number in the list, by hand is -1.
const TO_ADDRESS: i32 = -2;

use fly_ui_rules::approval::Incoming;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReplyDelivery {
    Accepted,
    Saved,
    Unconfirmed,
    Expired,
    Manual,
}

fn reply_delivery(result: &Value) -> ReplyDelivery {
    if result.get("sent").and_then(Value::as_bool) == Some(true) {
        ReplyDelivery::Accepted
    } else if result.get("expired").and_then(Value::as_bool) == Some(true) {
        ReplyDelivery::Expired
    } else if result.get("stored").and_then(Value::as_bool) == Some(true) {
        ReplyDelivery::Saved
    } else {
        ReplyDelivery::Unconfirmed
    }
}

/// One line of «Ждут вас».
#[derive(Clone)]
enum Wait {
    /// A reply came through the transport; signing needs the user.
    Sign(String),
    /// A payment passed on by hand waits for the recipient's text.
    Reply(String),
    /// A payment sent to a contact waits for the contact's reply.
    Sent(String),
    /// A payment prepared before the wallet was restored from an older
    /// copy: it cannot be signed, and its reserve stays until given up.
    Locked { op: String, amount: u64, session_expired: bool },
    /// An incoming payment through the transport.
    Incoming(Incoming),
    /// A signed payment the network check could not send: Tor did not
    /// come up. The owner chooses what to do (O45, K192).
    Unsent(String),
    /// Somebody's signed card, or the answer to the owner's own.
    Card { id: String, reply: bool, name: String },
    /// Somebody found the owner by name and pressed "Add".
    Ask(find_people::Ask),
    /// Several people came by a link made for one.
    Doubt { id: String, names: String },
    /// Blocks since the active starting point.
    Point(u64),
    /// User confirmation for a larger historical kernel download (O90).
    KernelHistory { op: String, bytes: u64 },
}

/// K197: what is said of a payment the owner takes back, and of the
/// payment that takes it back - instead of the state's usual words.
/// `None`: the usual words stand.
fn back_words(row: &SendRow, sends: &[SendRow]) -> Option<&'static str> {
    Return::of(row, sends).map(|state| match state {
        Return::TooLate => tr("did not work: the payment reached a block first", "не вышло: платёж попал в блок раньше"),
        Return::UnderWay => tr("being taken back — one of the two will be in a block", "отзывается — в блок попадёт один из двух"),
        Return::Done => tr("taken back — the money is yours again", "отозван — деньги снова ваши"),
    })
}

/// The wallet journal alone has no sender identity. Keep the delivery
/// record even for unattended payments.
#[derive(Clone, Debug, Default)]
struct ReceivedRow {
    slate_id: String,
    /// The transport key of the contact.
    from: String,
    value: u64,
    /// When this wallet answered it, seconds of the device's clock.
    at: u64,
    receipt: Receipt,
}

/// Only manual replies may use a draft matched by slate id. For automatic
/// replies the host looks up the exact output in the current history.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Receipt {
    Manual,
    #[default]
    Unknown,
    Waiting,
    Expired,
    /// `settled`: received when the wallet last stood at the tip. `checked`:
    /// it stands there now, and the depth of now may be gone by.
    Observed { height: u64, by_search: bool, settled: bool, checked: bool },
}

impl Receipt {
    fn read(row: &Value) -> Self {
        match row.get("auto").and_then(Value::as_bool) {
            Some(false) => return Self::Manual,
            Some(true) => {}
            None => return Self::Unknown,
        }
        if row.get("slate_id").and_then(Value::as_str).is_none_or(str::is_empty) { return Self::Unknown; }
        match row.get("auto_state").or_else(|| row.get("auto_last")).and_then(Value::as_str) {
            Some("waiting") => Self::Waiting,
            Some("expired") => Self::Expired,
            Some("observed") => match (
                row.get("output_height").and_then(Value::as_u64),
                row.get("by_search").and_then(Value::as_bool),
            ) {
                (Some(height), Some(by_search)) if height > 0 => Self::Observed { height, by_search, settled: row.get("settled").and_then(Value::as_bool) == Some(true),
                    checked: row.get("auto_state").is_some() },
                _ => Self::Unknown,
            },
            _ => Self::Unknown,
        }
    }
}

/// One unspent output of the wallet, as the wallet lists it (K195).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct OutRow {
    commit: String,
    value: u64,
    height: u64,
    /// "spendable", "reserved" or "immature".
    state: String,
    kept: bool,
    main_account: Option<bool>,
    /// Index n of the standard path m/0/0/n.
    key_index: Option<u32>,
    /// It was spent before and is on the chain again.
    returned: bool,
}

/// What holds an output back from being spent, in words (O51); nothing
/// when it can be spent.
fn out_state(state: &str) -> &'static str {
    match state {
        "spendable" => "",
        "reserved" => tr("held by a payment under way", "занят платежом в пути"),
        "immature" => tr("a block reward that cannot be spent yet", "награда за блок, тратить ещё нельзя"),
        _ => tr("cannot be spent now", "сейчас тратить нельзя"),
    }
}

/// What is asked of the wallet when the owner chose the outputs for a
/// payment (O51, K195): exactly those, and the owner's separate word only
/// when a marked one is among them and the word was given. Refused here,
/// before the wallet is asked, when a marked one is chosen without it.
fn chosen_params(outputs: &[OutRow], picked: &std::collections::BTreeSet<String>, spend_kept: bool) -> Result<Option<(Vec<String>, bool)>, &'static str> {
    if picked.is_empty() { return Ok(None); }
    // only what the wallet still lists counts: an output spent meanwhile is not asked for
    let chosen: Vec<&OutRow> = outputs.iter().filter(|o| picked.contains(&o.commit)).collect();
    if chosen.is_empty() {
        return Ok(None);
    }
    let marked = chosen.iter().any(|o| o.kept);
    if marked && !spend_kept {
        return Err(tr("One of the chosen outputs is marked “not to be spent”: confirm below that it is spent in this payment, or take it out of the choice", "Один из выбранных выходов помечен «не тратить»: подтвердите ниже, что он тратится в этом платеже, или уберите его из выбора"));
    }
    Ok(Some((chosen.iter().map(|o| o.commit.clone()).collect(), marked)))
}

/// What is said of money with no payment record (O49): how deep it lies, as
/// for an incoming payment; found by the search, by which block it was in the
/// chain.
fn found_words(row: &FoundRow, tip: Option<u64>, k_conf: u64, catching_up: bool) -> (String, i32) {
    let (state, tone) = FoundState::in_history(row, tip, k_conf, catching_up);
    let words = match state {
        FoundState::FoundBy(height) => fill(tr("found by the search for old money · in the chain by block {}", "найдено поиском давних денег · в цепи к блоку {}"), &[&crate::sync::spaced(height)]),
        FoundState::CatchingUp => tr("Confirming · the wallet is catching up with the chain", "Подтверждается · кошелёк догоняет цепь").into(),
        FoundState::Settled(_) => status::received().into(),
        FoundState::Gaining(have, need) => status::confirming(have, need),
        FoundState::InBlock => status::settling().into(),
    };
    let words = if row.coinbase && !row.by_search { format!("{words} · {}", tr("a block reward", "награда за блок")) } else { words };
    (words, shade(tone))
}

/// The tone of a line as the window's markup numbers it.
fn shade(tone: Tone) -> i32 {
    match tone {
        Tone::Plain => 0,
        Tone::Good => 1,
        Tone::Open => 2,
    }
}

fn same_history_record(a: &OpLine, b: &OpLine) -> bool {
    a.incoming == b.incoming && if !a.operation_id.is_empty() {
        a.operation_id == b.operation_id
    } else if !a.slate_id.is_empty() {
        a.slate_id == b.slate_id
    } else if !a.output_commit.is_empty() {
        a.output_commit == b.output_commit
    } else {
        !a.external_spend_key.is_empty() && a.external_spend_key == b.external_spend_key
    }
}

#[test]
fn a_history_refresh_keeps_the_exact_open_record_or_closes_it() {
    let a = OpLine { incoming: true, output_commit: "commit-a".into(), ..Default::default() };
    let b = OpLine { output_commit: "commit-b".into(), ..a.clone() };
    let reordered = [b.clone(), a.clone()];
    assert_eq!(reordered.iter().position(|row| same_history_record(&a, row)), Some(1));
    assert!(!same_history_record(&a, &b));
    assert!(!same_history_record(&OpLine::default(), &OpLine::default()));
    let send = OpLine { operation_id: "first".into(), slate_id: "same-slate".into(), ..Default::default() };
    let replacement = OpLine { operation_id: "second".into(), ..send.clone() };
    assert!(!same_history_record(&send, &replacement));
    let receive = OpLine { incoming: true, ..send.clone() };
    assert!(!same_history_record(&send, &receive));
}

/// The line under an incoming payment (K190): the word the wallet gives
/// it, and how many confirmations it has of how many it needs. Which state it
/// is in is decided by the shared rule.
fn incoming_words(row: &IncomingRow, tip: Option<u64>, k_conf: u64, catching_up: bool) -> (String, i32) {
    let (state, tone) = IncomingState::in_history(row, tip, k_conf, catching_up);
    let words = match state {
        IncomingState::Interrupted => interrupted_signing().into(),
        IncomingState::SigningUnknown => tr("Check this invoice. It is not known whether its payment went through.", "Требуется проверка счёта. Неизвестно, прошла ли оплата.").into(),
        IncomingState::KeyReused => tr("cancelled: its key is already used by another copy of this wallet. Issue it again.", "отменён: его ключ уже использован другой копией этого кошелька. Выставьте заново.").into(),
        IncomingState::Abandoned => tr("abandoned", "брошен").into(),
        IncomingState::SessionEnded => tr("Invoice session ended. Check the payment before issuing a new invoice.", "Сеанс счёта завершён. Проверьте платёж, прежде чем выставить новый счёт.").into(),
        IncomingState::CatchingUp => tr("Confirming · the wallet is catching up with the chain", "Подтверждается · кошелёк догоняет цепь").into(),
        IncomingState::FoundBy(height) => fill(tr("found by the search for old money · in the chain by block {}", "найдено поиском давних денег · в цепи к блоку {}"), &[&crate::sync::spaced(height)]),
        IncomingState::Settled(_) | IncomingState::Received => status::received().into(),
        IncomingState::Gaining(have, need) => status::confirming(have, need),
        IncomingState::Preliminary => status::under_way().into(),
        IncomingState::Rechecking => tr("not in a block yet · checked again once the wallet has found its earlier coins", "ещё не в блоке · будет перепроверен, когда кошелёк найдёт прежние монеты").into(),
        IncomingState::NotInBlock => status::awaits_sender().into(),
    };
    (words, shade(tone))
}

/// What a payment waits for from the user, if anything. Every payment that
/// holds money in reserve without a signature has a line with a way out of
/// it: nothing prepared is left without one.
fn wait_of(row: &SendRow) -> Option<Wait> {
    let op = row.op.clone();
    Need::of(row).map(|need| match need {
        Need::Confirm => Wait::Sign(op),
        Need::Reply => Wait::Reply(op),
        Need::Contact => Wait::Sent(op),
        Need::Locked => Wait::Locked { op, amount: row.amount, session_expired: row.session_expired },
    })
}

#[cfg(any(test, feature = "qa-tools"))]
pub(crate) fn sample_contact_payment(state: usize) -> crate::ui::ContactPayment {
    contact_payment::sample(state)
}

/// What the wallet is asked to send a signed payment to the network again:
/// plainly, or with the owner's agreement to the direct way for this one
/// payment (K192). The agreement is said only when it was given.
fn resend_params(op: &str, direct: bool) -> Value {
    if direct {
        json!({ "op": op, "direct": true })
    } else {
        json!({ "op": op })
    }
}

/// The same for a payment the wallet had stopped, after the owner was warned.
fn send_again_params(op: &str, direct: bool) -> Value {
    let mut params = resend_params(op, direct);
    if let Some(params) = params.as_object_mut() {
        params.insert("again".into(), json!(true));
    }
    params
}

/// What the wallet is asked to let a payment go: an ordinary cancel, or -
/// for a payment locked after a rollback, and only after the user was told
/// what that means - the release of its reserve.
fn cancel_params(op: &str, release_locked: bool) -> Value {
    if release_locked {
        json!({ "op": op, "release_locked": true })
    } else {
        json!({ "op": op })
    }
}

/// The payment the signing window is about.
#[derive(Clone)]
struct SendFlow {
    op: String,
    /// The slate id of the payment, to tell its reply from another.
    slate_id: Option<String>,
}

/// The incoming payment the receiving window is about.
#[derive(Clone)]
struct ReceiveFlow {
    slate: String,
    /// The transport message, when it came through the transport.
    id: Option<String>,
    /// The Slate ID read from the request displayed for a Tor approval.
    tor_slate_id: Option<String>,
}

/// The invoice the paying window is about: its text, and the numbers the
/// wallet gave and the window showed. Paying holds the wallet to them.
#[derive(Clone, PartialEq, Eq)]
struct InvoiceFlow {
    request_id: Option<String>,
    existing_op: Option<String>,
    slate: String,
    amount: u64,
    fee: u64,
}

#[derive(Default)]
struct Flow {
    /// A message whose sending the wallet did not answer in time (audit 30 A4).
    unanswered_message: Option<chat::Unanswered>,
    history_cache: Option<HistoryCache>,
    observation_pending: bool,
    gszkr: gszkr::Session,
    client: Option<Arc<Client>>,
    refresh: RefreshState,
    open_after_refresh: bool,
    open_view_ready: bool,
    /// Consecutive initial balance reads that returned no balance.
    open_misses: u8,
    opening_started: Option<Instant>,
    opening_cancelled: bool,
    lock_unconfirmed: bool,
    testnet: Option<bool>,
    /// Owner-reviewed comparison selection bound to this unlocked profile.
    retired_point_ack: Option<String>,
    contacts: Vec<ContactRec>,
    links: contact_routes::Links,
    moved: std::collections::BTreeSet<String>,
    reach: HashMap<String, channel_health::Reach>,
    /// How far the wallet knows each contact; none is said where it does not.
    levels: HashMap<String, i32>,
    /// The contacts whose payments are answered without the owner.
    automatic: HashSet<String>,
    /// Contacts whose address only a link has named so far.
    claimed: HashSet<String>,
    /// When the code on the screen ends.
    meet_until: Option<std::time::SystemTime>,
    // Saved by stable key, resolved against the latest list only after other dialogs close.
    pending_comparisons: VecDeque<String>,
    waits: Vec<Wait>,
    /// The payment whose cancelling or declining was asked for once.
    wait_asked: Option<(String, Instant)>,
    incoming: Vec<Incoming>,
    /// What each waiting payment brings, read from its text once: `None` while it is read or cannot be.
    incoming_amounts: HashMap<String, Option<u64>>,
    /// The payment accepted from the line at the top: its window needs no second press.
    accept_at_once: Option<String>,
    my_address: String,
    send: Option<SendFlow>,
    send_attempt: Option<SendAttempt>,
    send_fee: send_fee::Preview,
    receive: Option<ReceiveFlow>,
    invoice: Option<InvoiceFlow>,
    invoice_pending: Option<String>,
    /// Who each payment of this session went to, as the window named them.
    op_to: HashMap<String, (String, Option<String>)>,
    /// The locked payment the release window is about.
    release: Option<String>,
    /// Local invoice awaiting the payer’s answer.
    issued: Option<String>,
    signed_invoice_notice: Option<(String, Instant)>,
    /// Contact currently being edited.
    edit_key: Option<String>,
    card_invite: Option<Zeroizing<String>>,
    card_v2: Option<Arc<Zeroizing<String>>>,
    card_v2_review: Option<(String, bool)>,
    card_v2_mail: Vec<(String, Zeroizing<String>, bool)>,
    /// Signed cards and replies that wait for the owner: id, a reply, the name on the card.
    introductions: Vec<(String, bool, String)>,
    /// People who found the owner by name on the board and wait for a word.
    board_asks: Vec<find_people::Ask>,
    /// Which of the asked links the window waits for.
    meet: u32,
    /// Links made for one that several people came by.
    doubts: Vec<meet::Doubt>,
    card_v2_selected: Option<(String, bool)>,
    card_v2_merge: Option<Zeroizing<String>>,
    card_v2_relays: Vec<String>,
    card_v2_tool: Option<Arc<()>>,
    card_v2_words: Option<(String, Zeroizing<Vec<String>>)>,
    card_v2_move: Option<card_ui::Pending>,
    card_v2_directory: Vec<card_ui::Person>,
    card_v2_route: Option<card_ui::Routes>,
    contact_mismatches: std::collections::BTreeMap<String, String>,
    phrase_checks: contact_phrase::Session,
    collect_preview: Option<CollectPreview>,
    invoice_return: Option<Value>,
    spendable: u64,
    /// What each line of "All payments" can show again, in the order shown.
    op_rows: Vec<OpRef>,
    /// Replies to incoming payments made in this run of the window, by slate id.
    replies: HashMap<String, String>,
    /// The troubles seen since the wallet was opened.
    journal: crate::sync::Journal,
    /// What the chain check was last seen to move, to name a stall.
    watch: crate::sync::Watch,
    /// A change of auto-receive was asked and not answered yet.
    auto_pending: bool,
    /// Why the last change of automatic receiving was refused.
    auto_refused: Option<String>,
    /// The wallet has a Tor process for payments to an address.
    onion: bool,
    /// The files last offered by "From a file", in the order shown.
    file_list: Vec<std::path::PathBuf>,
    /// The payment that went over Tor from the text window that is still
    /// open: its outcome is shown there, not only in the lists.
    tor_wait: Option<String>,
    /// A payment is on its way through Tor, or one that came waits for the
    /// owner's word. A new way to Tor would cut both off.
    tor_under_way: bool,
    // Only the affected payment may show a refusal or disable its retry button.
    tor_retries: std::collections::BTreeMap<String, sheets::TorRetry>,
    /// K200: the incoming payments whose sender's text the wallet keeps.
    requests: std::collections::BTreeSet<String>,
    /// K200: the incoming payment whose reply is shown, when its sender's text can be shown too.
    request_of: Option<String>,
    /// Suppress a second offer once the user has made a point in this session.
    point_made: bool,
    /// K198: the payments the owner agreed to send directly, by the wallet's last history.
    direct_ops: std::collections::BTreeSet<String>,
    /// The wallet's outputs as last listed, and those chosen for the
    /// payment that is being prepared (O51).
    outputs: Vec<OutRow>,
    picked: std::collections::BTreeSet<String>,
    /// New outputs use the standard path m/0/0/n.
    standard_ready: bool,
    /// The block the wallet stood at when its history was last read.
    history_tip: Option<u64>,
    /// When this wallet was opened, and how many seconds later it first
    /// stood at the tip with its money found (O47).
    opened_at: Option<Instant>,
    synced_after: Option<u64>,
    /// When the money on screen was last of a fully checked chain, and that money.
    checked_at: Option<Instant>,
    /// The last checked block the window has seen.
    block_seen: Option<u64>,
    /// The money last shown in this opening.
    known_balance: Option<fly_ui_rules::chain::Parts>,
    /// A search for money from the beginning was seen in this opening.
    seeking: bool,
    last_chain_refresh: Option<Instant>,
    /// Height at first observation sets the lower bound of the progress gauge.
    gauge_start: Option<u64>,
    /// What the wallet last said while catching up; see [`steady_chain`].
    chain_seen: Option<Behind>,
    /// When the wallet last stood at the tip; see [`new_block`].
    tip_seen: BlockWatch,
    /// A new block is on its way in, as the last answer was read.
    block_coming: bool,
    /// Whether the lines of payments were last drawn as "the wallet is
    /// catching up": kept through a round whose history could not be read.
    history_catching_up: bool,
    /// A signature the owner gave while a new block was coming in: it is
    /// made when the block is in.
    deferred: Option<Deferred>,
    /// When it was given: an agreement has an age (see [`AGREEMENT_HOLD`]).
    deferred_at: Option<Given>,
    /// The contact whose conversation is open (key, hex).
    chat: Option<String>,
    /// Messages already read per contact during this unlock. Never persisted.
    seen: std::collections::BTreeMap<String, ReadMark>,
    summaries: Option<Vec<ConversationSummary>>,
    /// Payments displayed in each contact thread.
    plaques: std::collections::BTreeMap<String, Vec<Plaque>>,
    /// How the wallet process is started: the program and its arguments
    /// without `--chain-direct-post`.
    program: std::path::PathBuf,
    base_args: Vec<String>,
    /// The owner switched a part on or off in an open wallet (O42): once
    /// the wallet is locked its process is started anew without that part.
    restart_after_lock: bool,
    /// Open the selected wallet after the current one locks.
    switch_to: Option<(u32, OpenMode)>,
    network_settings: crate::NetworkSettings,
    applied_network: Option<crate::NetworkConfiguration>,
    network_retry: Option<NetworkRetry>,
    /// How many sheets were closed: tells one opening of a sheet from the next (see [`Asker`]).
    sheet_turn: u64,
    /// The signed payment whose text is open and can be sent to the network again.
    resend: Option<String>,
    /// The wallet stopped that payment: whether the owner was warned yet.
    resend_again: Option<bool>,
    contact_payments: contact_payment::Attempts,
    contact_cards: Vec<crate::ui::ContactPayment>,
    expired_contacts: std::collections::BTreeMap<String, (String, u64)>,
    retry: Option<contact_payment::Retry>,
    /// For that start: where the wallet process's notifications go.
    notes: Option<Notes>,
    /// The profile folder, if the arguments name one.
    profile: Option<std::path::PathBuf>,
    /// the program for Tor bridges stands next to the wallet's programs
    tor_program: bool,
}

thread_local! {
    static FLOW: RefCell<Flow> = RefCell::new(Flow::default());
}

/// Finish the state update before invoking UI callbacks that can re-enter this function.
#[track_caller]
fn with<T>(f: impl FnOnce(&mut Flow) -> T) -> T {
    FLOW.with_borrow_mut(f)
}

fn client() -> Option<Arc<Client>> {
    with(|f| f.client.clone())
}

thread_local! {
    static SESSION: RefCell<Arc<()>> = RefCell::new(Arc::new(()));
    #[cfg(target_os = "android")]
    static ANDROID_WINDOW: RefCell<Option<slint::Weak<App>>> = const { RefCell::new(None) };
    /// The window is left and the wallet stays open behind it.
    static SUSPENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What was given to the system's window of files. The window locks the wallet
/// while it is open, so this outlives the session, and the page of the
/// password says how it ended.
#[cfg(target_os = "android")]
#[derive(Clone, Copy)]
enum FileGiven { Export(i32), Transfer, Table }

#[cfg(target_os = "android")]
thread_local! {
    static FILE_GIVEN: std::cell::Cell<Option<FileGiven>> = const { std::cell::Cell::new(None) };
}

#[cfg(target_os = "android")]
fn file_given(app: &App, word: &str) {
    let given = FILE_GIVEN.take();
    if matches!(given, Some(FileGiven::Transfer)) && transfer_file::picked(app, word) { return; }
    let note: String = match (given, word) {
        (_, "cancelled") => return,
        // the owner of the request is gone with an earlier run of the window
        (None, _) => tr("Work with the file was interrupted. Do it again.", "Работа с файлом прервалась. Повторите её.").into(),
        (Some(FileGiven::Transfer), "saved") => tr("Transfer file saved. Keep its password separate.",
            "Файл переноса сохранён. Храните пароль отдельно.").into(),
        (Some(FileGiven::Table), "saved") => tr("The table is saved.", "Таблица сохранена.").into(),
        (Some(_), "saved") => tr("Saved", "Сохранено").into(),
        (Some(_), name) if name.starts_with("grinsight-network-") =>
            format!("{} · Download/{}", tr("Saved", "Сохранено"), name),
        _ => tr("The file could not be written", "Файл не удалось записать").into(),
    };
    if app.get_page() == 0 { return app.set_login_note(note.into()); }
    match given {
        Some(FileGiven::Export(request)) => finish_export(app, request, note),
        Some(FileGiven::Table) => {
            app.global::<crate::ui::Till>().set_note(note.as_str().into());
            app.global::<crate::ui::Marketplace>().set_deals_note(note.into());
        }
        _ => {}
    }
}

/// Called on the Slint thread by the Activity lifecycle. Reuse the entire
/// session cleanup, including invalidating pending callbacks. Only the
/// worker's existing authorisations survive the loss of the foreground.
#[cfg(target_os = "android")]
pub(super) fn resume_android_window() {
    let Some(app) = ANDROID_WINDOW.with_borrow(|slot| slot.as_ref().and_then(|w| w.upgrade())) else { return };
    app.global::<crate::ui::Scene>().set_asleep(false);
}

#[cfg(target_os = "android")]
pub(super) fn suspend_android_window() {
    let Some(app) = ANDROID_WINDOW.with_borrow(|slot| slot.as_ref().and_then(|w| w.upgrade())) else { return };
    // the bear rests while nobody looks: its clock would wake the phone all day
    app.global::<crate::ui::Scene>().set_asleep(true);
    app.invoke_clear_copied_words();
    match suspend_action(app.get_page(), app.get_opening_loading(), app.get_busy(), app.get_opening_elapsed().is_empty()) {
        Suspend::Nothing => {}
        // Do not let an unlock already queued on a worker open in the background.
        Suspend::CancelOpening => app.invoke_cancel_opening(),
        Suspend::CloseSetup => close_setup(&app),
        Suspend::Leave => leave_suspended(&app),
    }
}

/// Leaves the window as "Lock" does, but the wallet goes on working.
fn leave_suspended(app: &App) {
    SUSPENDING.with(|flag| flag.set(true));
    app.invoke_leave();
    SUSPENDING.with(|flag| flag.set(false));
}

/// What the loss of the screen does to the window (Android). Elsewhere it tells
/// whether there is an open wallet to lock (`idle_lock`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Suspend {
    /// The page of the password with nothing under way.
    Nothing,
    /// An unlock is queued: it must not open the wallet unseen.
    CancelOpening,
    /// Making or restoring a wallet: the page is closed, and what was typed
    /// on it goes with it.
    CloseSetup,
    /// Everything else: the whole session is let go and the wallet locked.
    Leave,
}

/// Decides by the page alone, so that it can be checked off a device.
fn suspend_action(page: i32, opening_loading: bool, busy: bool, opening_elapsed_empty: bool) -> Suspend {
    if opening_loading {
        return Suspend::Leave;
    }
    match page {
        0 if busy && !opening_elapsed_empty => Suspend::CancelOpening,
        0 => Suspend::Nothing,
        2 | 3 => Suspend::CloseSetup,
        _ => Suspend::Leave,
    }
}

/// The pages of a new wallet and of restoring one, closed as «Back» closes
/// them: what was typed is gone. A wallet already made opens with its password,
/// and its words are asked for at the first "Receive".
#[cfg(any(target_os = "android", all(test, feature = "layout-audit")))]
fn close_setup(app: &App) {
    // a restore under way still reads its file and lets it go at its end
    if !app.get_busy() { transfer_file::forget_copy(app); }
    app.set_flow_error(SharedString::new());
    app.set_page(0);
}

// Both capture and dispatch run on the UI thread. A queued callback holds
// its old token alive, so a replacement session cannot reuse its identity.
pub(super) fn scoped_callback<T>(show: impl FnOnce(T) + Send) -> impl FnOnce(T) + Send {
    let session = SESSION.with(|s| s.borrow().clone());
    move |result| {
        if SESSION.with(|s| Arc::ptr_eq(&session, &s.borrow())) {
            show(result);
        }
    }
}

fn enter_after_lock<T, E>(
    retry: bool,
    lock: impl FnOnce() -> Result<(), E>,
    unlock: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    if retry {
        lock()?;
    }
    unlock()
}

// A failed or interrupted lock must not leave a password or restore request
// waiting for an unrelated attempt.
fn begin_lock(app: Option<&App>) -> Option<(u32, OpenMode)> {
    let switch = with(|f| f.switch_to.take());
    end_session(app);
    switch
}

/// What a lock or another wallet does to everything that is remembered.
#[cfg(test)]
pub(crate) fn forget_session_for_test(app: &App) { end_session(Some(app)); }

fn end_session(app: Option<&App>) {
    if let Some(app) = app {
        app.invoke_clear_copied_words();
        checkpoint::imports::interrupt(app);
    }
    crate::profile_settings::clear(app);
    payment_request::forget_question();
    SESSION.with(|s| *s.borrow_mut() = Arc::new(()));
    address_book::close();
    FLOW.with(|flow| {
        if let Ok(mut f) = flow.try_borrow_mut() {
            // Keep only the process and its launch settings for the lock RPC
            // and possible restart. All wallet data, including future fields,
            // defaults to session-local. Dropping Zeroizing clears its contents.
            *f = Flow {
                client: f.client.take(),
                lock_unconfirmed: f.lock_unconfirmed,
                testnet: f.testnet,
                onion: f.onion,
                program: std::mem::take(&mut f.program),
                base_args: std::mem::take(&mut f.base_args),
                restart_after_lock: f.restart_after_lock,
                network_settings: std::mem::take(&mut f.network_settings),
                applied_network: f.applied_network.take(),
                network_retry: f.network_retry.take(),
                notes: f.notes.take(),
                profile: f.profile.take(),
                tor_program: f.tor_program,
                ..Flow::default()
            };
        }
    });
    if let Some(app) = app {
        card_ui::clear_v2(app);
        marketplace::clear(app);
        find_people::clear(app);
        // The answers of this session are dropped, and with them the end of what it ran.
        app.set_collect_busy(false);
        app.set_return_busy(false);
        app.set_point_busy(false);
        app.set_profile_search_busy(false);
        app.set_profile_search_note(SharedString::new());
        app.set_transfer_path(SharedString::new());
        app.global::<crate::ui::CopyIn>().set_choosing(false);
        crate::event_log::clear_session(app);
        app.global::<crate::ui::Files>().invoke_clear_export();
        let connection = app.global::<crate::ui::ConnectionCheck>();
        connection.set_masked(false);
        connection.set_center_open(false);
        crate::center::forget(app);
        connection.set_tor_menu(false);
        connection.set_back_to_center(false);
        app.global::<crate::ui::Onboarding>().set_ways_open(false);
        app.global::<crate::ui::Welcome>().set_open(false);
        connection.set_error(SharedString::new());
        connection.set_error_target(SharedString::new());
        app.global::<crate::ui::Settings>().set_place_error(SharedString::new());
        groups::forget(app);
        chat_requests::forget(app);
        meet::forget(app);
        words_first::locked(app);
        locked_money::forget(app);
        notices::forget(app);
        command_bar::clear_session(app);
        till::clear(app);
        miner::clear(app);
        #[cfg(target_os = "android")]
        transfer_file::release_copy();
        deals::clear(app);
        app.set_balance(amount(0).into());
        app.global::<crate::ui::Money>().set_looking(false);
        app.set_balance_note(SharedString::new());
        app.set_incoming(SharedString::new());
        show_money(app, None);
        app.set_verified_good(false);
        app.set_verified_calm(false);
        app.set_state_note(SharedString::new());
        app.set_verified_chip(SharedString::new());
        app.set_verified(SharedString::new());
        app.set_address_groups(model(Vec::new()));
        app.set_address_full(SharedString::new());
        app.set_identity_made(false);
        app.set_phrase(SharedString::new());
        app.set_menu_for(-1);
        app.set_remove_asking(-1);
        app.set_clear_asking(-1);
        app.set_clear_notify(false);
        app.set_contact_names(model(Vec::new()));
        contact_routes::clear(app);
        app.set_chat_name(SharedString::new());
        app.set_chat_index(-1);
        app.set_chat_key(SharedString::new());
        app.set_chat_note(SharedString::new());
        app.set_chat_error(SharedString::new());
        app.set_chat_can_write(false);
        payment_request::clear_selection(app);
        app.set_auto_known(false);
        app.set_waiting(model(Vec::new()));
        app.set_wait_note(SharedString::new());
        app.set_out_text(SharedString::new());
        app.set_chat_lines(model(Vec::new()));
        app.set_op_detail(-1);
        app.set_observation_message(SharedString::new());
        app.set_observation_hint(SharedString::new());
        gszkr::clear(app);
        app.global::<crate::ui::OpCancel>().set_asked(-1);
        app.global::<crate::ui::OpCancel>().set_error(SharedString::new());
        app.set_op_contacts(model(Vec::new()));
        app.set_all_ops(model(Vec::new()));
        app.set_ops(model(Vec::new()));
        app.set_ops_came(SharedString::new());
        app.set_ops_went(SharedString::new());
        app.set_ops_tor_failed(0);
        app.set_ops_under_way(0);
        app.set_contacts(model(Vec::new()));
        app.set_unread_contacts(0);
        app.set_contact_book_note(SharedString::new());
        app.set_contact_book_busy(false);
        app.set_contact_book_good(false);
        app.global::<crate::ui::Groups>().set_open(false);
        app.global::<crate::ui::Groups>().set_lines(model(Vec::new()));
        app.global::<crate::ui::ChatRead>().set_watermark(SharedString::new());
        app.set_signed_notice(SharedString::new());
        crate::show_problems(app, &crate::sync::Journal::default());
    }
}

/// A stretch of time in words: "45 s", "3 min 12 s", "1 h 02 min".
pub(crate) fn span_words(secs: u64) -> String {
    let (h, m, s) = (secs.checked_div(3600).unwrap_or(0), secs.checked_rem(3600).unwrap_or(0).checked_div(60).unwrap_or(0), secs.checked_rem(60).unwrap_or(0));
    if h > 0 {
        fill(tr("{} h {} min", "{} ч {} мин"), &[&h.to_string(), &format!("{m:02}")])
    } else if m > 0 {
        fill(tr("{} min {} s", "{} мин {} с"), &[&m.to_string(), &format!("{s:02}")])
    } else {
        fill(tr("{} s", "{} с"), &[&s.to_string()])
    }
}

/// What the mark under the buttons adds about time (O47): how long this
/// opening took to reach the tip, once it has; until then how long it has
/// been going. `good`: the mark says "VERIFIED" now. Gives the words and
/// what is to be remembered as the time it took.
pub(crate) fn opening_time(good: bool, since_opened: u64, synced_after: Option<u64>) -> (String, Option<u64>) {
    match (synced_after, good) {
        (Some(took), _) => (fill(tr("synced in {}", "синхронизация за {}"), &[&span_words(took)]), Some(took)),
        (None, true) => (fill(tr("synced in {}", "синхронизация за {}"), &[&span_words(since_opened)]), Some(since_opened)),
        (None, false) => (fill(tr("since opening: {}", "с входа прошло: {}"), &[&span_words(since_opened)]), None),
    }
}

#[derive(Default, PartialEq, Eq)]
enum RefreshState {
    #[default]
    Idle,
    Reading,
    ReadAgain,
}

impl RefreshState {
    fn begin(&mut self, after_action: bool) -> bool {
        if *self == Self::Idle {
            *self = Self::Reading;
            return true;
        }
        if after_action {
            *self = Self::ReadAgain;
        }
        false
    }

    fn finish(&mut self) -> bool {
        std::mem::take(self) == Self::Reading
    }
}

/// Runs `work` on a thread of its own and `done` on the window's thread.
fn spawn<T: Send + 'static>(app: &App, work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&App, T) + Send + 'static) {
    let weak = app.as_weak();
    let deliver = scoped_callback(move |(app, out)| done(&app, out));
    std::thread::spawn(move || {
        let out = work();
        let _ = weak.upgrade_in_event_loop(move |app| deliver((app, out)));
    });
}

fn nano(v: &Value) -> u64 {
    match v {
        Value::String(s) => s.parse().unwrap_or(0),
        other => other.as_u64().unwrap_or(0),
    }
}

fn field<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.get(key).unwrap_or(&Value::Null)
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex32(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(bytes.chunks(2)) {
        let s = std::str::from_utf8(pair).ok()?;
        *slot = u8::from_str_radix(s, 16).ok()?;
    }
    Some(out)
}

/// Who a payment went to, as far as the window can say: the contact it was
/// sent to by the wallet's own record, else what this window named when it
/// was prepared.
fn payee(f: &Flow, row: &SendRow) -> String {
    if row.orkoswap {
        return "OrkoSwap".into();
    }
    row.to
        .as_deref()
        .and_then(|key| contact_name(&f.contacts, key))
        .or_else(|| f.op_to.get(&row.op).map(|(who, _)| who.clone()))
        .unwrap_or_else(|| tr("Payment", "Отправка").into())
}

/// The words for a state with no place in the chain to name.
fn send_words(state: SendState) -> &'static str {
    match state {
        SendState::BeforeRestore => tr("from before the restore — cannot be confirmed, the money is reserved", "до восстановления — подтвердить нельзя, деньги в резерве"),
        SendState::Released => tr("reserve released manually; the payment may still go through", "резерв снят вручную, платёж всё ещё мог уйти"),
        SendState::WithIssuer => tr("you confirmed — whoever issued the invoice sends it to the network", "вы подтвердили — в сеть платёж отправляет тот, кто выставил счёт"),
        SendState::Prepared => status::awaits_reply(),
        SendState::Cancelled => status::cancelled(),
        SendState::OutcomeUnknown => tr("It is not known whether this payment went out. Check it before trying again.", "Неизвестно, ушёл ли платёж. Проверьте его, прежде чем платить снова."),
        SendState::AwaitsChain => tr("The wallet is checking the chain and will then finish. Funds are reserved.", "Кошелёк проверяет цепь, затем закончит платёж. Средства в резерве."),
        SendState::Signed | SendState::InNetwork => status::under_way(),
        SendState::InBlock | SendState::ProvedAtLeast(_) | SendState::FoundBy(_) | SendState::Proved(_) | SendState::Settled(_) | SendState::Gaining(_) =>
            status::settling(),
        SendState::Contested => tr("The outcome of this payment is not known yet. Do not pay again.", "Исход этого платежа ещё неизвестен. Не платите повторно."),
        SendState::Stopped => tr("not sent by itself — decide what to do with it", "сам не отправится — решите, что с ним делать"),
        SendState::Failed => tr("failed", "не прошёл"),
        SendState::Interrupted => interrupted_signing(),
        SendState::SessionEnded => tr("The exchange was cut short. Check this payment before starting a new Slatepack.", "Обмен прервался. Проверьте платёж перед новым обменом Slatepack."),
        SendState::AwaitsOwner => status::yours(),
        SendState::AwaitsWallet => status::sending(),
        SendState::Uncovered => tr("Could not verify this payment. Part of the kernel history is missing.", "Не удалось проверить платёж. Часть истории ядер недоступна."),
        SendState::ReadingHistory => tr("Checking payment in kernel history…", "Ищем подтверждение платежа в истории…"),
        SendState::Unrecognised => tr("state unknown", "состояние неизвестно"),
    }
}

#[cfg(test)]
fn send_state(state: &str, invoice: bool, locked: bool) -> (&'static str, i32) {
    let (state, tone) = SendState::named(state, invoice, locked);
    (send_words(state), shade(tone))
}

fn interrupted_signing() -> &'static str {
    tr("The payment was interrupted before it was confirmed. Nothing went out.", "Платёж прервался до подтверждения. Ничего не отправлено.")
}

#[cfg(test)]
fn outgoing_words(row: &SendRow) -> (&'static str, i32) {
    let (state, tone) = SendState::of(row);
    (send_words(state), shade(tone))
}

fn outgoing_caption(row: &SendRow, tip: Option<u64>, k_conf: u64) -> (String, i32) {
    let (state, tone) = SendState::in_history(row, tip, k_conf);
    let sub = match state {
        SendState::ProvedAtLeast(have) => fill(tr("Kernel proved in history · at least {} confirmations", "Ядро доказано по истории · не менее {} подтверждений"), &[&crate::sync::spaced(have)]),
        SendState::FoundBy(height) => fill(tr("found by the search for old money · in the chain by block {}", "найдено поиском давних денег · в цепи к блоку {}"), &[&crate::sync::spaced(height)]),
        SendState::Proved(have) => fill(tr("Kernel proved in history · confirmations: {}", "Ядро доказано по истории · подтверждений: {}"), &[&crate::sync::spaced(have)]),
        SendState::Settled(_) => status::sent().into(),
        SendState::Gaining(have) => status::confirming(have, k_conf),
        // the wallet's own mail says whether the request has left and whether it still waits
        SendState::Prepared => match row.delivery.as_deref() {
            Some("expired") => status::no_reply(),
            Some("queued" | "waiting_relay" | "queue_busy" | "queue_full") => status::sending(),
            _ => status::awaits_reply(),
        }.into(),
        other => send_words(other).to_string(),
    };
    (sub, shade(tone))
}

/// One message as the host gave it: from the wallet, time, words, state.
type Said = (bool, u64, String, String);

/// The words for what the wallet waits for before it signs.
trait SigningWords {
    fn words(self) -> &'static str;
}

impl SigningWords for SigningWait {
    fn words(self) -> &'static str {
        match self {
            Self::Ready => "",
            Self::Connection => tr("Waiting for a connection to verify the chain.", "Ждём подключения для проверки цепи."),
            Self::CatchUp => tr("Waiting for verification up to the chain tip.", "Ждём проверки цепи до вершины."),
            Self::Comparison => tr("The comparison point disagrees with the chain. Check it in Settings.", "Точка сверки расходится с цепью. Проверьте её в настройках."),
            Self::Preliminary => tr("Chain verification is still preliminary.", "Проверка цепи пока предварительная."),
            Self::Time => tr("Waiting for confirmed network time.", "Ждём подтверждения времени сети."),
            Self::Recovery => tr("Waiting for the search for your older funds to finish.", "Ждём окончания поиска ваших давних средств."),
        }
    }
}

fn signing_wait_error(error: &CallError) -> bool {
    matches!(error, CallError::Rpc { name, message, .. } if fly_ui_rules::send::waits_for_chain(name, message))
}

fn wait_for_signing_chain(app: &App) {
    app.set_sheet_busy(false);
    app.set_sheet_error(SharedString::new());
    app.set_signing_wait(SigningWait::CatchUp.words().into());
    refresh(app);
}

/// The line under the amount for money that is held: reserved by a
/// payment under way (its change comes back when the payment is in a
/// block, all of it when the payment is cancelled) or still maturing.
/// Empty when nothing is held.
pub(crate) fn held_line(reserved: u64, immature: u64, kept: u64) -> String {
    let mut parts = Vec::new();
    // what the owner marked is theirs and is not in "Available" (O51)
    if kept > 0 {
        parts.push(fill(tr("{} GRIN marked “not to be spent”", "{} GRIN помечены «не тратить»"), &[&amount(kept)]));
    }
    if reserved > 0 {
        parts.push(fill(tr("{} GRIN held by a payment under way", "{} GRIN заняты платежом в пути"), &[&amount(reserved)]));
    }
    if immature > 0 {
        parts.push(fill(tr("{} GRIN maturing", "{} GRIN созревают"), &[&amount(immature)]));
    }
    parts.join(" · ")
}

/// Explain a potential broadcast failure before signing.
fn sign_doubt_words(why: &str) -> String {
    fill(
        tr(
            "{}. A payment confirmed now may wait until Tor works again. You can confirm and wait; confirm and let this one payment go directly — the node then sees the address of your device; switch Tor off for all payments; or not confirm yet.",
            "{}. Если подтвердить сейчас, платёж может ждать, пока Tor заработает. Можно подтвердить и ждать; подтвердить и разрешить этому одному платежу уйти напрямую — тогда узел увидит адрес вашего устройства; выключить Tor для всех платежей; или пока не подтверждать.",
        ),
        &[why],
    )
}

/// Refresh connection details after a language change.
pub(crate) fn say_again(app: &App) {
    tor_way(app);
    connection::show(app);
}

/// K198: what stands under a signed payment about the direct way: said
/// only while the payment waits, Tor is in use, and the owner agreed.
fn direct_note(waiting: bool, agreed: bool, tor_off: bool) -> &'static str {
    if waiting && agreed && !tor_off {
        tr("You agreed that this payment goes directly when Tor fails to send it. The wallet remembers this for this payment.", "Вы согласились, что этот платёж уйдёт напрямую, если Tor его не отправит. Кошелёк помнит это для этого платежа.")
    } else {
        ""
    }
}

/// Finish a local invoice with the payer’s answer. If an invoice is open,
/// reject replies for any other invoice. `asker`: the window the reply was
/// pasted into.
fn finish_invoice(app: &App, asker: Asker, expected: Option<String>, reply: String) {
    let Some(client) = client() else { return };
    if reply.is_empty() {
        return sheet_error(app, tr("Paste the payer's answer", "Вставьте ответ плательщика"));
    }
    // the text may have been read only after its window was closed
    if asker.is_open(app) {
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
    }
    spawn(
        app,
        move || {
            let read = client.call("paycore.slate.read", json!({ "slate": reply }), QUICK)?;
            let id = match invoice_answer(read.get("stage").and_then(Value::as_str), text(&read, "slate_id"), expected.as_deref()) {
                Ok(id) => id,
                Err(why) => return Ok(Err(why)),
            };
            client.call("paycore.invoice.finalize", json!({ "slate_id": id, "slate": reply }), SIGN).map(|_| Ok(id))
        },
        move |app, out: Result<Result<String, &'static str>, CallError>| {
            let open = asker.is_open(app);
            asker.release(app);
            match out {
                Ok(Ok(id)) => {
                    if open { close_sheet(app); }
                    show_signed_notice(app, id, crate::clock::now());
                    refresh(app);
                }
                Ok(Err(why)) => answer_error(app, open, why),
                Err(CallError::Rpc { name, .. }) if name == "not_found" => answer_error(app, open, tr("This wallet made no such invoice", "Такого счёта этот кошелёк не выставлял")),
                Err(e) => answer_error(app, open, say_invoice(&e)),
            }
        },
    );
}

const SIGNED_NOTICE_TIME: Duration = Duration::from_secs(8);

fn show_signed_notice(app: &App, id: String, now: Instant) {
    with(|f| f.signed_invoice_notice = Some((id, now.checked_add(SIGNED_NOTICE_TIME).unwrap_or(now))));
    app.set_signed_notice(tr("The invoice payment is complete and goes to the network. Track it and its block confirmations in Payments.", "Оплата счёта завершена, платёж уходит в сеть. Отправку и подтверждения сети можно проверить в операциях.").into());
}

fn expire_signed_notice(app: &App, now: Instant, incoming: &[IncomingRow]) {
    let expired = with(|f| f.signed_invoice_notice.take_if(|(id, until)| {
        now >= *until || incoming.iter().any(|row| row.slate_id == *id
            && (row.in_chain() || row.status == "confirmed"))
    }).is_some());
    if expired {
        app.set_signed_notice(SharedString::new());
    }
}

/// Validate the reply stage and match the open invoice, if any.
fn invoice_answer(stage: Option<&str>, id: Option<String>, expected: Option<&str>) -> Result<String, &'static str> {
    if stage != Some("I2") {
        return Err(tr("This is not a payer's answer to an invoice", "Это не ответ плательщика на счёт"));
    }
    let id = id.ok_or(tr("The answer does not name its invoice", "В ответе не назван счёт"))?;
    if expected.is_some_and(|e| e != id) {
        return Err(tr("This answers another invoice", "Это ответ на другой счёт"));
    }
    Ok(id)
}

fn contact_phrase_mismatch(mismatches: &std::collections::BTreeMap<String, String>, contact: &ContactRec) -> bool {
    contact.address.as_ref().is_some_and(|address| {
        mismatches.get(&contact.key) == Some(address)
    })
}

/// The key of the contact currently being checked against its saved details.
fn contact_for_check(app: &App) -> Option<String> {
    let stored = app.get_contact_stored_address();
    let npub = app.get_contact_stored_key();
    if app.get_sheet() != 6 || stored.is_empty() || npub.is_empty()
        || app.get_contact_edit_address().trim() != stored.as_str() {
        return None;
    }
    with(|f| {
        let key = f.edit_key.as_ref()?;
        f.contacts.iter().find(|c| &c.key == key && c.npub == npub.as_str()
            && c.address.as_deref() == Some(stored.as_str())).map(|c| c.key.clone())
    })
}

/// The wallet's six words in order. Display only a complete, valid list.
fn code_line(answer: &Value) -> String {
    let words: Vec<&str> = answer.get("words").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).filter(|w| !w.is_empty() && w.len() <= 8 && w.chars().all(|c| c.is_ascii_lowercase())).collect();
    if words.len() == 6 {
        words.join(" – ")
    } else {
        String::new()
    }
}

fn remove_contacts(app: &App, keys: Vec<String>) {
    let Some(client) = client() else { return };
    if keys.is_empty() {
        return;
    }
    // a conversation that goes is not left on the screen
    apart::close_keys(&keys);
    if with(|f| f.chat.as_ref().is_some_and(|open| keys.contains(open))) {
        with(|f| f.chat = None);
        glaux::conversation_changed(app);
        app.set_chat_key(SharedString::new());
        app.set_chat_index(-1);
        app.set_chat_lines(model(Vec::new()));
    }
    app.set_sheet_error(SharedString::new());
    let asker = Asker::now(app);
    spawn(
        app,
        move || {
            // one that has to stay does not keep the others
            let mut stays = Ok(());
            for key in keys {
                if let Err(e) = client.call("paycore.contacts.remove", json!({ "key": key }), QUICK) {
                    let gone = matches!(e, CallError::Gone);
                    if stays.is_ok() { stays = Err(e); }
                    if gone { break; }
                }
            }
            stays
        },
        move |app, out| {
            if let Err(e) = out {
                answer_error(app, asker.is_open(app) && app.get_sheet() != 0, say(&e));
            }
            refresh(app);
        },
    );
}

fn contact_address_key(typed: &str, testnet: bool) -> Result<String, &'static str> {
    let parsed = address(typed)
        .map_err(|_| tr("Broken address: check all of it", "Адрес с ошибкой: проверьте его целиком"))?;
    if parsed.testnet != testnet {
        return Err(tr("An address of the other network", "Адрес из другой сети"));
    }
    key_of_address(&parsed)
        .map(|key| hex(&key))
        .ok_or_else(|| tr("This is not a Grin wallet address", "Это не адрес кошелька Grin"))
}

/// Validate the entire batch before importing any contacts. Preserve row
/// alignment, skipping the matching address when a key line is empty.
fn contact_list(keys: &str, addresses: &str, testnet: bool) -> Result<Vec<Value>, String> {
    let mut addresses = addresses.lines();
    let mut out = Vec::new();
    for (line, key) in keys.lines().map(str::trim).enumerate() {
        let typed = addresses.next().unwrap_or_default().trim();
        if key.is_empty() {
            continue;
        }
        let at = line.saturating_add(1).to_string();
        if !key.starts_with("npub1") {
            return Err(fill(tr("Line {}: a message key starts with npub1", "Строка {}: ключ для сообщений начинается с npub1"), &[&at]));
        }
        let mut params = json!({ "npub": key });
        if !typed.is_empty() {
            let key = contact_address_key(typed, testnet).map_err(|_| fill(tr("Line {}: the address is broken or of the other network", "Строка {}: адрес с ошибкой или из другой сети"), &[&at]))?;
            if let Some(fields) = params.as_object_mut() {
                fields.insert("address".into(), Value::String(key));
            }
        }
        out.push(params);
    }
    if out.is_empty() {
        return Err(tr("There is no message key in the list", "В списке нет ни одного ключа для сообщений").into());
    }
    if out.len() > 200 {
        return Err(tr("At most 200 contacts at once", "Не больше 200 контактов за раз").into());
    }
    Ok(out)
}

fn outgoing_action(row: &SendRow) -> OpRef {
    if row.invoice { return OpRef::None; }
    if row.state == "prepared" && !row.signed && !row.locked && !row.session_expired {
        return OpRef::Send(row.op.clone());
    }
    if row.signed {
        let waiting = row.state == "finalized" && row.kernel_height.is_none() && row.replaced_by.is_none();
        return OpRef::Signed { op: row.op.clone(), waiting, stopped: row.state == "stopped" };
    }
    OpRef::None
}

#[derive(Debug, PartialEq, Eq)]
struct CollectPreview {
    inputs: Option<Vec<String>>,
    count: u64,
    amount: u64,
    fee: u64,
    quote: Value,
}

impl CollectPreview {
    fn read(value: &Value, inputs: Option<Vec<String>>) -> Option<Self> {
        let count = value.get("inputs")?.as_u64()?;
        let amount = value.get("amount")?.as_str()?.parse().ok()?;
        let fee = value.get("fee")?.as_str()?.parse().ok()?;
        let minimum = if inputs.is_some() { 1 } else { 2 };
        if count < minimum || amount == 0 || inputs.as_ref().is_some_and(|items| usize::try_from(count).ok() != Some(items.len())) {
            return None;
        }
        Some(Self { inputs, count, amount, fee, quote: value.clone() })
    }

    fn execution(&self) -> Value {
        match &self.inputs {
            Some(inputs) => json!({ "quote": self.quote, "inputs": inputs }),
            None => json!({ "quote": self.quote }),
        }
    }
}

fn collect_params(inputs: Option<&[String]>, plan: bool) -> Value {
    match inputs {
        Some(inputs) => json!({ "inputs": inputs, "plan": plan }),
        None => json!({ "plan": plan }),
    }
}

fn reviewed_collect_inputs(f: &Flow) -> Option<Vec<String>> {
    if f.picked.is_empty() {
        return None;
    }
    let mut inputs: Vec<_> = f.outputs.iter()
        .filter(|out| out.state == "spendable" && !out.kept && f.picked.contains(&out.commit))
        .map(|out| out.commit.clone()).collect();
    inputs.sort_unstable();
    (inputs.len() == f.picked.len()).then_some(inputs)
}

fn ask_collect(app: &App, selected: bool) {
    if app.get_sheet() != 13 || app.get_collect_busy() {
        return;
    }
    let Some(client) = client() else { return };
    let inputs = if selected {
        let Some(items) = with(|f| reviewed_collect_inputs(f)) else {
            return sheet_error(app, tr("Select spendable outputs.", "Выберите доступные выходы."));
        };
        Some(items)
    } else {
        None
    };
    with(|f| f.collect_preview = None);
    app.set_sheet_error(SharedString::new());
    app.set_collect_plan(SharedString::new());
    app.set_collect_done(SharedString::new());
    app.set_collect_busy(true);
    let params = collect_params(inputs.as_deref(), true);
    spawn(app, move || client.call("paycore.outputs.collect", params, QUICK), move |app, out| {
        app.set_collect_busy(false);
        if app.get_sheet() != 13 {
            return;
        }
        match out {
            Ok(plan) => {
                if let Some(preview) = CollectPreview::read(&plan, inputs) {
                    app.set_collect_plan(collect_words(preview.count, preview.amount, preview.fee).into());
                    with(|f| f.collect_preview = Some(preview));
                } else {
                    sheet_error(app, tr("The wallet did not return a collection plan.", "Кошелёк не вернул расчёт сбора выходов."));
                }
            }
            Err(err) => sheet_error(app, say(&err)),
        }
    });
}

fn collect_words(count: u64, into: u64, fee: u64) -> String {
    fill(
        tr(
            "Collect {} outputs into one of {} GRIN? The fee is {} GRIN. It is one transaction: whoever looks at the chain sees that these outputs had one owner, and that cannot be taken back. Marked outputs are left alone.",
            "Собрать выходы ({} шт.) в один на {} GRIN? Комиссия {} GRIN. Это одна транзакция: по ней в цепи видно, что у этих выходов был один владелец, и назад этого не вернуть. Помеченные выходы не трогаются.",
        ),
        &[&count.to_string(), &amount(into), &amount(fee)],
    )
}

fn recipient_and_fee(received: u64, fee: u64) -> String {
    fill(
        tr("Recipient gets {} GRIN · Network fee {} GRIN", "Получатель получит {} GRIN · Комиссия сети {} GRIN"),
        &[&amount(received), &amount(fee)],
    )
}

/// The wallet's outputs on the screen, with the owner's marks and the
/// choice for the payment being prepared (O51).
fn show_outputs(app: &App) {
    let (lines, sum, marked, picked_count) = with(|f| {
        let lines: Vec<crate::ui::OutLine> = f
            .outputs
            .iter()
            .map(|o| crate::ui::OutLine {
                amount: amount(o.value).into(),
                block: crate::sync::spaced(o.height).into(),
                state: match (o.returned, o.state.as_str()) {
                    (false, state) => out_state(state).into(),
                    (true, "spendable") => tr("came back after it was spent", "вернулась после траты").into(),
                    (true, state) => format!("{} · {}", out_state(state), tr("came back after it was spent", "вернулась после траты")).into(),
                },
                free: o.state == "spendable",
                held: o.state == "reserved",
                kept: o.kept,
                picked: f.picked.contains(&o.commit),
                key: o.key_index.map(|n| n.to_string()).unwrap_or_default().into(),
                account: match o.main_account {
                    None => 0,
                    Some(true) => 1,
                    Some(false) => 2,
                },
            })
            .collect();
        let chosen: Vec<&OutRow> = f.outputs.iter().filter(|o| f.picked.contains(&o.commit)).collect();
        let sum = chosen.iter().fold(0u64, |sum, o| sum.saturating_add(o.value));
        (lines, (!chosen.is_empty()).then(|| amount(sum)), chosen.iter().any(|o| o.kept), chosen.len())
    });
    app.set_outs(model(lines));
    let (hidden, ready) = with(|f| (f.outputs.iter().filter(|o| o.main_account == Some(false)).count(), f.standard_ready));
    let standard = app.global::<crate::ui::StandardKeys>();
    standard.set_hidden(i32::try_from(hidden).unwrap_or(i32::MAX));
    standard.set_ready(ready);
    app.set_picked_sum(sum.unwrap_or_default().into());
    app.set_picked_kept(marked);
    app.set_picked_count(i32::try_from(picked_count).unwrap_or(i32::MAX));
    if !marked {
        // the word is for one payment and one choice: it does not linger
        app.set_spend_kept(false);
    }
    if app.get_sheet() == 1 {
        app.invoke_send_quote();
    }
}

fn clear_output_choice(app: &App) {
    with(|f| f.picked.clear());
    show_outputs(app);
}

fn show_auto(app: &App, setting: Option<bool>) {
    app.set_auto_known(setting.is_some());
    app.set_auto_on(setting == Some(true));
    app.set_auto_receive(match setting {
        Some(true) => tr("Verified Nostr contacts are accepted automatically. Direct Tor payments require your approval.", "Платежи от подтверждённых контактов Nostr принимаются автоматически. Входящие напрямую по Tor требуют вашего согласия."),
        Some(false) => tr("off: you accept each payment", "выключен: каждый платёж принимаете вы"),
        None => tr("auto-receive status unavailable", "состояние автоприёма неизвестно"),
    }.into());
    if let Some(why) = with(|f| f.auto_refused.clone()) { app.set_auto_receive(why.into()); }
}

/// The rest of the window's wiring for payments (split from the function
/// above only for its length).
fn install_rest(app: &App) {
    let weak = app.as_weak();
    app.on_cancel_payment(move || {
        let Some(app) = weak.upgrade() else { return };
        let Some(flow) = with(|f| f.send.clone()) else { return };
        cancel_op(&app, flow.op, false, false);
    });

    // a payment locked after a restore: the user read the warning and gives it up
    let weak = app.as_weak();
    app.on_release_payment(move || {
        let Some(app) = weak.upgrade() else { return };
        let Some(op) = with(|f| f.release.clone()) else { return };
        cancel_op(&app, op, true, false);
    });

    payment_request::wire(app);
    payment_request::wire_asks(app);
    // receive by text
    let weak = app.as_weak();
    app.on_receive_read(move |typed| {
        let Some(app) = weak.upgrade() else { return };
        let slate = crate::recognise::pack(&typed).to_string();
        if slate.is_empty() {
            return sheet_error(&app, tr("Paste the sender's text", "Вставьте текст отправителя"));
        }
        if payment_request::is_request(&slate) {
            open_invoice(&app, slate);
        } else if payment_request::is_reply(&slate) {
            payment_request::receive(&app, slate);
        } else {
            open_incoming(&app, ReceiveFlow { slate, id: None, tor_slate_id: None });
        }
    });

    // an invoice: the user agreed to the numbers on the screen
    let weak = app.as_weak();
    app.on_invoice_pay(move || {
        let Some(app) = weak.upgrade() else { return };
        let Some(flow) = with(|f| f.invoice.clone()) else { return };
        if app.get_sheet() != 10 || app.get_sheet_busy() { return; }
        pay_invoice(&app, flow);
    });

    let weak = app.as_weak();
    app.on_incoming_accept(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() != 5 || app.get_sheet_busy() { return; }
        let Some(flow) = with(|f| f.receive.clone()) else { return };
        let Some(client) = client() else { return };
        let id = flow.id.clone();
        let tor_request = id.as_deref().and_then(tor_ask);
        if id.as_ref().is_some_and(|id| !with(|f| f.incoming.iter()
            .any(|i| &i.id == id && i.slate == flow.slate && i.active_at(chat::unix_now()))))
        {
            return sheet_error(&app, tr("This request is no longer waiting for approval.", "Этот запрос больше не ждёт подтверждения."));
        }
        if tor_request.is_some() && flow.tor_slate_id.is_none() {
            return sheet_error(&app, tr("This is not a payment that can be accepted", "Это не платёж, который можно принять"));
        }
        app.set_sheet_busy(true);
        let asked = flow.clone();
        let (who, what) = incoming_label(&app, id.as_deref());
        spawn(
            &app,
            move || {
                let (s2, delivery) = if let Some(ask) = tor_request {
                    let answered = client.call("paycore.onion.accept", json!({ "id": ask, "slate_id": flow.tor_slate_id }), SIGN)?;
                    let queued = answered.get("reply_queued").and_then(Value::as_bool) == Some(true);
                    (text(&answered, "slate").unwrap_or_default(), if queued { ReplyDelivery::Accepted } else { ReplyDelivery::Manual })
                } else {
                    let drafted = client.call("paycore.receive.draft", json!({ "slate": flow.slate }), SIGN)?;
                    let s2 = text(&drafted, "slate").unwrap_or_default();
                    let delivery = if let Some(id) = &flow.id {
                        reply_delivery(&client.call("paycore.delivery.reply", json!({ "id": id, "slate": s2 }), SIGN)?)
                    } else {
                        ReplyDelivery::Manual
                    };
                    (s2, delivery)
                };
                // which payment this reply belongs to, to show it again from "All payments"
                let reply_of = client.call("paycore.slate.read", json!({ "slate": s2 }), QUICK).ok().and_then(|r| text(&r, "slate_id"));
                Ok::<_, CallError>((s2, reply_of, delivery))
            },
            move |app, out| {
                let same = with(|f| f.receive.as_ref().is_some_and(|shown| shown.id == asked.id && shown.slate == asked.slate));
                // the window may be closed by now, or ask about another payment
                let open = same && app.get_sheet() == 5;
                match out {
                    Ok((s2, reply_of, delivery)) => {
                        refresh(app);
                        if delivery == ReplyDelivery::Unconfirmed {
                            return answer_error(app, open, tr(
                                "Reply delivery and queuing are unconfirmed. Retry to send the same saved reply.",
                                "Отправка и постановка в очередь не подтверждены. Повторите приём, чтобы отправить тот же сохранённый ответ.",
                            ));
                        }
                        with(|f| {
                            if let Some(slate_id) = reply_of {
                                f.replies.insert(slate_id, s2.clone());
                            }
                            if same { f.receive = None; }
                            if let Some(id) = &id {
                                f.incoming.retain(|i| &i.id != id);
                            }
                        });
                        notices::decided(app, true, &who, &what);
                        if delivery == ReplyDelivery::Accepted {
                            if open { close_sheet(app); }
                        } else if delivery == ReplyDelivery::Expired {
                            answer_error(app, open, tr("The reply window has expired. Delivery was not confirmed.", "Срок отправки ответа истёк. Доставка не подтверждена."));
                        } else if !open {
                            // its window is gone, but the sender still needs the text
                            app.set_wait_note(tr("The reply to a payment you accepted is saved, but its delivery is not confirmed. Open the payment in All payments, press “Show the Slatepack text” and pass the text to the sender by hand.", "Ответ на принятый вами платёж сохранён, но его доставка не подтверждена. Откройте платёж во «Всех операциях», нажмите «Показать текст Slatepack» и передайте текст отправителю вручную.").into());
                        } else {
                            let help = if delivery == ReplyDelivery::Saved {
                                tr("The reply is saved. Delivery is unconfirmed. The wallet can retry or you can pass this same reply to the sender.", "Ответ сохранён. Доставка не подтверждена. Кошелёк может повторить отправку. Можно передать этот же ответ отправителю вручную.")
                            } else if tor_request.is_some() {
                                tr("The reply was saved. Tor did not confirm it queued the reply. Pass this Slatepack to the sender by hand.", "Ответ сохранён. Tor не подтвердил, что взял его к отправке. Передайте этот Slatepack отправителю вручную.")
                            } else {
                                tr("Pass this text to the sender. The money arrives when they confirm the payment and it is in a block.", "Передайте этот текст отправителю. Деньги придут, когда он подтвердит платёж и тот попадёт в блок.")
                            };
                            show_out(app, tr("Reply to the sender", "Ответ отправителю"), help, &s2, false);
                        }
                    }
                    Err(e) => {
                        // The draft may be durable even when sending its reply failed.
                        refresh(app);
                        answer_error(app, open, say_tor(&e));
                    }
                }
            },
        );
    });

    let weak = app.as_weak();
    app.on_incoming_decline(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() { return; }
        let Some(id) = with(|f| f.receive.as_ref()?.id.clone()) else {
            with(|f| f.receive = None);
            return close_sheet(&app);
        };
        let Some(client) = client() else { return };
        let request = id.clone();
        let (who, what) = incoming_label(&app, Some(&id));
        app.set_sheet_busy(true);
        spawn(&app, move || match tor_ask(&request) {
            Some(ask) => client.call("paycore.onion.decline", json!({ "id": ask }), QUICK),
            None => client.call("paycore.delivery.ack", json!({ "id": request }), QUICK),
        }, move |app, out| {
            let same = with(|f| f.receive.as_ref().and_then(|flow| flow.id.as_ref()) == Some(&id));
            if out.is_ok() {
                with(|f| {
                    f.incoming.retain(|i| i.id != id);
                    if same { f.receive = None; }
                });
                if same && app.get_sheet() == 5 { close_sheet(app); }
                notices::decided(app, false, &who, &what);
                refresh(app);
            } else if same {
                let why = tr("Decline was not confirmed. Check the request and retry.", "Отказ не подтверждён. Проверьте запрос и повторите попытку.");
                let why = match &out { Err(e) => format!("{why} {}", say(e)), Ok(_) => why.to_owned() };
                answer_error(app, app.get_sheet() == 5, why);
            }
            if same { app.set_sheet_busy(false); }
        });
    });

    // a new contact
    let weak = app.as_weak();
    app.on_contact_add(move |typed_name, npub, typed_address| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() != 6 || app.get_sheet_busy() { return; }
        let Some(reviewed_card) = card_ui::review_save(&app, npub.trim(), typed_address.trim()) else { return };
        let typed_name = typed_name.trim().to_string();
        if typed_name.is_empty() {
            return sheet_error(&app, tr("Type a name", "Впишите имя"));
        }
        let mut params = match reviewed_card {
            card_ui::Save::Replace(contact) => json!({ "key": contact.key, "name": contact.raw_name }),
            card_ui::Save::Ordinary => match with(|f| f.edit_key.clone()) {
                Some(key) => json!({ "key": key, "name": typed_name }),
                None => {
                    let npub = npub.trim().to_string();
                    if !npub.starts_with("npub1") {
                        return sheet_error(&app, tr("A message key starts with npub1", "Ключ для сообщений начинается с npub1"));
                    }
                    json!({ "npub": npub, "name": typed_name })
                }
            },
        };
        let typed_address = typed_address.trim();
        if !typed_address.is_empty() {
            let Some(testnet) = with(|f| f.testnet) else { return sheet_error(&app, tr("Wallet network unavailable", "Сеть кошелька недоступна")) };
            let key = match contact_address_key(typed_address, testnet) {
                Ok(key) => key,
                Err(reason) => return sheet_error(&app, reason),
            };
            if let Some(fields) = params.as_object_mut() {
                fields.insert("address".into(), Value::String(key));
            }
        }
        let Some(client) = client() else { return };
        let saved = text(&params, "key").or_else(|| text(&params, "npub"));
        let adding = params.get("key").is_none();
        let added_name = typed_name.clone();
        let method = if params.get("key").is_some() { "paycore.contacts.set" } else { "paycore.contacts.add" };
        app.set_sheet_busy(true);
        let asker = Asker::now(&app);
        spawn(
            &app,
            move || client.call(method, params, QUICK),
            move |app, out| {
                let open = asker.is_open(app);
                asker.release(app);
                match out {
                    Ok(result) if result.get("added") == Some(&Value::Bool(false)) => {
                        answer_error(app, open, fill(tr("Already in contacts: {}", "Уже в контактах: {}"), &[saved.as_deref().unwrap_or_default()]));
                    }
                    Ok(_) => {
                        if let Some(saved) = saved {
                            if adding {
                                contact_phrase::after_add(app, saved.clone());
                                notices::note(app, notices::BOOK, &fill(tr("Contact added: {}", "Контакт добавлен: {}"), &[&added_name]), "");
                            }
                            with(|f| f.phrase_checks.saved(saved));
                        }
                        if open { close_sheet(app); }
                        refresh(app);
                    }
                    Err(CallError::Rpc { name, .. }) if name == "invalid_params" => answer_error(app, open, tr("Broken message key", "Ключ для сообщений с ошибкой")),
                    Err(e) => answer_error(app, open, say(&e)),
                }
            },
        );
    });

    // «Ждут вас»
    let weak = app.as_weak();
    app.on_act(move |index, yes| {
        let Some(app) = weak.upgrade() else { return };
        let Some(wait) = usize::try_from(index).ok().and_then(|i| with(|f| f.waits.get(i).cloned())) else { return };
        app.set_sheet_error(SharedString::new());
        app.set_wait_note(SharedString::new());
        // What cannot be taken back is asked for twice, and both times for the
        // same payment: the list can move between two looks at it.
        let final_step = match (&wait, yes) {
            (Wait::Reply(op), false) | (Wait::Sent(op), _) => Some(op.clone()),
            (Wait::Incoming(inc), false) => Some(inc.id.clone()),
            (Wait::Ask(ask), false) => Some(ask.thread.clone()),
            _ => None,
        };
        // a press of long ago is no first press
        let asked = with(|f| f.wait_asked.take()).filter(|(_, at)| crate::clock::since(*at) < Duration::from_secs(60)).map(|(id, _)| id);
        if final_step.is_some() && asked != final_step {
            with(|f| f.wait_asked = final_step.map(|id| (id, crate::clock::now())));
            app.set_wait_note(tr("Press the same button once more to do it.", "Нажмите ту же кнопку ещё раз, чтобы это сделать.").into());
            return;
        }
        match (wait, yes) {
            (Wait::Sign(op), _) => open_sign(&app, SendFlow { op, slate_id: None }, None),
            (Wait::Card { id, .. }, _) => card_ui::open_introduction(&app, id),
            (Wait::Ask(ask), yes) => find_people::answer(&app, ask, yes),
            (Wait::Doubt { id, .. }, _) => meet::ask(&app, &id),
            (Wait::Point(_), _) => app.invoke_make_point(),
            (Wait::KernelHistory { op, bytes }, true) => {
                let Some(client) = client() else { return };
                spawn(&app, move || client.call("paycore.history.download_kernel", json!({ "op": op, "bytes": bytes.to_string() }), QUICK), |app, result| {
                    if let Err(err) = result {
                        app.set_wait_note(say(&err).into());
                    }
                    refresh(app);
                });
            }
            (Wait::KernelHistory { .. }, false) => {}
            (Wait::Unsent(op), _) => show_signed(&app, op, true, false),
            (Wait::Reply(op), true) => reopen_by_hand(&app, op),
            (Wait::Reply(op), false) | (Wait::Sent(op), _) => cancel_op(&app, op, false, true),
            (Wait::Locked { op, amount: value, session_expired }, _) => {
                let why = if session_expired {
                    tr("The wallet closed before the result of the payment of {} GRIN was saved in this profile. This Slatepack can no longer be used. Check the original payment and its reserve before starting another exchange.", "Кошелёк закрылся раньше, чем сохранил в этом профиле результат платежа на {} GRIN. Этот Slatepack больше не пригоден. Проверьте исходный платёж и его резерв перед новым обменом.")
                } else {
                    tr("A payment of {} GRIN was prepared before this wallet was restored from an older copy. The wallet no longer knows whether it was confirmed after that copy was taken, so it will not confirm it again and keeps the money in reserve.", "Платёж {} GRIN был подготовлен до того, как этот кошелёк восстановили из старой копии. Кошелёк больше не знает, подтверждали ли его после снятия копии, поэтому не подтвердит его повторно и держит деньги в резерве.")
                };
                app.set_rel_note(fill(why, &[&amount(value)]).into());
                with(|f| f.release = Some(op));
                app.set_sheet_busy(false);
                app.set_sheet(11);
            }
            (Wait::Incoming(inc), true) if waiting_amount(&inc.id).is_some() && !app.global::<crate::ui::WordsFirst>().get_due() => {
                with(|f| f.accept_at_once = Some(inc.id.clone()));
                open_incoming(&app, ReceiveFlow { slate: inc.slate, id: Some(inc.id), tor_slate_id: None });
            }
            (Wait::Incoming(inc), true) => open_incoming(&app, ReceiveFlow { slate: inc.slate, id: Some(inc.id), tor_slate_id: None }),
            (Wait::Incoming(inc), false) => {
                with(|f| f.receive = Some(ReceiveFlow { slate: inc.slate, id: Some(inc.id), tor_slate_id: None }));
                app.invoke_incoming_decline();
            }
        }
    });

    let weak = app.as_weak();
    let for_edit = app.as_weak();
    app.on_sheet_closed(move |sheet| {
        if let Some(app) = weak.upgrade() {
            app.set_sheet_busy(false);
            app.global::<crate::ui::Files>().invoke_clear_export();
            if sheet == 1 {
                deals::send_closed();
                send_fee::close(&app);
                clear_output_choice(&app);
            }
            // a question about collecting is not kept for the next opening
            if sheet == 13 {
                clear_output_choice(&app);
                with(|f| f.collect_preview = None);
            }
            app.set_collect_plan(SharedString::new());
            app.set_collect_done(SharedString::new());
        }
        with(|f| {
            f.sheet_turn = f.sheet_turn.wrapping_add(1);
            f.receive = None;
            f.invoice = None;
            f.invoice_pending = None;
            f.release = None;
            f.issued = None;
            // an agreement given ahead of a block goes with the window it was given in
            f.deferred = None;
            f.deferred_at = None;
        });
        if let Some(app) = for_edit.upgrade() {
            card_ui::reset(&app);
        }
    });
    // any way a window is left, not only its own button: the same for the agreement
    let weak = app.as_weak();
    app.on_sheet_changed(move || {
        drop_deferred();
        if let Some(app) = weak.upgrade() {
            if app.get_sheet() == 6 {
                card_ui::check_v2(&app);
            } else if app.get_contact_v2_open() || app.get_contact_v2_available() {
                card_ui::clear_v2(&app);
            }
            address_book::sheet_changed(&app);
        }
    });
}

fn give_up_incoming(app: &App, slate: String) {
    app.global::<crate::ui::OpCancel>().set_error(SharedString::new());
    let Some(client) = client() else { return };
    spawn(app, move || client.call("paycore.receive.abandon", json!({ "slate_id": slate }), QUICK), |app, out| match out {
        Ok(_) => refresh(app),
        Err(e) => {
            let note: SharedString = say(&e).into();
            app.global::<crate::ui::OpCancel>().set_error(note.clone());
            app.set_wait_note(note);
        }
    });
}

// A list action can finish while another payment is open.
fn forget_cancelled(f: &mut Flow, op: &str) {
    if f.send.as_ref().is_some_and(|flow| flow.op == op) {
        f.send = None;
    }
    if f.release.as_deref() == Some(op) {
        f.release = None;
    }
}

/// Cancel a preparation or release a reserve after restoring. From a list
/// the refusal belongs above the list, and no sheet should close.
fn cancel_op(app: &App, op: String, release: bool, listed: bool) {
    app.global::<crate::ui::OpCancel>().set_error(SharedString::new());
    let Some(client) = client() else { return };
    if !listed {
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
    }
    let params = cancel_params(&op, release);
    spawn(
        app,
        move || client.call("paycore.send.cancel", params, QUICK),
        move |app, out| {
            // the window that asked may be closed by now, or show another payment
            let sheet = if release { 11 } else { 3 };
            let open = !listed && app.get_sheet() == sheet && with(|f| {
                let shown = if release { f.release.as_deref() } else { f.send.as_ref().map(|flow| flow.op.as_str()) };
                shown == Some(op.as_str())
            });
            match out {
                Ok(_) => {
                    with(|f| forget_cancelled(f, &op));
                    if open {
                        close_sheet(app);
                    }
                    refresh(app);
                }
                Err(e) if listed => {
                    let note: SharedString = say_cancel(&e).into();
                    app.global::<crate::ui::OpCancel>().set_error(note.clone());
                    app.set_wait_note(note);
                }
                Err(e) => answer_error(app, open, say_cancel(&e)),
            }
        },
    );
}

/// [`say`] for letting a payment go.
fn say_cancel(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, .. } if name == "refused" => tr("The wallet will not let this payment go: it is already confirmed, already cancelled, or locked after a restore. Look at it in the payments", "Кошелёк не отпускает этот платёж: вы или кошелёк его уже подтвердили, он отменён или заблокирован после восстановления. Посмотрите его в операциях").into(),
        _ => say(err),
    }
}

/// Opens a payment passed on by hand again: its text, as the wallet keeps
/// it, and a place for the recipient's reply. Works for a payment prepared
/// in an earlier run of the window too.
fn reopen_by_hand(app: &App, op: String) {
    let Some(client) = client() else { return };
    let asker = Asker::now(app);
    spawn(
        app,
        move || client.call("paycore.send.review", json!({ "op": op }), QUICK).map(|review| (op, review)),
        move |app, out| {
            let (op, review) = match out {
                Ok(found) => found,
                Err(e) => return app.set_wait_note(say_cancel(&e).into()),
            };
            // another window was opened meanwhile: it is not replaced
            if !asker.is_open(app) { return; }
            if review.get("request_id").is_some_and(Value::is_string) {
                return payment_request::show_payment_text(app, op, &review);
            }
            let (Some(slate), Some(id)) = (text(&review, "slate").filter(|t| !t.is_empty()), text(&review, "slate_id")) else {
                return app.set_wait_note(tr("The wallet did not give the payment's text", "Кошелёк не выдал текст платежа").into());
            };
            let can_tor = with(|f| f.onion) && review.get("receiver_address").is_some_and(|a| !a.is_null())
                // a payment to a contact goes only the way it was made for
                && review.get("to_contact").and_then(Value::as_bool) != Some(true);
            with(|f| f.send = Some(SendFlow { op, slate_id: Some(id) }));
            show_out(app, tr("Pass on to the recipient", "Передайте получателю"), tr("The payment text, if the recipient lost it. Paste their reply below.", "Текст платежа, если получатель его потерял. Его ответ вставьте ниже."), &slate, true);
            app.set_out_can_tor(can_tor);
        },
    );
}

/// Legacy reminder for hosts without a shared connection choice (O43).
#[allow(non_snake_case)]
fn WAITING_NOTE() -> &'static str {
    tr(
        "The payment is ready but not in a block yet. The wallet keeps sending it through Tor by itself. If Tor does not come up, choose below: wait for Tor and try again; send this one payment directly — the node then sees the address of your device; or switch Tor off for everything, so that you are not asked again. This text can be passed to the recipient to show that your part is done.",
        "Платёж готов, но в блок ещё не попал. Кошелёк сам отправляет его через Tor снова. Если Tor не поднимается, выберите ниже: ждать Tor и попробовать ещё раз; отправить этот один платёж напрямую — тогда узел увидит адрес вашего устройства; или выключить Tor для всех операций, чтобы не выбирать каждый раз. Этот текст можно передать получателю: он покажет, что ваша часть сделана.",
    )
}

fn waiting_signed_note() -> &'static str {
    if !connection::managed() { return WAITING_NOTE(); }
    tr(
        "Waiting for a block. You can share this text to show that your part is done.",
        "Ждём блок. Этот текст можно передать: он покажет, что ваша часть сделана.",
    )
}

fn stopped_note() -> &'static str {
    tr(
        "The wallet does not send this payment by itself. Its money is free in the chain again, although the payment had failed or had already been paid. Ask the recipient first: if they have the money, they would get it twice. Then send it, or send the money back to yourself from the payment's details.",
        "Сам кошелёк этот платёж не отправит. Его деньги в цепи снова свободны, хотя раньше он не прошёл или уже был оплачен. Сначала спросите получателя: если деньги у него есть, он получил бы их дважды. Потом отправьте платёж или верните деньги себе в его подробностях.",
    )
}

/// The final text of a payment this wallet signed (K191), and - while it
/// waits for a block - what can be done about it.
/// `stopped`: the wallet does not send it by itself, only the owner does.
fn show_signed(app: &App, op: String, waiting: bool, stopped: bool) {
    let Some(client) = client() else { return };
    let asked = op.clone();
    let asker = Asker::now(app);
    spawn(app, move || client.call("paycore.send.result", json!({ "op": asked }), QUICK), move |app, out| {
        let Some(result) = out.ok() else {
            return app.set_wait_note(tr("The wallet did not give the payment's text", "Кошелёк не выдал текст платежа").into());
        };
        let Some(slate) = text(&result, "slate").filter(|t| !t.is_empty()) else {
            return app.set_wait_note(tr("The wallet did not give the payment's text", "Кошелёк не выдал текст платежа").into());
        };
        if !asker.is_open(app) { return; }
        let note = if stopped { stopped_note() } else if waiting { waiting_signed_note() } else { tr("The final text of this payment.", "Итоговый текст этого платежа.") };
        let number = |key| result.get(key).and_then(Value::as_str)?.parse::<u64>().ok();
        let note = match (number("amount"), number("fee")) {
            (Some(received), Some(fee)) => format!("{}\n{note}", recipient_and_fee(received, fee)),
            _ => note.to_string(),
        };
        show_out(app, tr("Final text of the payment", "Итоговый текст платежа"), &note, &slate, false);
        // K198: an agreement given once is kept with the payment and is not asked for again
        let agreed = with(|f| f.direct_ops.contains(&op));
        with(|f| {
            f.resend = (waiting || stopped).then_some(op);
            f.resend_again = stopped.then_some(false);
        });
        app.set_out_can_resend(waiting || stopped);
        // the direct way is a choice only while Tor is in use
        let legacy = !connection::managed();
        app.set_out_can_direct(waiting && legacy && !crate::tor_off() && !agreed);
        app.set_out_resend_note(direct_note(waiting && legacy, agreed, crate::tor_off()).into());
    });
}

// ----- the conversation, the key for messages, auto-receive, the password

/// Whether the wallet process of this window answers (for the scenario).
#[cfg(any(test, feature = "qa-tools"))]
pub fn answers() -> bool {
    client().is_some_and(|c| c.call("host.status", json!({}), QUICK).is_ok())
}

#[cfg(any(test, feature = "qa-tools"))]
pub(super) fn profile_locked_at_host() -> bool {
    client().and_then(|c| c.call("host.status", json!({}), QUICK).ok())
        .is_some_and(|status| status.get("profile").and_then(Value::as_str) == Some("locked"))
}

/// Capture the window's selection before transferring the read to a worker.
fn chat_work<T>(read: impl FnOnce(Option<String>, Option<bool>) -> T + Send) -> impl FnOnce() -> T + Send {
    let (selected, network) = with(|f| (f.chat.clone(), f.testnet));
    move || read(selected, network)
}

/// Asks the host again now, not at the next tick.
fn refresh(app: &App) {
    read_wallet(app, true);
}

fn show_opening_elapsed(app: &App) {
    if let Some(started) = with(|f| f.opening_started) {
        app.set_opening_elapsed(span_words(crate::clock::since(started).as_secs()).into());
    }
}

fn finish_opening(app: &App) {
    with(|f| f.opening_started = None);
    app.set_opening_elapsed(SharedString::new());
    app.set_opening_loading(false);
}

fn open_after_refresh(app: &App, receipt: Option<Value>) {
    let Some(status) = receipt.as_ref().and_then(|v| v.get("connection")).and_then(connection::HostStatus::read) else {
        app.invoke_leave();
        app.set_login_error(tr("The connection check could not start.", "Не удалось запустить проверку подключения.").into());
        return;
    };
    if let Some(receipt) = receipt.as_ref() {
        let profile = with(|f| f.profile.clone());
        crate::profile_settings::open(app, profile.as_deref(), receipt);
        copies::forget(app);
        copies::refresh(app);
    }
    app.set_busy(true);
    with(|f| {
        f.open_after_refresh = true;
        f.open_view_ready = false;
        f.open_misses = 0;
        f.opening_started.get_or_insert_with(crate::clock::now);
    });
    show_opening_elapsed(app);
    app.set_opening_loading(true);
    connection::unlocked(app, status);
    read_with_receipt(app, true, receipt);
}

fn finish_open_if_ready(app: &App) {
    if connection::requires_setup_answer() { return; }
    if with(|f| f.open_after_refresh && f.open_view_ready) {
        with(|f| {
            f.open_after_refresh = false;
            f.open_view_ready = false;
        });
        finish_opening(app);
        app.set_busy(false);
        app.set_page(1);
        marketplace::tick(app);
    }
}

fn read_wallet(app: &App, after_action: bool) {
    read_with_receipt(app, after_action, None);
}

fn read_with_receipt(app: &App, after_action: bool, receipt: Option<Value>) {
    let Some(client) = client() else {
        if app.get_opening_loading() {
            app.invoke_leave();
            app.set_login_error(say(&CallError::Gone).into());
        }
        return;
    };
    if !with(|f| f.refresh.begin(after_action)) {
        return;
    }
    // the read an opening waits for asks only what the window needs to appear
    let first = with(|f| f.open_after_refresh && !f.open_view_ready);
    spawn(app, chat_work(move |chat, network| gather(&client, chat, network, first, receipt)), move |app, view| {
        if !with(|f| f.refresh.finish()) {
            // An action completed during this read. Read its result before drawing.
            refresh(app);
            return;
        }
        let opening = with(|f| f.open_after_refresh);
        if opening && view.balance.is_none() {
            // The host answers between sync rounds. A slow first round can outlast
            // a single read, especially over a bridge. Keep the login timer running.
            let misses = with(|f| {
                f.open_misses = f.open_misses.saturating_add(1);
                f.open_misses
            });
            if misses < OPEN_TRIES {
                let weak = app.as_weak();
                Timer::single_shot(Duration::from_secs(2), move || {
                    if let Some(app) = weak.upgrade() {
                        if with(|f| f.open_after_refresh) {
                            show_opening_elapsed(&app);
                            refresh(&app);
                        }
                    }
                });
                return;
            }
            app.invoke_leave();
            app.set_login_error(tr(
                "The wallet did not give its balance in two minutes: the chain is still being checked, or the public nodes or Tor are slow. Try again in a minute.",
                "Кошелёк не выдал баланс за две минуты: цепь ещё проверяется или публичные узлы и Tor медленные. Попробуйте войти ещё раз через минуту.").into());
            return;
        }
        if first {
            // show_chain publishes the journal as part of this same snapshot.
            with(|f| {
                f.journal.last_ui_failure = f.profile.as_deref().and_then(crate::last_ui_failure::time);
            });
        }
        apply(app, view);
        if opening {
            with(|f| f.open_view_ready = true);
            finish_open_if_ready(app);
        }
        if first {
            // what the first read left out follows at once
            refresh(app);
        }
    });
}

/// The picture of a QR code for the window: one pixel a module. An empty
/// picture says "no code" (no text, or too long a text).
pub(crate) fn qr_picture(text: &str) -> slint::Image {
    let Some(grid) = crate::qr::grid(text) else { return slint::Image::default() };
    let Ok(side) = u32::try_from(grid.side()) else { return slint::Image::default() };
    let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&grid.rgba(), side, side);
    slint::Image::from_rgba8(buffer)
}

/// Why the password did not open the wallet as usual. Audit 22 A2: a
/// settings file that cannot be read is named, with what helps.
fn settings_blocked_words(unreadable: Option<&str>) -> String {
    match unreadable {
        Some(file) => fill(tr("The settings file {} cannot be read, so the wallet does not open as usual. Repair the file or remove it: the settings then start anew.", "Файл настроек {} не читается, поэтому кошелёк не открывается как обычно. Исправьте файл или удалите его: настройки начнутся заново."), &[file]),
        None => tr("Chain options could not be applied", "Не удалось применить настройки цепи").into(),
    }
}

pub(crate) fn wire_qr(app: &App) {
    app.global::<crate::ui::Qr>().on_picture(|text| qr_picture(&text));
    card_ui::wire_owner(app);
    app.global::<crate::ui::Find>().on_matches(|name, part| fly_paycore_board_pipe::lower(&name).contains(fly_paycore_board_pipe::lower(&part).as_str()));
    let weak = app.as_weak();
    app.on_op_heads_day(move |at, filter, who, query| {
        let (Some(app), Ok(at)) = (weak.upgrade(), usize::try_from(at)) else { return false };
        apply_view::heads_journal_day(&app.get_all_ops(), at, filter, &who, &query)
    });
}

#[cfg(all(test, feature = "layout-audit"))]
pub(crate) fn wire_test_send_amounts(app: &App) {
    send_fee::attach(app);
}

#[cfg(all(test, feature = "layout-audit"))]
pub(crate) fn wire_test_contact_cards(app: &App) {
    with(|f| f.testnet = Some(false));
    chat_requests::wire(app);
    meet::wire(app);
    words_first::wire(app);
    locked_money::wire(app);
    card_ui::wire_owner(app);
    card_ui::wire_import(app);
}

#[cfg(all(test, feature = "layout-audit"))]
pub(crate) fn add_test_contact_for_card(npub: &str, address: &str) -> Option<()> {
    let (npub, key) = crate::contact_card::nostr_public_key(npub)?;
    with(|f| f.contacts.push(ContactRec {
        key: hex(&key),
        npub,
        shown: "Saved contact".into(),
        raw_name: "Saved contact".into(),
        glaux: false,
        channel_active: true, needs_signed_invite: false,
        glaux_route: Default::default(),
        address: Some(address.into()),
        checked: true,
        phrase: contact_phrase::Phrase::Idle,
    }));
    Some(())
}

/// What the window says next to a contact's name over a conversation:
/// that the name was changed for display, or that there is no key to write with.
fn name_note(c: &ContactRec, ready: bool, nostr_on: bool) -> &'static str {
    let shown = foreign_line(&c.raw_name, NAME_CHARS);
    if c.needs_signed_invite {
        glaux::renew_note()
    } else if shown.changed {
        tr("name changed: it had hidden characters", "имя изменено: в нём были скрытые знаки")
    } else if shown.mixed_scripts {
        tr("look-alike letters in the name", "похожие буквы в имени")
    } else if c.glaux {
        if ready { "GlauxMail" } else { tr("GlauxMail is unavailable", "GlauxMail недоступен") }
    } else if !nostr_on {
        tr("Nostr is turned off.", "Nostr выключен.")
    } else if !ready {
        tr("create a message key first (My contact card)", "сначала создайте ключ для сообщений («Моя визитка»)")
    } else {
        ""
    }
}

impl Live {
    /// Starts the host and makes the login, the main window and its windows
    /// real.
    pub(crate) fn start(app: &App, program: &Path, base_args: &[String], network_settings: crate::NetworkSettings) -> Result<Live, String> {
        checkpoint::interrupt_export(app);
        end_session(Some(app));
        app.set_busy(false);
        fill_common(app);
        app.set_live(true);
        let notes = Arc::new(Mutex::new(VecDeque::new()));
        let profile = base_args.windows(2).find_map(|args| match args {
            [flag, path] if flag == "--profile" => Some(std::path::PathBuf::from(path)),
            _ => None,
        });
        let network_settings = network_settings.for_profile(profile.as_deref());
        let latest = network_settings.read().ok();
        let args = latest.as_ref().map_or_else(|| crate::args_now(base_args), |latest| {
            let policy = latest.configuration.policy;
            crate::chosen_args(base_args, policy.direct, policy.tor_off, policy.nostr_off)
        });
        let host = open_host(program, &args, notes.clone())?;
        let first = host.client();
        HOST.with(|h| *h.borrow_mut() = Some(host));
        with(|f| {
            f.client = Some(first.clone());
            f.program = program.to_path_buf();
            // Keep the original program paths so another window can re-enable them.
            f.base_args = base_args.to_vec();
            f.notes = Some(notes.clone());
            f.profile = profile;
            f.tor_program = tor_program_present(base_args);
            f.network_settings = network_settings;
            f.network_retry = None;
            f.applied_network = None;
        });
        let status = first.call("host.status", json!({}), QUICK).map_err(|e| e.to_string())?;
        let confirmed = latest.as_ref().is_some_and(|latest| network_ack(&status, &args, &latest.configuration));
        if let Some(latest) = latest {
            if confirmed {
                publish_network(app, latest.configuration);
            } else {
                show_active_relay(app, None);
            }
        }
        let unlocked = status.get("profile").and_then(Value::as_str) == Some("unlocked");
        app.set_storage_shared(status.get("profile_storage_shared").and_then(Value::as_bool).unwrap_or(false));
        app.set_short_password(status.get("short_password").and_then(Value::as_bool).unwrap_or(false));
        app.set_wallet_name(name(tr("wallet", "кошелёк")));
        if status.get("profile").and_then(Value::as_str) == Some("none") {
            app.set_has_profile(false);
        }
        if !unlocked && app.get_has_profile() { password_change::remind(app); }
        wire_create(app);
        wire_sheets(app);
        card_ui::wire_import(app);
        storage_access::wire(app);
        wire_more(app);
        contact_routes::wire(app);
        glaux::wire(app);
        marketplace::wire(app);
        modules_apart::wire(app);
        other_coins::wire(app);
        till::wire(app);
        miner::wire(app);
        deals::wire(app);
        wire_options(app, notes.clone());
        wire_wallets(app, notes.clone());
        new_wallet::wire(app);
        groups::wire(app);
        chat_requests::wire(app);
        meet::wire(app);
        words_first::wire(app);
        locked_money::wire(app);
        notices::wire(app);
        wire_commands(app);
        own_notes(app);
        wire_tor(app);
        connection::wire(app, status.get("connection").and_then(connection::HostStatus::read));

        let weak = app.as_weak();
        let enter_notes = notes.clone();
        app.on_enter(move |password| {
            let Some(app) = weak.upgrade() else { return };
            if app.get_busy() || password.is_empty() { return; }
            let started = crate::clock::now();
            let (settings, retry, applied, retry_lock) = with(|f|
                (f.network_settings.clone(), f.network_retry, f.applied_network.clone(), f.lock_unconfirmed));
            // An unapplied write or a failing settings read blocks the unlock:
            // the wallet would open with options the owner has not chosen.
            let latest = settings.read().ok();
            let unreadable = if latest.is_none() { settings.unreadable() } else { None };
            let blocked = latest.is_none() || matches!(retry, Some(NetworkRetry::Save(_))) || sync_own_files().is_err();
            let previous = client();
            let restart = latest.as_ref().filter(|latest| !blocked && (applied.as_ref() != Some(&latest.configuration) || previous.is_none()))
                .map(|latest| {
                    with(|f| f.network_retry = Some(NetworkRetry::Apply));
                    HostLaunch::prepare(&app, latest.configuration.policy, enter_notes.clone())
                });
            app.set_busy(true);
            with(|f| f.opening_started = Some(started));
            app.set_login_error(SharedString::new());
            show_opening_elapsed(&app);
            let password = Zeroizing::new(password.to_string());
            let login_notes = enter_notes.clone();
            let wizard = app.global::<crate::ui::Onboarding>();
            let redo = wizard.get_pending() && wizard.get_redo();
            spawn(
                &app,
                move || {
                    let restarted = restart.zip(latest.as_ref()).map(|(launch, latest)| {
                        launch.start(&latest.configuration).map(|(host, status)| (host, status, latest.configuration.clone()))
                    }).transpose()?;
                    let client = restarted.as_ref().map(|(host, _, _)| host.client()).or(previous);
                    let opened = match client {
                        _ if blocked => Ok(LoginOutcome::ChainOptionsBlocked),
                        Some(client) => login_on_client(&client, retry_lock && restarted.is_none(), redo, password, &login_notes),
                        None => Err(CallError::Gone),
                    };
                    Ok::<_, String>((restarted, opened))
                },
                move |app, result| {
                    let cancelled = with(|f| std::mem::take(&mut f.opening_cancelled));
                    if cancelled { words_first::not_opened(); }
                    let (restarted, opened) = match result {
                        Ok(out) => out,
                        Err(error) => {
                            finish_opening(app);
                            words_first::not_opened();
                            if cancelled {
                                app.invoke_leave();
                                return;
                            }
                            return network_failed(app, &error);
                        }
                    };
                    if let Some((host, status, configuration)) = restarted {
                        install_host(host);
                        if let Some(status) = status { connection::update(app, status); }
                        publish_network(app, configuration);
                    }
                    if cancelled {
                        app.invoke_leave();
                        return;
                    }
                    if !matches!(&opened, Ok(LoginOutcome::Unlocked(_))) {
                        words_first::not_opened();
                        finish_opening(app);
                    }
                    match opened {
                        Ok(LoginOutcome::Unlocked(status)) => {
                            password_change::unlocked();
                            with(|f| f.lock_unconfirmed = false);
                            crate::forget_note();
                            app.set_login_note(SharedString::new());
                            open_after_refresh(app, status);
                        }
                        Ok(LoginOutcome::ChainOptionsBlocked) => {
                            app.set_busy(false);
                            app.set_login_error(settings_blocked_words(unreadable.as_deref()).into());
                        }
                        Err(err) => {
                            app.set_busy(false);
                            app.set_login_error(say(&err).into());
                        }
                    }
                },
            );
        });

        let weak = app.as_weak();
        app.on_cancel_opening(move || {
            let Some(app) = weak.upgrade() else { return };
            if app.get_opening_elapsed().is_empty() { return; }
            if app.get_opening_loading() {
                app.invoke_leave();
            } else {
                // Lock after the in-flight unlock has returned, including when
                // entering has to start a new host with different settings.
                with(|f| f.opening_cancelled = true);
                finish_opening(&app);
            }
        });

        let opening_weak = app.as_weak();
        let opening_notes = notes.clone();
        let opening_timer = Timer::default();
        opening_timer.start(TimerMode::Repeated, Duration::from_millis(250), move || {
            if let Some(app) = opening_weak.upgrade() {
                show_opening_elapsed(&app);
                idle_lock::tick(&app);
                locked_money::tick(&app);
                crate::system_notice::tick(&app);
                // A quiet gap after a burst is a hint to read a fresh snapshot,
                // never evidence of readiness. Do not disturb an active read.
                let now = crate::clock::now();
                if app.get_page() == 1 && !app.get_busy()
                    && with(|f| f.synced_after.is_none() && f.refresh == RefreshState::Idle
                        && f.last_chain_refresh.is_none_or(|last| now.saturating_duration_since(last) >= REFRESH))
                    && host::chain_settled(&opening_notes, now)
                {
                    with(|f| f.last_chain_refresh = Some(now));
                    take_notes(&app, &opening_notes);
                    read_wallet(&app, false);
                }
                if app.get_page() != 0 || !app.get_busy() {
                    connection::tick(&app);
                    copies::tick(&app);
                }
                #[cfg(target_os = "android")]
                card_ui::poll_android(&app);
                #[cfg(target_os = "android")]
                checkpoint::imports::android::resume(&app);
                #[cfg(target_os = "android")]
                transfer_file::resume_copy(&app);
                #[cfg(target_os = "android")]
                if let Some(word) = crate::export_android::take() {
                    if checkpoint::imports::android::picked(&word) { return; }
                    if checkpoint::receipts::picked(&app, &word) { return; }
                    if transfer_file::copy_picked(&word) { return; }
                    file_given(&app, &word);
                }
            }
        });

        let weak = app.as_weak();
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, REFRESH, move || {
            let Some(app) = weak.upgrade() else { return };
            expire_signed_notice(&app, crate::clock::now(), &[]);
            #[cfg(target_os = "android")]
            if recover_android_host(&app, &notes) { return; }
            if !matches!(app.get_page(), 1 | 4) {
                return;
            }
            take_notes(&app, &notes);
            read_wallet(&app, false);
            marketplace::tick(&app);
        });

        let weak = app.as_weak();
        app.on_leave(move || {
            if let Some(app) = weak.upgrade() {
                if app.get_busy() && with(|f| f.network_retry.is_some()) {
                    with(|f| f.restart_after_lock = true);
                }
                glaux::clear(&app);
                other_coins::clear(&app);
                checkpoint::interrupt_export(&app);
            }
            let switch = begin_lock(weak.upgrade().as_ref());
            with(|f| {
                f.lock_unconfirmed = true;
                f.testnet = None;
            });
            apart::close_all();
            modules_apart::close_all();
            let window = weak.upgrade();
            connection::leave(window.as_ref());
            if let Some(app) = window {
                app.set_bootstrap_submitting(false);
                app.set_checkpoint_file_action(0);
                checkpoint::show_status(&app, &checkpoint::Summary::default());
                previous_chain::clear(&app);
                app.set_bootstrap_feedback(SharedString::new());
                app.set_search_submitting(false);
                app.set_search_feedback(SharedString::new());
                app.invoke_clear_copied_words();
                new_wallet::close(&app);
                app.set_words_line(SharedString::new());
                app.global::<crate::ui::Help>().set_open(false);
                app.set_spend_kept(false);
                app.set_apart_note(SharedString::new());
                app.set_chat_busy(false);
                card_ui::reset(&app);
                app.set_contact_payments(model(Vec::new()));
                app.set_contact_peer_check_hint(false);
                app.set_contact_edit_phrase(0);
                app.global::<crate::ui::ConnectionCheck>().set_open(false);
                app.global::<crate::ui::ConnectionCheck>().set_busy(false);
                connection::show(&app);
                tor_way(&app);
                app.set_sheet_busy(false);
                app.set_words(model(Vec::new()));
                finish_opening(&app);
                app.set_sheet(0);
                app.set_page(0);
                app.set_login_error(SharedString::new());
                let unavailable = tr("Wallet lock was not confirmed. Retry before opening.", "Кошелёк не подтвердил блокировку. При входе она будет повторена.");
                let Some(client) = client() else {
                    app.set_busy(false);
                    app.set_switching(SharedString::new());
                    if !restart_if_switched(&app) {
                        app.set_login_error(unavailable.into());
                    }
                    return;
                };
                app.set_busy(true);
                app.global::<crate::ui::Session>().set_locking(true);
                let suspend = SUSPENDING.with(|flag| flag.get()) && switch.is_none() && !with(|f| f.restart_after_lock);
                let money_locks = locked_money::chosen(&app);
                spawn(&app, move || {
                    #[cfg(target_os = "android")]
                    if suspend {
                        let left = client.suspend_window(QUICK);
                        locked_money::after_leaving(&client, money_locks);
                        return left;
                    }
                    #[cfg(not(target_os = "android"))]
                    if suspend {
                        let left = idle_lock::suspend(&client);
                        locked_money::after_leaving(&client, money_locks);
                        return left;
                    }
                    client.call("host.lock", json!({}), SLOW)
                }, move |app, receipt| {
                    app.set_busy(false);
                    app.global::<crate::ui::Session>().set_locking(false);
                    // a process started anew holds no open wallet: that is a lock too
                    if restart_if_switched(app) {
                        app.set_switching(SharedString::new());
                        return;
                    }
                    if let Ok(_answer) = &receipt {
                        with(|f| f.lock_unconfirmed = false);
                        #[cfg(not(target_os = "android"))]
                        if suspend { idle_lock::note(app, _answer); }
                        password_change::remind(app);
                        if let Some((number, mode)) = switch {
                            switch_after_lock(app, number, mode);
                        }
                    } else {
                        app.set_switching(SharedString::new());
                        app.set_login_error(unavailable.into());
                    }
                });
            }
        });
        #[cfg(target_os = "android")]
        ANDROID_WINDOW.with_borrow_mut(|slot| *slot = Some(app.as_weak()));
        if unlocked {
            // A service from an older build must not reopen without authentication.
            if cfg!(target_os = "android") {
                app.invoke_leave();
            } else if confirmed {
                open_after_refresh(app, Some(status));
            } else {
                with(|f| f.restart_after_lock = true);
                app.invoke_leave();
            }
        }
        Ok(Live { _timer: timer, _opening_timer: opening_timer })
    }
}

/// For `--snapshot` with a host: a Testnet profile with a throwaway password
/// is made in the given folder if there is none (its words are dropped
/// unread), opened, and the screens are filled from the host's answers.
#[cfg(any(test, feature = "qa-tools"))]
pub fn snapshot_fill(app: &App, program: &Path, args: &[String]) -> Result<Host, String> {
    const THROWAWAY: &str = "snapshot-only-not-a-wallet";
    fill_common(app);
    app.set_live(true);
    let host = spawn_host(program, args, Arc::new(Mutex::new(VecDeque::new())))?;
    let client = host.client();
    let status = client.call("host.status", json!({}), QUICK).map_err(|e| format!("host.status: {e}"))?;
    if status.get("profile").and_then(Value::as_str) == Some("none") {
        let mut made = client
            .call_secret("host.profile.create", json!({ "network": "test" }), "password", THROWAWAY, SLOW)
            .map_err(|e| format!("host.profile.create: {e}"))?;
        if let Some(Value::String(mut words)) = made.get_mut("mnemonic").map(Value::take) {
            words.zeroize();
        }
    }
    client.call_secret("host.unlock", json!(null), "password", THROWAWAY, SLOW).map_err(|e| format!("host.unlock: {}", say(&e)))?;
    with(|f| f.client = Some(client.clone()));
    app.set_wallet_name(name(tr("test", "проба")));
    apply(app, gather(&client, with(|f| f.chat.clone()), with(|f| f.testnet), false, None));
    Ok(host)
}

#[cfg(test)]
mod password_tests;

#[cfg(test)]
mod option_tests;


#[cfg(test)]
mod signing_tests;

#[cfg(test)]
mod refresh_tests;

#[cfg(test)]
mod session_tests;

#[cfg(test)]
mod chip_tests;

#[cfg(test)]
mod qr_tests;

#[cfg(test)]
mod tor_ask_tests;

#[cfg(test)]
mod incoming_identity_tests;

#[cfg(test)]
mod network_tests;

#[cfg(test)]
mod snapshot_tests;

#[cfg(test)]
mod part_tests;

#[cfg(test)]
mod payment_line_tests;

#[cfg(test)]
mod gauge_tests;

#[cfg(all(test, feature = "layout-audit"))]
mod mini_compare_tests;

/// Who and how much, for the journal of decisions, before the request is gone.
fn incoming_label(app: &App, id: Option<&str>) -> (String, String) {
    let from = id.and_then(|id| with(|f| {
        let inc = f.incoming.iter().find(|i| i.id == id)?;
        contact_name(&f.contacts, &inc.from)
    }));
    let who = from.unwrap_or_else(|| if id.and_then(tor_ask).is_some() { tr("Over Tor", "Через Tor") } else { tr("Payment", "Платёж") }.into());
    let shown = app.get_sheet() == 5 && !app.get_in_amount().is_empty();
    (who, if shown { format!("{} GRIN", app.get_in_amount()) } else { String::new() })
}
