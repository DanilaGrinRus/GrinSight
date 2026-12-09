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
use serde_json::{json, Value};
use slint::{ComponentHandle, Model, SharedString, Timer, TimerMode};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

pub(crate) mod apart;
mod connection;

pub(crate) fn release_recipe() -> Option<(bool, Arc<str>)> { connection::release_recipe() }
pub(crate) fn selected_release_route() -> Option<bool> { release_recipe().map(|(direct, _)| direct) }
mod glaux;
mod marketplace;
mod modules_apart;
pub(crate) use marketplace::wire_composer_helpers;
mod other_coins;
mod card_ui;
mod book;
mod contact_phrase;
#[cfg(target_os = "android")]
mod payment_notice;
pub(crate) mod checkpoint;
mod previous_chain;
mod storage_access;
#[cfg(not(target_os = "android"))]
pub(crate) mod profiles;
mod send_fee;
mod contact_payment;
mod payment_request;
#[cfg(test)]
mod freshness_tests;

const QUICK: Duration = Duration::from_secs(10);
/// 0.4.9A: how many reads the opening of a wallet waits for its balance
/// (each up to QUICK, two seconds apart): about two minutes.
const OPEN_TRIES: u8 = 10;
/// Opening, creating or restoring a profile runs scrypt (128 MB, a second
/// or more on a slow machine).
const SLOW: Duration = Duration::from_secs(120);
/// Signing may wait for the chain process (up to 30 s) before it answers.
const SIGN: Duration = Duration::from_secs(60);
const REFRESH: Duration = Duration::from_secs(3);
/// Shortest password the interface accepts for a new wallet.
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
        Self { received: Instant::now(), data, in_opening: true }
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
        connection::leave();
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
    Signed { op: String, waiting: bool },
    /// 0.5.2B: an incoming payment or a request not in a block yet: it can be
    /// given up; `reply`: the reply made to it is kept and can be shown;
    /// `invoice`: an invoice issued here, whose text can be shown again.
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
    /// This contact uses the direct, pinned GlauxMail transport.
    glaux: bool,
    needs_signed_invite: bool,
    /// The contact's wallet address (`grin1…`), when one is stored.
    address: Option<String>,
    /// K199: the owner compared the check code with this contact.
    checked: bool,
    phrase: contact_phrase::Phrase,
}

/// What the send window passes for "over Tor, to a grin1 address"; a
/// contact is its number in the list, by hand is -1.
const TO_ADDRESS: i32 = -2;

/// Why a payment did not get through Tor, in the window's words. The
/// reasons are fixed words of the wallet and of its Tor process; what
/// another wallet said comes after "refused:" and is shown as it was
/// cleaned on the way here.
fn tor_reason(reason: &str) -> String {
    if reason.starts_with("Tor did not reach the wallet at this address") {
        return tr("Tor did not reach the wallet at this address: it is closed, offline, or its Tor is not up yet", "Tor не дошёл до кошелька по этому адресу: он закрыт, не в сети или его Tor ещё не поднялся").into();
    }
    if let Some(said) = reason.strip_prefix("the wallet at this address refused: ") {
        return fill(tr("The wallet at this address refused: {}", "Кошелёк по этому адресу отказал: {}"), &[said]);
    }
    if let Some((status @ ("429" | "503"), hint)) = reason
        .strip_prefix("The recipient wallet is busy (HTTP ")
        .and_then(|tail| tail.split_once("). "))
    {
        if let Some(seconds) = hint.strip_prefix("Try again in ").and_then(|tail| tail.strip_suffix(" s."))
            .and_then(|value| value.parse::<u64>().ok())
        {
            return fill(tr("The recipient wallet is busy (HTTP {}). Try again in {} s.", "Кошелёк получателя занят (HTTP {}). Попробуйте снова через {} с."), &[status, &seconds.to_string()]);
        }
        return fill(tr("The recipient wallet is busy (HTTP {}). Try again later.", "Кошелёк получателя занят (HTTP {}). Попробуйте позже."), &[status]);
    }
    match reason {
        "the wallet at this address did not answer in time" => tr("The wallet at this address did not answer in time", "Кошелёк по этому адресу не ответил вовремя").into(),
        "the wallet at this address refused the request" => tr("The wallet at this address does not take payments this way", "Кошелёк по этому адресу не принимает платежи таким способом").into(),
        "the connection to the wallet was lost" => tr("The connection to the wallet at this address was lost", "Связь с кошельком по этому адресу оборвалась").into(),
        "the answer is not a wallet's answer" | "the answer is not a reply to a payment" => tr("What answered at this address is not a Grin wallet's reply", "То, что ответило по этому адресу, — не ответ кошелька Grin").into(),
        "the reply does not match the payment" => tr("The reply does not match this payment and was not taken", "Ответ не подходит к этому платежу и не принят").into(),
        other if other.starts_with("Tor gave no outcome") => tr("Tor gave no outcome: whether the wallet at this address got the payment is not known", "Tor не сообщил исход: получил ли кошелёк по этому адресу платёж, неизвестно").into(),
        other => other.to_string(),
    }
}

/// What became of the payment the open text window sent over Tor.
#[derive(Debug, PartialEq, Eq)]
enum TorOutcome {
    /// Nothing yet.
    Wait,
    /// The window is closed or shows another payment: the outcome will be
    /// in the lists, not here.
    Gone,
    /// The reply is here: the window to sign opens.
    Sign,
    /// It did not get through, and why.
    Failed(String),
}

/// `shown`: the text window is open for this very payment. `held`: the
/// wallet holds the reply to it. `failed`: why its sending failed, if it did.
fn tor_outcome(shown: bool, held: bool, failed: Option<&str>) -> TorOutcome {
    if !shown {
        return TorOutcome::Gone;
    }
    // a reply that is here matters more than an earlier failure
    if held {
        return TorOutcome::Sign;
    }
    match failed {
        Some(why) => TorOutcome::Failed(why.to_string()),
        None => TorOutcome::Wait,
    }
}

/// Shows the outcome of a payment sent over Tor in the window it was sent
/// from, as soon as the wallet knows it.
fn tor_step(app: &App, view: &View) {
    let open = app.get_sheet() == 2;
    let step = with(|f| {
        let op = f.tor_wait.clone()?;
        let mine = f.send.as_ref().filter(|s| s.op == op).cloned();
        let held = view.sends.iter().any(|s| s.op == op && s.held);
        let failed = view.onion_sends.iter().find(|(sent, failed, _)| sent == &op && *failed).map(|(_, _, why)| why.as_str());
        let outcome = tor_outcome(open && mine.is_some(), held, failed);
        if outcome != TorOutcome::Wait {
            f.tor_wait = None;
        }
        Some((outcome, mine))
    });
    match step {
        Some((TorOutcome::Sign, Some(flow))) => {
            app.set_out_waiting(false);
            open_sign(app, flow, None);
        }
        Some((TorOutcome::Failed(why), _)) => {
            app.set_out_waiting(false);
            app.set_out_title(tr("The payment did not get through Tor", "Платёж не дошёл через Tor").into());
            app.set_out_note(tr("The payment is still prepared and the money reserved. Send it over Tor again with the button below, pass this text on by hand and paste the reply, or cancel the payment under “Waiting for you”.", "Платёж по-прежнему подготовлен, деньги в резерве. Отправьте его через Tor ещё раз кнопкой ниже, передайте этот текст вручную и вставьте ответ или отмените платёж в «Ждут вас».").into());
            app.set_out_can_tor(true);
            sheet_error(app, why);
        }
        _ => {}
    }
}

/// How the window names a payment that arrived at the wallet's address
/// through Tor: this, then the number the wallet gave it.
const TOR_ASK: &str = "tor:";

/// The number of such a payment, if `id` names one.
fn tor_ask(id: &str) -> Option<u64> {
    id.strip_prefix(TOR_ASK)?.parse().ok()
}

/// An incoming payment the transport brought, waiting for a yes or a no.
#[derive(Clone)]
struct Incoming {
    id: String,
    slate: String,
    from: String,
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
    /// O67: the starting point lies this many blocks below the checked
    /// chain: a new one is offered. Never made without the owner.
    Point(u64),
    /// User confirmation for a larger historical kernel download (O90).
    KernelHistory { op: String, bytes: u64 },
}

/// One outgoing operation, as the wallet's history gives it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SendRow {
    op: String,
    state: String,
    amount: u64,
    fee: u64,
    /// The recipient's reply is held by the wallet and waits for a signature.
    held: bool,
    /// The payment of an invoice.
    invoice: bool,
    /// Prepared and locked after a detected rollback.
    locked: bool,
    session_expired: bool,
    /// The contact it was sent to, when it went through the transport.
    to: Option<String>,
    orkoswap: bool,
    /// The block its kernel was seen in.
    kernel_height: Option<u64>,
    kernel_excess: Option<String>,
    kernel_from_history: bool,
    kernel_height_bound: bool,
    kernel_history_bytes: Option<u64>,
    kernel_history_reading: bool,
    /// The wallet signed it and keeps the final text.
    signed: bool,
    /// The block the wallet stood at when it was prepared.
    made: Option<u64>,
    /// The number of the payment's slate, as the wallet gives it.
    slate_id: String,
    /// K197: the payment this one replaces, and the payment under way
    /// that replaces this one.
    replaces: Option<String>,
    replaced_by: Option<String>,
    /// K198: the owner agreed to the direct way for this payment.
    direct: bool,
    delivery: Option<String>,
    manual_reply: bool,
    broadcast_accepted: bool,
    broadcast_pending: bool,
    auto_finalizing_seconds: Option<u64>,
}

impl SendRow {
    fn exact_kernel_height(&self) -> Option<u64> {
        self.kernel_height.filter(|_| !self.kernel_height_bound)
    }
}

/// K197: what is said of a payment the owner takes back, and of the
/// payment that takes it back - instead of the state's usual words.
/// `None`: the usual words stand.
fn back_words(row: &SendRow, sends: &[SendRow]) -> Option<&'static str> {
    let ended = matches!(row.state.as_str(), "contested" | "dead");
    if ended && row.replaces.as_ref().is_some_and(|original|
        sends.iter().any(|payment| &payment.op == original && payment.state == "confirmed"))
    {
        return Some(tr("did not work: the payment reached a block first", "не вышло: платёж попал в блок раньше"));
    }
    if row.replaced_by.is_some() && row.state == "finalized" {
        return Some(tr("being taken back — one of the two will be in a block", "отзывается — в блок попадёт один из двух"));
    }
    if ended && sends.iter().any(|x| x.replaces.as_deref() == Some(row.op.as_str()) && x.state == "confirmed") {
        return Some(tr("taken back — the money is yours again", "отозван — деньги снова ваши"));
    }
    None
}

/// K196: the numbers of the payments this wallet made to itself - sent
/// and received under one number. Such a payment has one line, not two.
fn to_self(sends: &[SendRow], incoming: &[IncomingRow]) -> std::collections::BTreeSet<String> {
    sends.iter().filter(|s| !s.slate_id.is_empty() && incoming.iter().any(|i| i.slate_id == s.slate_id)).map(|s| s.slate_id.clone()).collect()
}

/// An incoming payment as the wallet lists it.
#[derive(Clone, Debug, Default)]
struct IncomingRow {
    value: u64,
    orkoswap: bool,
    fee: Option<u64>,
    abandoned: bool,
    /// Its key is already used by an output on the chain: it was cancelled.
    key_reused: bool,
    /// Handed out while the wallet still looks for its earlier coins.
    rechecking: bool,
    session_expired: bool,
    signature_unknown: bool,
    status: String,
    slate_id: String,
    /// The block its kernel was seen in.
    kernel_height: Option<u64>,
    kernel_excess: Option<String>,
    /// The reply made to it is kept by the wallet.
    reply_kept: bool,
    /// K200: the sender's text is kept by the wallet.
    request_kept: bool,
    /// 0.5.2B: an invoice issued here; its text can be shown again.
    invoice: bool,
    /// The block the wallet stood at when it was answered.
    made: Option<u64>,
    /// 0.5.0: the contact whose delivery brought it, where the wallet process noted one.
    from: Option<String>,
}

/// 0.5.0: a payment a contact delivered, as the wallet process noted it
/// beside the wallet: the wallet's own record of an incoming payment names
/// no sender, and unattended receive leaves no record at all.
#[derive(Clone, Debug, Default)]
struct ReceivedRow {
    slate_id: String,
    /// The transport key of the contact.
    from: String,
    value: u64,
    /// When this wallet answered it, seconds of the device's clock.
    at: u64,
    /// Answered by unattended receive: there is no record to follow.
    auto: bool,
}

/// Money of the wallet's own that came with no record of a payment (K194):
/// taken by unattended receive, by another copy of the wallet, or found by
/// the search for old money.
#[derive(Clone, Debug, Default)]
struct FoundRow {
    commit: String,
    value: u64,
    /// The block it is in; found by the search, a block by which it was there.
    height: u64,
    by_search: bool,
    coinbase: bool,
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
    /// 0.5.2B-ref: the n of a standard key m/0/0/n.
    key_index: Option<u32>,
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

/// What is said of such money (O49): how deep it lies, as for an incoming
/// payment, and that no payment record stands for it; found by the search,
/// by which block it was in the chain.
fn found_words(row: &FoundRow, tip: Option<u64>, k_conf: u64, catching_up: bool) -> (String, i32) {
    if row.by_search {
        return (fill(tr("found by the search for old money · in the chain by block {}", "найдено поиском давних денег · в цепи к блоку {}"), &[&crate::sync::spaced(row.height)]), 1);
    }
    let kind = if row.coinbase { tr("a block reward", "награда за блок") } else { tr("no payment record", "без записи о платеже") };
    if catching_up {
        return (fill(tr("in a block · the wallet is catching up with the tip · {}", "в блоке · кошелёк догоняет вершину · {}"), &[kind]), 0);
    }
    match confirmations(Some(row.height), tip) {
        // 0.5.2B-ref: deep enough, the block says more than a count; that no
        // record stands for it is told in the details, not on every line
        Some(have) if have >= k_conf.max(1) && row.coinbase => (fill(tr("a block reward · in block {}", "награда за блок · в блоке {}"), &[&crate::sync::spaced(row.height)]), 1),
        Some(have) if have >= k_conf.max(1) => (fill(tr("received · in block {}", "получено · в блоке {}"), &[&crate::sync::spaced(row.height)]), 1),
        Some(have) => (fill(tr("in a block · confirmations: {} of {} · {}", "в блоке · подтверждений: {} из {} · {}"), &[&crate::sync::spaced(have), &crate::sync::spaced(k_conf.max(1)), kind]), 2),
        None => (fill(tr("in a block · {}", "в блоке · {}"), &[kind]), 2),
    }
}

/// 0.5.2B-ref: an amount padded after its last digit to nine places, so
/// that in a monospaced column the points stand one under another. Nothing
/// is rounded: the spaces only take the place of digits that are not there.
fn aligned_amount(text: &str) -> String {
    let places = text.find('.').map_or(usize::MAX, |at| text.len().saturating_sub(at.saturating_add(1)));
    let pad = if places == usize::MAX { 10 } else { 9usize.saturating_sub(places) };
    format!("{text}{}", " ".repeat(pad))
}

/// Whether the owner hid an operation in this window (O50): one that
/// stands at or below the block the history was hidden through. What is
/// still under way stands above every block and so is never hidden; with
/// no such block nothing is.
fn hidden(time: u64, through: u64) -> bool {
    through != 0 && time <= through
}

fn same_history_record(a: &OpLine, b: &OpLine) -> bool {
    a.incoming == b.incoming && if !a.operation_id.is_empty() {
        a.operation_id == b.operation_id
    } else if !a.slate_id.is_empty() {
        a.slate_id == b.slate_id
    } else {
        !a.output_commit.is_empty() && a.output_commit == b.output_commit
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

/// Where an operation stands in time among the others (O49): the block it
/// is in; one that is in no block yet but still under way stands above
/// everything; one that ended without a block stands where it was made.
fn op_time(in_block: Option<u64>, made: Option<u64>, under_way: bool) -> u64 {
    match (in_block, under_way) {
        (Some(height), _) => height,
        (None, true) => u64::MAX,
        (None, false) => made.unwrap_or(0),
    }
}

/// How many confirmations a payment seen in block `kernel` has when the
/// wallet stands at block `tip`: the block it is in counts as the first.
fn confirmations(kernel: Option<u64>, tip: Option<u64>) -> Option<u64> {
    let (kernel, tip) = (kernel?, tip?);
    Some(tip.checked_sub(kernel)?.saturating_add(1))
}

/// The line under an incoming payment (K190): the word the wallet gives
/// it, and how many confirmations it has of how many it needs.
///
/// While the wallet is catching up with the tip it vouches for no status,
/// and a payment that is in a block is not said to be unconfirmed (O44):
/// the line says where it is and that the wallet is catching up.
fn incoming_words(row: &IncomingRow, tip: Option<u64>, k_conf: u64, catching_up: bool) -> (String, i32) {
    if row.signature_unknown && row.kernel_height.is_none() {
        return (tr("Check this invoice. Its signing result is unknown.", "Требуется проверка счёта. Исход подписи неизвестен.").into(), 2);
    }
    if row.key_reused && row.kernel_height.is_none() {
        return (tr("cancelled: its key is already used by another copy of this wallet. Issue it again.", "отменён: его ключ уже использован другой копией этого кошелька. Выставьте заново.").into(), 2);
    }
    if row.abandoned && row.kernel_height.is_none() {
        return (tr("abandoned", "брошен").into(), 0);
    }
    if row.session_expired && row.kernel_height.is_none() {
        return (tr("Invoice session ended. Check the payment before issuing a new invoice.", "Сеанс счёта завершён. Проверьте платёж, прежде чем выставить новый счёт.").into(), 2);
    }
    if catching_up && row.kernel_height.is_some() {
        return (tr("in a block · the wallet is catching up with the tip", "в блоке · кошелёк догоняет вершину").into(), 0);
    }
    let have = confirmations(row.kernel_height, tip);
    match (row.status.as_str(), have) {
        // 0.5.2B-ref: the block instead of a count that only grows
        ("confirmed", Some(_)) => (fill(tr("received · in block {}", "получено · в блоке {}"), &[&crate::sync::spaced(row.kernel_height.unwrap_or_default())]), 1),
        ("confirmed", None) => (tr("received", "получено").into(), 1),
        ("preliminary", Some(have)) if have < k_conf => (fill(tr("in a block · confirmations: {} of {}", "в блоке · подтверждений: {} из {}"), &[&crate::sync::spaced(have), &crate::sync::spaced(k_conf)]), 2),
        ("preliminary", _) => (tr("preliminary", "предварительно").into(), 2),
        _ if row.rechecking => (tr("not in a block yet · checked again once the wallet has found its earlier coins", "ещё не в блоке · будет перепроверен, когда кошелёк найдёт прежние монеты").into(), 2),
        _ => (tr("not in a block yet", "ещё не в блоке").into(), 2),
    }
}

/// What a payment waits for from the user, if anything. Every payment that
/// holds money in reserve without a signature has a line with a way out of
/// it: nothing prepared is left without one.
fn wait_of(row: &SendRow) -> Option<Wait> {
    if row.state == "awaiting_chain" && row.held {
        return Some(Wait::Sign(row.op.clone()));
    }
    if row.state != "prepared" {
        return None;
    }
    Some(if row.locked || row.session_expired {
        Wait::Locked { op: row.op.clone(), amount: row.amount, session_expired: row.session_expired }
    } else if row.held {
        Wait::Sign(row.op.clone())
    } else if row.to.is_some() {
        Wait::Sent(row.op.clone())
    } else {
        Wait::Reply(row.op.clone())
    })
}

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
    history_cache: Option<HistoryCache>,
    client: Option<Arc<Client>>,
    refresh: RefreshState,
    open_after_refresh: bool,
    open_view_ready: bool,
    /// 0.4.9A: first reads after unlocking that came back without the
    /// balance; the opening waits for the wallet instead of giving up at once.
    open_misses: u8,
    opening_started: Option<Instant>,
    opening_cancelled: bool,
    lock_unconfirmed: bool,
    testnet: Option<bool>,
    /// Owner-reviewed comparison selection bound to this unlocked profile.
    retired_point_ack: Option<String>,
    /// The words of a wallet just made, until the user typed three back.
    phrase: Zeroizing<String>,
    backup_password: Zeroizing<String>,
    ask: [usize; 3],
    contacts: Vec<ContactRec>,
    waits: Vec<Wait>,
    incoming: Vec<Incoming>,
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
    /// O64: the invoice made here whose text is shown and whose answer is waited for.
    issued: Option<String>,
    signed_invoice_notice: Option<(String, Instant)>,
    /// O64: the contact being changed in the contact window.
    edit_key: Option<String>,
    contact_mismatches: std::collections::BTreeMap<String, String>,
    phrase_checks: contact_phrase::Session,
    collect_preview: Option<CollectPreview>,
    spendable: u64,
    /// What each line of "All payments" can show again, in the order shown.
    op_rows: Vec<OpRef>,
    /// Replies to incoming payments made in this run of the window, by slate id.
    replies: HashMap<String, String>,
    /// The troubles seen since the wallet was opened.
    journal: crate::sync::Journal,
    /// A change of auto-receive was asked and not answered yet.
    auto_pending: bool,
    /// The wallet has a Tor process for payments to an address.
    onion: bool,
    /// The files last offered by "From a file", in the order shown.
    file_list: Vec<std::path::PathBuf>,
    /// The payment that went over Tor from the text window that is still
    /// open: its outcome is shown there, not only in the lists.
    tor_wait: Option<String>,
    /// K200: the incoming payments whose sender's text the wallet keeps.
    requests: std::collections::BTreeSet<String>,
    /// K200: the incoming payment whose reply is shown, when its sender's text can be shown too.
    request_of: Option<String>,
    /// O67: the block of the starting point made in this opening, if one was.
    point_made: Option<String>,
    /// K198: the payments the owner agreed to send directly, by the wallet's last history.
    direct_ops: std::collections::BTreeSet<String>,
    /// The wallet's outputs as last listed, and those chosen for the
    /// payment that is being prepared (O51).
    outputs: Vec<OutRow>,
    picked: std::collections::BTreeSet<String>,
    /// 0.5.2B-ref: new outputs take the standard keys m/0/0/n now.
    standard_ready: bool,
    /// The block the wallet stood at when its history was last read.
    history_tip: Option<u64>,
    /// When this wallet was opened, and how many seconds later it first
    /// stood at the tip with its money found (O47).
    opened_at: Option<Instant>,
    synced_after: Option<u64>,
    /// 0.4.9A: the block the wallet stood at when it was first seen in
    /// this opening: the left end of the scale of the chain check.
    gauge_start: Option<u64>,
    /// What the wallet last said while catching up; see [`steady_chain`].
    chain_seen: Option<Behind>,
    /// When the wallet last stood at the tip; see [`new_block`].
    tip_seen: BlockWatch,
    /// A new block is on its way in, as the last answer was read.
    block_coming: bool,
    /// A signature the owner gave while a new block was coming in: it is
    /// made when the block is in.
    deferred: Option<Deferred>,
    /// When it was given: an agreement has an age (see [`AGREEMENT_HOLD`]).
    deferred_at: Option<Given>,
    /// The contact whose conversation is open (key, hex).
    chat: Option<String>,
    /// O75: per contact key, how many messages the owner has seen in this
    /// unlock: what came after that is new. Kept in memory only.
    seen: std::collections::BTreeMap<String, ReadMark>,
    summaries: Option<Vec<ConversationSummary>>,
    /// O75: per contact key, the payments to it, for its conversation.
    plaques: std::collections::BTreeMap<String, Vec<Plaque>>,
    /// How the wallet process is started: the program and its arguments
    /// without `--chain-direct-post`.
    program: std::path::PathBuf,
    base_args: Vec<String>,
    /// The owner switched a part on or off in an open wallet (O42): once
    /// the wallet is locked its process is started anew without that part.
    restart_after_lock: bool,
    /// 0.5.2A: the wallet the rail asked for; it opens once this one is locked
    switch_to: Option<u32>,
    /// 0.5.2B-ref: the password typed over the feed for the wallet in `switch_to`.
    switch_password: Zeroizing<String>,
    network_settings: crate::NetworkSettings,
    applied_network: Option<crate::NetworkConfiguration>,
    network_retry: Option<NetworkRetry>,
    /// The signed payment whose text is open and can be sent to the network again.
    resend: Option<String>,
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

fn with<T>(f: impl FnOnce(&mut Flow) -> T) -> T {
    FLOW.with(|flow| f(&mut flow.borrow_mut()))
}

fn client() -> Option<Arc<Client>> {
    with(|f| f.client.clone())
}

pub(crate) fn update_has_pending_signing() -> bool {
    with(|f| {
        f.send.is_some()
            || f.issued.is_some()
            || f.invoice_pending.is_some()
            || f.contact_cards.iter().any(|card| card.can_cancel)
            || f.waits.iter().any(|wait| matches!(wait, Wait::Sign(_) | Wait::Reply(_) | Wait::Sent(_)))
    })
}

thread_local! {
    static SESSION: RefCell<Arc<()>> = RefCell::new(Arc::new(()));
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

fn end_session(app: Option<&App>) {
    SESSION.with(|s| *s.borrow_mut() = Arc::new(()));
    // the next opening is timed anew
    FLOW.with(|flow| {
        if let Ok(mut f) = flow.try_borrow_mut() {
            f.opened_at = None;
            f.synced_after = None;
            f.gauge_start = None;
            f.chain_seen = None;
            f.tip_seen = BlockWatch::default();
            f.block_coming = false;
            f.deferred = None;
            f.deferred_at = None;
            f.retired_point_ack = None;
            f.refresh = RefreshState::Idle;
            f.open_after_refresh = false;
            f.open_view_ready = false;
            f.opening_started = None;
            f.opening_cancelled = false;
            f.send_fee = send_fee::Preview::default();
            f.send_attempt = None;
            f.signed_invoice_notice = None;
            f.history_cache = None;
            f.journal = crate::sync::Journal::default();
            f.retry = None;
            f.contact_payments.clear();
            f.contacts.clear();
            f.contact_cards.clear();
            f.expired_contacts.clear();
            f.collect_preview = None;
            f.contact_mismatches.clear();
            f.phrase_checks = contact_phrase::Session::default();
            f.seen.clear();
            f.summaries = None;
        }
    });
    if let Some(app) = app {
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

fn send_state(state: &str, invoice: bool, locked: bool) -> (&'static str, i32) {
    match state {
        // prepared before a rollback: the wallet no longer knows whether it
        // was signed afterwards, and says neither "waiting" nor "cancelled"
        "prepared" if locked => (tr("from before the restore — cannot be signed, the money is reserved", "до восстановления — подписать нельзя, деньги в резерве"), 2),
        "released" => (tr("reserve released manually; a prior signature is still possible", "резерв снят вручную, платёж мог быть подписан ранее"), 2),
        // the transaction of a paid invoice is with whoever issued it: this
        // wallet does not send it anywhere
        "finalized" if invoice => (tr("signed — whoever issued the invoice sends it to the network", "подписан — в сеть его отправляет тот, кто выставил счёт"), 2),
        "prepared" => (tr("prepared, waiting for the reply", "подготовлен, ждёт ответа"), 2),
        "cancelled" => (tr("cancelled", "отменён"), 0),
        "unknown" => (tr("Check this payment. Signing may have completed.", "Требуется проверка операции. Подпись могла состояться."), 2),
        "awaiting_chain" => (tr("Waiting for the verified chain to sign. Funds are reserved.", "Ждём проверенную цепь, чтобы подписать платёж. Средства в резерве."), 2),
        "finalized" => (tr("signed, going to the network", "подписан, уходит в сеть"), 2),
        "confirmed" => (tr("in a block", "в блоке"), 0),
        "contested" => (tr("contested — check it", "спорный — проверьте"), 2),
        "dead" => (tr("failed", "не прошёл"), 2),
        _ => (tr("state unknown", "состояние неизвестно"), 2),
    }
}

fn outgoing_words(row: &SendRow) -> (&'static str, i32) {
    if row.state == "prepared" && row.session_expired {
        return (tr("Signing session ended. Check this payment before starting a new Slatepack.", "Сеанс подписи завершён. Проверьте платёж перед новым обменом Slatepack."), 2);
    }
    send_state(&row.state, row.invoice, row.locked)
}

fn outgoing_caption(row: &SendRow, tip: Option<u64>) -> (String, i32) {
    let (default, tone) = outgoing_words(row);
    let sub = match confirmations(row.kernel_height, tip).filter(|_| row.state == "confirmed") {
        Some(have) if row.kernel_from_history && row.kernel_height_bound =>
            fill(tr("Kernel proved in history · at least {} confirmations", "Ядро доказано по истории · не менее {} подтверждений"), &[&crate::sync::spaced(have.saturating_sub(1))]),
        Some(_) if row.kernel_height_bound => fill(tr("found by the search for old money · in the chain by block {}", "найдено поиском давних денег · в цепи к блоку {}"), &[&crate::sync::spaced(row.kernel_height.unwrap_or_default())]),
        Some(have) if row.kernel_from_history =>
            fill(tr("Kernel proved in history · confirmations: {}", "Ядро доказано по истории · подтверждений: {}"), &[&crate::sync::spaced(have)]),
        // 0.5.2B-ref: past the first ten, the block instead of the count
        Some(have) if have >= 10 => fill(tr("in block {}", "в блоке {}"), &[&crate::sync::spaced(row.kernel_height.unwrap_or_default())]),
        Some(have) => fill(tr("in a block · confirmations: {}", "в блоке · подтверждений: {}"), &[&crate::sync::spaced(have)]),
        _ if row.kernel_history_reading =>
            tr("Checking payment in kernel history…", "Ищем подтверждение платежа в истории…").to_string(),
        None => default.to_string(),
    };
    (sub, tone)
}

/// What a failed call means to a person. The core's names are stable
/// (`bridge/README.md`); its English reasons are never shown.
fn say(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, message, .. } => match name.as_str() {
            "wrong_password" => tr("Wrong password", "Пароль не подошёл").into(),
            "wrong_words" => tr("The words do not match this wallet's. Nothing was deleted.", "Слова не совпали со словами этого кошелька. Ничего не удалено.").into(),
            "no_profile" => tr("There is no wallet in this folder", "В этом каталоге нет кошелька").into(),
            "profile_exists" => tr("There is a wallet here already — a new one is not made over it", "Здесь уже есть кошелёк — поверх него новый не создаётся").into(),
            "already_unlocked" => tr("The wallet is already open", "Кошелёк уже открыт").into(),
            "guard" => tr("The rollback guard does not match this wallet — it must not be opened here", "Защита от отката не совпала с этим кошельком — открывать его здесь нельзя").into(),
            "bad_mnemonic" => tr("The words failed the check: check each word and their order", "Слова не прошли проверку: проверьте каждое слово и их порядок").into(),
            "profile_damaged" | "no_journal" => tr("The wallet's files are damaged", "Файлы кошелька повреждены").into(),
            "profile_io" => profile_io_words(message),
            "profile_busy" => profile_io_words("locked"),
            "busy_other_copy" => tr("The wallet is open in another copy of GrinSight, possibly an older version. Close it and try again.", "Кошелёк открыт в другой копии GrinSight, возможно прежней версии. Закройте её и повторите").into(),
            "new_password_too_short" => new_password_minimum().into(),
            "locked" => tr("The wallet is locked", "Кошелёк закрыт").into(),
            "busy" => tr("The wallet is busy, try again in a minute", "Кошелёк занят, попробуйте через минуту").into(),
            "insufficient_funds" => tr("Not enough money with the fee", "Не хватает средств с учётом комиссии").into(),
            "fee_consumes_amount" => tr("The amount must be greater than the network fee", "Сумма должна быть больше комиссии сети").into(),
            "fee_shortfall" => message.parse::<u64>().ok().map_or_else(
                || tr("Not enough money with the fee", "Не хватает средств с учётом комиссии").into(),
                |missing| fill(tr("Need {} GRIN more to cover the amount and the fee", "Не хватает {} GRIN, чтобы покрыть сумму и комиссию"), &[&amount(missing)]),
            ),
            "send_quote_changed" => tr("The payment amounts changed. Review the new fee before sending.", "Суммы платежа изменились. Проверьте новую комиссию перед отправкой.").into(),
            "repeated_commitment" => tr("Stopped: this key and amount would repeat an output the wallet already has. Nothing was made or sent. This should not happen: please report it.", "Остановлено: этот ключ с этой суммой повторил бы выход, который у кошелька уже есть. Ничего не создано и не отправлено. Такого быть не должно — сообщите, пожалуйста.").into(),
            "bad_slate" => tr("The text failed the check: it is another payment or it is damaged", "Текст не прошёл проверку: это не тот платёж или он повреждён").into(),
            "codec" => tr("This is not Slatepack text this wallet can read", "Это не текст Slatepack, который может прочитать этот кошелёк").into(),
            "refused" => refused(message).into(),
            "not_found" => tr("No such payment", "Такого платежа нет").into(),
            "conflict" => tr("Another reply was already chosen for this payment", "На этот платёж уже выбран другой ответ").into(),
            "unknown_outcome" => tr("The signature may have happened, there is no result. This payment is not signed again — follow it in the payments", "Подпись могла состояться, результата нет. Повторно этот платёж не подписывается — следите за ним в операциях").into(),
            "no_mailbox" => tr("Delivery over Tor is not set up — send by hand", "Доставка через Tor не настроена — отправьте вручную").into(),
            "transport_starting" => tr("Message delivery is starting", "Связь для сообщений поднимается").into(),
            "no_chain" => tr("No connection to the chain", "Нет связи с цепью").into(),
            "no_point" => no_point(message).into(),
            "own_point_save_unconfirmed" => tr("Could not confirm that the wallet saved its starting point. Check Details and try again.",
                "Сохранение своей точки не подтверждено. Проверьте «Подробнее» и повторите.").into(),
            _ => tr("The wallet refused", "Кошелёк отказал").into(),
        },
        CallError::Timeout => tr("The wallet did not answer in time", "Кошелёк не ответил вовремя").into(),
        CallError::Gone => tr("The wallet is not running", "Кошелёк не работает").into(),
    }
}

/// Chat can use several routes. The payment fallback for a missing
/// transport does not apply to messages.
/// 0.5.0: what went wrong with the message key, in the window's words.
fn key_words(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, .. } if name == "invalid_params" => tr(
            "This is not a message key: it begins with nsec1",
            "Это не ключ сообщений: он начинается с nsec1",
        ).into(),
        CallError::Rpc { name, .. } if name == "conflict" => tr(
            "This wallet already uses this key",
            "Этот кошелёк уже пользуется этим ключом",
        ).into(),
        CallError::Rpc { name, .. } if name == "not_found" => tr(
            "This wallet has no message key yet",
            "У этого кошелька ещё нет ключа сообщений",
        ).into(),
        CallError::Rpc { name, message, .. } if name == "refused" && message.contains("waits for its reply") => tr(
            "A payment sent through messages still waits for its reply. Change the key when it has come back or was cancelled.",
            "Платёж, отправленный через сообщения, ещё ждёт ответа. Сменить ключ можно, когда ответ придёт или платёж будет отменён.",
        ).into(),
        CallError::Rpc { name, message, .. } if name == "refused" && message.contains("belongs to a contact") => tr(
            "This key belongs to one of your contacts",
            "Этот ключ принадлежит одному из ваших контактов",
        ).into(),
        _ => say(err),
    }
}

fn say_chat(err: &CallError) -> String {
    if matches!(err, CallError::Rpc { name, .. } if name == "no_mailbox") {
        refused("the transport cannot seal now").into()
    } else {
        say(err)
    }
}

/// Only report failures of an approved command. Validation, a locked wallet
/// and a transport still starting are normal outcomes. Keep no RPC arguments
/// or error text, which may contain recipient or payment data.
fn command_failed<T>(kind: crate::sync::Kind, result: &Result<T, CallError>) -> Option<bool> {
    use crate::sync::Kind;
    match result {
        Ok(_) => Some(false),
        Err(CallError::Gone | CallError::Timeout) => Some(true),
        Err(CallError::Rpc { name, message, .. }) => {
            let failed = matches!(name.as_str(),
                "storage" | "storage_open" | "profile_io" | "corrupt" | "rng" | "build" | "unknown_outcome")
                || (kind == Kind::PaymentCommand && name == "codec")
                || (kind == Kind::MessageSend && name == "refused" && message == "the transport cannot seal now");
            failed.then_some(true)
        }
    }
}

pub(super) fn note_command<T>(app: &App, kind: crate::sync::Kind, result: &Result<T, CallError>) {
    if let Some(failed) = command_failed(kind, result) {
        let journal = with(|f| {
            f.journal.operation(unix_now(), kind, failed);
            f.journal.clone()
        });
        crate::show_problems(app, &journal);
    }
}

/// Why no starting point was made (K188, O38). The reason is the chain
/// program's own; it is matched here and never shown as it came.
fn no_point(reason: &str) -> &'static str {
    if reason.contains("only when the tip is confirmed") {
        tr(
            "A point can be made once the wallet stands at the confirmed tip. Wait until synchronisation is over. Nothing was changed.",
            "Точку можно сделать, когда кошелёк стоит у подтверждённой вершины. Дождитесь конца синхронизации. Ничего не изменено.",
        )
    } else if reason.contains("provisional") {
        tr(
            "No point can be made now: the tip is confirmed only with a caveat. Try later. Nothing was changed.",
            "Сейчас точку сделать нельзя: вершина подтверждена с оговоркой. Попробуйте позже. Ничего не изменено.",
        )
    } else if reason.contains("no new starting point can be made yet") {
        tr(
            "A new point would be too close to the one the wallet started from. Try again in about half a day. Nothing was changed.",
            "Новая точка оказалась бы слишком близко к той, с которой кошелёк начал. Попробуйте примерно через полдня. Ничего не изменено.",
        )
    } else if reason.contains("busy") || reason.contains("did not answer") || reason.contains("not running") {
        tr(
            "The network check is busy. Try again in a minute. Nothing was changed.",
            "Проверка сети занята. Попробуйте ещё раз через минуту. Ничего не изменено.",
        )
    } else {
        tr("The point could not be made. Nothing was changed.", "Точку сделать не удалось. Ничего не изменено.")
    }
}

/// Why the wallet will not do something now, where its own reason tells
/// the user what to wait for or do. The reasons are fixed words of the
/// wallet (`CoreError::Refused`); anything else gets the general line.
/// O54: why the wallet's files did not open. A journal held by another
/// process is said as that, with what to do; anything else names the step
/// the wallet process gave - its own words, never a secret.
fn profile_io_words(step: &str) -> String {
    if step.contains("WouldBlock") || step.contains("locked") {
        return tr(
            "The wallet's files are held by another GrinSight process: this wallet is open in another window, or a process of the last run has not ended. Close the other window, or end the processes grinsight-host and grinsight-chain, and open the wallet again.",
            "Файлы кошелька заняты другим процессом GrinSight: кошелёк открыт в другом окне или не завершился процесс прошлого запуска. Закройте другое окно или завершите процессы grinsight-host и grinsight-chain и откройте кошелёк снова.",
        )
        .into();
    }
    let said = tr("The wallet's files could not be read or written", "Не удалось прочитать или записать файлы кошелька");
    let step: String = step.chars().filter(|c| c.is_ascii_graphic() || *c == ' ').take(120).collect();
    if step.trim().is_empty() {
        said.into()
    } else {
        format!("{said} ({})", step.trim())
    }
}

fn refused(reason: &str) -> &'static str {
    match reason {
        "signing session ended; start a new exchange" => tr("This signing session has ended. Check the original payment before starting a new Slatepack.", "Сеанс подписи завершён. Проверьте исходный платёж перед новым обменом Slatepack."),
        "the search for old outputs is not over" => tr(
            "The wallet is still searching the chain for your old money (see Connection → Search for old money). Sending opens when the search is over: until then the balance is not final.",
            "Кошелёк ещё ищет в цепи ваши давние деньги (см. «Связь» → «Поиск давних денег»). Отправка откроется, когда поиск закончится: до тех пор баланс не окончательный.",
        ),
        "chain state unknown" => tr(
            "The wallet has not taken its first block yet. Wait until the main screen says “Verified”.",
            "Кошелёк ещё не принял первый блок. Дождитесь слова «Проверено» на главном экране.",
        ),
        "a contested operation exists: replace it or confirm this is not a repeat" => tr(
            "An earlier payment is contested: decide about it under “Waiting for you” first.",
            "Один из прежних платежей оспорен: сначала решите, что с ним делать, в «Ждут вас».",
        ),
        "unattended receive is off" => tr("Auto-receive is off", "Автоприём выключен"),
        "the chosen outputs do not cover the amount and its fee" => tr("The chosen outputs do not cover the amount and its fee: choose more, or let the wallet choose", "Выбранных выходов не хватает на сумму и комиссию: выберите ещё или отдайте выбор кошельку"),
        "a chosen output is marked not to be spent" => tr("One of the chosen outputs is marked “not to be spent”", "Один из выбранных выходов помечен «не тратить»"),
        "a chosen output cannot be spent now" => tr("One of the chosen outputs cannot be spent now: it is held by another payment or is not mature yet", "Один из выбранных выходов сейчас тратить нельзя: он занят другим платежом или ещё не созрел"),
        // the reasons a message is not taken (O52): each has its own words
        "the wallet has no transport identity" => tr("This wallet has no message key yet: make it under “Message key” on the main page, then give it to your contact", "У этого кошелька ещё нет ключа для сообщений: создайте его в «Ключ для сообщений» на главной и передайте контакту"),
        "not a contact" | "the recipient is not a contact" => tr("This contact is no longer in the list: add it again", "Этого контакта уже нет в списке: добавьте его заново"),
        "message is not usable" => tr("The message is empty or too long", "Сообщение пустое или слишком длинное"),
        "too many messages are waiting for this contact" => tr("Too many messages to this contact are still waiting to be delivered: wait until they are", "Слишком много сообщений этому контакту ещё ждут доставки: подождите, пока они дойдут"),
        "the transport cannot seal now" => tr("Could not prepare the message. Check “Problems” and the chat connection settings, then try again.", "Не удалось подготовить сообщение. Проверьте «Неполадки» и настройки подключения чата, затем попробуйте снова."),

        "this payment is being taken back already" | "this payment is being taken back" => tr("This payment is being taken back already: the wallet does not send it again", "Этот платёж уже отзывается: кошелёк его больше не отправляет"),

        "the contact has no address to check" => tr("There is nothing to check yet: save the contact's wallet address first", "Сверять пока нечего: сначала сохраните адрес кошелька контакта"),
        "there are not two outputs to collect" => tr("There is nothing to collect: fewer than two outputs can be spent now", "Собирать нечего: сейчас можно потратить меньше двух выходов"),
        "the outputs would not pay the fee of collecting them" => tr("These outputs hold less than the fee of collecting them", "В этих выходах меньше, чем комиссия за их сбор"),
        "a chosen output is not an unspent output of this wallet" => tr("One of the chosen outputs is no longer in the wallet: open the list again", "Одного из выбранных выходов в кошельке уже нет: откройте список заново"),
        _ => tr("The wallet will not do this now: for example, the chain is not verified yet or the payment is closed", "Кошелёк сейчас этого не делает: например, цепь ещё не проверена или платёж уже закрыт"),
    }
}

/// [`say`] for a payment to an address through Tor, where a refusal has a
/// reason worth telling.
fn say_tor(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, message, .. } if name == "refused" => {
            if message.contains("Tor is not ready yet") {
                tr("Tor is still connecting. Try again in a minute or pass the text by hand", "Tor ещё подключается. Попробуйте через минуту или передайте текст вручную").into()
            } else if message.contains("the sender no longer waits") {
                tr("The sender's wallet no longer waits for the answer. Nothing was signed; ask them to send again", "Кошелёк отправителя уже не ждёт ответа. Ничего не подписано; попросите отправить ещё раз").into()
            } else if message.contains("names no address") {
                tr("This payment names no address: it goes by hand", "В этом платеже нет адреса: он передаётся вручную").into()
            } else if message.contains("a reply is already here") {
                tr("The reply is already here — sign the payment under “Waiting for you”", "Ответ уже пришёл — подпишите платёж в «Ждут вас»").into()
            } else {
                say(err)
            }
        }
        CallError::Rpc { name, .. } if name == "no_onion" => tr("Tor for payments to an address is not set up — pass the text by hand", "Tor для платежей на адрес не настроен — передайте текст вручную").into(),
        _ => say(err),
    }
}

/// [`say`] for an invoice, where the same names mean something narrower.
fn say_invoice(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, message, .. } if name == "refused" && message == "signing session ended; start a new exchange" => say(err),
        CallError::Rpc { name, .. } => match name.as_str() {
            "bad_slate" => tr("The invoice failed the check: it is damaged, of a kind this wallet does not pay, or its time has run out", "Счёт не прошёл проверку: он повреждён, такие счета кошелёк не оплачивает или его срок истёк").into(),
            "conflict" => tr("This wallet already prepared a reply to a different invoice with this number", "Кошелёк уже подготовил ответ на другой счёт с тем же номером").into(),
            "refused" => tr("The wallet will not pay now: the chain is not verified yet, a payment is contested, or the fee has changed. Read the invoice again", "Кошелёк сейчас не платит: цепь ещё не проверена, есть спорный платёж или изменилась комиссия. Прочитайте счёт ещё раз").into(),
            "unknown_outcome" => tr("Check the operation before paying again. A signature may already exist.", "Требуется проверка операции. Подпись могла состояться. Проверьте платёж, прежде чем платить снова.").into(),
            _ => say(err),
        },
        _ => say(err),
    }
}

fn amount_error(err: AmountError) -> &'static str {
    match err {
        AmountError::Empty => tr("Type an amount", "Впишите сумму"),
        AmountError::Characters => tr("Only digits and one point or comma in an amount", "В сумме только цифры и одна точка или запятая"),
        AmountError::TooPrecise => tr("No more than nine digits after the point", "Не больше девяти знаков после точки"),
        AmountError::TooLarge => tr("Too large an amount", "Слишком большая сумма"),
        AmountError::Zero => tr("The amount must be more than zero", "Сумма должна быть больше нуля"),
    }
}

// ----- what the main screen shows

/// One message as the host gave it: from the wallet, time, words, state.
type Said = (bool, u64, String, String);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SigningWait {
    Ready,
    #[default]
    Connection,
    CatchUp,
    Comparison,
    Preliminary,
    Time,
    Recovery,
}

impl SigningWait {
    fn read(status: &Value) -> Self {
        match status.get("signing_wait") {
            Some(Value::Null) => Self::Ready,
            Some(Value::String(reason)) => match reason.as_str() {
                "catch_up" => Self::CatchUp,
                "comparison" => Self::Comparison,
                "preliminary" => Self::Preliminary,
                "time" => Self::Time,
                "recovery" => Self::Recovery,
                _ => Self::Connection,
            },
            _ => Self::Connection,
        }
    }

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
    matches!(error, CallError::Rpc { name, message, .. } if name == "refused" && matches!(message.as_str(),
        "waiting for a verified chain before signing" | "wallet state is not on the selected chain tip"
            | "the selected chain changed" | "the search for old outputs is not over"))
}

fn wait_for_signing_chain(app: &App) {
    app.set_sheet_busy(false);
    app.set_sheet_error(SharedString::new());
    app.set_signing_wait(SigningWait::CatchUp.words().into());
    refresh(app);
}

/// What the screens show, gathered off the window's thread.
#[derive(Default)]
struct View {
    history_loaded: bool,
    history_at_tip: Option<bool>,
    /// Where the wallet process keeps the rollback guards, as it says.
    guard_dir: String,
    storage_shared: Option<bool>,
    short_password: Option<bool>,
    glaux: Option<glaux::Status>,
    testnet: Option<bool>,
    balance: Option<(u64, u64, u64, bool)>,
    signing_wait: SigningWait,
    address: Option<String>,
    npub: Option<String>,
    /// What the synchronisation block and the list of troubles are made of.
    sync: crate::sync::Facts,
    transport_line: String,
    transport_ready: bool,
    transport_proxy: String,
    connection: Option<connection::HostStatus>,
    sends: Vec<SendRow>,
    /// Amount, abandoned, status, slate id.
    incoming: Vec<IncomingRow>,
    received: Vec<ReceivedRow>,
    /// Own money that came with no record of a payment.
    found: Vec<FoundRow>,
    /// 0.5.2B-ref: money of these words spent elsewhere: (block, value, outputs).
    spent_elsewhere: Vec<(u64, u64, u64)>,
    /// The wallet's unspent outputs (K195), and what is marked "not to be spent".
    outputs: Vec<OutRow>,
    /// 0.5.2B-ref: new outputs take the standard keys m/0/0/n now.
    standard_ready: bool,
    kept: u64,
    /// Confirmations after which an incoming payment is "received", as the wallet goes by.
    k_conf: u64,
    /// The wallet's block when the payments were listed.
    history_tip: Option<u64>,
    contacts: Vec<ContactRec>,
    contacts_known: bool,
    auto_on: Option<bool>,
    /// Payments that arrived at the wallet's address through Tor and wait
    /// for a yes or a no: the name the window gives each, and its text.
    onion_asks: Vec<(String, String)>,
    /// Payments sent to an address over Tor whose outcome is not a held
    /// reply: the operation, whether it failed, and why.
    onion_sends: Vec<(String, bool, String)>,
    summaries: Option<Vec<ConversationSummary>>,
    /// The open conversation: (dir is out, at, text, state).
    chat: Option<(String, Vec<Said>)>,
    /// Incoming watermark from the same RPC result as the conversation rows.
    chat_received: Option<u64>,
}

struct ConversationSummary {
    key: String,
    count: u64,
    last_at: u64,
    received: Option<u64>,
}

impl ConversationSummary {
    fn read(value: &Value) -> Option<Self> {
        Some(Self {
            key: text(value, "key")?,
            count: value.get("count")?.as_u64()?,
            last_at: value.get("last_at")?.as_u64()?,
            received: value.get("received_in_session").and_then(Value::as_u64),
        })
    }
}

fn network_value(name: Option<&str>) -> Option<bool> {
    match name {
        Some("main") => Some(false),
        Some("test") => Some(true),
        _ => None,
    }
}

fn view_address(key: Option<[u8; 32]>, testnet: Option<bool>) -> Option<String> {
    Some(address_of_key(&key?, testnet?))
}

/// `known`: the network this session already learned from the host, kept
/// when one status answer is missing (a timeout must not blank or flip the
/// addresses); a status answer that names the network always wins.
fn gather(client: &Client, chat: Option<String>, known: Option<bool>, opening: bool) -> View {
    gather_from(chat, known, opening, |method, params| client.call(method, params, QUICK))
}

fn snapshot_read<T>(host_answered: bool, result: &Result<T, CallError>) -> Option<bool> {
    if !host_answered { return None; }
    match result {
        Ok(_) => Some(true),
        Err(CallError::Rpc { name, .. }) if matches!(name.as_str(), "locked" | "busy" | "no_profile") => None,
        Err(_) => Some(false),
    }
}

/// Read a frozen host snapshot completely before displaying any part of it.
fn read_history(call: &mut impl FnMut(&str, Value) -> Result<Value, CallError>) -> Result<Value, CallError> {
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
        *full.get_mut("next_cursor").ok_or(CallError::Gone)? = next.get_mut("next_cursor").ok_or(CallError::Gone)?.take();
    }
    Ok(full)
}

#[test]
fn a_failed_history_continuation_does_not_look_like_an_empty_snapshot() {
    let partial = json!({"sends":[{"op":"first"}],"incoming":[],"found":[],"received_from":[],"next_cursor":"cursor"});
    let result = read_history(&mut |_, args| {
        if args.get("cursor").is_some() { Err(CallError::Timeout) } else { Ok(partial.clone()) }
    });
    assert!(result.is_err());
    let malformed = json!({"sends":[{"op":"first"}],"next_cursor":5});
    assert!(read_history(&mut |_, _| Ok(malformed.clone())).is_err());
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
struct HistoryCache {
    sends: Vec<SendRow>,
    incoming: Vec<IncomingRow>,
    received: Vec<ReceivedRow>,
    found: Vec<FoundRow>,
    spent_elsewhere: Vec<(u64, u64, u64)>,
    tip: Option<u64>,
    confirmations: u64,
}

impl HistoryCache {
    fn update(cache: &mut Option<Self>, view: &mut View) {
        if view.history_loaded {
            *cache = Some(Self { sends: view.sends.clone(), incoming: view.incoming.clone(),
                received: view.received.clone(), found: view.found.clone(), spent_elsewhere: view.spent_elsewhere.clone(),
                tip: view.history_tip, confirmations: view.k_conf });
        } else if let Some(saved) = cache {
            view.sends.clone_from(&saved.sends);
            view.incoming.clone_from(&saved.incoming);
            view.received.clone_from(&saved.received);
            view.found.clone_from(&saved.found);
            view.spent_elsewhere.clone_from(&saved.spent_elsewhere);
            view.history_tip = saved.tip;
            view.history_at_tip = Some(false);
            view.k_conf = saved.confirmations;
        }
    }
}

fn gather_from(
    chat: Option<String>,
    known: Option<bool>,
    opening: bool,
    mut call: impl FnMut(&str, Value) -> Result<Value, CallError>,
) -> View {
    let mut view = View { testnet: known, ..View::default() };
    view.glaux = call("host.glaux.status", json!({})).ok().and_then(glaux::Status::read);
    view.sync.tor_off = crate::tor_off();
    view.sync.nostr_off = crate::nostr_off();
    if let Ok(info) = call("paycore.info", json!({})) {
        view.sync.wallet_info_answered = matches!(info.get("auto_receive_error"), Some(Value::Null | Value::String(_)));
        view.sync.branch_budget_exceeded = info.get("branch_budget_exceeded").and_then(Value::as_bool).unwrap_or(false);
        view.sync.auto_receive_error = text(&info, "auto_receive_error")
            .map(|reason| foreign_line(&reason, 160).text).unwrap_or_default();
        view.auto_on = match info.get("auto_receive_since") {
            Some(Value::Null) => Some(false),
            Some(value) if value.as_u64().is_some() => Some(true),
            _ => None,
        };
    }
    view.summaries = call("paycore.messages.summary", json!({})).ok().and_then(|sum| {
        sum.get("conversations")?.as_array()?.iter().map(ConversationSummary::read).collect()
    });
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
            view.transport_ready = phase(transport) == "ready" && view.sync.transport.problem.is_empty()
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
            for ask in onion.get("asks").and_then(Value::as_array).into_iter().flatten() {
                if let (Some(id), Some(slate)) = (ask.get("id").and_then(Value::as_u64), text(ask, "slate")) {
                    view.onion_asks.push((format!("{TOR_ASK}{id}"), slate));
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
    if let Ok(c) = call("paycore.wallet.chain_status", json!({})) {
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
    // The chain process answers this one itself, and while it applies its
    // kept blocks at a start it answers nothing. The balance above is the
    // wallet's own record and does not wait for it; the first read of an
    // opening leaves this question out altogether (0.4.9B).
    if !opening {
        if let Ok(status) = call("paycore.chain.checkpoint_control", json!({"request":{"action":"status"}})) {
            view.sync.sync_phases = status.get("sync_phases").and_then(crate::sync::phase_summary);
            view.sync.genesis = crate::sync::GenesisDetails::read(&status);
            view.sync.maturity = crate::sync::MaturityDetails::read(&status);
            view.sync.checkpoint = checkpoint::Summary::read(&status);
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
                kernel_history_bytes: send.get("kernel_history_bytes").and_then(Value::as_u64),
                kernel_history_reading: send.get("kernel_history_reading").and_then(Value::as_bool) == Some(true),
                signed: send.get("signed").and_then(Value::as_bool) == Some(true),
                made: send.get("made_height").and_then(Value::as_u64),
                slate_id: text(send, "slate_id").unwrap_or_default(),
                replaces: text(send, "replaces"),
                replaced_by: text(send, "replaced_by"),
                direct: send.get("direct").and_then(Value::as_bool) == Some(true),
                delivery: text(send, "delivery"),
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
                signature_unknown: inc.get("signature_unknown").and_then(Value::as_bool) == Some(true),
                status: text(inc, "status").unwrap_or_default(),
                slate_id: text(inc, "slate_id").unwrap_or_default(),
                kernel_height: inc.get("kernel_height").and_then(Value::as_u64),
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
                auto: got.get("auto").and_then(Value::as_bool) == Some(true),
            });
        }
        if let Ok(o) = call("paycore.outputs.list", json!({})) {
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
            let raw_name = text(contact, "name").unwrap_or_default();
            view.contacts.push(ContactRec {
                key: text(contact, "key").unwrap_or_default(),
                npub: text(contact, "npub").map(|key| foreign_line(&key, 80).text).unwrap_or_default(),
                shown: foreign_line(&raw_name, NAME_CHARS).text,
                raw_name,
                glaux,
                needs_signed_invite: glaux && contact.get("needs_signed_invite").and_then(Value::as_bool) != Some(false),
                address: view_address(text(contact, "address").as_deref().and_then(hex32), view.testnet),
                checked: contact.get("checked").and_then(Value::as_bool) == Some(true),
                phrase: contact_phrase::Phrase::received(contact.get("phrase")),
            });
        }
    }
    view
}

#[cfg(feature = "layout-audit")]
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
            state: Some("at_tip".into()), wallet_height: Some(10), selected_height: Some(10),
            confirmed_time: Some(1_800_000_000), status_answered: true, ..Default::default()
        },
        ..View::default()
    });
}

fn contact_name(contacts: &[ContactRec], key: &str) -> Option<String> {
    contacts.iter().find(|c| c.key == key).map(|c| c.shown.clone())
}

/// How long the last "catching up" answer stands in for one the chain layer
/// was too busy to give.
const CHAIN_HOLD: Duration = Duration::from_secs(20);

/// What the wallet last said of a chain it is catching up with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Behind {
    at: Instant,
    wallet: Option<u64>,
    selected: Option<u64>,
    time: Option<u64>,
}

/// The wallet process asks the chain layer one question at a time. While the
/// layer is still answering the previous one, the wallet can say only
/// "unknown" - on a slow phone that is most of the time it is catching up,
/// and the mark flickered between "CHECKING" and "CATCHING UP". For a short
/// while an "unknown" that follows "behind" is shown as what was last known.
/// "At the tip" is never said from memory, and nothing here opens sending:
/// the wallet process decides that from an answer of its own moment.
pub(crate) fn steady_chain(last: &mut Option<Behind>, sync: &mut crate::sync::Facts, now: Instant) {
    match sync.state.as_deref() {
        Some("behind") => {
            *last = Some(Behind { at: now, wallet: sync.wallet_height, selected: sync.selected_height, time: sync.confirmed_time });
        }
        Some("unknown") => match *last {
            Some(seen) if now.saturating_duration_since(seen.at) <= CHAIN_HOLD => {
                sync.state = Some("behind".into());
                sync.wallet_height = sync.wallet_height.max(seen.wallet);
                sync.selected_height = sync.selected_height.or(seen.selected);
                sync.confirmed_time = sync.confirmed_time.or(seen.time);
            }
            _ => *last = None,
        },
        // no answer at all in this round says nothing new
        None => {}
        Some(_) => *last = None,
    }
}

/// A block comes about once a minute, and for a few seconds after each the
/// wallet is one block behind. That is not "catching up" as after a week
/// away: the money is where it was and a payment can be prepared. Soon
/// after the wallet stood at the tip, being a block or two behind a tip the
/// public nodes still agree on, with the time still confirmed, is shown as
/// a state of its own, a calm one - and so is the moment the wallet is too
/// busy with that block to answer. A lost agreement or a lost time is not
/// a new block and is said at once.
const BLOCK_HOLD: Duration = Duration::from_secs(120);
const BLOCK_NEAR: u64 = 2;

/// When the wallet last stood at the tip, and when it last gave an answer
/// that the calm state rests on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BlockWatch {
    tip: Option<Instant>,
    sure: Option<Instant>,
}

pub(crate) fn new_block(watch: &mut BlockWatch, sync: &crate::sync::Facts, now: Instant) -> bool {
    let within = |seen: Option<Instant>, hold: Duration| seen.is_some_and(|seen| now.saturating_duration_since(seen) <= hold);
    match sync.state.as_deref() {
        Some("at_tip") => {
            *watch = BlockWatch { tip: Some(now), sure: Some(now) };
            false
        }
        Some("behind") => {
            let near = match (sync.wallet_height, sync.selected_height) {
                (Some(wallet), Some(selected)) => selected.checked_sub(wallet).is_some_and(|gap| (1..=BLOCK_NEAR).contains(&gap)),
                _ => false,
            };
            let coming = near && sync.confirmed_time.is_some() && within(watch.tip, BLOCK_HOLD);
            if coming {
                watch.sure = Some(now);
            }
            coming
        }
        // too busy to answer: only for as long as a busy answer is held elsewhere
        Some("unknown") => within(watch.tip, BLOCK_HOLD) && within(watch.sure, CHAIN_HOLD),
        // no answer at all in this round says nothing new
        None => false,
        Some(_) => {
            *watch = BlockWatch::default();
            false
        }
    }
}

/// A block on its way in is a calm state only while the wallet itself has
/// no other reason to keep the pen down. A comparison it asks for, a time
/// it has lost or a recovery is said at once, by its own mark and words: the
/// calm mark promises that payments are signed as usual, and they are not.
fn calm_block(coming: bool, wait: SigningWait) -> bool {
    coming && matches!(wait, SigningWait::Ready | SigningWait::CatchUp | SigningWait::Connection)
}

// Tests: what the wallet was about to be asked to sign or pay, in order.
#[cfg(test)]
thread_local! {
    static SIGN_ASKED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What the owner agreed to while a new block was coming in. The agreement
/// is to one payment: the one the window showed when it was given. It is
/// carried here with the payment's own identity, not looked up again when
/// the block is in.
#[derive(Clone)]
enum Deferred {
    /// Sign the payment `op`; `direct`: by the direct way.
    Sign { op: String, direct: bool },
    /// Pay this invoice, with the numbers the window showed.
    Pay(InvoiceFlow),
}

impl Deferred {
    /// The agreement still stands: the window it was given in is open and
    /// shows the same payment. A window closed and opened on another payment
    /// between two looks at the chain does not inherit it.
    fn stands(&self, sheet: i32, send: Option<&SendFlow>, invoice: Option<&InvoiceFlow>) -> bool {
        match self {
            Deferred::Sign { op, .. } => sheet == 3 && send.is_some_and(|shown| shown.op == *op),
            Deferred::Pay(flow) => sheet == 10 && invoice == Some(flow),
        }
    }
}

/// Withdraws an agreement given ahead of a block: the window it was given
/// in was left.
fn drop_deferred() {
    // asked by the window at any moment; what stands is checked again before the wallet is asked
    FLOW.with(|flow| {
        if let Ok(mut f) = flow.try_borrow_mut() {
            f.deferred = None;
            f.deferred_at = None;
        }
    });
}

/// How long an agreement given ahead of a block is kept. The window says
/// "a few seconds". A block that takes longer than this, or a phone that
/// slept or kept the wallet behind another app meanwhile, ends the
/// agreement: nothing is signed and the owner is asked again.
const AGREEMENT_HOLD: Duration = Duration::from_secs(30);

/// When an agreement was given: by the clock that only runs while the
/// device is awake, and by the clock on the wall, which also counts the time
/// a phone slept.
#[derive(Clone, Copy)]
struct Given {
    run: Instant,
    wall: std::time::SystemTime,
}

impl Given {
    fn now() -> Self {
        Given { run: Instant::now(), wall: std::time::SystemTime::now() }
    }

    /// Within the hold by both clocks. A wall clock that went back says
    /// nothing good about the time that passed: not fresh.
    fn fresh(self, now: Given) -> bool {
        now.run.saturating_duration_since(self.run) <= AGREEMENT_HOLD
            && now.wall.duration_since(self.wall).is_ok_and(|passed| passed <= AGREEMENT_HOLD)
    }
}

/// Keeps an agreement given ahead of a block, with the moment it was given.
fn defer(what: Deferred) {
    with(|f| {
        f.deferred = Some(what);
        f.deferred_at = Some(Given::now());
    });
}

/// The mark under the buttons: where the wallet stands with the chain,
/// in one word and one line, and whether all is well. "VERIFIED" is said
/// only when the wallet is at the tip and its money is found: while the
/// search for old outputs runs the amount can still grow and the wallet
/// does not send, and the mark says that instead.
pub(crate) fn chain_chip(chain: Option<(&str, Option<u64>, Option<u64>)>, configured: bool, searching: bool, coming: bool) -> (&'static str, bool, String) {
    let block = |n: Option<u64>| n.map_or("—".to_string(), |n| n.to_string());
    match chain {
        // a new block on its way in: calm, and nothing is closed to the owner
        Some(("behind" | "unknown", _, _)) if coming && configured && !searching => (
            tr("NEW BLOCK", "НОВЫЙ БЛОК"),
            true,
            tr("a new block is being added", "добавляется новый блок").into(),
        ),
        Some(("at_tip", tip, _)) if searching => (
            tr("SEARCHING", "ИДЁТ ПОИСК"),
            false,
            fill(tr("block {} · looking for earlier money · sending after that", "блок {} · ищем прежние деньги · отправка после поиска"), &[&block(tip)]),
        ),
        Some(("at_tip", tip, _)) => (tr("VERIFIED", "ПРОВЕРЕНО"), true, fill(tr("Block {} confirmed by public nodes", "Блок {} подтверждён публичными нодами"), &[&block(tip)])),
        // behind, and the tip to catch up with is not chosen yet
        Some(("behind", tip, None)) => (
            tr("CATCHING UP", "ДОГОНЯЕТ"),
            false,
            fill(tr("block {} · waiting for the tip", "блок {} · ждём вершину"), &[&block(tip)]),
        ),
        Some(("behind", tip, Some(selected))) => (
            tr("CATCHING UP", "ДОГОНЯЕТ"),
            false,
            fill(tr("block {} of {} · {} to go", "блок {} из {} · осталось {}"), &[&block(tip), &selected.to_string(), &selected.saturating_sub(tip.unwrap_or(0)).to_string()]),
        ),
        Some(_) if !configured => (tr("NO CHAIN", "НЕТ ЦЕПИ"), false, tr("the network checker is missing", "нет проверки сети").into()),
        Some(_) => (tr("CHECKING", "ПРОВЕРЯЕТСЯ"), false, tr("the chain is still being checked", "цепь ещё проверяется").into()),
        None => (tr("NO DATA", "НЕТ ДАННЫХ"), false, tr("the wallet said nothing about the chain", "кошелёк не ответил о цепи").into()),
    }
}

/// 0.4.9A: the scale of the chain check: from where the wallet started in
/// this opening (at least a day of blocks before the tip) to the tip, and
/// how much of it is checked, 0 to 1.
pub(crate) fn gauge(start: u64, at: u64, tip: u64) -> (u64, u64, f32) {
    const DAY: u64 = 1440;
    let from = start.min(tip.saturating_sub(DAY));
    let span = tip.saturating_sub(from).max(1);
    let done = at.min(tip).saturating_sub(from);
    #[allow(clippy::cast_precision_loss)]
    let share = (done as f32 / span as f32).clamp(0.0, 1.0);
    (from, tip, share)
}

/// 0.4.9A: «Send GRIN» next to a contact chooses that contact, even when
/// its route is down now: the window then says why and offers the other
/// ways. Only with «By hand» chosen is the payment not addressed to it.
fn recipient_for(app: &App, index: i32) -> i32 {
    if app.global::<crate::ui::Settings>().get_by_hand() { -1 } else { index }
}

/// 0.4.9A: Tor through Snowflake is slow: the lamps say so, and while the
/// message service is still connecting, that it can take minutes.
pub(crate) fn slow_tor(app: &App, snowflake: bool) {
    let lamps = app.global::<crate::ui::Lamps>();
    lamps.set_snowflake(snowflake);
    if !snowflake {
        return;
    }
    lamps.set_tor_hint(format!("{} {}", lamps.get_tor_hint(), tr(
        "Tor goes through Snowflake: it works, but slower than usual.",
        "Tor идёт через Snowflake: это работает, но медленнее обычного.")).into());
    if lamps.get_nostr_tone() == 3 {
        lamps.set_nostr(tr("connecting, up to 5 min", "подключается, до 5 мин").into());
        lamps.set_nostr_hint(tr(
            "Tor goes through Snowflake, so connecting to the relays can take 3 to 5 minutes. Keep the wallet open; nothing needs to be done.",
            "Tor идёт через Snowflake, поэтому подключение к релеям может занять 3–5 минут. Держите кошелёк открытым, ничего делать не нужно.").into());
    }
}

/// 0.4.9A: the parts of the money for the cells under the amount:
/// spendable, reserved, maturing, marked «not to be spent», still searching.
pub(crate) fn show_money(app: &App, parts: Option<(u64, u64, u64, u64, bool)>) {
    let m = app.global::<crate::ui::Money>();
    m.set_known(parts.is_some());
    if let Some((spendable, reserved, immature, kept, searching)) = parts {
        let total = spendable.saturating_add(reserved).saturating_add(immature).saturating_add(kept);
        m.set_reserved(amount(reserved).into());
        m.set_maturing(amount(immature).into());
        m.set_kept(amount(kept).into());
        m.set_total(amount(total).into());
        m.set_has_reserved(reserved > 0);
        m.set_has_maturing(immature > 0);
        m.set_has_kept(kept > 0);
        m.set_searching(searching);
    }
}

pub(crate) fn show_gauge(app: &App, scale: Option<(u64, u64, f32)>, good: bool) {
    let g = app.global::<crate::ui::Gauge>();
    g.set_shown(scale.is_some());
    if let Some((from, tip, share)) = scale {
        g.set_from(crate::sync::spaced(from).into());
        g.set_to(crate::sync::spaced(tip).into());
        g.set_at(share);
        g.set_good(good);
    }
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

/// O60: what the window to sign says when Tor looks unable to send:
/// why, and what the owner can do before signing.
fn sign_doubt_words(why: &str) -> String {
    fill(
        tr(
            "{}. A payment signed now may wait until Tor works again. You can sign and wait; sign and let this one payment go directly — the node then sees the address of your device; switch Tor off for all payments; or not sign yet.",
            "{}. Платёж, подписанный сейчас, может ждать, пока Tor заработает. Можно подписать и ждать; подписать и разрешить этому одному платежу уйти напрямую — тогда нода увидит адрес вашего устройства; выключить Tor для всех платежей; или пока не подписывать.",
        ),
        &[why],
    )
}

/// What is said when a starting point of the wallet's own was made.
fn point_made_words(block: &str) -> String {
    fill(tr("Your own starting point is made: block {}. The wallet starts from it at the next unlock.", "Своя стартовая точка сделана: блок {}. Кошелёк начнёт с неё со следующего входа."), &[block])
}

/// What the window wrote once in the language of the moment, written
/// again after the language was changed: how Tor is reached, and the
/// note about a starting point made in this opening.
pub(crate) fn say_again(app: &App) {
    tor_way(app);
    connection::show(app);
    if let Some(block) = with(|f| f.point_made.clone()) {
        if app.get_point_good() {
            app.set_point_note(point_made_words(&block).into());
        }
    }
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

/// O64: completes an invoice this wallet made with the payer's answer:
/// the wallet checks the answer against its invoice and signs its part.
/// `expected`: the invoice whose window is open; an answer to another one
/// is refused there. Without it the answer names its invoice itself.
fn finish_invoice(app: &App, expected: Option<String>, reply: String) {
    let Some(client) = client() else { return };
    if reply.is_empty() {
        return sheet_error(app, tr("Paste the payer's answer", "Вставьте ответ плательщика"));
    }
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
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
        |app, out: Result<Result<String, &'static str>, CallError>| match out {
            Ok(Ok(id)) => {
                with(|f| f.issued = None);
                close_sheet(app);
                show_signed_notice(app, id, Instant::now());
                refresh(app);
            }
            Ok(Err(why)) => sheet_error(app, why),
            Err(CallError::Rpc { name, .. }) if name == "not_found" => sheet_error(app, tr("This wallet made no such invoice", "Такого счёта этот кошелёк не выставлял")),
            Err(e) => sheet_error(app, say_invoice(&e)),
        },
    );
}

const SIGNED_NOTICE_TIME: Duration = Duration::from_secs(8);

fn show_signed_notice(app: &App, id: String, now: Instant) {
    with(|f| f.signed_invoice_notice = Some((id, now.checked_add(SIGNED_NOTICE_TIME).unwrap_or(now))));
    app.set_signed_notice(tr("Transaction signed. Track its submission and confirmations in Payments.", "Транзакция подписана. Отправку и подтверждения можно проверить в операциях.").into());
}

fn expire_signed_notice(app: &App, now: Instant, incoming: &[IncomingRow]) {
    let expired = with(|f| f.signed_invoice_notice.take_if(|(id, until)| {
        now >= *until || incoming.iter().any(|row| row.slate_id == *id
            && (row.kernel_height.is_some() || row.status == "confirmed"))
    }).is_some());
    if expired {
        app.set_signed_notice(SharedString::new());
    }
}

/// O64: which invoice a pasted text answers, or why it is not taken: it
/// has to be a payer's answer, and - where an invoice's window is open -
/// the answer to that invoice.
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

/// O63: deletes contacts, each with its conversation, one after another.
fn remove_contacts(app: &App, keys: Vec<String>) {
    let Some(client) = client() else { return };
    if keys.is_empty() {
        return;
    }
    // a conversation that goes is not left on the screen
    apart::close_keys(&keys);
    if with(|f| f.chat.as_ref().is_some_and(|open| keys.contains(open))) {
        with(|f| f.chat = None);
        app.set_chat_key(SharedString::new());
        app.set_chat_index(-1);
        app.set_chat_lines(model(Vec::new()));
    }
    app.set_sheet_error(SharedString::new());
    spawn(
        app,
        move || {
            for key in keys {
                client.call("paycore.contacts.remove", json!({ "key": key }), QUICK)?;
            }
            Ok::<_, CallError>(())
        },
        |app, out| {
            if let Err(e) = out {
                app.set_sheet_error(say(&e).into());
            }
            refresh(app);
        },
    );
}

/// O63: what the wallet is asked for a list of contacts typed as two
/// columns - message keys one a line, addresses one a line, line to line.
/// Empty lines of keys are passed over together with their address line;
/// an address may be missing. The whole list is checked before anything
/// is asked: a wrong line is named and nothing is added.
fn contact_list(keys: &str, addresses: &str, testnet: bool) -> Result<Vec<Value>, String> {
    let addresses: Vec<&str> = addresses.lines().map(str::trim).collect();
    let mut out = Vec::new();
    for (line, key) in keys.lines().map(str::trim).enumerate() {
        if key.is_empty() {
            continue;
        }
        let at = line.saturating_add(1).to_string();
        if !key.starts_with("npub1") {
            return Err(fill(tr("Line {}: a message key starts with npub1", "Строка {}: ключ для сообщений начинается с npub1"), &[&at]));
        }
        let mut params = json!({ "npub": key });
        let typed = addresses.get(line).copied().unwrap_or_default();
        if !typed.is_empty() {
            let key = address(typed).ok().filter(|a| a.testnet == testnet).and_then(|a| key_of_address(&a)).ok_or_else(|| fill(tr("Line {}: the address is broken or of the other network", "Строка {}: адрес с ошибкой или из другой сети"), &[&at]))?;
            if let Some(fields) = params.as_object_mut() {
                fields.insert("address".into(), json!(hex(&key)));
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
        return OpRef::Signed { op: row.op.clone(), waiting };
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
                state: out_state(&o.state).into(),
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
    // 0.5.2B-ref: how many unspent outputs other wallets cannot see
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
}

fn apply(app: &App, mut view: View) {
    if view.history_loaded {
        expire_signed_notice(app, Instant::now(), &view.incoming);
    }
    if !view.contacts_known {
        view.contacts = with(|f| f.contacts.clone());
    }
    with(|f| HistoryCache::update(&mut f.history_cache, &mut view));
    app.set_history_stale(!view.history_loaded);
    if let Some(status) = view.connection.clone() {
        connection::update(app, status);
    }
    view.sync.legacy_bridges_unreadable = connection::bridge_import_warning();
    with(|f| steady_chain(&mut f.chain_seen, &mut view.sync, Instant::now()));
    let coming = with(|f| {
        f.block_coming = calm_block(new_block(&mut f.tip_seen, &view.sync, Instant::now()), view.signing_wait);
        f.block_coming
    });
    app.set_signing_wait(view.signing_wait.words().into());
    // the wallet waits for the block; the owner need not
    app.set_signing_soon(coming && view.signing_wait != SigningWait::Ready);
    if let Some(deferred) = with(|f| f.deferred.clone()) {
        let sheet = app.get_sheet();
        if !with(|f| deferred.stands(sheet, f.send.as_ref(), f.invoice.as_ref())) {
            // another window, or the same window about another payment: nothing was agreed for it
            drop_deferred();
        } else if !with(|f| f.deferred_at.is_some_and(|given| given.fresh(Given::now()))) {
            // the same payment in the same window, but longer ago than the owner was told it would take
            drop_deferred();
            sheet_error(app, tr("The block took longer than expected, so nothing was signed. Agree again.", "Блок шёл дольше обычного, поэтому ничего не подписано. Подтвердите ещё раз."));
        } else if view.signing_wait == SigningWait::Ready {
            // taken before the wallet is asked, so a second look at the chain finds nothing to do again
            drop_deferred();
            app.set_sheet_busy(false);
            match deferred {
                Deferred::Sign { op, direct } => {
                    // the payment agreed to, by its own identity
                    if let Some(flow) = with(|f| f.send.clone()).filter(|shown| shown.op == op) {
                        sign_payment(app, flow, direct);
                    }
                }
                Deferred::Pay(flow) => pay_invoice(app, flow, false),
            }
        } else if !app.get_signing_soon() {
            // it is more than a block, or another reason: the window says what the wallet waits for
            drop_deferred();
            app.set_sheet_busy(false);
        }
    }
    if view.signing_wait == SigningWait::Ready && app.get_sheet() == 10 && !app.get_sheet_busy() {
        if let Some(invoice) = with(|f| f.invoice_pending.clone()) {
            open_invoice(app, invoice);
        }
    }
    if app.get_sheet() == 3 {
        let signing = with(|f| f.send.as_ref().map(|flow| flow.op.clone()));
        if let Some(row) = view.sends.iter().find(|row| Some(&row.op) == signing.as_ref()) {
            app.set_sign_can_cancel(row.state == "prepared" && !row.locked && !row.session_expired);
        }
    }
    if let Some(shared) = view.storage_shared {
        app.set_storage_shared(shared);
    }
    if let Some(short) = view.short_password {
        app.set_short_password(short);
    }
    glaux::show(app, view.glaux.as_ref());
    tor_step(app, &view);
    app.set_network(match view.testnet { Some(true) => "TESTNET", Some(false) => "MAINNET", None => tr("NETWORK UNKNOWN", "СЕТЬ НЕ ОПРЕДЕЛЕНА") }.into());
    if let Some((spendable, reserved, immature, incomplete)) = view.balance {
        app.set_balance(amount(spendable).into());
        let mut note = fill(tr("spendable · reserved {} · maturing {}", "можно тратить · в резерве {} · созревает {}"), &[&amount(reserved), &amount(immature)]);
        if incomplete {
            note.push_str(tr(" · the search for your money is still running", " · поиск ваших денег ещё идёт"));
        }
        app.set_balance_note(note.into());
        with(|f| f.spendable = spendable);
    } else {
        app.set_balance("—".into());
        app.set_balance_note(tr("Balance unavailable", "Баланс недоступен").into());
        with(|f| f.spendable = 0);
    }
    show_money(app, view.balance.map(|(spendable, reserved, immature, incomplete)| (spendable, reserved, immature, view.kept, incomplete)));
    // money that is the wallet's and cannot be spent now is said in a line of its own
    let held = view.balance.map(|(_, reserved, immature, _)| held_line(reserved, immature, view.kept)).unwrap_or_default();
    let changed = with(|f| {
        let before = f.picked.len();
        // what is gone or held meanwhile is not chosen any more
        f.picked.retain(|commit| view.outputs.iter().any(|o| &o.commit == commit && o.state == "spendable"));
        let marks_changed = view.outputs.iter().any(|o| {
            f.picked.contains(&o.commit)
                && !f.outputs.iter().any(|old| old.commit == o.commit && old.kept == o.kept)
        });
        f.outputs = view.outputs.clone();
        f.standard_ready = view.standard_ready;
        f.picked.len() != before || marks_changed
    });
    if changed {
        app.set_spend_kept(false);
    }
    show_outputs(app);
    app.set_incoming(held.into());
    let (groups, full): (Vec<SharedString>, String) = match view.address.as_deref().map(address) {
        Some(Ok(a)) => (a.groups.iter().cloned().map(SharedString::from).collect(), a.full),
        _ => (vec![tr("address unavailable", "адрес недоступен").into()], String::new()),
    };
    app.set_address_groups(model(groups));
    app.set_address_full(full.clone().into());
    app.set_phrase_label(tr("Message key", "Ключ Nostr").into());
    app.set_identity_made(view.npub.is_some());
    app.set_phrase(view.npub.as_deref().map(|n| foreign_line(n, 80).text).unwrap_or_else(|| tr("not made", "не создан").into()).into());
    let searching = matches!(view.balance, Some((_, _, _, true)));
    let chain = view.sync.state.as_deref().map(|state| (state, view.sync.wallet_height, view.sync.selected_height));
    let chain = chain.filter(|(state, _, _)| *state != "at_tip" || view.balance.is_some());
    let (chip, good, line) = chain_chip(chain, view.sync.chain.configured, searching, coming);
    let time = with(|f| {
        let opened = *f.opened_at.get_or_insert_with(Instant::now);
        let (time, took) = opening_time(good, opened.elapsed().as_secs(), f.synced_after);
        f.synced_after = took;
        time
    });
    app.set_verified_chip(chip.into());
    let scale = chain.and_then(|(state, wallet, selected)| {
        let at = wallet?;
        let tip = if state == "at_tip" { at.max(selected.unwrap_or(at)) } else { selected? };
        let start = with(|f| *f.gauge_start.get_or_insert(at));
        Some(gauge(start, at, tip))
    });
    show_gauge(app, scale, good);
    checkpoint::show_status(app, &view.sync.checkpoint);
    app.set_verified_good(good);
    app.set_verified(format!("{line} · {time}").into());
    let settings = app.global::<crate::ui::Settings>();
    if view.sync.answered {
        settings.set_direct_chat(view.sync.direct_chat);
        settings.set_chat_proxy(view.transport_proxy.as_str().into());
        settings.set_payments_without_tor(view.sync.payments_without_tor);
        app.set_contact_transport_starting(view.sync.transport.configured
            && matches!(view.sync.transport.phase.as_str(), "starting" | "down"));
    }
    settings.set_host_non_tor(view.sync.socks_chat || view.sync.direct_chat);
    settings.set_active_payment_route(crate::sync::non_tor_payment_route(&view.sync).into());
    app.set_link_good(view.transport_ready);
    app.set_contact_tor_wait(view.sync.answered && !view.sync.direct_chat && !view.sync.socks_chat && !view.transport_ready);
    let mut troubles = crate::sync::troubles(&view.sync);
    if connection::explicitly_offline() {
        troubles.push(crate::sync::Trouble { kind: crate::sync::Kind::OfflineConnection, detail: String::new() });
    }
    if connection::relay_fallback() {
        troubles.push(crate::sync::Trouble { kind: crate::sync::Kind::RelayProbeFallback, detail: String::new() });
    }
    let (journal, fresh) = with(|f| {
        f.journal.note_observed(unix_now(), &troubles, &view.sync);
        let fresh = f.journal.take_fresh();
        (f.journal.clone(), fresh)
    });
    // 0.5.1G: each trouble that began goes to Logs once, with its own words
    for trouble in fresh {
        let (title, _) = crate::sync::words(trouble.kind);
        let text = if trouble.detail.is_empty() { title.to_string() } else { format!("{title}: {}", trouble.detail) };
        crate::event_log::note(app, tr("Connection and sync", "Связь и синхронизация"), &text);
    }
    crate::show_sync(app, &view.sync, &journal);
    slow_tor(app, !view.sync.tor_off && connection::snowflake_in_use());
    if view.sync.nostr_off && app.global::<crate::ui::Glaux>().get_enabled() {
        app.set_tor_line(tr("Nostr is off. GlauxMail contacts use a direct connection.", "Nostr выключен. Связь с контактами GlauxMail идёт напрямую.").into());
    }
    if view.k_conf > 0 {
        app.set_confirmations(i32::try_from(view.k_conf).unwrap_or(i32::MAX));
    }
    app.set_gather(crate::gather());
    app.set_point_hint(crate::sync::point_hint(crate::sync::point_gap(&view.sync)).into());
    // O60: a doubt about Tor is said in the window to sign - unless the
    // owner already agreed that everything goes directly when Tor fails
    let tor_doubt = crate::sync::tor_doubt(&view.sync);
    let signing_doubt = if crate::direct() { None } else { tor_doubt };
    app.set_sign_tor_doubt(signing_doubt.map(sign_doubt_words).unwrap_or_default().into());
    app.set_sign_bridges_offered(tor_doubt.is_some() && connection::available());
    // where the files are (O40): the folder of the profile, and the guards;
    // both are this program's own words and are shown whole, to be copied
    app.set_files_path(own_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default().into());
    app.set_guard_path(view.guard_dir.clone().into());
    // a change that is on its way is not painted over by an older answer
    if !with(|f| f.auto_pending) {
        show_auto(app, view.auto_on);
    }
    let now = unix_now();
    let history_catching_up = !view.history_at_tip.unwrap_or(view.sync.state.as_deref() == Some("at_tip"));
    let mut payments = plaques(&view.sends, view.history_tip, now);
    received_plaques(&mut payments, &view.received, &view.incoming, view.history_tip, view.k_conf, history_catching_up, now);
    if let Some((key, lines)) = &view.chat {
        let open = with(|f| f.chat.as_deref() == Some(key.as_str()));
        if open {
            let pays = payments.get(key).map(Vec::as_slice).unwrap_or_default();
            let glaux = view.contacts.iter().any(|c| c.key == *key && c.glaux);
            app.set_chat_lines(model(chat_view(lines, pays, now, glaux)));
            pending_read(&app.global::<crate::ui::ChatRead>(), key, view.chat_received);
        }
    }
    with(|f| {
        f.testnet = view.testnet;
        f.my_address = full;
        if let Ok(index) = usize::try_from(app.get_send_to()) {
            if app.get_sheet() == 1 && f.contacts.get(index).map(|c| (&c.key, c.glaux, c.needs_signed_invite)) != view.contacts.get(index).map(|c| (&c.key, c.glaux, c.needs_signed_invite)) {
                app.set_send_to(-1);
            }
        }
        if view.contacts_known {
            f.phrase_checks.reconcile(&f.contacts, &view.contacts,
                app.get_nostr_on() && contact_phrase::has_self_details(app), Instant::now());
        }
        f.contacts = view.contacts.clone();
        if app.get_sheet() == 6 {
            let stored = app.get_contact_stored_address();
            let editing = f.contacts.iter().find(|c| f.edit_key.as_deref() == Some(c.key.as_str())
                && c.address.as_deref().unwrap_or_default() == stored.as_str());
            contact_phrase::show_editor(app, editing, &f.phrase_checks);
        }
        if let Some(c) = f.chat.as_ref().and_then(|key| f.contacts.iter().find(|c| &c.key == key)) {
            let ready = glaux::can_chat(app, c);
            app.set_chat_can_write(ready);
            app.set_chat_note(name_note(c, ready).into());
        }
        let mut ops = Vec::new();
        let mut refs: Vec<OpRef> = Vec::new();
        let mut times: Vec<u64> = Vec::new();
        let mut details = Vec::new();
        let mut waits = Vec::new();
        f.expired_contacts = view.sends.iter().filter(|row| row.state == "prepared" && row.session_expired)
            .filter_map(|row| Some((row.op.clone(), (row.to.clone()?, row.amount)))).collect();
        let contact_cards = contact_payment::cards(f, &view, now);
        if f.contact_cards != contact_cards {
            f.contact_cards.clone_from(&contact_cards);
            app.set_contact_payments(model(contact_cards.clone()));
        }
        let shown_as_card = |op: &str| contact_cards.iter().any(|card| card.op == op);
        let unsent = !view.sync.tor_off && crate::sync::not_sent(&view.sync).is_some();
        let own = to_self(&view.sends, &view.incoming);
        for row in &view.sends {
            let (sub, tone) = outgoing_caption(row, view.history_tip);
            // paid to itself: the money stayed, only the fee left (K196)
            let own_one = own.contains(&row.slate_id);
            let sub = back_words(row, &view.sends).map(str::to_string).unwrap_or(sub);
            let who = if own_one && row.replaces.is_some() {
                tr("To yourself: taking a payment back", "Себе: отзыв платежа").into()
            } else if own_one {
                tr("To yourself: outputs collected", "Себе: сбор выходов").into()
            } else if row.invoice {
                tr("Invoice payment", "Оплата счёта").into()
            } else {
                payee(f, row)
            };
            let left = if own_one { row.fee } else { row.amount.saturating_add(row.fee) };
            let sub = if own_one {
                sub.to_string()
            } else {
                format!("{sub} · {}", recipient_and_fee(row.amount, row.fee))
            };
            ops.push(Op { who: who.into(), sub: sub.into(), amount: format!("−{}", amount(left)).into(), tone,
                show: false, cancel: false, cancelled: row.state == "cancelled" });
            times.push(op_time(row.exact_kernel_height(), row.made, matches!(row.state.as_str(), "prepared" | "finalized" | "unknown" | "awaiting_chain" | "contested")));
            details.push(OpLine {
                block: row.exact_kernel_height().map_or_else(|| "—".to_string(), crate::sync::spaced).into(),
                seen_by: row.kernel_height.filter(|_| row.kernel_height_bound).map(crate::sync::spaced).unwrap_or_default().into(),
                contact: row.to.as_deref().and_then(|key| contact_name(&f.contacts, key)).unwrap_or_default().into(),
                kernel_excess: row.kernel_excess.as_deref().unwrap_or_default().into(),
                operation_id: row.op.as_str().into(),
                slate_id: row.slate_id.as_str().into(),
                fee: amount(row.fee).into(),
                ..Default::default()
            });
            // the text of a payment that still waits for its reply can be shown again
            // O55: every payment that is not signed can be opened from its
            // line and cancelled there - one sent to a contact too
            refs.push(outgoing_action(row));
            if !shown_as_card(&row.op) {
                waits.extend(wait_of(row));
            }
            if let Some(bytes) = row.kernel_history_bytes {
                waits.push(Wait::KernelHistory { op: row.op.clone(), bytes });
            }
            // signed, and the network check says it could not send: the owner is asked
            if unsent && matches!(outgoing_action(row), OpRef::Signed { waiting: true, .. }) && !shown_as_card(&row.op) {
                waits.push(Wait::Unsent(row.op.clone()));
            }
        }
        // O67: a starting point far below the chain - a new one is offered, once it has not been made in this opening
        if let Some(gap) = crate::sync::point_gap(&view.sync)
            .filter(|gap| *gap > crate::sync::POINT_OLD && f.point_made.is_none() && view.sync.checkpoint.permits_own_point()) {
            waits.push(Wait::Point(gap));
        }
        f.direct_ops = view.sends.iter().filter(|row| row.direct).map(|row| row.op.clone()).collect();
        f.requests = view.incoming.iter().filter(|row| row.request_kept && !row.abandoned).map(|row| row.slate_id.clone()).collect();
        for row in &view.incoming {
            // its line is the line of the payment (K196)
            if own.contains(&row.slate_id) {
                continue;
            }
            // the reply made to it is kept by the wallet and can be shown again
            // 0.5.2B: not in a block yet: the wait can be given up (a payment
            // that still comes is found by the scan all the same)
            refs.push(if !row.abandoned && row.kernel_height.is_none() && !row.slate_id.is_empty() {
                OpRef::Waiting { slate: row.slate_id.clone(), reply: row.reply_kept, invoice: row.invoice }
            } else if !row.abandoned && row.reply_kept { OpRef::Reply(row.slate_id.clone()) } else { OpRef::None });
            let (label, tone) = incoming_words(row, view.history_tip, view.k_conf, history_catching_up);
            // 0.5.0: a payment a contact delivered carries the contact's name
            let sender = row.from.as_deref().and_then(|key| contact_name(&f.contacts, key)).filter(|name| !name.is_empty());
            ops.push(Op {
                who: if row.orkoswap { "OrkoSwap".to_string() } else { sender.clone().unwrap_or_else(|| tr("Incoming", "Входящий").to_string()) }.into(),
                sub: row.fee.map_or(label.clone(), |fee| format!("{label} · {}", fill(
                    tr("Network fee {} GRIN", "Комиссия сети {} GRIN"),
                    &[&amount(fee)],
                ))).into(),
                amount: format!("+{}", amount(row.value)).into(),
                tone,
                show: false,
                cancel: false, cancelled: row.abandoned && row.kernel_height.is_none(),
            });
            times.push(op_time(row.kernel_height, row.made, !row.abandoned));
            details.push(OpLine {
                block: row.kernel_height.map_or_else(|| "—".to_string(), crate::sync::spaced).into(),
                incoming: true,
                contact: sender.unwrap_or_default().into(),
                kernel_excess: row.kernel_excess.as_deref().unwrap_or_default().into(),
                slate_id: row.slate_id.as_str().into(),
                fee: row.fee.map(amount).unwrap_or_default().into(),
                ..Default::default()
            });
        }
        // money that came with no record of a payment has its line too (K194)
        for row in &view.found {
            refs.push(OpRef::None);
            let (label, tone) = found_words(row, view.history_tip, view.k_conf, history_catching_up);
            ops.push(Op { who: tr("Incoming", "Входящий").into(), sub: label.into(), amount: format!("+{}", amount(row.value)).into(), tone, show: false, cancel: false, cancelled: false });
            times.push(op_time(Some(row.height), None, false));
            details.push(OpLine {
                block: if row.by_search { "—".into() } else { crate::sync::spaced(row.height).into() },
                seen_by: if row.by_search { crate::sync::spaced(row.height).into() } else { SharedString::new() },
                incoming: true,
                output_commit: row.commit.as_str().into(),
                ..Default::default()
            });
        }
        // 0.5.2B-ref: what the same words spent elsewhere (grin-wallet, another
        // copy): one line a block, so that money does not leave without a trace
        for &(height, value, outputs) in &view.spent_elsewhere {
            refs.push(OpRef::None);
            ops.push(Op {
                who: tr("Spent outside GrinSight", "Потрачено вне GrinSight").into(),
                sub: fill(tr("in block {} · outputs: {}", "в блоке {} · выходов: {}"), &[&crate::sync::spaced(height), &outputs.to_string()]).into(),
                amount: format!("−{}", amount(value)).into(),
                tone: 1,
                show: false,
                cancel: false,
                cancelled: false,
            });
            times.push(op_time(Some(height), None, false));
            details.push(OpLine { block: crate::sync::spaced(height).into(), incoming: false, ..Default::default() });
        }
        f.history_tip = view.history_tip;
        // the newest on top, whatever kind it is (O49)
        let mut order: Vec<usize> = (0..ops.len()).collect();
        order.sort_by(|a, b| times.get(*b).cmp(&times.get(*a)).then(b.cmp(a)));
        // what the owner hid in this window is left out of both lists (O50)
        let all = order.len();
        order.retain(|at| times.get(*at).is_some_and(|time| !hidden(*time, crate::history_hidden())));
        app.set_ops_hidden(i32::try_from(all.saturating_sub(order.len())).unwrap_or(i32::MAX));
        let ops: Vec<Op> = order.iter().filter_map(|at| ops.get(*at).cloned()).collect();
        let refs: Vec<OpRef> = order.iter().filter_map(|at| refs.get(*at).cloned()).collect();
        // 0.5.2B: the day of each line, from its block (a minute a block back from now)
        let now = unix_now();
        let day_of = |time: u64| -> SharedString {
            if time == u64::MAX { return tr("Under way", "В пути").into(); }
            match view.history_tip {
                Some(tip) if time <= tip => day_words(now.saturating_sub(tip.saturating_sub(time).saturating_mul(60)), now).into(),
                _ => SharedString::new(),
            }
        };
        let days: Vec<SharedString> = order.iter().map(|&at| times.get(at).map_or_else(SharedString::new, |t| day_of(*t))).collect();
        let lines: Vec<_> = order.iter().filter_map(|&at| details.get(at).cloned()).zip(&ops).zip(&refs).zip(&days)
            .map(|(((line, op), reference), day)| OpLine {
                day: day.clone(),
                who: op.who.clone(),
                sub: op.sub.clone(),
                amount: op.amount.clone(),
                // 0.5.2B-ref: the points of the amounts in one column
                feed_amount: aligned_amount(&op.amount).into(),
                tone: op.tone,
                cancelled: op.cancelled,
                cancel: reference.cancels(),
                show: reference.shows(),
                ..line
            })
            .collect();
        let mut names: Vec<SharedString> = Vec::new();
        for line in &lines {
            if !line.contact.is_empty() && !names.contains(&line.contact) {
                names.push(line.contact.clone());
            }
        }
        app.set_op_contacts(model(names));
        // Preserve the open record across a refresh that inserts or removes rows.
        if let Ok(index) = usize::try_from(app.get_op_detail()) {
            let selected = app.get_all_ops().row_data(index);
            let next = selected.and_then(|old| lines.iter().position(|new| same_history_record(&old, new)));
            app.set_op_detail(next.and_then(|i| i.try_into().ok()).unwrap_or(-1));
        }
        app.set_all_ops(model(lines));
        // 0.5.2: the terminal's own list: only the payments to OrkoSwap and from it
        let funding: Vec<crate::ui::FundingRow> = ops
            .iter()
            .filter(|op| op.who.as_str() == "OrkoSwap")
            .take(40)
            .map(|op| crate::ui::FundingRow {
                deposit: op.amount.starts_with('\u{2212}'),
                amount: op.amount.trim_start_matches(['\u{2212}', '+']).into(),
                state: op.sub.clone(),
                cancelled: op.cancelled,
            })
            .collect();
        app.global::<crate::ui::Marketplace>().set_funding_ops(model(funding));
        // the latest few on the main screen, each with the same way back to its text
        let latest: Vec<Op> = ops.iter().zip(refs.iter()).take(6).map(|(o, r)| Op { show: r.shows(), cancel: r.cancels(), ..o.clone() }).collect();
        // 0.5.0: a payment with a card of its own on the main screen is stopped from the card, not from its line too
        let carded: Vec<bool> = refs.iter().map(|r| match r {
            OpRef::Send(op) | OpRef::Signed { op, .. } => contact_cards.iter().any(|card| card.op.as_str() == op.as_str()),
            _ => false,
        }).collect();
        app.set_op_carded(model(carded));
        // a question about one line is not carried over to another line that took its place
        if f.op_rows != refs {
            app.global::<crate::ui::OpCancel>().set_asked(-1);
        }
        f.op_rows = refs;
        app.set_ops(model(latest));
        // what waits at the wallet's address is what the wallet says waits
        // there now: a payment whose sender gave up is gone from the list
        f.onion = view.sync.onion.configured;
        app.set_tor_address(f.onion);
        f.incoming.retain(|i| tor_ask(&i.id).is_none() || view.onion_asks.iter().any(|(id, _)| id == &i.id));
        for (id, slate) in &view.onion_asks {
            if !f.incoming.iter().any(|i| &i.id == id) && f.incoming.len() < 16 {
                f.incoming.push(Incoming { id: id.clone(), slate: slate.clone(), from: String::new() });
            }
        }
        waits.extend(f.incoming.iter().cloned().map(Wait::Incoming));
        let rows: Vec<Waiting> = waits
            .iter()
            .map(|w| match w {
                Wait::Sign(op) => {
                    let row = view.sends.iter().find(|s| &s.op == op);
                    let who = row.map_or_else(|| tr("Recipient", "Получатель").into(), |row| payee(f, row));
                    let value = row.map_or(0, |s| s.amount);
                    Waiting { who: who.into(), what: fill(tr("replied to the payment of {} GRIN — your signature is needed", "ответил на платёж {} GRIN — нужна ваша подпись"), &[&amount(value)]).into(), action: tr("Look", "Посмотреть").into(), second: "".into() }
                }
                Wait::Reply(op) => {
                    let value = view.sends.iter().find(|s| &s.op == op).map_or(0, |s| s.amount);
                    Waiting { who: tr("Payment", "Платёж").into(), what: fill(tr("{} GRIN waits for the recipient's reply", "{} GRIN ждёт ответа получателя"), &[&amount(value)]).into(), action: tr("Paste the reply", "Вставить ответ").into(), second: tr("Cancel", "Отменить").into() }
                }
                Wait::Sent(op) => {
                    let row = view.sends.iter().find(|s| &s.op == op);
                    let who = row.map_or_else(|| tr("Payment", "Платёж").into(), |row| payee(f, row));
                    let value = row.map_or(0, |s| s.amount);
                    Waiting { who: who.into(), what: fill(tr("has not replied to the payment of {} GRIN yet — the money is reserved", "ещё не ответил на платёж {} GRIN — деньги в резерве"), &[&amount(value)]).into(), action: tr("Cancel the payment", "Отменить платёж").into(), second: "".into() }
                }
                Wait::Locked { amount: value, session_expired, .. } => {
                    let what = if *session_expired {
                        tr("The signing session for {} GRIN ended. Review the payment before starting a new exchange.", "Сеанс подписи платежа на {} GRIN завершён. Проверьте операцию перед новым обменом.")
                    } else {
                        tr("of {} GRIN was prepared before the wallet was restored from an older copy — it cannot be signed, the money is reserved", "{} GRIN подготовлен до восстановления кошелька из старой копии — подписать его нельзя, деньги в резерве")
                    };
                    Waiting { who: tr("Payment", "Платёж").into(), what: fill(what, &[&amount(*value)]).into(), action: tr("Review payment", "Проверить платёж").into(), second: "".into() }
                }
                Wait::Point(gap) => Waiting { who: tr("Starting point", "Стартовая точка").into(), what: fill(tr("is {} blocks below the checked chain — with a new one the wallet opens faster next time", "на {} блоков ниже проверенной цепи — с новой кошелёк в следующий раз откроется быстрее"), &[&crate::sync::spaced(*gap)]).into(), action: tr("Make a new point", "Сделать новую точку").into(), second: "".into() },
                Wait::KernelHistory { op, bytes } => {
                    let who = view.sends.iter().find(|row| &row.op == op).map_or_else(
                        || tr("Payment", "Платёж").into(),
                        |row| format!("{} · {} GRIN", payee(f, row), amount(row.amount)),
                    );
                    Waiting {
                        who: who.into(),
                        what: fill(tr("Confirming this payment requires about {} MB of history.", "Чтобы подтвердить платёж, нужно скачать около {} МБ истории."), &[&crate::sync::spaced(bytes.div_ceil(1_000_000))]).into(),
                        action: tr("Download history", "Скачать историю").into(),
                        second: "".into(),
                    }
                }
                Wait::Unsent(op) => {
                    let value = view.sends.iter().find(|s| &s.op == op).map_or(0, |s| s.amount);
                    Waiting { who: tr("Payment", "Платёж").into(), what: fill(tr("of {} GRIN is signed, but Tor did not come up and it has not gone to the network — choose what to do", "{} GRIN подписан, но Tor не поднялся и в сеть он не ушёл — выберите, что делать"), &[&amount(value)]).into(), action: tr("What to do", "Что делать").into(), second: "".into() }
                }
                // through Tor nobody vouches for the sender, and their wallet
                // waits for the answer in an open connection: said in the row
                Wait::Incoming(inc) if tor_ask(&inc.id).is_some() => Waiting {
                    who: tr("Over Tor, sender unverified", "Через Tor, отправитель не подтверждён").into(),
                    what: tr("a payment to your address — the sender's wallet waits about 40 seconds: look and accept?", "платёж на ваш адрес — кошелёк отправителя ждёт около 40 секунд: посмотреть и принять?").into(),
                    action: tr("Look", "Посмотреть").into(),
                    second: tr("Decline", "Отклонить").into(),
                },
                Wait::Incoming(inc) => {
                    let who = contact_name(&f.contacts, &inc.from).unwrap_or_else(|| tr("Not one of your contacts", "Не из ваших контактов").into());
                    Waiting { who: who.into(), what: tr("sent a payment — look and accept?", "прислал платёж — посмотреть и принять?").into(), action: tr("Look", "Посмотреть").into(), second: tr("Decline", "Отклонить").into() }
                }
            })
            .collect();
        // 0.5.2B-ref: where each waiting item stands among the four steps of a
        // payment (sent or offered, the reply, the signature, the block), for the bar
        // under it; what is not a payment has no bar.
        let steps: Vec<crate::ui::WaitStep> = waits
            .iter()
            .map(|w| {
                let (step, broken) = match w {
                    Wait::Incoming(_) => (1, false),
                    Wait::Reply(_) | Wait::Sent(_) => (2, false),
                    Wait::Sign(_) => (3, false),
                    Wait::Locked { .. } => (3, true),
                    Wait::Unsent(_) => (4, false),
                    Wait::Point(_) | Wait::KernelHistory { .. } => (0, false),
                };
                crate::ui::WaitStep { step, broken }
            })
            .collect();
        f.waits = waits;
        app.set_waiting(model(rows));
        app.global::<crate::ui::WaitSteps>().set_list(model(steps));
        app.set_glaux_contacts(model(f.contacts.iter().map(|c| c.glaux).collect()));
        app.set_needs_signed_invite(model(f.contacts.iter().map(|c| c.needs_signed_invite).collect()));
        app.set_contact_names(model(f.contacts.iter().map(|c| SharedString::from(c.shown.as_str())).collect()));
        // O63: the contacts a payment to whom is in a block
        let paid: std::collections::BTreeSet<String> = view.sends.iter().filter(|row| row.state == "confirmed").filter_map(|row| row.to.clone()).collect();
        f.plaques = payments;
        if let Some(summaries) = view.summaries.take() {
            f.summaries = Some(summaries);
        }
        let (contacts, seen_map, open_chat, summaries) = (&f.contacts, &mut f.seen, &f.chat, f.summaries.as_deref());
        if view.contacts_known {
            seen_map.retain(|key, _| contacts.iter().any(|c| &c.key == key));
        }
        let mut activity = Vec::with_capacity(contacts.len());
        let rows: Vec<_> = contacts.iter().enumerate().map(|(index, c)| {
            let shown = foreign_line(&c.raw_name, NAME_CHARS);
            let summary = summaries.and_then(|rows| rows.iter().find(|s| s.key == c.key));
            let received = summary.map_or_else(|| summaries.map(|_| 0), |s| s.received);
            let unread = received.map_or(0, |count| unread(seen_map, &c.key, count));
            if let Ok(index) = i32::try_from(index) {
                activity.push((unread == 0, std::cmp::Reverse(summary.map(|s| s.last_at)), index));
            }
            let talk = summary.map(|s| fill(tr("{} messages", "сообщений: {}"), &[&s.count.to_string()]));
            let time = summary.map(|s| when(s.last_at, now)).unwrap_or_default();
            let last = if c.needs_signed_invite {
                glaux::renew_note().to_owned()
            } else if shown.changed {
                tr("name changed: it had hidden characters", "имя изменено: в нём были скрытые знаки").to_string()
            } else if shown.mixed_scripts {
                tr("look-alike letters in the name", "похожие буквы в имени").to_string()
            } else if let Some(t) = talk {
                t
            } else if c.address.is_none() {
                tr("no address stored", "адрес не сохранён").to_string()
            } else {
                String::new()
            };
            Contact {
                initial: c.shown.chars().next().map(|ch| ch.to_string()).unwrap_or_default().into(),
                name: c.shown.clone().into(),
                last: last.into(),
                attention: shown.changed || shown.mixed_scripts || c.needs_signed_invite,
                traded: paid.contains(&c.key),
                checked: c.checked,
                mismatch: contact_phrase_mismatch(&f.contact_mismatches, c),
                phrase: contact_phrase::shown(app, c, &f.phrase_checks),
                peer_check_hint: f.phrase_checks.hint(c),
                time: time.into(),
                unread,
            }
        }).collect();
        app.set_unread_contacts(rows.iter().map(|c| c.unread).fold(0, i32::saturating_add));
        app.set_contacts(model(rows));
        activity.sort_unstable();
        // More than ever fit: the card shows as many as it has room for.
        app.set_recent_contacts(model(activity.into_iter().take(8).map(|(_, _, index)| index).collect()));
        let chat_index = open_chat.as_ref()
            .and_then(|key| contacts.iter().position(|contact| &contact.key == key))
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(-1);
        app.set_chat_index(chat_index);
    });
    apart::read(app);
    if view.contacts_known {
        contact_phrase::pump(app);
    }
}

/// Takes what the transport brought since the last refresh.
pub(super) fn take_notes(app: &App, notes: &Mutex<VecDeque<HostNote>>) {
    let taken: Vec<HostNote> = match notes.lock() {
        Ok(mut q) => q.drain(..).collect(),
        Err(_) => return,
    };
    with(|f| {
        for note in taken {
            let Some(params) = note.data.get("params") else { continue };
            let event = field(params, "event");
            match params.get("source").and_then(Value::as_str) {
                Some("board") => {
                    if note.in_opening && note.data.get("method").and_then(Value::as_str) == Some("paycore.event") {
                        marketplace::reply_arrived(app, event);
                    }
                    continue;
                }
                Some("events") => {}
                _ => continue,
            }
            if event.get("kind").and_then(Value::as_str) == Some("dropped")
                && event.get("reason").and_then(Value::as_str) == Some("reply does not match what was sent")
            {
                if let Some(payment) = event.get("op").and_then(Value::as_str)
                    .and_then(|op| f.contact_payments.get_mut(op))
                {
                    payment.rejected = true;
                }
            }
            if note.in_opening && app.get_nostr_on() && matches!(app.get_page(), 1 | 4 | 5) {
                f.phrase_checks.event(event, note.received);
            }
            if event.get("kind").and_then(Value::as_str) == Some("reply_window_expired") {
                if let Some(id) = text(event, "id") {
                    f.incoming.retain(|request| request.id != id);
                }
                app.global::<crate::ui::Glaux>().set_reply_window_expired(true);
                continue;
            }
            if event.get("kind").and_then(Value::as_str) != Some("needs_approval") {
                continue;
            }
            let (Some(id), Some(slate)) = (text(event, "id"), text(event, "slate")) else { continue };
            if f.incoming.iter().any(|i| i.id == id) || f.incoming.len() >= 16 {
                continue;
            }
            f.incoming.push(Incoming { id, slate, from: text(event, "from").unwrap_or_default() });
        }
    });
}

/// Seconds of this computer's clock, for showing times only.
pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// When something happened, in words: minutes and hours while recent, the
/// date (UTC) after a day.
pub(crate) fn when(at: u64, now: u64) -> String {
    let ago = now.saturating_sub(at);
    if ago < 60 {
        tr("just now", "только что").to_string()
    } else if ago < 3600 {
        fill(tr("{} min ago", "{} мин назад"), &[&(ago / 60).to_string()])
    } else if ago < 86_400 {
        fill(tr("{} h ago", "{} ч назад"), &[&(ago / 3600).to_string()])
    } else {
        civil_date(at)
    }
}

/// 0.5.2: when a message or a payment of a conversation was, in the local
/// time of this computer: the date and the time, the year only when it is
/// not this one.
pub(crate) fn chat_time(at: u64, now: u64) -> String {
    use chrono::{Datelike, Local, TimeZone};
    let local = |t: u64| i64::try_from(t).ok().and_then(|t| Local.timestamp_opt(t, 0).single());
    match (local(at), local(now)) {
        (Some(at), Some(now)) if at.year() == now.year() => at.format("%d.%m %H:%M").to_string(),
        (Some(at), _) => at.format("%d.%m.%Y %H:%M").to_string(),
        _ => civil_date(at),
    }
}

/// The date of a moment, day.month.year (UTC).
pub(crate) fn civil_date(at: u64) -> String {
    {
        // days since 1970 to a civil date (Howard Hinnant's algorithm)
        let z = i64::try_from(at / 86_400).unwrap_or(0).saturating_add(719_468);
        let era = z.div_euclid(146_097);
        let doe = z.saturating_sub(era.saturating_mul(146_097));
        let yoe = (doe.saturating_sub(doe / 1460).saturating_add(doe / 36_524).saturating_sub(doe / 146_096)) / 365;
        let doy = doe.saturating_sub(yoe.saturating_mul(365).saturating_add(yoe / 4).saturating_sub(yoe / 100));
        let mp = (doy.saturating_mul(5).saturating_add(2)) / 153;
        let d = doy.saturating_sub((mp.saturating_mul(153).saturating_add(2)) / 5).saturating_add(1);
        let m = if mp < 10 { mp.saturating_add(3) } else { mp.saturating_sub(9) };
        let y = yoe.saturating_add(era.saturating_mul(400)).saturating_add(i64::from(m <= 2));
        format!("{d:02}.{m:02}.{y}")
    }
}

fn text_notice(shown: &fly_safe_display::Shown) -> &'static str {
    match (shown.changed, shown.mixed_scripts) {
        (false, false) => "",
        (true, false) => tr("Text adjusted", "Текст изменён"),
        (false, true) => tr("Look-alike letters", "Похожие буквы"),
        (true, true) => tr("Text adjusted · look-alike letters", "Текст изменён · похожие буквы"),
    }
}

/// O75: a payment to a contact, shown in the conversation with it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Plaque {
    /// When, as near as the wallet can say: the time of its block, counted
    /// back from now a minute a block; one under way is now.
    at: u64,
    text: String,
    state: String,
    warn: bool,
    /// 0.5.0: a payment from the contact stands on the contact's side.
    incoming: bool,
    /// 0.5.2B: the amount, to tell a request it answers.
    value: u64,
}

/// The payments to contacts, per contact key (O75).
fn plaques(sends: &[SendRow], tip: Option<u64>, now: u64) -> std::collections::BTreeMap<String, Vec<Plaque>> {
    let mut out: std::collections::BTreeMap<String, Vec<Plaque>> = std::collections::BTreeMap::new();
    for row in sends {
        let Some(key) = &row.to else { continue };
        if matches!(row.state.as_str(), "cancelled" | "expired") {
            continue;
        }
        let block = row.exact_kernel_height().or(row.made);
        let at = match (block, tip) {
            (Some(h), Some(tip)) => now.saturating_sub(tip.saturating_sub(h).saturating_mul(60)),
            _ => now,
        };
        let confirmed = row.state == "confirmed";
        let (state, _) = outgoing_caption(row, tip);
        let text = fill(tr("You sent {} GRIN", "Вы отправили {} GRIN"), &[&amount(row.amount)]);
        out.entry(key.clone()).or_default().push(Plaque { at, text, state, warn: !confirmed, incoming: false, value: row.amount });
    }
    out
}

/// 0.5.0: the payments contacts delivered, per contact key, added to the
/// payments made to them. One the wallet has a record of says where it
/// stands; one taken by unattended receive has no record and says only that.
/// A payment that was let go without reaching a block is not shown.
fn received_plaques(out: &mut std::collections::BTreeMap<String, Vec<Plaque>>, received: &[ReceivedRow], incoming: &[IncomingRow],
    tip: Option<u64>, k_conf: u64, catching_up: bool, now: u64) {
    for got in received {
        if got.from.is_empty() || got.value == 0 {
            continue;
        }
        let row = incoming.iter().find(|row| row.slate_id == got.slate_id);
        if row.is_some_and(|row| row.abandoned && row.kernel_height.is_none()) {
            continue;
        }
        let (state, warn) = match row {
            Some(row) => (incoming_words(row, tip, k_conf, catching_up).0, row.kernel_height.is_none()),
            None if got.auto => (tr("accepted automatically", "принят автоматически").to_string(), false),
            None => (String::new(), false),
        };
        let at = match (row.and_then(|row| row.kernel_height), tip) {
            (Some(h), Some(tip)) => now.saturating_sub(tip.saturating_sub(h).saturating_mul(60)),
            _ => got.at.min(now),
        };
        let text = fill(tr("You received {} GRIN", "Вы получили {} GRIN"), &[&amount(got.value)]);
        out.entry(got.from.clone()).or_default().push(Plaque { at, text, state, warn, incoming: true, value: got.value });
    }
}

#[derive(Default)]
struct ReadMark {
    summary: u64,
    displayed: u64,
}

impl ReadMark {
    fn acknowledge(&mut self, count: u64) -> bool {
        if count <= self.displayed { return false; }
        self.displayed = count;
        true
    }
}

/// The summary and the displayed message list are separate RPC snapshots.
/// A list can be newer than the last summary, or older than the next one.
fn unread(seen: &mut std::collections::BTreeMap<String, ReadMark>, key: &str, count: u64) -> i32 {
    let mark = seen.entry(key.to_string()).or_default();
    if count < mark.summary { mark.displayed = 0; }
    mark.summary = count;
    i32::try_from(count.saturating_sub(mark.displayed)).unwrap_or(i32::MAX)
}

fn pending_read(viewport: &crate::ui::ChatRead<'_>, key: &str, received: Option<u64>) {
    let seen = with(|f| f.seen.get(key).map_or(0, |mark| mark.displayed));
    viewport.set_key(key.into());
    viewport.set_watermark(received.filter(|&count| count > seen).map(|count| count.to_string()).unwrap_or_default().into());
}

fn acknowledge_display(app: &App, viewport: &crate::ui::ChatRead<'_>, key: &str, watermark: &str) {
    use slint::Model;
    if viewport.get_key().as_str() != key || viewport.get_watermark().as_str() != watermark { return; }
    let Ok(count) = watermark.parse::<u64>() else { return };
    viewport.set_watermark(SharedString::new());
    let update = with(|f| {
        let index = f.contacts.iter().position(|c| c.key == key)?;
        let mark = f.seen.entry(key.to_owned()).or_default();
        if !mark.acknowledge(count) { return None; }
        Some((index, i32::try_from(mark.summary.saturating_sub(mark.displayed)).unwrap_or(i32::MAX)))
    });
    if let Some((index, unread)) = update {
        let rows = app.get_contacts();
        if let Some(mut row) = rows.row_data(index) {
            row.unread = unread;
            rows.set_row_data(index, row);
            app.set_unread_contacts(rows.iter().map(|c| c.unread).fold(0i32, i32::saturating_add));
        }
    }
}

fn wire_chat_reader(app: &App) {
    let weak = app.as_weak();
    app.global::<crate::ui::ChatRead>().on_displayed(move |key, watermark| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_chat_pane_visible() && crate::mobile_visibility::reading_window(app.window())
            && with(|f| f.chat.as_deref() == Some(key.as_str())) {
            acknowledge_display(&app, &app.global::<crate::ui::ChatRead>(), key.as_str(), watermark.as_str());
        }
    });
}

/// The day of a moment, for the line over a day's messages (O75).
fn day_words(at: u64, now: u64) -> String {
    let (day, today) = (at / 86_400, now / 86_400);
    if day == today {
        tr("Today", "Сегодня").to_string()
    } else if today.checked_sub(1) == Some(day) {
        tr("Yesterday", "Вчера").to_string()
    } else {
        civil_date(at)
    }
}

/// The whole conversation for the screen (O75): the messages, the payments
/// to the contact among them by time, and a line for each day.
pub(crate) fn chat_view(lines: &[Said], pays: &[Plaque], now: u64, glaux: bool) -> Vec<ChatLine> {
    // 0.5.2B: the answers to requests are not lines of their own: the card
    // of the request says them. Only the payer declines, only the asker cancels.
    let answers: Vec<(bool, String, &str)> = lines.iter()
        .filter_map(|(out, _, words, _)| payment_request::read_answer(words).map(|(id, said)| (*out, id, said))).collect();
    let mut used = vec![false; pays.len()];
    let mut events: Vec<(u64, ChatLine)> = Vec::with_capacity(lines.len());
    for (out, at, words, state) in lines {
        if payment_request::read_answer(words).is_some() { continue; }
        let Some(ask) = payment_request::read_ask(words) else {
            events.push((*at, chat_line(*out, *at, words, state, now, glaux)));
            continue;
        };
        let answered = |said: &str| answers.iter().any(|(by, id, s)| *id == ask.id && *s == said && (*by == *out) == (said == "cancelled"));
        // paid: a payment of the amount from the payer to the one who asked, after the request
        let paid = pays.iter().enumerate().find(|(i, p)| !used.get(*i).copied().unwrap_or(true)
            && p.value == ask.value && p.incoming == *out && p.at.saturating_add(600) >= *at).map(|(i, _)| i);
        let (kind, said) = if let Some(i) = paid {
            if let Some(mark) = used.get_mut(i) { *mark = true; }
            (5, tr("paid", "оплачен"))
        } else if answered("cancelled") {
            (5, tr("cancelled", "отменён"))
        } else if answered("declined") {
            (5, tr("declined", "отклонён"))
        } else {
            (4, if *out { tr("waiting for payment", "ждёт оплаты") } else { "" })
        };
        let text = if *out { fill(tr("You asked for {} GRIN", "Вы попросили {} GRIN"), &[&amount(ask.value)]) }
            else { fill(tr("Asks you for {} GRIN", "Просит у вас {} GRIN"), &[&amount(ask.value)]) };
        events.push((*at, ChatLine { mine: *out, text: text.into(), when: chat_time(*at, now).into(), state: said.into(), warn: false, kind, link: words.trim().into() }));
    }
    for p in pays {
        events.push((p.at, ChatLine { mine: !p.incoming, text: p.text.clone().into(), when: chat_time(p.at, now).into(), state: p.state.clone().into(), warn: p.warn, kind: 1, link: Default::default() }));
    }
    // stable: messages of one moment keep their order
    events.sort_by_key(|(at, _)| *at);
    let mut out = Vec::with_capacity(events.len().saturating_add(4));
    let mut last_day: Option<u64> = None;
    for (at, line) in events {
        if last_day != Some(at / 86_400) {
            last_day = Some(at / 86_400);
            out.push(ChatLine { mine: false, text: day_words(at, now).into(), when: SharedString::new(), state: SharedString::new(), warn: false, kind: 2, link: Default::default() });
        }
        out.push(line);
    }
    out
}

/// One line of a conversation for the screen (О9): the words through
/// `foreign_text` (О1–О5), the state honest (О10).
fn chat_line(out: bool, at: u64, words: &str, state: &str, now: u64, glaux: bool) -> ChatLine {
    let (state, warn) = match (out, state) {
        // 0.5.2: brought back from the owner's contact book
        (_, "archived") => (tr("from the archive", "из архива"), false),
        (false, _) => ("", false),
        (true, "relay_accepted") if glaux => (tr("Contact’s wallet accepted the message", "Кошелёк контакта принял сообщение"), false),
        (true, "relay_accepted") => (tr("Relay accepted the message", "Релей принял сообщение"), false),
        (true, "expired") => (tr("not sent: the delivery window closed", "не отправлено: окно доставки закрылось"), true),
        (true, _) => (tr("waiting to be delivered", "ждёт доставки"), false),
    };
    // 0.5.2: an invitation to a direct channel is a card of the conversation, not a line of letters
    if glaux::signed_invite(words.trim()) {
        return ChatLine { mine: out, text: words.trim().into(), when: chat_time(at, now).into(), state: state.into(), warn, kind: 3, link: Default::default() };
    }
    let shown = foreign_text(words, MESSAGE_CHARS);
    let notice = text_notice(&shown);
    let label = match (state, notice) {
        ("", text) | (text, "") => text.into(),
        _ => format!("{state} · {notice}").into(),
    };
    ChatLine { mine: out, text: shown.text.into(), when: chat_time(at, now).into(), state: label, warn: warn || !notice.is_empty(), kind: 0, link: Default::default() }
}

// ----- windows

fn sheet_error(app: &App, message: impl Into<SharedString>) {
    app.set_sheet_busy(false);
    app.set_sheet_error(message.into());
}

/// Names a payment's recipient by О8: a contact only for the very address
/// stored for it.
fn who_of(f: &Flow, to_address: Option<&str>) -> (String, String, Vec<SharedString>) {
    match to_address.map(address) {
        Some(Ok(a)) => {
            let contacts: Vec<(&str, &str)> = f.contacts.iter().filter_map(|c| c.address.as_deref().map(|ad| (c.raw_name.as_str(), ad))).collect();
            let groups = a.groups.iter().cloned().map(SharedString::from).collect();
            match recipient(&a, contacts) {
                Recipient::Contact(name) => {
                    let notice = text_notice(&name);
                    (name.text, notice.into(), groups)
                }
                Recipient::Unknown => (tr("Not an address of your contacts", "Адрес не из ваших контактов").into(), tr("Check the address with the recipient another way.", "Сверьте адрес с получателем по другому каналу.").into(), groups),
            }
        }
        Some(Err(_)) => (tr("Broken address", "Адрес с ошибкой").into(), tr("It cannot be paid to.", "Платить на него нельзя.").into(), Vec::new()),
        None => (tr("A recipient without an address", "Получатель без адреса").into(), tr("The payment will have no payment proof.", "У платежа не будет доказательства оплаты.").into(), Vec::new()),
    }
}

fn review_recipient(f: &Flow, flow: &SendFlow, review: &Value, testnet: bool) -> Option<(String, String, Vec<SharedString>)> {
    if review.get("op")?.as_str()? != flow.op { return None; }
    let addr = match review.get("receiver_address")? {
        Value::Null => None,
        Value::String(key) => Some(address_of_key(&hex32(key)?, testnet)),
        _ => return None,
    };
    Some(who_of(f, addr.as_deref()))
}

/// Opens the signing window with the wallet's own numbers after keeping
/// the reply in the journal. An already held reply is claimed for manual signing.
fn open_sign(app: &App, flow: SendFlow, reply: Option<String>) {
    let Some(client) = client() else { return };
    app.set_sheet_busy(true);
    let op = flow.op.clone();
    spawn(
        app,
        move || {
            let held = if let Some(reply) = reply {
                json!({"op": op, "slate": reply})
            } else {
                json!({"op": op})
            };
            client.call("paycore.send.hold_reply", held, SIGN)?;
            let review = client.call("paycore.send.review", json!({"op": op}), QUICK)?;
            let status = client.call("host.status", json!({}), QUICK)?;
            let wait = client.call("paycore.wallet.chain_status", json!({}), QUICK)
                .as_ref().map(SigningWait::read).unwrap_or_default();
            Ok((review, status, wait))
        },
        move |app, result| {
            let (review, status, wait) = match result {
                Ok(values) => values,
                Err(e) => return sheet_error(app, say(&e)),
            };
            let invalid = || sheet_error(app, tr("Cannot verify signing details", "Не удалось проверить данные для подписи"));
            let testnet = match status.get("network").and_then(Value::as_str) {
                Some("test") => true,
                Some("main") => false,
                _ => return invalid(),
            };
            let number = |key| review.get(key).and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
            let (Some(sent), Some(fee)) = (number("amount"), number("fee")) else { return invalid() };
            let Some(total) = sent.checked_add(fee) else { return invalid() };
            let details = with(|f| review_recipient(f, &flow, &review, testnet));
            let Some((who, note, groups)) = details else { return invalid() };
            with(|f| {
                app.set_sign_amount(amount(sent).into());
                app.set_sign_fee(amount(fee).into());
                app.set_sign_total(amount(total).into());
                app.set_sign_who(who.into());
                app.set_sign_who_note(note.into());
                app.set_sign_who_groups(model(groups));
                app.set_sign_can_cancel(review.get("can_cancel").and_then(Value::as_bool) == Some(true));
                f.send = Some(flow);
            });
            app.set_signing_wait(wait.words().into());
            app.set_sheet_busy(false);
            app.set_sheet_error(SharedString::new());
            app.set_sheet(3);
        },
    );
}

/// O65: what is said of the address a payment names, against the address
/// saved for the contact it came from: another address is said aloud -
/// and louder when the saved one was compared by the check code.
fn address_note(saved: Option<&str>, checked: bool, declared: &str) -> &'static str {
    match saved {
        Some(saved) if saved != declared && checked => tr("Careful: the payment names another address than the one you checked with this contact", "Осторожно: в платеже другой адрес, не тот, что вы сверяли с этим контактом"),
        Some(saved) if saved != declared => tr("The payment names another address than the one saved for this contact", "В платеже другой адрес, не тот, что сохранён у этого контакта"),
        Some(_) if checked => tr("The address of the payment is the one you checked with this contact", "Адрес в платеже — тот, что вы сверяли с этим контактом"),
        _ => tr("Address declared in the payment", "Адрес, указанный в платеже"),
    }
}

// The S1 proof address is declared by the sender. Only the authenticated
// delivery envelope identifies a local contact before the receiver answers.
fn incoming_sender(f: &Flow, id: Option<&str>, sender: Option<[u8; 32]>) -> (String, String, Vec<SharedString>) {
    let known = id.and_then(|id| f.incoming.iter().find(|i| i.id == id)).and_then(|i| f.contacts.iter().find(|c| c.key == i.from));
    let contact = known.map(|c| c.shown.clone());
    let from = contact.unwrap_or_else(|| tr("Sender unverified", "Отправитель не подтверждён").into());
    match sender {
        Some(key) => {
            let Some(declared) = view_address(Some(key), f.testnet) else {
                return (from, tr("Address unavailable until network is known", "Адрес недоступен, пока сеть не определена").into(), Vec::new());
            };
            let groups = address(&declared).ok().into_iter().flat_map(|a| a.groups).map(SharedString::from).collect();
            (from, address_note(known.and_then(|c| c.address.as_deref()), known.is_some_and(|c| c.checked), &declared).into(), groups)
        }
        None => (from, tr("The sender named no address.", "Отправитель не указал адрес.").into(), Vec::new()),
    }
}

/// Reads an incoming payment and opens the window that asks about it.
fn open_incoming(app: &App, mut flow: ReceiveFlow) {
    let Some(client) = client() else { return };
    let slate = flow.slate.clone();
    app.set_sheet_busy(true);
    spawn(
        app,
        move || client.call("paycore.slate.read", json!({ "slate": slate }), QUICK),
        move |app, read| {
            let read = match read {
                Ok(r) => r,
                Err(e) => return sheet_error(app, say(&e)),
            };
            match read.get("stage").and_then(Value::as_str) {
                Some("S1") => {}
                // an invoice is paid by its text; one that came as a message
                // has no place to send the reply back to
                Some("I1") if flow.id.is_none() => return open_invoice(app, flow.slate),
                Some("I1") => return sheet_error(app, tr("This is an invoice. It is paid by its text: “Receive”, then paste the text.", "Это счёт на оплату. Он оплачивается по тексту: «Получить», затем вставьте текст.")),
                Some("S2") if flow.id.is_none() => {
                    let id = text(&read, "slate_id").filter(|id| !id.is_empty());
                    let op = with(|f| f.history_cache.as_ref()?.sends.iter().find(|row|
                        id.as_deref() == Some(row.slate_id.as_str()) && !row.invoice && !row.locked &&
                        !row.session_expired && matches!(row.state.as_str(), "prepared" | "awaiting_chain"))
                        .map(|row| row.op.clone()));
                    if let Some(op) = op { return open_sign(app, SendFlow { op, slate_id: id }, Some(flow.slate)); }
                    return sheet_error(app, tr("This is a recipient's reply. It goes into the send window.", "Это ответ получателя. Его вставляют в окне отправки."));
                }
                // O64: the payer's answer to an invoice this wallet made
                Some("I2") => return finish_invoice(app, None, flow.slate),
                _ => return sheet_error(app, tr("This is not a payment that can be accepted", "Это не платёж, который можно принять")),
            }
            let Some(value) = read.get("amount").and_then(Value::as_str).and_then(|a| a.parse::<u64>().ok()) else {
                return sheet_error(app, tr("The payment names no amount", "В платеже не указана сумма"));
            };
            if flow.id.as_deref().and_then(tor_ask).is_some() {
                let Some(slate_id) = text(&read, "slate_id") else {
                    return sheet_error(app, tr("This is not a payment that can be accepted", "Это не платёж, который можно принять"));
                };
                flow.tor_slate_id = Some(slate_id);
            }
            let sender = text(&read, "sender_address").as_deref().and_then(hex32);
            with(|f| {
                let (from, note, groups) = incoming_sender(f, flow.id.as_deref(), sender);
                app.set_in_amount(amount(value).into());
                app.set_in_from(from.into());
                app.set_in_from_note(note.into());
                app.set_in_from_groups(model(groups));
                f.receive = Some(flow);
            });
            app.set_sheet_busy(false);
            app.set_sheet_error(SharedString::new());
            app.set_sheet(5);
        },
    );
}

/// Asks the wallet what paying the invoice takes and opens the window that
/// shows it. The numbers are the wallet's own, not read from the text here.
fn open_invoice(app: &App, slate: String) {
    let Some(client) = client() else { return };
    app.set_sheet_busy(true);
    with(|f| f.invoice_pending = Some(slate.clone()));
    let asked = slate.clone();
    let request = payment_request::is_request(&asked);
    app.set_inv_address(SharedString::new());
    app.set_inv_finished(false);
    app.set_inv_resume(false);
    app.set_inv_request(request);
    spawn(
        app,
        move || {
            let review = if request {
                client.call("paycore.request.review", json!({ "request": asked }), QUICK)
            } else {
                client.call("paycore.invoice.review", json!({ "slate": asked }), QUICK)
            };
            let wait = client.call("paycore.wallet.chain_status", json!({}), QUICK)
                .as_ref().map(SigningWait::read).unwrap_or_default();
            (review, wait)
        },
        move |app, (review, wait)| {
            if !with(|f| f.invoice_pending.as_deref() == Some(slate.as_str())) { return; }
            app.set_signing_wait(wait.words().into());
            let review = match review {
                Ok(r) => {
                    with(|f| f.invoice_pending = None);
                    r
                }
                Err(e) if wait != SigningWait::Ready && invoice_numbers_unavailable(&e) => {
                    with(|f| f.invoice = None);
                    app.set_inv_reviewed(false);
                    app.set_inv_until(SharedString::new());
                    app.set_sheet_error(SharedString::new());
                    app.set_sheet_busy(false);
                    app.set_sheet(10);
                    return;
                }
                Err(e) => {
                    with(|f| f.invoice_pending = None);
                    return sheet_error(app, if request { payment_request::error(&e) } else { say_invoice(&e) });
                }
            };
            if request { return payment_request::reviewed(app, slate, &review); }
            let Some(shown) = invoice_numbers(&review) else {
                return sheet_error(app, tr("Cannot verify the invoice's details", "Не удалось проверить данные счёта"));
            };
            let flow = InvoiceFlow { request_id: None, existing_op: None, slate, amount: shown.amount, fee: shown.fee };
            if shown.paid {
                // paid by this wallet already: nothing to agree to, the
                // wallet gives the stored reply and signs nothing
                return pay_invoice(app, flow, true);
            }
            app.set_inv_amount(amount(shown.amount).into());
            app.set_inv_fee(amount(shown.fee).into());
            app.set_inv_total(amount(shown.total).into());
            app.set_inv_reviewed(true);
            app.set_inv_until(match shown.cutoff {
                0 => SharedString::new(),
                height => fill(tr("The invoice can be paid before block {}.", "Счёт можно оплатить до блока {}."), &[&height.to_string()]).into(),
            });
            with(|f| {
                f.receive = None;
                f.invoice = Some(flow);
            });
            app.set_sheet_busy(false);
            app.set_sheet_error(SharedString::new());
            app.set_sheet(10);
        },
    );
}

fn invoice_numbers_unavailable(error: &CallError) -> bool {
    signing_wait_error(error) || matches!(error, CallError::Rpc { name, message, .. }
        if name == "insufficient_funds" ||
            (name == "refused" && message == "chain state unknown") ||
            (name == "bad_slate" && message == "time-to-live cannot be checked"))
}

/// What the wallet said about an invoice, or nothing if any of it is
/// missing or does not add up: the window shows all of it or none.
#[derive(Debug, PartialEq, Eq)]
struct InvoiceNumbers {
    amount: u64,
    fee: u64,
    total: u64,
    cutoff: u64,
    paid: bool,
}

fn invoice_numbers(review: &Value) -> Option<InvoiceNumbers> {
    let number = |key: &str| review.get(key).and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
    let amount = number("amount").filter(|asked| *asked > 0)?;
    let fee = number("fee")?;
    Some(InvoiceNumbers {
        amount,
        fee,
        total: amount.checked_add(fee)?,
        cutoff: review.get("ttl_cutoff_height")?.as_u64()?,
        paid: match review.get("paid_op")? {
            Value::Null => false,
            Value::String(op) if !op.is_empty() => true,
            _ => return None,
        },
    })
}

/// What the wallet is asked when an invoice is paid: the text read, and
/// both numbers the window showed as the most the user agreed to.
fn invoice_pay_params(flow: &InvoiceFlow) -> Value {
    let key = if flow.request_id.is_some() { "request" } else { "slate" };
    let mut params = serde_json::Map::new();
    params.insert(key.into(), json!(flow.slate));
    params.insert("max_amount".into(), json!(flow.amount.to_string()));
    params.insert("max_fee".into(), json!(flow.fee.to_string()));
    if let Some(op) = &flow.existing_op { params.insert("existing_op".into(), json!(op)); }
    Value::Object(params)
}

fn invoice_reply_title(again: bool) -> &'static str {
    if again {
        tr("Saved reply — send it to the invoice issuer", "Ответ сохранён — передайте его тому, кто выставил счёт")
    } else {
        tr("Reply ready — send it to the invoice issuer", "Ответ готов — передайте его тому, кто выставил счёт")
    }
}

/// Prepares the payer's reply or returns its previously saved bytes.
fn pay_invoice(app: &App, flow: InvoiceFlow, again: bool) {
    if !again && (app.get_sheet() != 10 || app.get_sheet_busy()) { return; }
    if !again && !app.get_signing_wait().is_empty() {
        // a new block is coming in: the agreement is taken now and kept until the block is in
        // only the wait the window called short: any other reason keeps the button closed
        if app.get_signing_soon() {
            defer(Deferred::Pay(flow));
            app.set_sheet_busy(true);
            app.set_sheet_error(SharedString::new());
        }
        return;
    }
    #[cfg(test)]
    SIGN_ASKED.with(|asked| asked.borrow_mut().push(format!("invoice {}", flow.slate)));
    let Some(client) = client() else { return };
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
    spawn(
        app,
        {
            let params = invoice_pay_params(&flow);
            let method = if flow.request_id.is_some() { "paycore.request.pay" } else { "paycore.invoice.pay" };
            move || client.call(method, params, SIGN)
        },
        move |app, paid| {
            refresh(app);
            let reply = match paid {
                Ok(paid) if flow.request_id.is_some() => return payment_request::paid(app, &flow, &paid),
                Ok(paid) => text(&paid, "slate").filter(|reply| !reply.is_empty()),
                Err(e) if signing_wait_error(&e) => return wait_for_signing_chain(app),
                Err(e) if flow.request_id.is_some() => return sheet_error(app, payment_request::error(&e)),
                Err(e) => return sheet_error(app, say_invoice(&e)),
            };
            let Some(reply) = reply else {
                return sheet_error(app, tr("The wallet gave no reply to pass on. Read the invoice again", "Кошелёк не выдал ответ для передачи. Прочитайте счёт ещё раз"));
            };
            with(|f| f.invoice = None);
            let note = tr("Send this text to whoever issued the invoice. They complete the payment and send it to the network; until then the money stays reserved. If the text is lost, read the same invoice again: the wallet gives this reply again and pays nothing twice.", "Отправьте этот текст тому, кто выставил счёт. Он завершит платёж и отправит его в сеть; до тех пор деньги остаются в резерве. Если текст потерян, прочитайте тот же счёт ещё раз: кошелёк выдаст этот ответ снова и дважды не заплатит.");
            show_out(app, invoice_reply_title(again), note, &reply, false);
        },
    );
}

fn close_sheet(app: &App) {
    // what a closed window was about does not linger for the next one (O64)
    with(|f| {
        f.issued = None;
        f.invoice_pending = None;
        f.deferred = None;
        f.deferred_at = None;
    });
    card_ui::reset(app);
    app.set_sheet_busy(false);
    app.set_sheet_error(SharedString::new());
    app.set_sheet(0);
}

/// Shows a Slatepack text to pass on.
/// K200: next to a reply that is shown, offers the sender's text of the same payment.
fn offer_request(app: &App, slate_id: Option<String>) {
    app.set_out_can_request(slate_id.is_some());
    with(|f| f.request_of = slate_id);
}

fn show_out(app: &App, title: &str, note: &str, out: &str, wants_reply: bool) {
    // a text shown anew is not the invoice shown before (O64); the one
    // who shows an invoice says so after this
    with(|f| f.issued = None);
    app.set_out_title(title.into());
    app.set_out_note(note.into());
    app.set_out_text(out.into());
    app.set_out_wants_reply(wants_reply);
    app.set_out_needs_session(wants_reply);
    app.set_out_can_tor(false);
    app.set_out_can_resend(false);
    app.set_out_can_direct(false);
    app.set_out_can_request(false);
    app.set_out_resend_note(SharedString::new());
    app.set_out_waiting(false);
    with(|f| f.tor_wait = None);
    app.set_sheet_busy(false);
    app.set_sheet_error(SharedString::new());
    app.set_sheet(2);
}

fn contact_send_params(amount: u64, contact: &str, auto_finalize: bool) -> Value {
    if auto_finalize {
        json!({ "amount": amount.to_string(), "deliver_to": contact, "auto_finalize": true })
    } else {
        json!({ "amount": amount.to_string(), "deliver_to": contact })
    }
}

enum SendSubmission {
    Recovered(String),
    Prepared(String, String, Option<String>, Option<Result<(), String>>),
}

struct SendAttempt {
    id: Arc<()>,
    form_visible: bool,
}

fn take_send_attempt(slot: &mut Option<SendAttempt>, attempt: &Arc<()>) -> bool {
    if slot.as_ref().is_some_and(|found| Arc::ptr_eq(&found.id, attempt)) {
        return slot.take().is_some_and(|found| found.form_visible);
    }
    false
}

/// What the window says once a payment went to an address over Tor.
#[allow(non_snake_case)]
fn TOR_SENT_NOTE() -> &'static str {
    tr("The payment went over Tor to the wallet at this address. When it answers — at once if it takes payments by itself, otherwise when its owner says yes — the payment appears under “Waiting for you”, where you sign it. If Tor does not reach it, you will see why under Problems; this same text can then be passed by hand.", "Платёж ушёл через Tor кошельку по этому адресу. Когда он ответит — сразу, если принимает платежи сам, иначе когда его владелец согласится, — платёж появится в «Ждут вас», там вы его подпишете. Если Tor не дойдёт, причина будет в «Неполадках»; этот же текст тогда можно передать вручную.")
}

fn wire_sheets(app: &App) {
    let weak = app.as_weak();
    app.on_send_form_left(move || with(|f| {
        if let Some(attempt) = &mut f.send_attempt { attempt.form_visible = false; }
        f.retry = None;
        if let Some(app) = weak.upgrade() { app.set_send_contact_retry(false); }
    }));
    contact_payment::attach(app);
    send_fee::attach(app);
    // the text sheet of a payment to an address: send it over Tor (again)
    let weak = app.as_weak();
    app.on_out_tor(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() != 2 || !app.get_out_can_tor() { return; }
        let Some(flow) = with(|f| f.send.clone()) else { return sheet_error(&app, tr("No payment to send", "Нет платежа для отправки")) };
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        spawn(
            &app,
            move || client.call("paycore.onion.send", json!({ "op": flow.op }), QUICK).map(|_| flow.op),
            move |app, out| {
                app.set_sheet_busy(false);
                match out {
                    Ok(op) => {
                        app.set_out_title(tr("Payment sent over Tor", "Платёж отправлен через Tor").into());
                        app.set_out_note(TOR_SENT_NOTE().into());
                        app.set_out_waiting(true);
                        with(|f| f.tor_wait = Some(op));
                    }
                    Err(e) => sheet_error(app, say_tor(&e)),
                }
            },
        );
    });

    // send: how much and to whom
    let weak = app.as_weak();
    app.on_send_prepare(move |typed, to, typed_address, auto_finalize| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() != 1 || app.get_sheet_busy() || with(|f| f.send_attempt.is_some()) { return; }
        let value = match parse_amount(&typed) {
            Ok(v) => v,
            Err(e) => return sheet_error(&app, amount_error(e)),
        };
        let Some(client) = client() else { return };
        let (params, named) = match with(|f| {
            let testnet = f.testnet.ok_or(tr("Wallet network unavailable", "Сеть кошелька недоступна"))?;
            if let Ok(index) = usize::try_from(to) {
                let c = f.contacts.get(index).ok_or(tr("No such contact", "Нет такого контакта"))?;
                if !glaux::can_deliver(&app, c) {
                    return Err(tr("Contact delivery is unavailable. Choose manual Slatepack or review the contact's connection.", "Доставка этому контакту недоступна. Выберите ручной Slatepack или проверьте соединение с контактом."));
                }
                let mut params = contact_send_params(value, &c.key, auto_finalize);
                if let Some(key) = c.address.as_deref().and_then(|a| address(a).ok()).as_ref().and_then(key_of_address) {
                    if let Some(fields) = params.as_object_mut() {
                        fields.insert("proof_to".into(), json!(hex(&key)));
                    }
                }
                return Ok((params, Some((c.shown.clone(), c.address.clone()))));
            }
            let typed_address = typed_address.trim();
            if typed_address.is_empty() {
                if to == TO_ADDRESS {
                    return Err(tr("Type the recipient's grin1… address", "Впишите адрес получателя grin1…"));
                }
                return Ok((json!({ "amount": value.to_string() }), None));
            }
            if to == TO_ADDRESS && (app.global::<crate::ui::Settings>().get_by_hand() || !app.get_tor_on() || !f.onion) {
                return Err(tr("Delivery to a grin1 address requires Tor. Choose a delivery method again.", "Для доставки на адрес grin1 нужен Tor. Заново выберите способ доставки."));
            }
            let a = address(typed_address).map_err(|_| tr("Broken address: check all of it", "Адрес с ошибкой: проверьте его целиком"))?;
            if a.testnet != testnet {
                return Err(if testnet { tr("This is a Mainnet address, the wallet is on Testnet", "Это адрес Mainnet, а кошелёк в Testnet") } else { tr("This is a Testnet address, the wallet is on Mainnet", "Это адрес Testnet, а кошелёк в Mainnet") });
            }
            let key = key_of_address(&a).ok_or(tr("This is not a Grin wallet address", "Это не адрес кошелька Grin"))?;
            let who = who_of(f, Some(&a.full)).0;
            Ok((json!({ "amount": value.to_string(), "proof_to": hex(&key) }), Some((who, Some(a.full)))))
        }) {
            Ok(x) => x,
            Err(message) => return sheet_error(&app, message),
        };
        // O51 and O86: hold the core to the displayed numbers for exactly
        // the inputs and fee choices the owner approved.
        let mut params = params;
        if !send_fee::approve(&app, value, &mut params) {
            return;
        }
        let delivered = params.get("deliver_to").is_some();
        let auto_contact = delivered && auto_finalize;
        let retry = with(|f| f.retry.clone());
        if retry.as_ref().is_some_and(|retry| text(&params, "deliver_to").as_deref() != Some(&retry.key)) {
            return sheet_error(&app, tr("Choose the original contact to send this payment again.", "Чтобы отправить платёж заново, выберите того же получателя."));
        }
        #[cfg(target_os = "android")]
        let notice = named.as_ref().and_then(|(name, _)| {
            let value = params.get("expected_amount")?.as_str()?.parse::<u64>().ok()?;
            auto_contact.then(|| (name.clone(), value))
        });
        let delivery_label = if usize::try_from(to).ok().is_some_and(|i| with(|f| f.contacts.get(i).is_some_and(|c| c.glaux))) { "GlauxMail" } else { "Nostr" };
        // "Over Tor — to a grin1 address" was chosen in the send window
        let to_address = !delivered && to == TO_ADDRESS && params.get("proof_to").is_some() && with(|f| f.onion);
        let attempt = Arc::new(());
        with(|f| f.send_attempt = Some(SendAttempt { id: attempt.clone(), form_visible: true }));
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        let ack_client = client.clone();
        spawn(
            &app,
            move || {
                let receipt = match client.call("paycore.send.intent", json!({}), QUICK) {
                    Ok(value) => value,
                    Err(err) => return (false, Err(err)),
                };
                if let Some(op) = text(&receipt, "pending") {
                    return (false, Ok(SendSubmission::Recovered(op)));
                }
                let Some(intent) = text(&receipt, "intent_id") else { return (false, Err(CallError::Gone)) };
                let Some(object) = params.as_object_mut() else { return (false, Err(CallError::Gone)) };
                object.insert("intent_id".into(), json!(intent));
                let cancelled = if let Some(retry) = retry {
                    if let Err(err) = client.call("paycore.send.cancel", cancel_params(&retry.op, false), QUICK) {
                        return (false, Err(err));
                    }
                    true
                } else {
                    false
                };
                let prepared = match client.call("paycore.send.prepare", params, SIGN) {
                    Ok(prepared) => prepared,
                    Err(err) => return (cancelled, Err(err)),
                };
                let Some(op) = text(&prepared, "op").filter(|op| op == &intent) else {
                    return (cancelled, Err(CallError::Gone));
                };
                if prepared.get("replayed").and_then(Value::as_bool) == Some(true) {
                    return (cancelled, Ok(SendSubmission::Recovered(op)));
                }
                let Some(slate) = text(&prepared, "slate") else { return (cancelled, Err(CallError::Gone)) };
                #[cfg(target_os = "android")]
                if let Some((recipient_name, recipient_amount)) = notice {
                    payment_notice::track(&client, &op, &recipient_name, recipient_amount);
                }
                let id = if auto_contact {
                    None
                } else {
                    client.call("paycore.slate.read", json!({ "slate": slate }), QUICK).ok().and_then(|r| text(&r, "slate_id"))
                };
                // the payment is prepared whatever Tor says; what Tor says
                // decides only how its text travels
                let posted = to_address.then(|| client.call("paycore.onion.send", json!({ "op": op }), QUICK).map(|_| ()).map_err(|e| say_tor(&e)));
                (cancelled, Ok(SendSubmission::Prepared(op, slate, id, posted)))
            },
            move |app, (cancelled, out)| {
                note_command(app, crate::sync::Kind::PaymentCommand, &out);
                let current = with(|f| take_send_attempt(&mut f.send_attempt, &attempt)) && app.get_sheet() == 1;
                if cancelled && current {
                    with(|f| f.retry = None);
                    app.set_send_contact_retry(false);
                }
                if !current {
                    if let Ok(SendSubmission::Prepared(op, _, _, _)) = out {
                        with(|f| {
                            if auto_contact { f.contact_payments.insert(op.clone(), contact_payment::Attempt::new()); }
                            if let Some(recipient) = named { f.op_to.insert(op, recipient); }
                        });
                        refresh(app);
                    } else if cancelled {
                        refresh(app);
                    }
                    return;
                }
                match out {
                    Ok(SendSubmission::Recovered(op)) => {
                        close_sheet(app);
                        app.set_page(1);
                        app.set_wait_note(fill(tr(
                            "Payment {} was already prepared. Check All operations before starting another one.",
                            "Платёж {} уже подготовлен. Проверьте «Все операции» перед новой отправкой.",
                        ), &[&op]).into());
                        refresh(app);
                        spawn(app, move || ack_client.call("paycore.send.ack", json!({"op":op}), QUICK), |_, _| {});
                    }
                    Err(e) if !cancelled && !contact_payment::prepare_definitely_refused(&e) => {
                        close_sheet(app);
                        app.set_page(1);
                        app.set_wait_note(tr(
                            "The payment result is unknown. Check All operations before sending again.",
                            "Исход платежа неизвестен. Проверьте «Все операции» перед повторной отправкой.",
                        ).into());
                        refresh(app);
                    }
                    Err(e) if cancelled && !contact_payment::prepare_definitely_refused(&e) => {
                        close_sheet(app);
                        app.set_page(1);
                        app.set_wait_note(tr(
                            "The previous payment was cancelled. The wallet could not confirm whether it prepared the new payment. Check All operations before sending again.",
                            "Старый платёж отменён. Кошелёк не смог проверить, создался ли новый. Откройте «Все операции» перед повторной отправкой.",
                        ).into());
                        refresh(app);
                    }
                    Err(e) => {
                        let starting = matches!(&e, CallError::Rpc { name, .. } if name == "transport_starting");
                        if starting {
                            app.set_contact_transport_starting(true);
                        }
                        let why = say(&e);
                        let line = if cancelled {
                            fill(tr("The previous payment was cancelled. The new one could not be prepared: {}",
                                    "Старый платёж отменён. Не удалось подготовить новый: {}"), &[&why])
                        } else if starting {
                            String::new()
                        } else {
                            why
                        };
                        sheet_error(app, line);
                        send_fee::update(app, true);
                        if cancelled || starting { refresh(app); }
                    }
                    Ok(SendSubmission::Prepared(op, slate, id, posted)) => {
                        let receipt = op.clone();
                        spawn(app, move || ack_client.call("paycore.send.ack", json!({"op":receipt}), QUICK), |_, _| {});
                        clear_output_choice(app);
                        let who = named.as_ref().map(|(w, _)| w.clone());
                        with(|f| {
                            f.op_to.insert(op.clone(), named.unwrap_or_else(|| (tr("Payment", "Отправка").into(), None)));
                            if auto_contact {
                                f.contact_payments.insert(op.clone(), contact_payment::Attempt::new());
                            } else if !delivered {
                                f.send = Some(SendFlow { op: op.clone(), slate_id: id });
                            }
                        });
                        refresh(app);
                        if auto_contact {
                            close_sheet(app);
                            app.set_page(1);
                        } else if delivered {
                            let who = who.unwrap_or_default();
                            let note = tr("Queued for {} via {}. Sign the reply under Waiting for you.", "В очереди на доставку контакту {} через {}. Подпишите ответ в разделе «Ждут вас».");
                            show_out(app, tr("Payment prepared", "Платёж подготовлен"), &fill(note, &[&who, delivery_label]), &slate, false);
                            app.set_out_needs_session(true);
                        } else if let Some(posted) = posted {
                            match posted {
                                Ok(()) => {
                                    show_out(app, tr("Payment sent over Tor", "Платёж отправлен через Tor"), TOR_SENT_NOTE(), &slate, true);
                                    app.set_out_waiting(true);
                                    with(|f| f.tor_wait = Some(op.clone()));
                                }
                                Err(why) => {
                                    show_out(app, tr("Payment prepared — Tor did not take it", "Платёж подготовлен — Tor его не принял"), tr("The payment is prepared and the money reserved. Send it over Tor again with the button below, or pass this text to the recipient by hand and paste their reply.", "Платёж подготовлен, деньги в резерве. Отправьте его через Tor ещё раз кнопкой ниже или передайте этот текст получателю вручную и вставьте его ответ."), &slate, true);
                                    app.set_sheet_error(why.into());
                                }
                            }
                            app.set_out_can_tor(true);
                        } else {
                            show_out(app, tr("Pass on to the recipient", "Передайте получателю"), tr("Send this text to the recipient any way you like. They paste it into their wallet and send a reply — paste the reply below. The money is reserved until the payment is signed or cancelled.", "Отправьте этот текст получателю любым способом. Он вставит его в свой кошелёк и пришлёт ответ — вставьте ответ ниже. Деньги зарезервированы, пока платёж не подписан или не отменён."), &slate, true);
                        }
                    }
                }
            },
        );
    });

    // the recipient's answer to a manual payment
    let weak = app.as_weak();
    app.on_out_reply(move |reply| {
        let Some(app) = weak.upgrade() else { return };
        // O64: the answer to an invoice made here
        if let Some(id) = with(|f| f.issued.clone()) {
            return finish_invoice(&app, Some(id), reply.trim().to_string());
        }
        let Some(flow) = with(|f| f.send.clone()) else { return sheet_error(&app, tr("No payment this replies to", "Нет платежа, на который это ответ")) };
        let Some(client) = client() else { return };
        let reply = reply.trim().to_string();
        if reply.is_empty() {
            return sheet_error(&app, tr("Paste the recipient's reply", "Вставьте ответ получателя"));
        }
        app.set_sheet_busy(true);
        let text_back = reply.clone();
        spawn(
            &app,
            move || client.call("paycore.slate.read", json!({ "slate": text_back }), QUICK),
            move |app, read| {
                let read = match read {
                    Ok(r) => r,
                    Err(e) => return sheet_error(app, say(&e)),
                };
                if read.get("stage").and_then(Value::as_str) != Some("S2") {
                    return sheet_error(app, tr("This is not the recipient's reply to a payment", "Это не ответ получателя на платёж"));
                }
                if flow.slate_id.is_some() && text(&read, "slate_id") != flow.slate_id {
                    return sheet_error(app, tr("This replies to another payment", "Это ответ на другой платёж"));
                }
                open_sign(app, flow, Some(reply));
            },
        );
    });

    // sign and hand to the chain
    let weak = app.as_weak();
    app.on_sign(move || {
        let Some(app) = weak.upgrade() else { return };
        sign_now(&app, false);
    });
    // O60: signed with the owner's agreement that this one payment goes
    // directly if Tor fails to send it (K192, kept with the payment - K198)
    let weak = app.as_weak();
    app.on_sign_direct(move || {
        let Some(app) = weak.upgrade() else { return };
        if connection::direct() == Some(false) {
            connection::request_direct(&app);
            return;
        }
        sign_now(&app, true);
    });
    let weak = app.as_weak();
    app.on_sign_tor_off(move || {
        let Some(app) = weak.upgrade() else { return };
        // the same switch as on the main screen; the window to sign stays
        app.invoke_switch_tor(false);
    });
    let weak = app.as_weak();
    app.on_sign_try_bridges(move || {
        let Some(app) = weak.upgrade() else { return };
        connection::begin(&app);
    });
    install_rest(app);
}

#[test]
fn a_retired_send_form_cannot_receive_a_prepared_payment() {
    let current = Arc::new(());
    let other = Arc::new(());
    let mut slot = Some(SendAttempt { id: current.clone(), form_visible: false });
    assert!(!take_send_attempt(&mut slot, &other));
    assert!(slot.is_some());
    assert!(!take_send_attempt(&mut slot, &current));
    assert!(slot.is_none());
    slot = Some(SendAttempt { id: current.clone(), form_visible: true });
    assert!(take_send_attempt(&mut slot, &current));
    assert!(!take_send_attempt(&mut slot, &current));
}

/// Signs the payment that waits in the window and hands it to the network.
/// `direct`: with the owner's agreement to the direct way for this one.
fn sign_now(app: &App, direct: bool) {
    if app.get_sheet() != 3 || app.get_sheet_busy() { return; }
    let Some(flow) = with(|f| f.send.clone()) else { return };
    if !app.get_signing_wait().is_empty() {
        // a new block is coming in: the signature is asked for now and made when the block is in
        // only the wait the window called short: any other reason keeps the button closed
        if app.get_signing_soon() {
            // for this payment and no other
            defer(Deferred::Sign { op: flow.op, direct });
            app.set_sheet_busy(true);
            app.set_sheet_error(SharedString::new());
        }
        return;
    }
    sign_payment(app, flow, direct);
}

/// Signs `flow`, the payment the owner agreed to, and hands it to the
/// network. The payment comes from the caller: what the window holds by the
/// time the wallet answers is not asked again.
fn sign_payment(app: &App, flow: SendFlow, direct: bool) {
    if app.get_sheet() != 3 || app.get_sheet_busy() { return; }
    #[cfg(test)]
    SIGN_ASKED.with(|asked| asked.borrow_mut().push(flow.op.clone()));
    let Some(client) = client() else { return };
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
    spawn(
        app,
        move || {
            client.call("paycore.send.finalize_held", json!({ "op": flow.op }), SIGN)?;
            // a failed hand-over is retried by the wallet itself
            let _ = client.call("paycore.send.broadcast", resend_params(&flow.op, direct), SIGN);
            Ok::<_, CallError>(flow.op)
        },
        move |app, out| match out {
            Ok(op) => {
                with(|f| {
                    // the window's payment is forgotten only if it is the one that was signed
                    if f.send.as_ref().is_some_and(|shown| shown.op == op) {
                        f.send = None;
                    }
                });
                close_sheet(app);
                refresh(app);
            }
            Err(e) if signing_wait_error(&e) => wait_for_signing_chain(app),
            Err(e) => {
                app.set_sign_can_cancel(!matches!(&e, CallError::Rpc { name, message, .. } if name == "unknown_outcome" || (name == "refused" && message == "signing session ended; start a new exchange")));
                sheet_error(app, say(&e));
            }
        },
    );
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
        let slate = typed.trim().to_string();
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
        let replay = flow.existing_op.is_some();
        pay_invoice(&app, flow, replay);
    });

    let weak = app.as_weak();
    app.on_incoming_accept(move || {
        let Some(app) = weak.upgrade() else { return };
        let Some(flow) = with(|f| f.receive.clone()) else { return };
        let Some(client) = client() else { return };
        let id = flow.id.clone();
        let tor_request = id.as_deref().and_then(tor_ask);
        if tor_request.is_some() && flow.tor_slate_id.is_none() {
            return sheet_error(&app, tr("This is not a payment that can be accepted", "Это не платёж, который можно принять"));
        }
        app.set_sheet_busy(true);
        spawn(
            &app,
            move || {
                let (s2, reply_queued) = if let Some(ask) = tor_request {
                    let answered = client.call("paycore.onion.accept", json!({ "id": ask, "slate_id": flow.tor_slate_id }), SIGN)?;
                    (text(&answered, "slate").unwrap_or_default(), answered.get("reply_queued").and_then(Value::as_bool) == Some(true))
                } else {
                    let drafted = client.call("paycore.receive.draft", json!({ "slate": flow.slate }), SIGN)?;
                    let s2 = text(&drafted, "slate").unwrap_or_default();
                    if let Some(id) = &flow.id {
                        client.call("paycore.delivery.reply", json!({ "id": id, "slate": s2 }), SIGN)?;
                    }
                    (s2, flow.id.is_some())
                };
                // which payment this reply belongs to, to show it again from "All payments"
                let reply_of = client.call("paycore.slate.read", json!({ "slate": s2 }), QUICK).ok().and_then(|r| text(&r, "slate_id"));
                Ok::<_, CallError>((s2, reply_of, reply_queued))
            },
            move |app, out| match out {
                Ok((s2, reply_of, reply_queued)) => {
                    refresh(app);
                    with(|f| {
                        if let Some(slate_id) = reply_of {
                            f.replies.insert(slate_id, s2.clone());
                        }
                        f.receive = None;
                        if let Some(id) = &id {
                            f.incoming.retain(|i| &i.id != id);
                        }
                    });
                    if reply_queued {
                        close_sheet(app);
                    } else {
                        let help = if tor_request.is_some() {
                            tr("The reply was saved. Tor did not confirm it queued the reply. Pass this Slatepack to the sender by hand.", "Ответ сохранён. Tor не подтвердил, что взял его к отправке. Передайте этот Slatepack отправителю вручную.")
                        } else {
                            tr("Pass this text to the sender. The money arrives when they sign the payment and the transaction is in a block.", "Передайте этот текст отправителю. Деньги придут, когда он подпишет платёж и транзакция попадёт в блок.")
                        };
                        show_out(app, tr("Reply to the sender", "Ответ отправителю"), help, &s2, false);
                    }
                }
                Err(e) => {
                    // The draft may be durable even when sending its reply failed.
                    refresh(app);
                    sheet_error(app, say_tor(&e));
                }
            },
        );
    });

    let weak = app.as_weak();
    app.on_incoming_decline(move || {
        let Some(app) = weak.upgrade() else { return };
        let Some(flow) = with(|f| f.receive.take()) else { return close_sheet(&app) };
        if let (Some(id), Some(client)) = (flow.id, client()) {
            with(|f| f.incoming.retain(|i| i.id != id));
            std::thread::spawn(move || {
                let _ = match tor_ask(&id) {
                    Some(ask) => client.call("paycore.onion.decline", json!({ "id": ask }), QUICK),
                    None => client.call("paycore.delivery.ack", json!({ "id": id }), QUICK),
                };
            });
        }
        close_sheet(&app);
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
        // O64: a contact being changed is named by its key, which stays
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
        let typed_address = typed_address.trim().to_string();
        if !typed_address.is_empty() {
            let Some(testnet) = with(|f| f.testnet) else { return sheet_error(&app, tr("Wallet network unavailable", "Сеть кошелька недоступна")) };
            match address(&typed_address) {
                Ok(a) if a.testnet == testnet => match key_of_address(&a) {
                    Some(key) => {
                        if let Some(fields) = params.as_object_mut() {
                            fields.insert("address".into(), json!(hex(&key)));
                        }
                    }
                    None => return sheet_error(&app, tr("This is not a Grin wallet address", "Это не адрес кошелька Grin")),
                },
                Ok(_) => return sheet_error(&app, tr("An address of the other network", "Адрес из другой сети")),
                Err(_) => return sheet_error(&app, tr("Broken address: check all of it", "Адрес с ошибкой: проверьте его целиком")),
            }
        }
        let Some(client) = client() else { return };
        let saved = text(&params, "key").or_else(|| text(&params, "npub"));
        let method = if params.get("key").is_some() { "paycore.contacts.set" } else { "paycore.contacts.add" };
        app.set_sheet_busy(true);
        spawn(
            &app,
            move || client.call(method, params, QUICK),
            move |app, out| match out {
                Ok(result) if result.get("added") == Some(&Value::Bool(false)) => {
                    sheet_error(app, fill(tr("Already in contacts: {}", "Уже в контактах: {}"), &[saved.as_deref().unwrap_or_default()]));
                }
                Ok(_) => {
                    if let Some(saved) = saved {
                        with(|f| f.phrase_checks.saved(saved));
                    }
                    close_sheet(app);
                    refresh(app);
                }
                Err(CallError::Rpc { name, .. }) if name == "invalid_params" => sheet_error(app, tr("Broken message key", "Ключ для сообщений с ошибкой")),
                Err(e) => sheet_error(app, say(&e)),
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
        match (wait, yes) {
            (Wait::Sign(op), _) => open_sign(&app, SendFlow { op, slate_id: None }, None),
            // O67: the same as the button; its answer is shown next to that button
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
            (Wait::Unsent(op), _) => show_signed(&app, op, true),
            (Wait::Reply(op), true) => reopen_by_hand(&app, op),
            (Wait::Reply(op), false) | (Wait::Sent(op), _) => cancel_op(&app, op, false, true),
            (Wait::Locked { op, amount: value, session_expired }, _) => {
                let why = if session_expired {
                    tr("The wallet closed before a signed result for {} GRIN was saved in this profile. This Slatepack can no longer be signed. Check the original payment and its reserve before starting another exchange.", "В этом профиле не сохранился подписанный результат платежа на {} GRIN до закрытия кошелька. Этот Slatepack больше нельзя подписать. Проверьте исходный платёж и его резерв перед новым обменом.")
                } else {
                    tr("A payment of {} GRIN was prepared before this wallet was restored from an older copy. The wallet no longer knows whether it was signed after that copy was taken, so it will not sign it and keeps the money in reserve.", "Платёж {} GRIN был подготовлен до того, как этот кошелёк восстановили из старой копии. Кошелёк больше не знает, подписывали ли его после снятия копии, поэтому не подписывает его и держит деньги в резерве.")
                };
                app.set_rel_note(fill(why, &[&amount(value)]).into());
                with(|f| f.release = Some(op));
                app.set_sheet_busy(false);
                app.set_sheet(11);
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
            // 0.5.1: what the last save answered belongs to the window it was made in
            app.global::<crate::ui::Files>().set_export_note(SharedString::new());
            if sheet == 1 {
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
    app.on_sheet_changed(drop_deferred);
}

/// Lets a payment go: cancels it, or - `release` - gives up one locked
/// after a restore. `listed`: asked from «Ждут вас», where no window is
/// open to show a refusal in; it is written above the list instead.
/// 0.5.2B: an incoming payment or a request is no longer waited for. The
/// wallet keeps its key: a payment that still comes is found by the scan.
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

fn cancel_op(app: &App, op: String, release: bool, listed: bool) {
    app.global::<crate::ui::OpCancel>().set_error(SharedString::new());
    let Some(client) = client() else { return };
    if !listed {
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
    }
    spawn(
        app,
        move || client.call("paycore.send.cancel", cancel_params(&op, release), QUICK),
        move |app, out| match out {
            Ok(_) => {
                with(|f| {
                    f.send = None;
                    f.release = None;
                });
                if !listed {
                    close_sheet(app);
                }
                refresh(app);
            }
            Err(e) if listed => {
                let note: SharedString = say_cancel(&e).into();
                app.global::<crate::ui::OpCancel>().set_error(note.clone());
                app.set_wait_note(note);
            }
            Err(e) => sheet_error(app, say_cancel(&e)),
        },
    );
}

/// [`say`] for letting a payment go.
fn say_cancel(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, .. } if name == "refused" => tr("The wallet will not let this payment go: it is already signed, already cancelled, or locked after a restore. Look at it in the payments", "Кошелёк не отпускает этот платёж: он уже подписан, уже отменён или заблокирован после восстановления. Посмотрите его в операциях").into(),
        _ => say(err),
    }
}

/// Opens a payment passed on by hand again: its text, as the wallet keeps
/// it, and a place for the recipient's reply. Works for a payment prepared
/// in an earlier run of the window too.
fn reopen_by_hand(app: &App, op: String) {
    let Some(client) = client() else { return };
    spawn(
        app,
        move || client.call("paycore.send.review", json!({ "op": op }), QUICK).map(|review| (op, review)),
        move |app, out| {
            let (op, review) = match out {
                Ok(found) => found,
                Err(e) => return app.set_wait_note(say_cancel(&e).into()),
            };
            if review.get("request_id").is_some_and(Value::is_string) {
                return payment_request::show_payment_text(app, op, &review);
            }
            let (Some(slate), Some(id)) = (text(&review, "slate").filter(|t| !t.is_empty()), text(&review, "slate_id")) else {
                return app.set_wait_note(tr("The wallet did not give the payment's text", "Кошелёк не выдал текст платежа").into());
            };
            let can_tor = with(|f| f.onion) && review.get("receiver_address").is_some_and(|a| !a.is_null());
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
        "Signed, not in a block yet. The wallet keeps sending it through Tor by itself. If Tor does not come up, choose below: wait for Tor and try again; send this one payment directly — the node then sees the address of your device; or switch Tor off for everything, so that you are not asked again. This text can be passed to the recipient as proof that you signed.",
        "Подписан, но в блок ещё не попал. Кошелёк сам отправляет его через Tor снова. Если Tor не поднимается, выберите ниже: ждать Tor и попробовать ещё раз; отправить этот один платёж напрямую — тогда нода увидит адрес вашего устройства; или выключить Tor для всех операций, чтобы не выбирать каждый раз. Этот текст можно передать получателю как подтверждение вашей подписи.",
    )
}

fn waiting_signed_note() -> &'static str {
    if !connection::managed() { return WAITING_NOTE(); }
    tr(
        "Signed and waiting for a block. You can share this text as proof of your signature.",
        "Платёж подписан и ждёт блока. Этот текст можно передать как подтверждение подписи.",
    )
}

/// The final text of a payment this wallet signed (K191), and - while it
/// waits for a block - what can be done about it.
fn show_signed(app: &App, op: String, waiting: bool) {
    let Some(client) = client() else { return };
    let asked = op.clone();
    spawn(app, move || client.call("paycore.send.result", json!({ "op": asked }), QUICK), move |app, out| {
        let Some(result) = out.ok() else {
            return app.set_wait_note(tr("The wallet did not give the payment's text", "Кошелёк не выдал текст платежа").into());
        };
        let Some(slate) = text(&result, "slate").filter(|t| !t.is_empty()) else {
            return app.set_wait_note(tr("The wallet did not give the payment's text", "Кошелёк не выдал текст платежа").into());
        };
        let note = if waiting { waiting_signed_note() } else { tr("The final text of this payment, with your signature.", "Итоговый текст этого платежа, с вашей подписью.") };
        let number = |key| result.get(key).and_then(Value::as_str)?.parse::<u64>().ok();
        let note = match (number("amount"), number("fee")) {
            (Some(received), Some(fee)) => format!("{}\n{note}", recipient_and_fee(received, fee)),
            _ => note.to_string(),
        };
        show_out(app, tr("Signed payment", "Подписанный платёж"), &note, &slate, false);
        // K198: an agreement given once is kept with the payment and is not asked for again
        let agreed = with(|f| f.direct_ops.contains(&op));
        with(|f| f.resend = waiting.then_some(op));
        app.set_out_can_resend(waiting);
        // the direct way is a choice only while Tor is in use
        let legacy = !connection::managed();
        app.set_out_can_direct(waiting && legacy && !crate::tor_off() && !agreed);
        app.set_out_resend_note(direct_note(waiting && legacy, agreed, crate::tor_off()).into());
    });
}

// ----- the conversation, the key for messages, auto-receive, the password

/// Whether the wallet process of this window answers (for the scenario).
pub fn answers() -> bool {
    client().is_some_and(|c| c.call("host.status", json!({}), QUICK).is_ok())
}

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
        app.set_opening_elapsed(span_words(started.elapsed().as_secs()).into());
    }
}

fn finish_opening(app: &App) {
    with(|f| f.opening_started = None);
    app.set_opening_elapsed(SharedString::new());
    app.set_opening_loading(false);
}

fn open_after_refresh(app: &App, status: Option<connection::HostStatus>) {
    let Some(status) = status else {
        app.invoke_leave();
        app.set_login_error(tr("The connection check could not start.", "Не удалось запустить проверку подключения.").into());
        return;
    };
    app.set_busy(true);
    with(|f| {
        f.open_after_refresh = true;
        f.open_view_ready = false;
        f.open_misses = 0;
        f.opening_started.get_or_insert_with(Instant::now);
    });
    show_opening_elapsed(app);
    app.set_opening_loading(true);
    connection::unlocked(app, status);
    refresh(app);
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
        let last_failure = with(|f| f.profile.as_deref().and_then(crate::last_ui_failure::time));
        let journal = with(|f| {
            f.journal.last_ui_failure = last_failure;
            f.journal.clone()
        });
        crate::show_problems(app, &journal);
        marketplace::tick(app);
    }
}

fn read_wallet(app: &App, after_action: bool) {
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
    spawn(app, chat_work(move |chat, network| gather(&client, chat, network, first)), move |app, view| {
        if !with(|f| f.refresh.finish()) {
            // An action completed during this read. Read its result before drawing.
            refresh(app);
            return;
        }
        let opening = with(|f| f.open_after_refresh);
        if opening && view.balance.is_none() {
            // 0.4.9A: the wallet process answers between its sync rounds, and
            // the first round after unlocking can outlast one answer's wait
            // (slow public nodes, Tor through bridges). Ask again for a while
            // before giving up; the login screen keeps counting the time.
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
                "Кошелёк не выдал баланс за две минуты: цепь ещё проверяется или публичные ноды и Tor медленные. Попробуйте войти ещё раз через минуту.").into());
            return;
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

/// What went wrong with a Slatepack file, in the window's words.
fn file_words(e: crate::files::FileError) -> &'static str {
    use crate::files::FileError;
    match e {
        FileError::Empty => tr("There is no text to save", "Нет текста для сохранения"),
        FileError::Folder => tr("The folder for Slatepack files cannot be used", "Папку для файлов Slatepack не удалось использовать"),
        FileError::Write => tr("The file could not be written", "Файл не удалось записать"),
        FileError::Read => tr("The file could not be read", "Файл не удалось прочитать"),
        FileError::Large => tr("The file is too large to be a Slatepack text", "Файл слишком велик для текста Slatepack"),
        FileError::NotText => tr("The file is not text", "Файл не является текстом"),
    }
}


/// The wallet's own folder for Slatepack files, if the profile is known.
fn slatepack_dir() -> Option<std::path::PathBuf> {
    with(|f| f.profile.as_deref().and_then(crate::files::folder))
}

/// Slatepack text to and from files of the wallet's own folder.
fn wire_files(app: &App) {
    let files = app.global::<crate::ui::Files>();
    files.on_save(|text| {
        let Some(dir) = slatepack_dir() else {
            return tr("The wallet's folder is not known", "Папка кошелька неизвестна").into();
        };
        match crate::files::save(&dir, &text, std::time::SystemTime::now()) {
            Ok(path) => fill(tr("Saved: {}", "Сохранено: {}"), &[&path.to_string_lossy()]).into(),
            Err(e) => file_words(e).into(),
        }
    });
    // 0.5.1: a contact card or a QR picture where the owner chooses
    let weak = app.as_weak();
    files.on_export(move |kind, text| {
        let Some(app) = weak.upgrade() else { return };
        let f = app.global::<crate::ui::Files>();
        f.set_export_kind(kind.clone());
        f.set_export_note(SharedString::new());
        let Some(export) = crate::export::prepare(kind.as_str(), text.as_str()) else {
            f.set_export_note(tr("There is nothing to save", "Сохранять нечего").into());
            return;
        };
        #[cfg(target_os = "android")]
        if !crate::export_android::request(&export) {
            f.set_export_note(tr("The file could not be written", "Файл не удалось записать").into());
        }
        #[cfg(not(target_os = "android"))]
        if crate::export::ON_MAIN_THREAD || crate::export::fixed_folder().is_some() {
            f.set_export_note(crate::export::run(&export).into());
        } else {
            let weak = app.as_weak();
            std::thread::spawn(move || {
                let note = crate::export::run(&export);
                let _ = weak.upgrade_in_event_loop(move |app| {
                    app.global::<crate::ui::Files>().set_export_note(note.into());
                });
            });
        }
    });
    let weak = app.as_weak();
    files.on_list(move || {
        let Some(dir) = slatepack_dir() else { return model(Vec::new()) };
        if let Some(app) = weak.upgrade() {
            app.global::<crate::ui::Files>().set_folder(dir.to_string_lossy().as_ref().into());
        }
        let found = crate::files::list(&dir);
        // a name is a file's own and may hold anything: shown as plain text
        let names: Vec<SharedString> = found.iter().map(|(name, _)| foreign_line(name, 80).text.into()).collect();
        with(|f| f.file_list = found.into_iter().map(|(_, path)| path).collect());
        model(names)
    });
    files.on_load(|index| {
        let path = usize::try_from(index).ok().and_then(|i| with(|f| f.file_list.get(i).cloned()));
        // what the file holds goes into the box as pasted text would: the
        // wallet reads and checks it when the user goes on
        path.and_then(|p| crate::files::load(&p).ok()).unwrap_or_default().into()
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

pub(crate) fn wire_qr(app: &App) {
    app.global::<crate::ui::Qr>().on_picture(|text| qr_picture(&text));
    card_ui::wire_owner(app);
    // O75: finding a contact by a part of its name
    app.global::<crate::ui::Find>().on_matches(|name, part| name.to_lowercase().contains(part.trim().to_lowercase().as_str()));
}

#[cfg(all(test, feature = "layout-audit"))]
pub(crate) fn wire_test_send_amounts(app: &App) {
    send_fee::attach(app);
}

#[cfg(all(test, feature = "layout-audit"))]
pub(crate) fn wire_test_contact_cards(app: &App) {
    with(|f| f.testnet = Some(false));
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
        needs_signed_invite: false,
        address: Some(address.into()),
        checked: true,
        phrase: contact_phrase::Phrase::Idle,
    }));
    Some(())
}

/// What the window says next to a contact's name over a conversation:
/// that the name was changed for display, or that there is no key to write with.
fn name_note(c: &ContactRec, made: bool) -> &'static str {
    let shown = foreign_line(&c.raw_name, NAME_CHARS);
    if c.needs_signed_invite {
        glaux::renew_note()
    } else if shown.changed {
        tr("name changed: it had hidden characters", "имя изменено: в нём были скрытые знаки")
    } else if shown.mixed_scripts {
        tr("look-alike letters in the name", "похожие буквы в имени")
    } else if c.glaux {
        if made { "GlauxMail" } else { tr("GlauxMail is unavailable", "GlauxMail недоступен") }
    } else if !made {
        tr("create a message key first (My details)", "сначала создайте ключ для сообщений («Мои реквизиты»)")
    } else {
        ""
    }
}

fn wire_more(app: &App) {
    wire_chat_reader(app);
    wire_files(app);
    wire_qr(app);
    let weak = app.as_weak();
    app.on_open_chat(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(c) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).cloned())) else { return };
        // O63: on a wide window the conversation stays on the main screen
        let inline = app.get_chat_inline() && app.get_page() == 1;
        let ready = glaux::can_chat(&app, &c);
        let note = name_note(&c, ready);
        app.global::<crate::ui::ChatRead>().set_watermark(SharedString::new());
        app.set_chat_key(c.key.clone().into());
        with(|f| f.chat = Some(c.key));
        app.set_chat_index(index);
        app.set_chat_name(c.shown.into());
        app.set_chat_note(note.into());
        app.set_chat_error(SharedString::new());
        app.set_chat_lines(model(Vec::new()));
        app.set_chat_can_write(ready);
        if !inline {
            app.set_page(4);
        }
        refresh(&app);
    });
    let weak = app.as_weak();
    app.on_chat_closed(move || {
        with(|f| f.chat = None);
        if let Some(app) = weak.upgrade() {
            app.global::<crate::ui::ChatRead>().set_watermark(SharedString::new());
            app.set_chat_key(SharedString::new());
            app.set_chat_index(-1);
        }
    });
    // O70: a conversation in a window of its own
    let weak = app.as_weak();
    app.on_chat_apart(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let note = match apart::open(&app, index) {
            apart::Opened::New | apart::Opened::Already => "",
            apart::Opened::Full => tr(
                "Three conversations are open in windows already. Close one to open another.",
                "В отдельных окнах уже открыты три переписки. Закройте одну, чтобы открыть другую.",
            ),
            apart::Opened::No => {
                // no window can be made here: the page of the main window instead
                app.invoke_open_chat(index);
                app.set_page(4);
                ""
            }
        };
        app.set_apart_note(note.into());
    });
    let weak = app.as_weak();
    app.on_chat_send(move |words| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_chat_busy() { return; }
        let Some(key) = with(|f| f.chat.clone()) else { return };
        if !with(|f| f.contacts.iter().find(|c| c.key == key).is_some_and(|c| glaux::can_chat(&app, c))) {
            return;
        }
        let words = words.to_string();
        if words.trim().is_empty() {
            return;
        }
        if words.len() > 2000 {
            app.set_chat_error(tr("A message is at most 2000 bytes", "Сообщение — не больше 2000 байт").into());
            return;
        }
        let Some(client) = client() else { return };
        app.set_chat_busy(true);
        app.set_chat_error(SharedString::new());
        let to = key.clone();
        spawn(
            &app,
            move || client.call("paycore.messages.send", json!({ "key": to, "text": words }), QUICK),
            move |app, out| {
                note_command(app, crate::sync::Kind::MessageSend, &out);
                if with(|f| f.chat.as_deref() == Some(key.as_str())) {
                    match &out {
                        Ok(_) => app.set_chat_sent(!app.get_chat_sent()),
                        Err(e) => app.set_chat_error(say_chat(e).into()),
                    }
                }
                app.set_chat_busy(false);
                if out.is_ok() {
                    refresh(app);
                }
            },
        );
    });
    let weak = app.as_weak();
    app.on_op_show(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(row) = usize::try_from(index).ok().and_then(|i| with(|f| f.op_rows.get(i).cloned())) else { return };
        let row = match row {
            // 0.5.2B: the invoice as it was issued, to pass on again; its answer is pasted below it
            OpRef::Waiting { slate, invoice: true, .. } => {
                let Some(client) = client() else { return };
                let id = slate.clone();
                spawn(&app, move || client.call("paycore.invoice.text", json!({ "slate_id": slate }), QUICK), move |app, out| {
                    match out.ok().and_then(|v| text(&v, "slate")).filter(|t| !t.is_empty()) {
                        Some(text) => {
                            app.set_page(1);
                            show_out(app, tr("Invoice to pass on", "Счёт для передачи"), tr("The invoice as you issued it. Pass it to whoever pays you and paste their answer below; or cancel it in the payments while it is not paid.", "Счёт таким, каким вы его выставили. Передайте его тому, кто платит, и вставьте его ответ ниже; или отмените счёт в операциях, пока он не оплачен."), &text, true);
                            with(|f| { f.send = None; f.issued = Some(id); });
                        }
                        None => app.set_wait_note(tr("The wallet did not give the invoice's text", "Кошелёк не выдал текст счёта").into()),
                    }
                });
                return;
            }
            OpRef::Waiting { slate, reply: true, .. } => OpRef::Reply(slate),
            other => other,
        };
        match row {
            OpRef::Send(op) => {
                // the reply is pasted and the payment signed on the main screen
                app.set_page(1);
                reopen_by_hand(&app, op);
            }
            OpRef::Signed { op, waiting } => {
                app.set_page(1);
                show_signed(&app, op, waiting);
            }
            OpRef::Reply(slate_id) => {
                app.set_page(1);
                // K200: the sender's text is offered next to the reply where the wallet keeps it
                let other = with(|f| f.requests.contains(&slate_id)).then(|| slate_id.clone());
                let Some(reply) = with(|f| f.replies.get(&slate_id).cloned()) else {
                    // not answered in this run of the window: the wallet keeps it
                    let Some(client) = client() else { return };
                    spawn(&app, move || client.call("paycore.receive.reply", json!({ "slate_id": slate_id }), QUICK), |app, out| match out.ok().and_then(|v| text(&v, "slate")) {
                        Some(reply) => {
                            show_out(app, tr("Reply to the sender", "Ответ отправителю"), tr("The reply you made to this payment, if the sender lost it.", "Ваш ответ на этот платёж — если отправитель его потерял."), &reply, false);
                            offer_request(app, other);
                        }
                        None => app.set_wait_note(tr("The wallet did not give the payment's text", "Кошелёк не выдал текст платежа").into()),
                    });
                    return;
                };
                show_out(&app, tr("Reply to the sender", "Ответ отправителю"), tr("The reply you made to this payment, if the sender lost it.", "Ваш ответ на этот платёж, если отправитель его потерял."), &reply, false);
                offer_request(&app, other);
            }
            OpRef::Waiting { .. } | OpRef::None => {}
        }
    });
    // 0.4.9C: a payment that is not finished is stopped from its own line
    let weak = app.as_weak();
    app.global::<crate::ui::OpCancel>().on_run(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(row) = usize::try_from(index).ok().and_then(|i| with(|f| f.op_rows.get(i).cloned())) else { return };
        match row {
            OpRef::Send(op) => cancel_op(&app, op, false, true),
            OpRef::Waiting { slate, .. } => give_up_incoming(&app, slate),
            _ => {}
        }
    });
    let weak = app.as_weak();
    app.on_out_tor_off(move || {
        let Some(app) = weak.upgrade() else { return };
        // the same switch as on the main screen: the wallet locks, starts
        // without Tor, and the payment goes directly once it is open again
        app.set_sheet(0);
        app.invoke_switch_tor(false);
    });
    // K200: the sender's text of the payment whose reply is shown
    let weak = app.as_weak();
    app.on_out_request(move || {
        let Some(app) = weak.upgrade() else { return };
        let (Some(slate_id), Some(client)) = (with(|f| f.request_of.take()), client()) else { return };
        spawn(&app, move || client.call("paycore.receive.request", json!({ "slate_id": slate_id }), QUICK), |app, out| match out.ok().and_then(|v| text(&v, "slate")).filter(|t| !t.is_empty()) {
            Some(came) => show_out(app, tr("The payment as it came", "Платёж, как он пришёл"), tr("The sender's text of this payment, as your wallet got it. It is kept with the payment.", "Текст отправителя по этому платежу — таким его получил ваш кошелёк. Он хранится вместе с платежом."), &came, false),
            None => app.set_out_resend_note(tr("The wallet did not give the payment's text", "Кошелёк не выдал текст платежа").into()),
        });
    });
    let weak = app.as_weak();
    app.on_out_resend(move |direct| {
        let Some(app) = weak.upgrade() else { return };
        if !app.get_out_can_resend() { return; }
        if connection::pending() {
            connection::begin(&app);
            return;
        }
        let (Some(op), Some(client)) = (with(|f| f.resend.clone()), client()) else { return };
        let direct = direct && !connection::managed();
        app.set_out_resend_note(tr("Sending…", "Отправляю…").into());
        // The same stored transaction is sent by the host's selected route.
        // A per-payment direct flag exists only for the legacy host (K192).
        spawn(&app, move || client.call("paycore.send.broadcast", resend_params(&op, direct), SIGN), move |app, out| {
            let said = match out.as_ref().ok().and_then(|v| v.get("outcome")).and_then(Value::as_str) {
                Some("accepted") => tr("The network took it. It will show as in a block once it is.", "Сеть приняла. Когда попадёт в блок, это будет видно в операциях."),
                Some("rejected") => tr("The network refused it. Look at the payment's state in the payments.", "Сеть отказала. Посмотрите состояние платежа в операциях."),
                Some(_) if direct => tr("Handed over with your agreement to send it directly. If Tor does not send it, it goes straight to the network.", "Передан с вашим согласием на прямую отправку. Если Tor его не отправит, он уйдёт в сеть напрямую."),
                Some(_) => tr("Handed over; the answer is not known yet. The wallet keeps trying.", "Передан; ответ пока неизвестен. Кошелёк продолжает попытки."),
                None => tr("Could not be sent now. The wallet keeps trying.", "Сейчас отправить не удалось. Кошелёк продолжает попытки."),
            };
            app.set_out_resend_note(said.into());
        });
    });
    let weak = app.as_weak();
    let for_hide = app.as_weak();
    let for_keep = app.as_weak();
    app.on_out_keep(move |index, on| {
        let Some(app) = for_keep.upgrade() else { return };
        let Some(commit) = with(|f| usize::try_from(index).ok().and_then(|i| f.outputs.get(i)).map(|o| o.commit.clone())) else { return };
        let Some(client) = client() else { return };
        if app.get_collect_busy() {
            return;
        }
        app.set_sheet_error(SharedString::new());
        let kept = commit.clone();
        spawn(&app, move || client.call("paycore.outputs.keep", json!({ "commit": commit, "on": on }), QUICK), move |app, out| match out {
            Ok(_) => {
                if on && app.get_sheet() == 13 {
                    with(|f| { f.picked.remove(&kept); });
                    show_outputs(app);
                }
                refresh(app);
            }
            Err(err) => app.set_sheet_error(say(&err).into()),
        });
    });
    let for_gather = app.as_weak();
    app.on_set_gather(move |on| {
        let Some(app) = for_gather.upgrade() else { return };
        crate::set_gather(on);
        app.set_gather(on);
        app.global::<crate::ui::Settings>().invoke_save();
        // the wallet is told at the next reading of the history
        refresh(&app);
    });
    let for_ask = app.as_weak();
    app.on_collect_ask(move || {
        if let Some(app) = for_ask.upgrade() {
            ask_collect(&app, false);
        }
    });
    let for_selected = app.as_weak();
    app.on_collect_picked_ask(move || {
        if let Some(app) = for_selected.upgrade() {
            // 0.5.2B-ref: nothing selected - every output seen only in GrinSight
            // that the wallet may spend by its own choice
            let filled = with(|f| {
                if !f.picked.is_empty() {
                    return false;
                }
                let hidden: Vec<String> = f
                    .outputs
                    .iter()
                    .filter(|o| o.main_account == Some(false) && o.state == "spendable" && !o.kept)
                    .map(|o| o.commit.clone())
                    .collect();
                f.picked.extend(hidden);
                !f.picked.is_empty()
            });
            if filled {
                show_outputs(&app);
            }
            ask_collect(&app, true);
        }
    });
    let for_collect = app.as_weak();
    app.on_collect_do(move || {
        let Some(app) = for_collect.upgrade() else { return };
        if app.get_sheet() != 13 || app.get_collect_busy() {
            return;
        }
        let Some(client) = client() else { return };
        let Some(preview) = with(|f| f.collect_preview.take()) else { return };
        app.set_collect_plan(SharedString::new());
        app.set_sheet_error(SharedString::new());
        let changed = tr("The selected outputs have changed. Review them again.", "Выбранные выходы изменились. Проверьте их ещё раз.");
        if preview.inputs.is_some() && with(|f| reviewed_collect_inputs(f)) != preview.inputs {
            return sheet_error(&app, changed);
        }
        app.set_collect_busy(true);
        spawn(&app, move || client.call("paycore.outputs.collect", preview.execution(), SIGN), move |app, out| {
            app.set_collect_busy(false);
            match out {
                Ok(_) => app.set_collect_done(tr("Signed. The outputs are held until the payment is in a block; it has its line in the payments.", "Подписано. Выходы заняты, пока платёж не попадёт в блок; у него своя строка в платежах.").into()),
                Err(err) => sheet_error(app, say(&err)),
            }
            refresh(app);
        });
    });
    let for_uncollect = app.as_weak();
    app.on_collect_cancel(move || {
        let Some(app) = for_uncollect.upgrade() else { return };
        with(|f| f.collect_preview = None);
        app.set_collect_plan(SharedString::new());
    });
    let for_pick = app.as_weak();
    app.on_out_pick(move |index| {
        let Some(app) = for_pick.upgrade() else { return };
        let changed = with(|f| {
            let Some(out) = usize::try_from(index).ok().and_then(|i| f.outputs.get(i)).filter(|o| o.state == "spendable") else { return false };
            if !f.picked.remove(&out.commit) {
                f.picked.insert(out.commit.clone());
            }
            true
        });
        if changed {
            app.set_spend_kept(false);
        }
        show_outputs(&app);
    });
    let for_unpick = app.as_weak();
    app.on_outs_unpick(move || {
        let Some(app) = for_unpick.upgrade() else { return };
        clear_output_choice(&app);
    });
    app.on_hide_history(move || {
        let Some(app) = for_hide.upgrade() else { return };
        // everything that has ended by the block the wallet stands at now
        let Some(tip) = with(|f| f.history_tip) else { return };
        crate::set_history_hidden(tip);
        app.global::<crate::ui::Settings>().invoke_save();
        refresh(&app);
    });
    let for_show = app.as_weak();
    app.on_show_history(move || {
        let Some(app) = for_show.upgrade() else { return };
        crate::set_history_hidden(0);
        app.global::<crate::ui::Settings>().invoke_save();
        refresh(&app);
    });
    app.on_set_confirmations(move |count| {
        let Some(app) = weak.upgrade() else { return };
        let count = u64::try_from(count).unwrap_or(1).clamp(1, 1000);
        crate::set_confirmations(count);
        app.set_confirmations(i32::try_from(count).unwrap_or(1));
        app.global::<crate::ui::Settings>().invoke_save();
        refresh(&app);
    });
    let weak = app.as_weak();
    app.on_chat_pay(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() == 1 || app.get_sheet_busy() { return; }
        let index = with(|f| f.chat.as_ref().and_then(|k| f.contacts.iter().position(|c| &c.key == k)));
        let recipient = index.and_then(|i| i32::try_from(i).ok()).map_or(-1, |i| recipient_for(&app, i));
        app.set_send_to(recipient);
        app.set_sheet_error(SharedString::new());
        app.set_sheet(1);
    });
    // O64: asking for GRIN - an invoice made here; and changing a contact
    let weak = app.as_weak();
    app.on_invoice_make(move |typed| {
        let Some(app) = weak.upgrade() else { return };
        let value = match parse_amount(&typed) {
            Ok(v) => v,
            Err(e) => return sheet_error(&app, amount_error(e)),
        };
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        spawn(&app, move || client.call("paycore.invoice.issue", json!({ "amount": value.to_string() }), QUICK), |app, out| {
            app.set_sheet_busy(false);
            let made = out.as_ref().ok().and_then(|v| Some((text(v, "slate_id")?, text(v, "slate").filter(|t| !t.is_empty())?)));
            let rechecked = out.as_ref().ok().and_then(|v| v.get("rechecked")).and_then(Value::as_bool) == Some(true);
            match (made, out) {
                (Some((id, slate)), _) => {
                    refresh(app);
                    let payer = app.global::<crate::ui::InvoiceFor>().get_name();
                    let title = if payer.is_empty() { tr("Invoice to pass on", "Счёт для передачи").to_string() } else { fill(tr("Invoice: {}", "Счёт: {}"), &[payer.as_str()]) };
                    let mut about = tr("Pass this text to whoever pays you. Paste their answer below: the wallet checks it against this invoice and signs its part. The money is yours when the payment is in a block.", "Передайте этот текст тому, кто платит. Его ответ вставьте ниже: кошелёк сверит его с этим счётом и подпишет свою часть. Деньги ваши, когда платёж попадёт в блок.").to_string();
                    if rechecked {
                        about.push(' ');
                        about.push_str(tr("The wallet is still looking for its earlier coins after a restore. This invoice will be checked again; if its key turns out to be in use already, the invoice is cancelled and you are told in Notifications.", "Кошелёк ещё ищет прежние монеты после восстановления. Этот счёт будет перепроверен; если его ключ окажется уже занят, счёт отменится, а в «Уведомлениях» появится сообщение."));
                    }
                    show_out(app, &title, &about, &slate, true);
                    with(|f| {
                        f.send = None;
                        f.issued = Some(id);
                    });
                }
                (None, Err(e)) => sheet_error(app, say(&e)),
                (None, Ok(_)) => sheet_error(app, tr("The wallet did not give the invoice's text", "Кошелёк не выдал текст счёта")),
            }
        });
    });
    let weak = app.as_weak();
    // 0.5.0: comparing the check code opens the contact's window on the check itself: the six words are asked
    // for at once, the wallets' own comparison runs beside them, and what is missing is said there
    app.on_contact_compare(move |index| {
        let Some(app) = weak.upgrade() else { return };
        if !matches!(app.get_page(), 1 | 4 | 5) || app.get_sheet_busy() || app.get_busy() {
            return;
        }
        let glaux = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).map(|c| c.glaux)));
        app.invoke_contact_edit(index);
        if glaux != Some(false) || app.get_sheet() != 6 {
            return;
        }
        app.set_contact_comparing(true);
        contact_phrase::start(&app, index);
        app.invoke_contact_code_ask();
    });
    let weak = app.as_weak();
    app.on_dismiss_peer_check_hint(move |index| {
        if let Some(app) = weak.upgrade() { contact_phrase::dismiss_hint(&app, index); }
    });
    let weak = app.as_weak();
    app.on_contact_edit(move |index| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() { return; }
        let Some(c) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).cloned())) else { return };
        if c.glaux {
            glaux::open(&app, Some(&c));
            return;
        }
        card_ui::reset(&app);
        with(|f| {
            f.edit_key = Some(c.key.clone());
            contact_phrase::show_editor(&app, Some(&c), &f.phrase_checks);
        });
        app.set_contact_editing(true);
        app.set_contact_comparing(false);
        // the name as it is shown: what was hidden in it does not come back
        app.set_contact_edit_name(c.shown.into());
        let saved_address = SharedString::from(c.address.unwrap_or_default());
        app.set_contact_edit_address(saved_address.clone());
        app.set_contact_stored_address(saved_address);
        app.set_contact_stored_key(c.npub.into());
        app.set_contact_checked(c.checked);
        app.set_contact_code(SharedString::new());
        app.set_sheet_error(SharedString::new());
        app.set_sheet(6);
    });
    // O65: the code and the owner's mark belong to the saved contact details.
    let weak = app.as_weak();
    app.on_contact_code_ask(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() || app.get_sheet() != 6 {
            return;
        }
        let Some(key) = contact_for_check(&app) else {
            let details = if !app.get_contact_stored_key().is_empty() && app.get_contact_stored_address().is_empty() {
                refused("the contact has no address to check")
            } else {
                tr("Save the contact’s Nostr key and Grin address first.", "Сначала сохраните ключ Nostr и адрес Grin контакта.")
            };
            return sheet_error(&app, details);
        };
        let Some(client) = client() else { return };
        app.set_sheet_error(SharedString::new());
        app.set_sheet_busy(true);
        let request_key = key.clone();
        spawn(&app, move || client.call("paycore.contacts.code", json!({ "key": request_key }), QUICK), move |app, out| {
            app.set_sheet_busy(false);
            if contact_for_check(app).as_deref() != Some(key.as_str()) {
                return;
            }
            match out {
                Ok(v) => app.set_contact_code(code_line(&v).into()),
                Err(e) => sheet_error(app, say(&e)),
            }
        });
    });
    let weak = app.as_weak();
    app.on_contact_mismatch(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() || app.get_contact_code().is_empty() {
            return;
        }
        let Some(key) = contact_for_check(&app) else { return };
        let address = app.get_contact_stored_address().to_string();
        with(|f| f.contact_mismatches.insert(key, address));
        refresh(&app);
    });
    let weak = app.as_weak();
    app.on_contact_check(move |on| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() || app.get_sheet() != 6 {
            return;
        }
        let (Some(key), Some(client)) = (with(|f| f.edit_key.clone()), client()) else { return };
        // 0.5.2: after the automatic check matched (phase 2) the owner may
        // confirm without showing the six words; otherwise they are compared
        let matched = app.get_contact_edit_phrase() == 2;
        if on && (contact_for_check(&app).is_none() || (app.get_contact_code().is_empty() && !matched)) {
            return;
        }
        app.set_sheet_error(SharedString::new());
        app.set_sheet_busy(true);
        let request_key = key.clone();
        spawn(&app, move || client.call("paycore.contacts.check", json!({ "key": request_key, "on": on }), QUICK), move |app, out| {
            app.set_sheet_busy(false);
            if app.get_sheet() != 6 || !with(|f| f.edit_key.as_deref() == Some(key.as_str())) {
                return;
            }
            match out {
                Ok(_) => {
                    app.set_contact_checked(on);
                    contact_phrase::owner_mark(app, &key, on);
                    if on {
                        with(|f| f.contact_mismatches.remove(&key));
                    }
                    refresh(app);
                }
                Err(e) => sheet_error(app, say(&e)),
            }
        });
    });
    // O63: the signs next to a contact on the main screen, and the list of all
    let weak = app.as_weak();
    app.on_contact_pay(move |index| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() == 1 || app.get_sheet_busy() { return; }
        let known = usize::try_from(index).ok().is_some_and(|i| with(|f| f.contacts.get(i).is_some()));
        app.set_send_to(if known { recipient_for(&app, index) } else { -1 });
        app.set_sheet_error(SharedString::new());
        app.set_sheet(1);
    });
    let weak = app.as_weak();
    app.on_contact_remove(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(key) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).map(|c| c.key.clone()))) else { return };
        remove_contacts(&app, vec![key]);
    });
    let weak = app.as_weak();
    app.on_contacts_remove_all(move || {
        let Some(app) = weak.upgrade() else { return };
        remove_contacts(&app, with(|f| f.contacts.iter().map(|c| c.key.clone()).collect()));
    });
    let weak = app.as_weak();
    app.on_contacts_add_list(move |keys, addresses| {
        let Some(app) = weak.upgrade() else { return };
        let Some(testnet) = with(|f| f.testnet) else { return sheet_error(&app, tr("Wallet network unavailable", "Сеть кошелька недоступна")) };
        let taken = with(|f| f.contacts.len());
        let list = match contact_list(&keys, &addresses, testnet) {
            Ok(list) => list,
            Err(why) => return sheet_error(&app, why),
        };
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        let name_format = tr("Contact {}", "Контакт {}");
        spawn(
            &app,
            move || {
                // one after another; the first the wallet refuses stops the rest
                let mut added = 0usize;
                for (index, mut params) in list.into_iter().enumerate() {
                    let number = taken.saturating_add(added).saturating_add(1);
                    if let Some(fields) = params.as_object_mut() {
                        fields.insert("name".into(), json!(fill(name_format, &[&number.to_string()])));
                    }
                    let result = client.call("paycore.contacts.add", params, QUICK).map_err(|e| (index, added, e))?;
                    if result.get("added") == Some(&Value::Bool(true)) {
                        added = added.saturating_add(1);
                    }
                }
                Ok::<_, (usize, usize, CallError)>(added)
            },
            move |app, out| {
                app.set_sheet_busy(false);
                match out {
                    Ok(added) => app.set_contacts_note(fill(tr("Added: {}", "Добавлено: {}"), &[&added.to_string()]).into()),
                    Err((index, added, e)) => sheet_error(app, fill(tr("Contact {} of the list: {} Added before it: {}", "Контакт {} из списка: {} Добавлено до него: {}"), &[&index.saturating_add(1).to_string(), &say(&e), &added.to_string()])),
                }
                refresh(app);
            },
        );
    });
    book::wire(app);
    let weak = app.as_weak();
    app.on_make_identity(move || {
        let Some(app) = weak.upgrade() else { return };
        let Some(client) = client() else { return };
        spawn(&app, move || client.call("paycore.identity.create", json!({}), QUICK), |app, out| {
            refresh(app);
            // 0.5.2: with a key to be written to, a question whether to publish
            // the contact; the board opens only if the owner says yes
            if out.is_ok() { app.global::<crate::ui::Marketplace>().set_people_offer(true); }
        });
    });
    let weak = app.as_weak();
    app.on_set_auto(move |on| {
        let Some(app) = weak.upgrade() else { return };
        if !app.get_auto_known() || with(|f| f.auto_pending) { return; }
        let Some(client) = client() else { return };
        // the switch shows what was asked and keeps its place; a second press waits
        with(|f| f.auto_pending = true);
        app.set_auto_on(on);
        app.set_auto_receive(tr("saving…", "сохраняю…").into());
        spawn(&app, move || client.call("paycore.receive.set_auto", json!({ "on": on }), QUICK), |app, out| {
            with(|f| f.auto_pending = false);
            refresh(app);
            if let Err(e) = out {
                app.set_auto_receive(say(&e).into());
            }
        });
    });
    let weak = app.as_weak();
    app.on_change_password(move |old, first, second| {
        let Some(app) = weak.upgrade() else { return };
        let mut old = old.to_string();
        let mut first = first.to_string();
        let mut second = second.to_string();
        let problem = password_problem(&first, &second, false);
        second.zeroize();
        if let Some(problem) = problem {
            old.zeroize();
            first.zeroize();
            app.set_sheet_error(problem.into());
            return;
        }
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        spawn(
            &app,
            move || {
                let done = client.call_secrets("host.profile.change_password", json!({}), &[("password", &old), ("new_password", &first)], SLOW);
                old.zeroize();
                first.zeroize();
                done
            },
            |app, out| {
                app.set_sheet_busy(false);
                match out {
                    Ok(_) => app.set_security_note(tr("The password is changed.", "Пароль изменён.").into()),
                    Err(e) => app.set_sheet_error(say(&e).into()),
                }
            },
        );
    });
    // Deleting the wallet: the host asks for the password and two of the
    // 24 words by number; the window only says which two and passes on
    // what was typed. The numbers change with every try.
    delete_places(app);
    let weak = app.as_weak();
    app.on_delete_wallet(move |password, first, second| {
        let Some(app) = weak.upgrade() else { return };
        let mut password = password.to_string();
        let (first, second) = (first.trim().to_lowercase(), second.trim().to_lowercase());
        let one_word = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase());
        if !one_word(&first) || !one_word(&second) {
            password.zeroize();
            app.set_sheet_error(tr("Type one word in each of the two fields", "Введите по одному слову в каждое из двух полей").into());
            return;
        }
        let Some(client) = client() else { return };
        let mut words = format!("{} {first} {} {second}", app.get_delete_place_a(), app.get_delete_place_b());
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        spawn(
            &app,
            move || {
                let done = client.call_secrets("host.profile.delete", json!({}), &[("password", &password), ("words", &words)], SLOW);
                password.zeroize();
                words.zeroize();
                done
            },
            |app, out| {
                app.set_sheet_busy(false);
                delete_places(app);
                match out {
                    Ok(_) => {
                        // the wallet is gone: back to the first screen, as for a computer with no wallet
                        app.invoke_leave();
                        app.set_has_profile(false);
                    }
                    Err(e) => app.set_sheet_error(say(&e).into()),
                }
            },
        );
    });
    let weak = app.as_weak();
    app.on_show_words(move |password| {
        let Some(app) = weak.upgrade() else { return };
        let mut password = password.to_string();
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        spawn(
            &app,
            move || {
                let got = client.call_secret("host.profile.mnemonic", json!({}), "password", &password, SLOW);
                password.zeroize();
                got.map(|mut answer| match answer.get_mut("mnemonic").map(Value::take) {
                    Some(Value::String(words)) => Zeroizing::new(words),
                    _ => Zeroizing::new(String::new()),
                })
            },
            |app, out| {
                app.set_sheet_busy(false);
                match out {
                    Ok(words) if !words.is_empty() => {
                        app.set_words(model(words.split_whitespace().map(SharedString::from).collect()));
                        // O74: one line of the words, single-spaced, for "Copy the words"
                        app.set_words_line(words.split_whitespace().collect::<Vec<_>>().join(" ").into());
                        app.set_sheet(8);
                    }
                    Ok(_) => app.set_sheet_error(tr("The wallet sent no words", "Кошелёк не прислал слова").into()),
                    Err(e) => app.set_sheet_error(say(&e).into()),
                }
            },
        );
    });
    // 0.5.0: the message key for the password, shown like the words (sheet 25)
    let weak = app.as_weak();
    app.on_show_key(move |password| {
        let Some(app) = weak.upgrade() else { return };
        let mut password = password.to_string();
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        spawn(
            &app,
            move || {
                let got = client.call_secret("host.identity.export", json!({}), "password", &password, SLOW);
                password.zeroize();
                got.map(|mut answer| match answer.get_mut("nsec").map(Value::take) {
                    Some(Value::String(nsec)) => Zeroizing::new(nsec),
                    _ => Zeroizing::new(String::new()),
                })
            },
            |app, out| {
                app.set_sheet_busy(false);
                match out {
                    Ok(nsec) if nsec.starts_with("nsec1") => {
                        app.set_words(model(Vec::new()));
                        app.set_words_line(nsec.as_str().into());
                        app.set_sheet(25);
                    }
                    Ok(_) => app.set_sheet_error(tr("The wallet sent no key", "Кошелёк не прислал ключ").into()),
                    Err(e) => app.set_sheet_error(key_words(&e).into()),
                }
            },
        );
    });
    // 0.5.0: a message key brought from another wallet takes the place of this one's
    let weak = app.as_weak();
    app.on_import_key(move |password, nsec| {
        let Some(app) = weak.upgrade() else { return };
        let mut password = password.to_string();
        let mut nsec = nsec.to_string();
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        spawn(
            &app,
            move || {
                let done = client.call_secrets("host.identity.import", json!({}), &[("password", &password), ("nsec", &nsec)], SLOW);
                password.zeroize();
                nsec.zeroize();
                done
            },
            |app, out| {
                app.set_sheet_busy(false);
                match out {
                    Ok(_) => {
                        app.set_security_note(tr(
                            "The key is in this wallet. Compare the check code with each contact again, and do not keep using the key in the other wallet.",
                            "Ключ теперь в этом кошельке. Сверьте код проверки с каждым контактом заново и не пользуйтесь этим ключом в другом кошельке.",
                        ).into());
                        refresh(app);
                    }
                    Err(e) => app.set_sheet_error(key_words(&e).into()),
                }
            },
        );
    });
    let weak = app.as_weak();
    app.on_words_closed(move || {
        if let Some(app) = weak.upgrade() {
            app.set_words(model(Vec::new()));
            app.set_words_line(SharedString::new());
        }
    });
}

// ----- the options of the login screen

/// Where the window keeps the user's own nodes: next to the
/// profile folder, like `ui.txt`.
// Falling back is valid only before a profile has been selected. A panic
// during a profile change must never write into the previous wallet.
pub(super) fn diagnostic_profile(initial: Option<&Path>) -> Option<std::path::PathBuf> {
    FLOW.try_with(|cell| {
        let flow = cell.try_borrow().ok()?;
        flow.profile.clone().or_else(|| initial.map(Path::to_path_buf))
    }).ok().flatten()
}

fn own_dir() -> Option<std::path::PathBuf> {
    with(|f| f.profile.as_ref().and_then(|p| p.parent().map(std::path::Path::to_path_buf)))
}

const OWN_NODES: &str = "own-nodes.txt";

fn read_option(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_file() => std::fs::read(path).map(Some),
        Ok(_) => Err(std::io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn sync_own_files() -> std::io::Result<()> {
    let profile = with(|f| f.profile.clone()).ok_or(std::io::ErrorKind::NotFound)?;
    sync_own_at(&profile)
}

fn sync_own_at(profile: &Path) -> std::io::Result<()> {
    use std::{fs, io::ErrorKind};
    let dir = profile.parent().ok_or(ErrorKind::InvalidInput)?;
    let wanted = read_option(&dir.join(OWN_NODES))?;
    let entries = match fs::read_dir(profile) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()), // before creation
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_prefix("wallet-")) else { continue };
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || !entry.file_type()?.is_dir() { continue; }
        let chain = profile.join(format!("chain-{id}"));
        match fs::symlink_metadata(&chain) {
            Ok(m) if !m.file_type().is_dir() => return Err(ErrorKind::InvalidData.into()),
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if wanted.is_none() { continue; }
                let mut builder = fs::DirBuilder::new();
                #[cfg(unix)]
                { use std::os::unix::fs::DirBuilderExt; builder.mode(0o700); }
                builder.recursive(false).create(&chain)?;
            }
            Err(e) => return Err(e),
        }
        {
            let path = chain.join(OWN_NODES);
            let existing = read_option(&path)?;
            if existing == wanted { continue; }
            match &wanted {
                Some(bytes) => fs::write(&path, bytes)?,
                None => fs::remove_file(&path)?,
            }
        }
    }
    Ok(())
}

/// 0.5.2: how many words the open wallet has (12, 18 or 24), as the host
/// said when it opened the wallet.
static WORD_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(24);

fn remember_word_count(answer: &Value) {
    if let Some(count) = answer.get("word_count").and_then(Value::as_u64).filter(|n| matches!(n, 12 | 18 | 24)) {
        WORD_COUNT.store(count, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Two different places among the wallet's words, new each time: which words a
/// person has to type to delete the wallet. Not a secret, only not always
/// the same two, so they are taken from the clock.
fn delete_places(app: &App) {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let (a, b) = two_places(nanos, u32::try_from(WORD_COUNT.load(std::sync::atomic::Ordering::Relaxed)).unwrap_or(24));
    app.set_delete_place_a(a);
    app.set_delete_place_b(b);
}

/// Two different numbers from 1 to `count` out of one number.
fn two_places(from: u32, count: u32) -> (i32, i32) {
    let count = count.max(2);
    let first = from.checked_rem(count).unwrap_or(0);
    let turn = from.checked_div(count).unwrap_or(0).checked_rem(count.saturating_sub(1)).unwrap_or(0);
    let second = first.saturating_add(1).saturating_add(turn).checked_rem(count).unwrap_or(0);
    (i32::try_from(first.saturating_add(1)).unwrap_or(1), i32::try_from(second.saturating_add(1)).unwrap_or(2))
}

/// The notes under «Chain starting point» and «Own nodes».
fn own_notes(app: &App) {
    let Some(dir) = own_dir() else { return };
    let nodes = std::fs::read_to_string(dir.join(OWN_NODES)).map(|t| t.lines().filter(|l| !l.trim().is_empty()).count()).unwrap_or(0);
    if nodes > 0 {
        app.set_own_nodes(fill(tr("{} set · they get transactions first; from the next unlock", "заданы: {} · получат транзакции первыми; со следующего входа"), &[&nodes.to_string()]).into());
    }

}

/// The user's nodes: one `https://` address a line, at most 4.
fn check_nodes(text: &str) -> Result<String, &'static str> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    if lines.len() > 4 {
        return Err(tr("At most 4 nodes", "Не больше 4 нод"));
    }
    for l in &lines {
        if !l.starts_with("https://") || l.len() > 200 || l.chars().any(char::is_whitespace) || l.len() <= "https://".len() {
            return Err(tr("Each line is one address starting with https://", "Каждая строка — один адрес, начинается с https://"));
        }
    }
    Ok(lines.iter().map(|l| format!("{l}\n")).collect())
}

/// Accept only the authenticated host's completed save receipt.
fn saved_point_height(reply: &Value) -> Option<u64> {
    if reply.get("saved").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    reply.get("height").and_then(Value::as_u64)
}

#[derive(Clone, Copy)]
enum NetworkChange {
    Tor(bool),
    Nostr(bool),
    Direct(bool),
}

impl NetworkChange {
    fn field(self) -> (&'static str, &'static str) {
        let (name, on) = match self {
            Self::Tor(on) => ("tor", on),
            Self::Nostr(on) => ("nostr", on),
            Self::Direct(on) => ("direct", on),
        };
        (name, if on { "on" } else { "off" })
    }
}

#[derive(Clone, Copy)]
enum NetworkRetry {
    /// No file commit occurred. Keep this explicit edit for the next attempt.
    Save(NetworkChange),
    /// A file commit occurred. Read the latest policy before applying it.
    Apply,
    /// Nostr settings can be retried without restarting the wallet.
    Nostr,
}

fn network_ack(status: &Value, args: &[String], configuration: &crate::NetworkConfiguration) -> bool {
    let policy = configuration.policy;
    let flag = |name| args.iter().any(|arg| arg == name);
    let (direct, tor_off, nostr) = if cfg!(target_os = "android") {
        (policy.direct, policy.tor_off, !policy.nostr_off)
    } else {
        (flag("--chain-direct-post"), flag("--chain-no-tor"), flag("--transport") && !flag("--nostr-off"))
    };
    if status.get("connection").and_then(connection::HostStatus::read).is_some() {
        return status.pointer("/transport/configured").and_then(Value::as_bool) == Some(nostr)
            && (!nostr || status.get("transport").is_some_and(|transport| relay_preferences_ack(transport, configuration.relay.as_ref())));
    }
    status.get("direct_post").and_then(Value::as_bool) == Some(direct)
        && status.get("tor_off").and_then(Value::as_bool) == Some(tor_off)
        && status.pointer("/transport/configured").and_then(Value::as_bool) == Some(nostr)
        && (!nostr || relay_ack(status, configuration.relay.as_ref()))
}

fn relay_ack(status: &Value, expected: Option<&crate::relay_preferences::RelayPreferences>) -> bool {
    status.get("transport").is_some_and(|transport| nostr_route_ack(transport, expected))
}

fn nostr_route_ack(transport: &Value, expected: Option<&crate::relay_preferences::RelayPreferences>) -> bool {
    relay_preferences_ack(transport, expected)
        && transport.get("direct_chat").and_then(Value::as_bool) == Some(expected.is_some_and(|prefs| prefs.direct_chat))
        && transport.get("socks_chat").and_then(Value::as_bool) == Some(expected.is_some_and(|prefs| !prefs.socks_proxy.is_empty()))
        && transport.get("payments_without_tor").and_then(Value::as_bool) == Some(expected.is_some_and(|prefs| prefs.payments_without_tor))
}

fn relay_preferences_ack(transport: &Value, expected: Option<&crate::relay_preferences::RelayPreferences>) -> bool {
    let saved = expected.map_or(Value::Null, |prefs| prefs.to_value());
    transport.get("route_settings") == Some(&saved)
}

#[cfg(not(target_os = "android"))]
#[test]
fn readiness_is_not_confirmation_of_the_requested_network_policy() {
    let configuration = crate::NetworkConfiguration { policy: crate::NetworkPolicy::default(), relay: None };
    let args = vec!["--chain".into(), "chain".into()];
    let status = json!({"profile":"locked","direct_post":false,"tor_off":false,"transport":{"configured":false}});
    assert!(network_ack(&status, &args, &configuration));
    for wrong in [json!({"profile":"locked"}),
        json!({"profile":"locked","direct_post":true,"tor_off":false,"transport":{"configured":false}}),
        json!({"profile":"locked","direct_post":false,"tor_off":true,"transport":{"configured":false}}),
        json!({"profile":"locked","direct_post":false,"tor_off":false,"transport":{"configured":true}})] {
        assert!(!network_ack(&wrong, &args, &configuration));
    }
}

#[cfg(not(target_os = "android"))]
#[test]
fn relay_confirmation_covers_the_actual_route_and_saved_destinations() -> std::io::Result<()> {
    use crate::relay_preferences::RelayPreferences;
    let expected = RelayPreferences::with_proxy(false, "wss://a.example", "127.0.0.1:9050")?;
    let args = vec!["--transport".into(), "mailbox".into()];
    let mut configuration = crate::NetworkConfiguration { policy: crate::NetworkPolicy::default(), relay: Some(expected.clone()) };
    let receipt = |relay: Value, socks| json!({
        "direct_post": false, "tor_off": false,
        "transport": {
            "configured": true,
            "route_settings": relay,
            "direct_chat": false,
            "socks_chat": socks,
            "payments_without_tor": false,
        },
    });
    assert!(network_ack(&receipt(expected.to_value(), true), &args, &configuration));
    assert!(!network_ack(&receipt(expected.to_value(), false), &args, &configuration));
    for wrong in [
        RelayPreferences::with_proxy(false, "wss://b.example", "127.0.0.1:9050")?,
        RelayPreferences::with_proxy(false, "wss://a.example", "127.0.0.1:9051")?,
    ] {
        assert!(!network_ack(&receipt(wrong.to_value(), true), &args, &configuration));
    }
    configuration.relay = None;
    assert!(network_ack(&receipt(Value::Null, false), &args, &configuration));
    assert!(!network_ack(&receipt(expected.to_value(), true), &args, &configuration));
    Ok(())
}

fn publish_network(app: &App, configuration: crate::NetworkConfiguration) {
    let mut policy = configuration.policy;
    if let Some(direct) = connection::direct() {
        policy.direct = direct;
        policy.tor_off = direct;
    }
    policy.publish();
    show_active_relay(app, configuration.relay.as_ref().filter(|_| !policy.nostr_off));
    with(|f| {
        f.applied_network = Some(configuration);
        f.network_retry = None;
    });
    let settings = app.global::<crate::ui::Settings>();
    settings.set_network_save_failed(false);
    settings.set_apply_error(SharedString::new());
    app.set_tor_on(!policy.tor_off);
    app.set_nostr_on(!policy.nostr_off);
    app.set_direct_post(policy.direct);
}

fn network_failed(app: &App, why: &str) {
    app.set_busy(false);
    let detail = format!("{} {why}", tr("The wallet did not start:", "Кошелёк не запустился:"));
    app.global::<crate::ui::Settings>().set_apply_error(detail.into());
}

struct HostLaunch {
    program: std::path::PathBuf,
    args: Vec<String>,
    notes: Notes,
    old: Option<Host>,
}

impl HostLaunch {
    fn prepare(app: &App, policy: crate::NetworkPolicy, notes: Notes) -> Self {
        checkpoint::interrupt_export(app);
        end_session(Some(app));
        connection::forget_host(app);
        let (program, base) = with(|f| {
            f.client = None;
            f.applied_network = None;
            (f.program.clone(), f.base_args.clone())
        });
        let old = HOST.with(|h| h.borrow_mut().take());
        let args = crate::chosen_args(&base, policy.direct, policy.tor_off, policy.nostr_off);
        Self { program, args, notes, old }
    }

    fn start(self, configuration: &crate::NetworkConfiguration) -> Result<(Host, Option<connection::HostStatus>), String> {
        let Self { program, args, notes, old } = self;
        #[cfg(target_os = "android")]
        let host = restart_service_host(old, &program, &args, notes)?;
        #[cfg(not(target_os = "android"))]
        let host = {
            drop(old);
            open_host(&program, &args, notes)?
        };
        let status = host.client().call("host.status", json!({}), QUICK).map_err(|e| e.to_string())?;
        if !network_ack(&status, &args, configuration) || !matches!(status.get("profile").and_then(Value::as_str), Some("locked" | "none")) {
            return Err(tr("Chain options could not be applied", "Не удалось применить настройки цепи").into());
        }
        Ok((host, status.get("connection").and_then(connection::HostStatus::read)))
    }
}

#[cfg(target_os = "android")]
fn restart_service_host(
    old: Option<Host>, program: &Path, args: &[String], notes: Notes,
) -> Result<Host, String> {
    if let Some(host) = old {
        match host.client().call("service.restart", json!({}), QUICK) {
            Ok(_) => return Ok(host),
            Err(CallError::Gone) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    let host = open_host(program, args, notes)?;
    host.client().call("service.restart", json!({}), QUICK).map_err(|e| e.to_string())?;
    Ok(host)
}

fn install_host(host: Host) {
    let client = host.client();
    HOST.with(|h| *h.borrow_mut() = Some(host));
    with(|f| {
        f.client = Some(client);
        f.lock_unconfirmed = false;
    });
}

fn respawn_host(app: &App, latest: crate::LockedNetwork, notes: Notes) {
    let launch = HostLaunch::prepare(app, latest.configuration.policy, notes);
    app.set_busy(true);
    spawn(app, move || {
        let (host, status) = launch.start(&latest.configuration)?;
        Ok::<_, String>((host, status, latest.configuration))
    }, move |app, restarted| {
        app.set_busy(false);
        match restarted {
            Ok((host, status, configuration)) => {
                install_host(host);
                app.global::<crate::ui::ReleaseNews>().set_update_host_ready(true);
                if let Some(status) = status { connection::update(app, status); }
                publish_network(app, configuration);
            }
            Err(error) => network_failed(app, &error),
        }
    });
}

#[cfg(target_os = "android")]
fn recover_android_host(app: &App, notes: &Notes) -> bool {
    if app.get_busy() || !client().is_some_and(|client| client.is_closed()) {
        return false;
    }
    with(|flow| {
        flow.client = None;
        flow.restart_after_lock = false;
    });
    app.global::<crate::ui::ReleaseNews>().set_update_host_ready(false);
    // Leave clears sensitive UI state and invalidates in-flight callbacks.
    // Restarting does not replay the RPC that lost its connection.
    app.invoke_leave();
    start_latest_network(app, notes);
    app.set_login_error(tr(
        "The wallet service stopped. Unlock again when it is ready.",
        "Служба кошелька остановилась. Войдите снова, когда она будет готова.",
    ).into());
    true
}

fn start_latest_network(app: &App, notes: &Notes) {
    if matches!(with(|f| f.network_retry), Some(NetworkRetry::Save(_))) {
        return;
    }
    let settings = with(|f| {
        f.network_retry = Some(NetworkRetry::Apply);
        f.network_settings.clone()
    });
    match settings.read() {
        Ok(latest) => respawn_host(app, latest, notes.clone()),
        Err(_) => network_failed(app, tr("Chain options could not be applied", "Не удалось применить настройки цепи")),
    }
}

fn switch_part(app: &App, notes: &Notes) {
    if app.get_page() == 0 {
        start_latest_network(app, notes);
    } else {
        with(|f| f.restart_after_lock = true);
        app.invoke_leave();
    }
}

fn apply_nostr(app: &App, latest: crate::LockedNetwork) {
    with(|f| f.network_retry = Some(NetworkRetry::Nostr));
    let failure = |app: &App| {
        app.global::<crate::ui::Settings>().set_apply_error(tr(
            "Nostr settings could not be applied. Try again.",
            "Не удалось применить настройки Nostr. Повторите попытку.").into());
    };
    let Some(client) = client() else {
        failure(app);
        return;
    };
    app.set_busy(true);
    spawn(app, move || {
        let enabled = !latest.configuration.policy.nostr_off;
        let route = latest.configuration.relay.as_ref().map(|prefs| prefs.to_value());
        let receipt = client.call("host.nostr", json!({ "enabled": enabled, "route_settings": route }), SLOW);
        let configuration = latest.configuration.clone();
        drop(latest);
        (receipt, configuration)
    }, move |app, (receipt, requested)| {
        app.set_busy(false);
        let enabled = !requested.policy.nostr_off;
        let applied = receipt.ok().is_some_and(|transport| {
            let available = transport.get("available").and_then(Value::as_bool);
            available.is_some()
                && transport.get("configured").and_then(Value::as_bool) == Some(enabled && available == Some(true))
                && (!enabled || available == Some(false) || if connection::managed() {
                    relay_preferences_ack(&transport, requested.relay.as_ref())
                } else {
                    nostr_route_ack(&transport, requested.relay.as_ref())
                })
        });
        if !applied {
            failure(app);
            refresh(app);
            return;
        }
        let mut configuration = requested;
        if let Some(previous) = with(|f| f.applied_network.clone()) {
            // This RPC changes only Nostr, even if another window has
            // written newer Tor or chain preferences to disk.
            configuration.policy.tor_off = previous.policy.tor_off;
            configuration.policy.direct = previous.policy.direct;
        }
        publish_network(app, configuration);
        refresh(app);
    });
}

fn retry_nostr(app: &App) {
    let network = with(|f| f.network_settings.clone());
    match network.read() {
        Ok(latest) => apply_nostr(app, latest),
        Err(_) => app.global::<crate::ui::Settings>().set_network_save_failed(true),
    }
}

fn change_network(app: &App, notes: &Notes, change: NetworkChange) {
    if app.get_busy() || app.get_sheet_busy() { return; }
    let settings = app.global::<crate::ui::Settings>();
    let (key, value) = change.field();
    let network = with(|f| f.network_settings.clone());
    let latest = match network.write(key, value) {
        Ok(crate::NetworkWrite::Written(latest)) => latest,
        Ok(crate::NetworkWrite::NeedsSync) => {
            with(|f| f.network_retry = Some(if matches!(change, NetworkChange::Nostr(_)) {
                NetworkRetry::Nostr
            } else {
                NetworkRetry::Apply
            }));
            settings.set_apply_error(SharedString::new());
            settings.set_network_save_failed(true);
            return;
        }
        Err(_) => {
            with(|f| f.network_retry = Some(NetworkRetry::Save(change)));
            settings.set_apply_error(SharedString::new());
            settings.set_network_save_failed(true);
            return;
        }
    };
    settings.set_network_save_failed(false);
    if matches!(change, NetworkChange::Nostr(_)) {
        apply_nostr(app, latest);
        return;
    }
    with(|f| f.network_retry = Some(NetworkRetry::Apply));
    let configuration = &latest.configuration;
    let policy = configuration.policy;
    let tor_only = with(|f| f.applied_network.as_ref().is_some_and(|old| {
        old.policy.direct == policy.direct && old.policy.nostr_off == policy.nostr_off && old.relay == configuration.relay
    }));
    if let (NetworkChange::Tor(_), true, true, Some(client)) = (change, tor_only, matches!(app.get_page(), 1 | 4 | 5), client()) {
        app.set_busy(true);
        let notes = notes.clone();
        spawn(app, move || {
            let response = client.call("host.tor", json!({ "off": policy.tor_off }), QUICK);
            (response, latest.configuration)
        }, move |app, result| {
            app.set_busy(false);
            let (response, configuration) = result;
            match response {
                Ok(value) if value.get("off").and_then(Value::as_bool) == Some(policy.tor_off) => {
                    publish_network(app, configuration);
                    refresh(app);
                }
                // 0.4.9A: a host with a chosen route takes Tor changes only
                // through the connection window. Its refusal used to lock the
                // wallet and restart it; now the network window opens instead.
                Err(CallError::Rpc { code: -32602, .. }) => {
                    with(|f| f.network_retry = None);
                    app.global::<crate::ui::Settings>().set_apply_error(tr(
                        "Tor is switched in the Network window: choose a way there or work directly.",
                        "Tor переключается в окне «Сеть»: выберите там способ или работу напрямую.",
                    ).into());
                    app.invoke_open_tor();
                    refresh(app);
                }
                _ => switch_part(app, &notes),
            }
        });
    } else if app.get_page() == 0 {
        respawn_host(app, latest, notes.clone());
    } else {
        // A later save may occur while the old session locks. Read it again
        // after the lock, rather than launching an older saved snapshot.
        drop(latest);
        switch_part(app, notes);
    }
}



/// After a lock: the start that a switched part was waiting for, if any.
fn restart_if_switched(app: &App) -> bool {
    let Some(notes) = with(|f| if std::mem::take(&mut f.restart_after_lock) { f.notes.clone() } else { None }) else {
        return false;
    };
    app.set_login_error(SharedString::new());
    start_latest_network(app, &notes);
    true
}

fn finish_output_rescan(app: &App, answer: Option<&Value>) {
    app.set_search_submitting(false);
    if answer.and_then(|v| v.get("state")).and_then(Value::as_str) == Some("reading") {
        app.set_search_active(true);
        app.set_search_feedback(SharedString::new());
    } else {
        app.set_search_feedback(tr("The wallet service did not confirm the scan request.", "Служба кошелька не подтвердила запрос на поиск.").into());
    }
}

fn save_relay_preferences(dir: &Path, pref: &crate::relay_preferences::RelayPreferences) -> std::io::Result<()> {
    let path = dir.join(crate::relay_preferences::FILE_NAME);
    crate::sync_settings_directory(&crate::replace_settings(&path, &pref.to_value().to_string())?)
}

fn show_active_relay(app: &App, choice: Option<&crate::relay_preferences::RelayPreferences>) {
    let settings = app.global::<crate::ui::Settings>();
    if let Some(direct) = connection::direct() {
        settings.set_chat_proxy("".into());
        settings.set_direct_chat(direct && choice.is_some());
        settings.set_payments_without_tor(direct && choice.is_some());
        return;
    }
    settings.set_chat_proxy(choice.map_or("", |pref| pref.socks_proxy.as_str()).into());
    settings.set_direct_chat(choice.is_some_and(|pref| pref.direct_chat));
    settings.set_payments_without_tor(choice.is_some_and(|pref| pref.payments_without_tor));
}

fn load_relay_editor(app: &App, choice: Option<&crate::relay_preferences::RelayPreferences>) {
    let settings = app.global::<crate::ui::Settings>();
    let defaults = crate::relay_preferences::RelayPreferences::default();
    let pref = choice.unwrap_or(&defaults);
    settings.set_draft_payment_relay(pref.relay.replace('\n', ", ").into());
    settings.set_draft_chat_relay(pref.chat_relay.replace('\n', ", ").into());
    settings.set_draft_chat_proxy(pref.socks_proxy.as_str().into());
    settings.set_draft_direct_chat(pref.direct_chat);
    settings.set_draft_payments_without_tor(pref.payments_without_tor);
    settings.set_relay_error(if choice.is_some() {
        SharedString::new()
    } else {
        tr("Relay settings could not be read. Check the address and save again.",
            "Не удалось прочитать настройки релея. Проверьте адрес и сохраните ещё раз.").into()
    });
}

fn merge_relay_preferences(
    baseline: Option<&crate::relay_preferences::RelayPreferences>,
    current: Option<&crate::relay_preferences::RelayPreferences>,
    draft: crate::relay_preferences::RelayPreferences,
) -> Option<crate::relay_preferences::RelayPreferences> {
    if baseline == current || current == Some(&draft) {
        return Some(draft);
    }
    let (baseline, current) = (baseline?, current?);
    if &draft == baseline {
        return Some(current.clone());
    }
    let mut address_edit = baseline.clone();
    address_edit.relay.clone_from(&draft.relay);
    address_edit.chat_relay.clone_from(&draft.chat_relay);
    // A relay list edit may adopt a newer Tor-only route. An unseen direct
    // route or proxy must be reviewed together with the new destination.
    if draft != address_edit || current.direct_chat || !current.socks_proxy.is_empty()
    {
        return None;
    }
    let merge = |original: &str, saved: &str, edited: String| {
        if original == edited {
            Some(saved.to_owned())
        } else if original == saved || saved == edited {
            Some(edited)
        } else {
            None
        }
    };
    let mut merged = current.clone();
    merged.relay = merge(&baseline.relay, &current.relay, draft.relay)?;
    merged.chat_relay = merge(&baseline.chat_relay, &current.chat_relay, draft.chat_relay)?;
    Some(merged)
}

#[test]
fn address_edits_keep_current_tor_and_never_adopt_an_unseen_non_tor_route() -> std::io::Result<()> {
    use crate::relay_preferences::RelayPreferences;
    let base = RelayPreferences::with_payments(true, "wss://a.example", "", true)?;
    let revoked = RelayPreferences::new(false, "wss://a.example")?;
    let draft = RelayPreferences::with_payments(true, "wss://b.example", "", true)?;
    let expected = RelayPreferences::new(false, "wss://b.example")?;
    assert_eq!(merge_relay_preferences(Some(&base), Some(&revoked), draft.clone()), Some(expected));
    let other_address = RelayPreferences::new(false, "wss://c.example")?;
    assert!(merge_relay_preferences(Some(&base), Some(&other_address), draft.clone()).is_none());
    let proxy = RelayPreferences::with_proxy(false, "wss://a.example", "127.0.0.1:9050")?;
    assert!(merge_relay_preferences(Some(&base), Some(&proxy), draft).is_none());
    assert_eq!(merge_relay_preferences(Some(&base), Some(&revoked), base.clone()), Some(revoked));
    Ok(())
}

#[test]
fn two_windows_can_edit_separate_relay_lists_on_tor() -> std::io::Result<()> {
    use crate::relay_preferences::RelayPreferences;
    let original = RelayPreferences::with_lists(false, "wss://pay.example", "wss://chat.example", "", false)?;
    let first = RelayPreferences::with_lists(false, "wss://pay2.example", &original.chat_relay, "", false)?;
    let second = RelayPreferences::with_lists(false, &original.relay, "wss://chat2.example", "", false)?;
    let merged = RelayPreferences::with_lists(false, &first.relay, &second.chat_relay, "", false)?;
    assert_eq!(merge_relay_preferences(Some(&original), Some(&first), second), Some(merged));
    let conflicting = RelayPreferences::with_lists(false, "wss://pay3.example", &original.chat_relay, "", false)?;
    assert_eq!(merge_relay_preferences(Some(&original), Some(&first), conflicting), None);
    Ok(())
}

fn wire_relay_route(app: &App) {
    use crate::relay_preferences::RelayPreferences;
    let settings = app.global::<crate::ui::Settings>();
    let Some(dir) = own_dir() else { return };
    let weak = app.as_weak();
    let editor_dir = dir.clone();
    settings.on_load_relay_route(move || {
        let Some(app) = weak.upgrade() else { return SharedString::new() };
        // Opening an editor takes a read-only baseline from the atomically
        // replaced file. Save compares that baseline while holding ui.lock.
        let relay = RelayPreferences::load(&editor_dir).ok();
        load_relay_editor(&app, relay.as_ref());
        relay.as_ref().map_or(Value::Null, RelayPreferences::to_value).to_string().into()
    });
    let weak = app.as_weak();
    settings.on_save_relay_route(move |base, chat_relay, payment_relay, direct_chat, use_proxy, proxy, payments| {
        let Some(app) = weak.upgrade() else { return false };
        let settings = app.global::<crate::ui::Settings>();
        if app.get_busy() || matches!(with(|f| f.network_retry), Some(NetworkRetry::Save(_))) {
            settings.set_relay_error(tr("Wait for the current operation to finish.", "Дождитесь завершения текущей операции.").into());
            return false;
        }
        let base = serde_json::from_str::<Value>(base.as_str()).ok();
        let baseline = match base {
            Some(Value::Null) => None,
            Some(value) => match RelayPreferences::from_value(&value) {
                Ok(pref) => Some(pref),
                Err(_) => return false,
            },
            None => return false,
        };
        let endpoint = proxy.trim();
        let preference = if use_proxy && endpoint.is_empty() {
            None
        } else {
            RelayPreferences::with_lists(direct_chat, payment_relay.trim(), chat_relay.trim(), if use_proxy { endpoint } else { "" }, payments).ok()
        };
        let Some(draft) = preference else {
            settings.set_relay_error(tr("Check the relay list and proxy address (IP:port).", "Проверьте список релеев и адрес прокси (IP:порт).").into());
            return false;
        };
        let network = with(|f| f.network_settings.clone());
        let Ok(mut latest) = network.read() else {
            settings.set_relay_error(tr("This choice could not be saved.", "Не удалось сохранить выбор.").into());
            return false;
        };
        let current = latest.configuration.relay.as_ref();
        let Some(pref) = merge_relay_preferences(baseline.as_ref(), current, draft) else {
            settings.set_relay_error(tr(
                "Nostr settings changed in another window. Reopen the editor and try again.",
                "Настройки Nostr изменились в другом окне. Откройте редактор заново.").into());
            return false;
        };
        if current != Some(&pref) && save_relay_preferences(&dir, &pref).is_err() {
            settings.set_relay_error(tr("This choice could not be saved.", "Не удалось сохранить выбор.").into());
            return false;
        }
        latest.configuration.relay = Some(pref);
        if with(|f| f.applied_network.as_ref() != Some(&latest.configuration) || matches!(f.network_retry, Some(NetworkRetry::Nostr))) {
            apply_nostr(&app, latest);
        }
        true
    });
}

#[test]
fn a_contact_request_opts_into_automatic_finalization_only_for_this_send() {
    assert_eq!(contact_send_params(42, "contact", false), json!({"amount":"42","deliver_to":"contact"}));
    assert_eq!(contact_send_params(42, "contact", true), json!({"amount":"42","deliver_to":"contact","auto_finalize":true}));
    assert!(contact_send_params(43, "contact", false).get("auto_finalize").is_none());
}

#[test]
fn relay_consent_and_revocation_survive_reopening() -> crate::checked::TestResult {
    use crate::checked::Checked;
    use crate::relay_preferences::{RelayPreferences, FILE_NAME};
    let folder = tempfile::tempdir().checked()?;
    let path = folder.path();
    assert_eq!(RelayPreferences::load(path).checked()?, RelayPreferences::default());
    for approved in [
        RelayPreferences::new(true, "wss://relay.example/chat").checked()?,
        RelayPreferences::with_payments(true, "wss://relay.example/chat", "", true).checked()?,
        RelayPreferences::with_payments(false, "", "127.0.0.1:1080", true).checked()?,
        RelayPreferences::with_proxy(false, "wss://one.example,wss://two.example", "127.0.0.1:1080").checked()?,
    ] {
        save_relay_preferences(path, &approved).checked()?;
        assert_eq!(RelayPreferences::load(path).checked()?, approved);
    }
    save_relay_preferences(path, &RelayPreferences::default()).checked()?;
    assert_eq!(RelayPreferences::load(path).checked()?, RelayPreferences::default());
    std::fs::write(path.join(FILE_NAME), br#"{"direct_chat":"true","relay":""}"#).checked()?;
    assert!(RelayPreferences::load(path).is_err());
    Ok(())
}

/// 0.4.9C: the wallets on this device, for the list at the page of the password.
fn show_wallets(app: &App) {
    let Some(first) = crate::wallets::first() else { return };
    let current = with(|f| f.profile.clone());
    let here = |number: u32| crate::wallets::folder(&first, number) == current;
    let rows: Vec<crate::ui::WalletSlot> = crate::wallets::list(&first).iter().map(|slot| crate::ui::WalletSlot {
        number: i32::try_from(slot.number).unwrap_or(0),
        testnet: slot.network.as_deref() == Some("test"),
        unavailable: slot.network.is_none(),
        current: here(slot.number),
    }).collect();
    let wallets = app.global::<crate::ui::Wallets>();
    let number = (1..=crate::wallets::MOST).find(|number| here(*number)).unwrap_or(1);
    wallets.set_current(i32::try_from(number).unwrap_or(1));
    // the network of a wallet that exists was chosen when it was made
    if app.get_page() == 0 {
        if let Some(slot) = rows.iter().find(|slot| slot.current && !slot.unavailable) {
            app.set_testnet(slot.testnet);
        }
    }
    wallets.set_list(model(rows));
    wallets.set_can_add(crate::wallets::free(&first).is_some_and(|free| !here(free)));
    wallets.set_available(true);
}

/// Open another wallet: the wallet process is started again on its folder,
/// as it is for another network choice. Only from the page of the password,
/// where no wallet is open. If the other cannot be started, the choice goes
/// back to the wallet that was there.
fn open_wallet(app: &App, number: u32, notes: &Notes) {
    open_wallet_with(app, number, notes, Zeroizing::new(String::new()));
}

/// 0.5.2B-ref: `password` is the one typed over the feed for the chosen wallet;
/// when the wallet's process is up it is entered at once, so the owner is not
/// left on the page of the password. Empty: the page asks, as before. It is
/// used for this opening only and dropped on every other way out.
fn open_wallet_with(app: &App, number: u32, notes: &Notes, password: Zeroizing<String>) {
    if app.get_page() != 0 || app.get_busy() {
        return;
    }
    let Some(first) = crate::wallets::first() else { return };
    let Some(profile) = crate::wallets::folder(&first, number) else { return };
    if with(|f| f.profile.as_deref() == Some(profile.as_path())) {
        return;
    }
    let wallets = app.global::<crate::ui::Wallets>();
    let before = u32::try_from(wallets.get_current()).unwrap_or(1);
    let settings = with(|f| f.network_settings.clone());
    let Ok(latest) = settings.read() else { return wallets.set_failed(true) };
    if crate::wallets::choose(&first, number).is_err() {
        return wallets.set_failed(true);
    }
    wallets.set_failed(false);
    let previous = with(|f| {
        let previous = (f.base_args.clone(), f.profile.clone());
        crate::wallets::point(&mut f.base_args, &profile);
        f.profile = Some(profile.clone());
        previous
    });
    let launch = HostLaunch::prepare(app, latest.configuration.policy, notes.clone());
    app.set_busy(true);
    spawn(app, move || {
        let (host, connection) = launch.start(&latest.configuration)?;
        let status = host.client().call("host.status", json!({}), QUICK).map_err(|e| e.to_string())?;
        Ok::<_, String>((host, connection, status, latest.configuration))
    }, move |app, restarted| {
        app.set_busy(false);
        let wallets = app.global::<crate::ui::Wallets>();
        match restarted {
            Ok((host, connection, status, configuration)) => {
                install_host(host);
                if let Some(connection) = connection { connection::update(app, connection); }
                publish_network(app, configuration);
                let none = status.get("profile").and_then(Value::as_str) == Some("none");
                app.set_has_profile(!none);
                app.set_storage_shared(status.get("profile_storage_shared").and_then(Value::as_bool).unwrap_or(false));
                app.set_short_password(status.get("short_password").and_then(Value::as_bool).unwrap_or(false));
                app.set_login_error(SharedString::new());
                if !none {
                    app.set_login_note(SharedString::new());
                } else if cfg!(target_os = "android") {
                    note(app, "There is no wallet on this phone yet.", "На этом телефоне кошелька ещё нет.");
                } else {
                    note(app, "There is no wallet on this computer yet.", "На этом компьютере кошелька ещё нет.");
                }
                wallets.set_open(false);
                show_wallets(app);
                if !none && !password.is_empty() {
                    app.invoke_enter(password.as_str().into());
                }
            }
            Err(_) => {
                with(|f| {
                    f.base_args = previous.0;
                    f.profile = previous.1;
                });
                let _ = crate::wallets::choose(&first, before);
                wallets.set_failed(true);
                show_wallets(app);
            }
        }
    });
}

fn wire_wallets(app: &App, notes: Notes) {
    let wallets = app.global::<crate::ui::Wallets>();
    let weak = app.as_weak();
    wallets.on_refresh(move || { if let Some(app) = weak.upgrade() { show_wallets(&app); } });
    let weak = app.as_weak();
    let pick_notes = notes.clone();
    wallets.on_pick(move |number| {
        if let (Some(app), Ok(number)) = (weak.upgrade(), u32::try_from(number)) { open_wallet(&app, number, &pick_notes); }
    });
    let weak = app.as_weak();
    wallets.on_add(move || {
        let Some(app) = weak.upgrade() else { return };
        if let Some(free) = crate::wallets::first().and_then(|first| crate::wallets::free(&first)) { open_wallet(&app, free, &notes); }
    });
    show_wallets(app);
}

fn wire_options(app: &App, notes: Notes) {
    checkpoint::wire(app);
    previous_chain::wire(app);
    wire_relay_route(app);
    let weak = app.as_weak();
    let retry_notes = notes.clone();
    app.global::<crate::ui::Settings>().on_retry_save(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_busy() || app.get_sheet_busy() { return; }
        match with(|f| f.network_retry) {
            Some(NetworkRetry::Save(change)) => change_network(&app, &retry_notes, change),
            Some(NetworkRetry::Apply) => switch_part(&app, &retry_notes),
            Some(NetworkRetry::Nostr) => retry_nostr(&app),
            None => { app.global::<crate::ui::Settings>().invoke_save(); }
        }
    });
    let weak = app.as_weak();
    app.on_rescan_outputs(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 1 || app.get_busy() || app.get_search_active() ||
            app.get_search_submitting() || app.get_bootstrap_submitting() || app.get_checkpoint_file_action() != 0 { return; }
        let Some(client) = client() else {
            finish_output_rescan(&app, None);
            return;
        };
        app.set_search_submitting(true);
        app.set_search_feedback(SharedString::new());
        spawn(&app, move || client.call("paycore.search.start", json!({}), QUICK), |app, out| {
            finish_output_rescan(app, out.ok().as_ref());
        });
    });
    // O66: the wallet's processes anew: the same road a switched part takes
    let weak = app.as_weak();
    app.on_restart_wallet(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_busy() {
            return;
        }
        with(|f| f.restart_after_lock = true);
        app.invoke_leave();
    });
    let weak = app.as_weak();
    let for_tor = notes.clone();
    app.on_switch_tor(move |on| {
        let Some(app) = weak.upgrade() else { return };
        if connection::managed() {
            if on { connection::back_to_tor(&app); } else { connection::request_direct(&app); }
        } else {
            change_network(&app, &for_tor, NetworkChange::Tor(on));
        }
    });
    let weak = app.as_weak();
    let for_nostr = notes.clone();
    app.on_switch_nostr(move |on| {
        let Some(app) = weak.upgrade() else { return };
        change_network(&app, &for_nostr, NetworkChange::Nostr(on));
    });
    let weak = app.as_weak();
    app.on_direct_changed(move |on| {
        let Some(app) = weak.upgrade() else { return };
        if connection::managed() {
            if on { connection::request_direct(&app); } else { connection::back_to_tor(&app); }
        } else {
            change_network(&app, &notes, NetworkChange::Direct(on));
        }
    });
    let weak = app.as_weak();
    app.on_make_point(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_point_busy() || !app.get_own_point_source() {
            return;
        }
        let Some(client) = client() else { return };
        app.set_point_busy(true);
        app.set_point_note(SharedString::new());
        spawn(&app, move || client.call("host.make_own_point", json!({}), QUICK), |app, out| {
            app.set_point_busy(false);
            let kept = match out {
                Ok(answer) => saved_point_height(&answer).ok_or_else(|| {
                    tr("Could not confirm that the wallet saved its starting point. Check Details and try again.",
                        "Сохранение своей точки не подтверждено. Проверьте «Подробнее» и повторите.").to_string()
                }),
                Err(err) => Err(say(&err)),
            };
            app.set_point_good(kept.is_ok());
            match kept {
                Ok(height) => {
                    own_notes(app);
                    let block = crate::sync::spaced(height);
                    app.set_point_note(point_made_words(&block).into());
                    // kept for the offer under "Waiting for you" and for another language
                    with(|f| f.point_made = Some(block));
                    refresh(app);
                }
                Err(why) => app.set_point_note(why.into()),
            }
        });
    });
    let weak = app.as_weak();
    app.on_open_own(move || {
        let Some(app) = weak.upgrade() else { return };
        let dir = own_dir();
        let read = |name: &str| dir.as_ref().and_then(|d| std::fs::read_to_string(d.join(name)).ok()).unwrap_or_default();
        app.set_own_nodes_text(read(OWN_NODES).into());
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        app.set_sheet(9);
    });
    let weak = app.as_weak();
    app.on_save_own(move |nodes| {
        let Some(app) = weak.upgrade() else { return };
        let Some(dir) = own_dir() else {
            return app.set_sheet_error(tr("No profile folder", "Нет папки профиля").into());
        };
        let nodes = match check_nodes(&nodes) {
            Ok(n) => n,
            Err(e) => return app.set_sheet_error(e.into()),
        };
        let _ = std::fs::create_dir_all(&dir);
        {
            let at = dir.join(OWN_NODES);
            let body = &nodes;
            let done = if body.is_empty() {
                if at.exists() { std::fs::remove_file(&at) } else { Ok(()) }
            } else {
                std::fs::write(&at, body)
            };
            if done.is_err() {
                return app.set_sheet_error(tr("The file could not be written", "Файл не записался").into());
            }
        }
        if sync_own_files().is_err() {
            return app.set_sheet_error(tr("Chain options could not be applied", "Не удалось применить настройки цепи").into());
        }
        crate::fill_common(&app);
        own_notes(&app);
        app.set_sheet_error(SharedString::new());
        app.set_security_note(tr("Saved. It takes effect at the next unlock.", "Сохранено. Начнёт действовать при следующем входе.").into());
    });
}

// ----- creating and restoring

/// Three different word numbers (1–24) to ask back. Not a secret: it only
/// makes the user look at the paper.
fn three_of(count: usize) -> [usize; 3] {
    use std::hash::{BuildHasher, Hasher};
    let mut picked: Vec<usize> = Vec::with_capacity(3);
    let state = std::collections::hash_map::RandomState::new();
    let mut salt = 0u64;
    while picked.len() < 3 && count >= 3 {
        let mut h = state.build_hasher();
        h.write_u64(salt);
        salt = salt.wrapping_add(1);
        let n = usize::try_from(h.finish().checked_rem(u64::try_from(count).unwrap_or(24)).unwrap_or(0)).unwrap_or(0).saturating_add(1);
        if !picked.contains(&n) {
            picked.push(n);
        }
    }
    picked.sort_unstable();
    [picked.first().copied().unwrap_or(1), picked.get(1).copied().unwrap_or(2), picked.get(2).copied().unwrap_or(3)]
}

fn password_problem(first: &str, second: &str, allow_short: bool) -> Option<&'static str> {
    if first != second {
        return Some(tr("The passwords differ", "Пароли не совпали"));
    }
    if first.is_empty() {
        return Some(tr("Enter a password", "Введите пароль"));
    }
    if first.len() > 1024 {
        return Some(tr("The password is too long", "Пароль слишком длинный"));
    }
    if !allow_short && first.chars().count() < 12 {
        return Some(new_password_minimum());
    }
    None
}

fn new_password_minimum() -> &'static str {
    tr("Use at least twelve characters for the new password.", "Для нового пароля нужно не меньше двенадцати символов.")
}

fn wipe_words(app: &App) {
    app.set_words(model(Vec::new()));
    app.set_words_line(SharedString::new());
    with(|f| {
        f.phrase.zeroize();
        f.backup_password.zeroize();
        f.ask = [0; 3];
    });
}

fn take_mnemonic(mut answer: Value) -> Zeroizing<String> {
    match answer.get_mut("mnemonic").map(Value::take) {
        Some(Value::String(words)) => Zeroizing::new(words),
        _ => Zeroizing::new(String::new()),
    }
}

fn show_backup(app: &App, words: Zeroizing<String>, password: Zeroizing<String>) {
    let shown: Vec<SharedString> = words.split_whitespace().map(SharedString::from).collect();
    if !crate::words::whole(shown.len()) {
        let error = tr("The wallet sent no words", "Кошелёк не прислал слова").into();
        if app.get_page() == 0 {
            app.set_login_error(error);
        } else {
            app.set_flow_error(error);
        }
        return;
    }
    let ask = three_of(shown.len());
    // 0.5.2B-ref: "Copy the words" on the page of a new wallet too
    app.set_words_line(shown.iter().map(|w| w.as_str()).collect::<Vec<_>>().join(" ").into());
    app.set_words(model(shown));
    app.set_ask(model(ask.iter().map(|n| i32::try_from(*n).unwrap_or(1)).collect()));
    with(|f| {
        f.phrase = words;
        f.backup_password = password;
        f.ask = ask;
    });
    app.set_flow_error(SharedString::new());
    app.set_has_profile(true);
    // 0.5.2: a wallet whose words were just shown opens with its first steps
    app.global::<crate::ui::Settings>().set_first_steps_due(true);
    app.set_create_step(1);
    app.set_page(2);
}

enum LoginOutcome {
    Unlocked(Option<connection::HostStatus>),
    ChainOptionsBlocked,
    ShowBackup(Zeroizing<String>, Zeroizing<String>),
}

fn login_on_client(client: &Client, retry_lock: bool, backup_only: bool, password: Zeroizing<String>, notes: &Notes) -> Result<LoginOutcome, CallError> {
    let resume = || client.call_secret("host.profile.resume_backup", json!({}), "password", &password, SLOW);
    if backup_only {
        let result = enter_after_lock(retry_lock,
            || client.call("host.lock", json!({}), SLOW).map(|_| ()), resume);
        return match result {
            Ok(answer) => Ok(LoginOutcome::ShowBackup(take_mnemonic(answer), password)),
            Err(CallError::Rpc { name, .. }) if name == "backup_not_pending" => Ok(LoginOutcome::ChainOptionsBlocked),
            Err(e) => Err(e),
        };
    }
    let opened = enter_after_lock(retry_lock,
        || client.call("host.lock", json!({}), SLOW).map(|_| ()),
        || {
            // Notes left in the reader by the previous opening cannot start a new check.
            if let Ok(mut queued) = notes.lock() {
                for note in queued.iter_mut() {
                    note.in_opening = false;
                }
            }
            client.call_secret("host.unlock", json!(null), "password", &password, SLOW)
        });
    match opened {
        Ok(answer) => { remember_word_count(&answer); Ok(LoginOutcome::Unlocked(client.call("host.status", json!({}), QUICK).ok()
            .and_then(|receipt| receipt.get("connection").and_then(connection::HostStatus::read)))) }
        Err(CallError::Rpc { name, .. }) if name == "backup_pending" => resume()
            .map(|answer| LoginOutcome::ShowBackup(take_mnemonic(answer), password)),
        Err(e) => Err(e),
    }
}

fn wire_create(app: &App) {
    let weak = app.as_weak();
    app.on_go_create(move || {
        if let Some(app) = weak.upgrade() {
            app.set_flow_error(SharedString::new());
            app.set_create_step(0);
            app.set_page(2);
        }
    });
    let weak = app.as_weak();
    app.on_go_restore(move || {
        if let Some(app) = weak.upgrade() {
            app.set_flow_error(SharedString::new());
            app.set_page(3);
        }
    });
    let weak = app.as_weak();
    app.on_back_to_login(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_busy() { return; }
        if app.get_page() == 2 && app.get_create_step() == 2 {
            // «Показать слова ещё раз»
            app.set_create_step(1);
            return;
        }
        wipe_words(&app);
        app.set_page(0);
    });

    let weak = app.as_weak();
    app.on_make(move |first, second, allow_short| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 2 || app.get_create_step() != 0 || app.get_busy() {
            return;
        }
        let first = Zeroizing::new(first.to_string());
        let mut second = second.to_string();
        let problem = password_problem(&first, &second, allow_short);
        second.zeroize();
        if let Some(problem) = problem {
            app.set_flow_error(problem.into());
            return;
        }
        let Some(client) = client() else { return };
        let network = if app.get_testnet() { "test" } else { "main" };
        // 0.5.2: 12, 18 or 24 words
        let words = match app.get_new_word_count() { count @ (12 | 18 | 24) => count, _ => 24 };
        app.set_busy(true);
        spawn(
            &app,
            move || {
                client.call_secret(
                    "host.profile.create",
                    json!({ "network": network, "allow_short_password": allow_short, "require_backup_confirmation": true, "word_count": words }),
                    "password",
                    &first,
                    SLOW,
                ).map(|answer| (take_mnemonic(answer), first))
            },
            move |app, out| {
                app.set_busy(false);
                match out {
                    Ok((words, password)) => show_backup(app, words, password),
                    Err(e) => app.set_flow_error(say(&e).into()),
                }
            },
        );
    });

    let weak = app.as_weak();
    app.on_check(move |a, b, c| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 2 || app.get_busy() { return; }
        if app.get_create_step() == 1 {
            app.set_flow_error(SharedString::new());
            // the words leave the window with their page
            app.set_words_line(SharedString::new());
            app.set_create_step(2);
            return;
        }
        if app.get_create_step() != 2 { return; }
        let typed = [a.trim(), b.trim(), c.trim()];
        let wrong = with(|f| {
            let words: Vec<&str> = f.phrase.split_whitespace().collect();
            f.ask.iter().zip(typed).find(|(n, typed)| {
                !words.get(n.saturating_sub(1)).is_some_and(|word| word.eq_ignore_ascii_case(typed))
            }).map(|(n, _)| *n)
        });
        match wrong {
            Some(n) => app.set_flow_error(fill(tr("Word No. {} does not match. Check your copy or look at the words again.", "Слово № {} не совпало. Сверьтесь с записью или посмотрите слова ещё раз."), &[&n.to_string()]).into()),
            None => {
                let Some(client) = client() else { return };
                let (password, numbered) = with(|f| {
                    let [first, second, third] = f.ask;
                    let [a, b, c] = typed;
                    (f.backup_password.clone(), Zeroizing::new(format!("{first} {a} {second} {b} {third} {c}")))
                });
                app.set_busy(true);
                spawn(&app, move || client.call_secrets(
                    "host.profile.complete_backup", json!({}),
                    &[("password", &password), ("words", &numbered)], SLOW,
                ), |app, result| {
                    app.set_busy(false);
                    match result {
                        Ok(_) => {
                            wipe_words(app);
                            app.set_flow_error(SharedString::new());
                            app.set_login_error(SharedString::new());
                            note(app, "Wallet created. Unlock it with the password.", "Кошелёк создан. Войдите паролем.");
                            // 0.5.2B-ref: the new wallet shows the first window when it is opened
                            app.global::<crate::ui::Welcome>().set_armed(true);
                            app.set_page(0);
                        }
                        Err(e) => app.set_flow_error(say(&e).into()),
                    }
                });
            }
        }
    });

    let weak = app.as_weak();
    app.on_restore(move |words, first, second, allow_short| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 3 || app.get_busy() {
            return;
        }
        let mut words = Zeroizing::new(words.split_whitespace().collect::<Vec<_>>().join(" "));
        let mut first = first.to_string();
        let mut second = second.to_string();
        let problem = password_problem(&first, &second, allow_short);
        second.zeroize();
        let count = words.split_whitespace().count();
        let problem = problem.or(if crate::words::whole(count) { None } else { Some(tr("12, 18 or 24 words separated by spaces are needed", "Нужно 12, 18 или 24 слова через пробел")) });
        if let Some(problem) = problem {
            first.zeroize();
            words.zeroize();
            app.set_flow_error(problem.into());
            return;
        }
        let Some(client) = client() else { return };
        let network = if app.get_testnet() { "test" } else { "main" };
        app.set_busy(true);
        spawn(
            &app,
            move || {
                let done = client.call_secrets(
                    "host.profile.restore",
                    json!({ "network": network, "allow_short_password": allow_short }),
                    &[("password", &first), ("mnemonic", &words)],
                    SLOW,
                );
                first.zeroize();
                words.zeroize();
                done
            },
            move |app, out| {
                app.set_busy(false);
                match out {
                    Ok(_) => {
                        app.set_has_profile(true);
                        app.set_login_error(SharedString::new());
                        note(app, "Wallet restored. Unlock it with the password — it then finds its money in the chain.", "Кошелёк восстановлен. Войдите паролем — после входа он найдёт свои деньги в цепи.");
                        // 0.5.2B-ref: the restored wallet shows the first window when it is opened
                        app.global::<crate::ui::Welcome>().set_armed(true);
                        app.set_page(0);
                    }
                    Err(e) => app.set_flow_error(say(&e).into()),
                }
            },
        );
    });
}

/// The name of the local socket the Android service listens on.
#[cfg(target_os = "android")]
pub const SERVICE_SOCKET: &str = "org.grinsight.fly.core";

/// The wallet process: on Android the one the app's service keeps (the
/// window only connects; the service may still be starting it), elsewhere
/// a child of this window.
fn open_host(program: &Path, args: &[String], notes: Notes) -> Result<Host, String> {
    #[cfg(target_os = "android")]
    {
        let _ = (program, args);
        let mut last = String::new();
        for _ in 0..75 {
            let queue = notes.clone();
            let on_note: Box<dyn Fn(Value) + Send> = Box::new(move |note| {
                if let Ok(mut q) = queue.lock() {
                    if q.len() < MAX_NOTES {
                        q.push_back(note.into());
                    }
                }
            });
            match Host::connect_service(SERVICE_SOCKET, on_note) {
                Ok(host) => return Ok(host),
                Err(e) => last = e.to_string(),
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Err(last)
    }
    #[cfg(not(target_os = "android"))]
    spawn_host(program, args, notes)
}

/// The arguments of the wallet process with the file of Tor bridges
/// named: next to the profile folder, whether it is there yet or not.
pub(crate) fn with_tor_bridges(args: &[String]) -> Vec<String> {
    let mut all = args.to_vec();
    if all.iter().any(|a| a == "--tor-bridges") {
        return all;
    }
    let profile = all.iter().position(|a| a == "--profile").and_then(|i| all.get(i.saturating_add(1))).map(std::path::PathBuf::from);
    if let Some(file) = profile.as_deref().and_then(crate::tor::file) {
        all.push("--tor-bridges".into());
        all.push(file.to_string_lossy().into_owned());
    }
    all
}

/// Whether the program for Tor bridges stands where the processes that use
/// Tor look for it: next to their own programs.
fn tor_program_present(args: &[String]) -> bool {
    let name = if cfg!(target_os = "android") {
        "liblyrebird.so".to_string()
    } else {
        format!("lyrebird{}", std::env::consts::EXE_SUFFIX)
    };
    ["--onion", "--transport", "--chain"].iter().any(|flag| {
        let program = args.iter().position(|a| a == flag).and_then(|i| args.get(i.saturating_add(1)));
        program.and_then(|p| Path::new(p).parent().map(|dir| dir.join(&name))).is_some_and(|p| p.is_file())
    })
}

/// Whether the wallet process takes small outputs along with payments
/// now, as it says itself (K196). For the scenario.
pub(crate) fn gather_at_host() -> Option<bool> {
    client()?.call("paycore.history", json!({"paged":true}), QUICK).ok()?.get("gather")?.as_bool()
}

fn tor_file() -> Option<std::path::PathBuf> {
    with(|f| f.profile.as_deref().and_then(crate::tor::file))
}

/// The words for how Tor is reached, on the login screen.
pub(crate) fn tor_way(app: &App) {
    use crate::tor::Mode;
    let (mode, own) = connection::bridge_editor_choice();
    let words = match mode {
        Mode::Direct if connection::managed() => tr("Tor without bridges", "Tor без мостов").to_string(),
        Mode::Direct => tr("Directly · bridges are for where Tor is blocked", "Напрямую · мосты нужны там, где Tor блокируют").to_string(),
        Mode::Obfs4 => {
            let count = connection::selected_tor().map_or_else(|| crate::tor::built_in("obfs4").len(),
                |(_, recipe)| crate::tor::bridge_lines(&recipe).count());
            fill(tr("Through {} built-in obfs4 bridges", "Через встроенные мосты obfs4: {}"), &[&count.to_string()])
        }
        // 0.4.9A: Snowflake is slow, and the owner is told before waiting for it
        Mode::Snowflake => tr("Through Snowflake · slower: Nostr can take up to 5 min", "Через Snowflake · медленнее: Nostr до 5 мин").to_string(),
        Mode::Own => fill(tr("Through your own bridges: {}", "Через свои мосты: {}"), &[&own.lines().count().to_string()]),
        Mode::WebTunnel => "WebTunnel".to_string(),
    };
    app.set_tor_way(words.into());
}

fn own_error_words(e: crate::tor::OwnError) -> String {
    use crate::tor::OwnError;
    match e {
        OwnError::Empty => tr("No bridge lines: paste at least one", "Нет строк мостов: вставьте хотя бы одну").to_string(),
        OwnError::TooMany => fill(tr("Too many bridges: {} at most", "Слишком много мостов: не больше {}"), &[&crate::tor::MAX_LINES.to_string()]),
        OwnError::ListTooLong => tr("The bridge list is too long. Use fewer bridges.", "Список слишком длинный. Оставьте меньше мостов.").to_string(),
        OwnError::TooLong(n) => fill(tr("Line {} is too long for a bridge line", "Строка {} слишком длинная для строки моста"), &[&n.to_string()]),
        OwnError::NotABridge(n) => fill(
            tr("Line {} is not a bridge line: it should read like obfs4 203.0.113.7:443 <40 hex digits> cert=…", "Строка {} — не строка моста: она выглядит как obfs4 203.0.113.7:443 <40 шестнадцатеричных знаков> cert=…"),
            &[&n.to_string()],
        ),
        OwnError::NotWebTunnel(n) => fill(
            tr("Line {}: paste a complete WebTunnel bridge with its HTTPS URL.", "Строка {}: вставьте мост WebTunnel целиком, включая HTTPS-адрес."),
            &[&n.to_string()],
        ),
    }
}

fn wire_tor(app: &App) {
    tor_way(app);
    let weak = app.as_weak();
    app.on_open_tor(move || {
        let Some(app) = weak.upgrade() else { return };
        let (mode, own) = connection::bridge_editor_choice();
        app.set_tor_mode(mode.index());
        app.set_tor_own_text(own.into());
        app.set_tor_program(with(|f| f.tor_program));
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        app.set_sheet(12);
    });
    let weak = app.as_weak();
    app.on_save_tor(move |mode, own| {
        let Some(app) = weak.upgrade() else { return };
        app.set_security_note(SharedString::new());
        let (Some(path), Some(mode)) = (tor_file(), crate::tor::Mode::of(mode)) else {
            return app.set_sheet_error(tr("No profile folder", "Нет папки профиля").into());
        };
        if connection::managed() {
            if let Err(error) = crate::tor::file_text(mode, &own) {
                return app.set_sheet_error(own_error_words(error).into());
            }
            if connection::manual_tor(&app, mode, &own) {
                app.set_sheet(0);
                return;
            }
        }
        match crate::tor::save(&path, mode, &own) {
            Err(_) => app.set_sheet_error(tr("The file could not be written", "Файл не записался").into()),
            Ok(Err(e)) => app.set_sheet_error(own_error_words(e).into()),
            Ok(Ok(())) => {
                connection::stop(&app);
                tor_way(&app);
                app.set_sheet_error(SharedString::new());
                app.set_security_note(tr("Saved. It is used from the next unlock.", "Сохранено. Действует со следующего входа.").into());
            }
        }
    });
}

fn spawn_host(program: &Path, args: &[String], notes: Notes) -> Result<Host, String> {
    let args = &with_tor_bridges(args);
    Host::spawn(
        program,
        args,
        Box::new(move |note| {
            if let Ok(mut q) = notes.lock() {
                if q.len() < MAX_NOTES {
                    q.push_back(note.into());
                }
            }
        }),
    )
    .map_err(|e| e.to_string())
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
            if cfg!(target_os = "android") {
                note(app, "There is no wallet on this phone yet.", "На этом телефоне кошелька ещё нет.");
            } else {
                note(app, "There is no wallet on this computer yet.", "На этом компьютере кошелька ещё нет.");
            }
        }
        wire_create(app);
        wire_sheets(app);
        card_ui::wire_import(app);
        storage_access::wire(app);
        wire_more(app);
        glaux::wire(app);
        marketplace::wire(app);
        modules_apart::wire(app);
        other_coins::wire(app);
        wire_options(app, notes.clone());
        wire_wallets(app, notes.clone());
        wire_commands(app);
        own_notes(app);
        wire_tor(app);
        connection::wire(app, status.get("connection").and_then(connection::HostStatus::read));

        let weak = app.as_weak();
        let enter_notes = notes.clone();
        app.on_enter(move |password| {
            let Some(app) = weak.upgrade() else { return };
            if app.get_busy() { return; }
            let started = Instant::now();
            let (settings, retry, applied, retry_lock) = with(|f|
                (f.network_settings.clone(), f.network_retry, f.applied_network.clone(), f.lock_unconfirmed));
            // An unapplied write or a failing settings read blocks the normal
            // unlock. A local backup can still be resumed with its password.
            let latest = settings.read().ok();
            let backup_only = latest.is_none() || matches!(retry, Some(NetworkRetry::Save(_))) || sync_own_files().is_err();
            let previous = client();
            let restart = latest.as_ref().filter(|latest| !backup_only && (applied.as_ref() != Some(&latest.configuration) || previous.is_none()))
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
            spawn(
                &app,
                move || {
                    let restarted = restart.zip(latest.as_ref()).map(|(launch, latest)| {
                        launch.start(&latest.configuration).map(|(host, status)| (host, status, latest.configuration.clone()))
                    }).transpose()?;
                    let client = restarted.as_ref().map(|(host, _, _)| host.client()).or(previous);
                    let opened = match client {
                        Some(client) => login_on_client(&client, retry_lock && restarted.is_none(), backup_only, password, &login_notes),
                        None if backup_only => Ok(LoginOutcome::ChainOptionsBlocked),
                        None => Err(CallError::Gone),
                    };
                    Ok::<_, String>((restarted, opened))
                },
                |app, result| {
                    let cancelled = with(|f| std::mem::take(&mut f.opening_cancelled));
                    let (restarted, opened) = match result {
                        Ok(out) => out,
                        Err(error) => {
                            finish_opening(app);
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
                        finish_opening(app);
                    }
                    match opened {
                        Ok(LoginOutcome::Unlocked(status)) => {
                            with(|f| f.lock_unconfirmed = false);
                            delete_places(app);
                            app.set_login_note(SharedString::new());
                            open_after_refresh(app, status);
                        }
                        Ok(LoginOutcome::ShowBackup(words, password)) => {
                            with(|f| f.lock_unconfirmed = false);
                            app.set_busy(false);
                            show_backup(app, words, password);
                        }
                        Ok(LoginOutcome::ChainOptionsBlocked) => {
                            app.set_busy(false);
                            app.set_login_error(tr("Chain options could not be applied", "Не удалось применить настройки цепи").into());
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
        let opening_timer = Timer::default();
        opening_timer.start(TimerMode::Repeated, Duration::from_millis(250), move || {
            if let Some(app) = opening_weak.upgrade() {
                show_opening_elapsed(&app);
                if app.get_page() != 0 || !app.get_busy() {
                    connection::tick(&app);
                }
                #[cfg(target_os = "android")]
                card_ui::poll_android(&app);
                #[cfg(target_os = "android")]
                if let Some(word) = crate::export_android::take() {
                    let note = match word.as_str() {
                        "saved" => tr("Saved", "Сохранено"),
                        "failed" => tr("The file could not be written", "Файл не удалось записать"),
                        _ => "",
                    };
                    app.global::<crate::ui::Files>().set_export_note(note.into());
                }
            }
        });

        let weak = app.as_weak();
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, REFRESH, move || {
            let Some(app) = weak.upgrade() else { return };
            expire_signed_notice(&app, Instant::now(), &[]);
            #[cfg(target_os = "android")]
            if recover_android_host(&app, &notes) { return; }
            if !matches!(app.get_page(), 1 | 4 | 5) {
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
                marketplace::clear(&app);
                other_coins::clear(&app);
                checkpoint::interrupt_export(&app);
            }
            end_session(weak.upgrade().as_ref());
            with(|f| {
                f.lock_unconfirmed = true;
                f.testnet = None;
                f.phrase.zeroize();
                f.backup_password.zeroize();
                f.send = None;
                f.picked.clear();
                f.receive = None;
                f.invoice = None;
                f.invoice_pending = None;
                f.incoming.clear();
                f.waits.clear();
                f.release = None;
                f.op_to.clear();
                f.chat = None;
            });
            // O70: no conversation stays on the screen behind a locked wallet
            apart::close_all();
            modules_apart::close_all();
            connection::leave();
            if let Some(app) = weak.upgrade() {
                app.set_bootstrap_submitting(false);
                app.set_checkpoint_file_action(0);
                checkpoint::show_status(&app, &checkpoint::Summary::default());
                previous_chain::clear(&app);
                app.set_bootstrap_feedback(SharedString::new());
                app.set_search_submitting(false);
                app.set_search_feedback(SharedString::new());
                // O74: words copied and still on the clipboard do not outlive the lock; O73: nor an open "?"
                app.invoke_clear_copied_words();
                app.set_words_line(SharedString::new());
                app.global::<crate::ui::Help>().set_open(false);
                app.set_spend_kept(false);
                app.set_apart_note(SharedString::new());
                app.set_chat_busy(false);
                app.set_chat_key(SharedString::new());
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
                    if !restart_if_switched(&app) {
                        app.set_login_error(unavailable.into());
                    }
                    app.global::<crate::ui::ReleaseNews>().invoke_update_lock_result(false);
                    return;
                };
                app.set_busy(true);
                app.global::<crate::ui::Session>().set_locking(true);
                spawn(&app, move || client.call("host.lock", json!({}), SLOW), move |app, receipt| {
                    app.set_busy(false);
                    app.global::<crate::ui::Session>().set_locking(false);
                    // a process started anew holds no open wallet: that is a lock too
                    if restart_if_switched(app) {
                        app.global::<crate::ui::ReleaseNews>().invoke_update_lock_result(false);
                        return;
                    }
                    if receipt.is_ok() {
                        with(|f| f.lock_unconfirmed = false);
                        switch_after_lock(app);
                    } else {
                        with(|f| { f.switch_to = None; f.switch_password = Zeroizing::new(String::new()); });
                        app.set_login_error(unavailable.into());
                    }
                    app.global::<crate::ui::ReleaseNews>().invoke_update_lock_result(receipt.is_ok());
                });
            }
        });
        app.global::<crate::ui::ReleaseNews>().set_update_host_ready(true);
        if unlocked {
            // Android's service may have kept the wallet open after its window closed.
            if confirmed {
                open_after_refresh(app, status.get("connection").and_then(connection::HostStatus::read));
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
    apply(app, gather(&client, with(|f| f.chat.clone()), with(|f| f.testnet), false));
    Ok(host)
}

#[cfg(test)]
mod password_tests {
    use super::password_problem;

    #[test]
    fn a_new_password_has_at_least_twelve_characters_and_at_most_1024_bytes() {
        assert_eq!(password_problem("1", "1", false), Some(super::new_password_minimum()));
        assert_eq!(password_problem(&"я".repeat(11), &"я".repeat(11), false), Some(super::new_password_minimum()));
        assert_eq!(password_problem(&"я".repeat(12), &"я".repeat(12), false), None);
        assert_eq!(password_problem(&"x".repeat(1024), &"x".repeat(1024), false), None);
        assert_eq!(password_problem("", "", false), Some("Enter a password"));
        assert_eq!(password_problem("a", "b", false), Some("The passwords differ"));
        assert_eq!(password_problem(&"x".repeat(1025), &"x".repeat(1025), false), Some("The password is too long"));
    }

    #[test]
    fn short_password_approval_skips_only_the_minimum_character_count() {
        assert_eq!(password_problem("1", "1", true), None);
        assert_eq!(password_problem("", "", true), Some("Enter a password"));
        assert_eq!(password_problem("a", "b", true), Some("The passwords differ"));
        let long = "я".repeat(513);
        assert_eq!(password_problem(&long, &long, true), Some("The password is too long"));
    }
}

#[cfg(test)]
mod option_tests {
    use super::*;
    use std::fs;
    #[test]
    fn the_ui_accepts_only_a_saved_point_receipt() {
        assert_eq!(saved_point_height(&json!({"saved":true,"height":4_115_520})), Some(4_115_520));
        for invalid in [json!({"point":{"height":4_115_520}}), json!({"saved":false,"height":4_115_520}),
            json!({"saved":true}), json!({"saved":true,"height":"4115520"})] {
            assert!(saved_point_height(&invalid).is_none());
        }
    }

    /// Each reason the chain program gives for making no point is told
    /// apart, in the window's own words, and each says nothing changed.
    #[test]
    fn why_no_point_was_made_is_said_plainly() {
        let said = [
            "a starting point is made only when the tip is confirmed by public nodes; it is not yet",
            "a starting point is not made while what is confirmed is provisional: nobody vouches",
            "no new starting point can be made yet: it would be at block 20",
            "the chain process is busy; ask again in a moment",
            "something never heard before",
        ]
        .map(no_point);
        let mut different: Vec<&str> = said.to_vec();
        different.sort_unstable();
        different.dedup();
        assert_eq!(different.len(), said.len());
        assert_eq!(no_point("the chain process did not answer"), said[3]);
        assert_eq!(no_point("the chain process is not running now"), said[3]);
        for line in said {
            assert!(line.ends_with(tr("Nothing was changed.", "Ничего не изменено.")), "{line}");
            assert!(!line.contains("provisional") && !line.contains("chain process"), "{line}");
        }
    }

    #[test]
    fn node_options_ignore_invalid_legacy_points_and_preserve_old_files() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("fly-migration-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let profile = dir.join("profile");
        let id = "0123456789abcdef0123456789abcdef";
        fs::create_dir(&profile)?;
        fs::create_dir(profile.join(format!("wallet-{id}")))?;
        let source = dir.join("own-point.json");
        fs::create_dir(&source)?;
        fs::write(dir.join(OWN_NODES), b"configured nodes")?;
        let chain = profile.join(format!("chain-{id}"));
        sync_own_at(&profile)?;
        assert_eq!(fs::read(chain.join(OWN_NODES))?, b"configured nodes");
        assert!(!chain.join("own-point.json").exists());
        fs::write(chain.join("own-point.json"), b"legacy data")?;
        fs::remove_file(dir.join(OWN_NODES))?;
        sync_own_at(&profile)?;
        assert!(!chain.join(OWN_NODES).exists());
        assert_eq!(fs::read(chain.join("own-point.json"))?, b"legacy data");
        fs::remove_file(chain.join("own-point.json"))?;
        fs::remove_dir(source)?;
        fs::remove_dir(chain)?;
        fs::remove_dir(profile.join(format!("wallet-{id}")))?;
        fs::remove_dir(profile)?;
        fs::remove_dir(dir)
    }
}


#[cfg(test)]
mod signing_tests {
    use super::*;

    #[test]
    fn signing_wait_uses_the_wallet_reason_and_missing_evidence_waits() {
        for reason in ["connection", "catch_up", "comparison", "preliminary", "time", "recovery"] {
            let wait = SigningWait::read(&json!({"signing_wait": reason}));
            assert!(!wait.words().is_empty(), "{reason}");
        }
        assert!(!SigningWait::read(&json!({})).words().is_empty());
        assert!(SigningWait::read(&json!({"signing_wait": null})).words().is_empty());
    }

    #[cfg(feature = "layout-audit")]
    #[test]
    fn spending_buttons_wait_and_only_the_user_initiates_signing() -> Result<(), Box<dyn std::error::Error>> {
        use i_slint_backend_testing::{AccessibleRole, ElementHandle};
        use std::{cell::Cell, rc::Rc};
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(slint::platform::software_renderer::RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_live(true);
        app.set_page(1);
        app.show()?;
        app.window().set_size(slint::PhysicalSize::new(1200, 900));
        let calls = Rc::new(Cell::new(0_u32));
        for (sheet, label) in [(3, "Sign and send"), (10, "Sign the payment")] {
            let observed = calls.clone();
            if sheet == 3 {
                app.on_sign(move || observed.set(observed.get().saturating_add(1)));
                app.on_sign_direct(|| {});
            } else {
                app.on_invoice_pay(move || observed.set(observed.get().saturating_add(1)));
                app.set_inv_reviewed(true);
            }
            let button = || {
                ElementHandle::find_by_accessible_label(&app, label)
                    .find(|e| e.accessible_role() == Some(AccessibleRole::Button))
                    .ok_or("signature button is missing")
            };
            app.set_sheet(sheet);
            let before = calls.get();
            let waited = SigningWait::Comparison;
            apply(&app, View { signing_wait: waited, ..View::default() });
            assert_eq!(app.get_signing_wait().as_str(), waited.words());
            assert_eq!(button()?.accessible_enabled(), Some(false));
            button()?.invoke_accessible_default_action();
            assert_eq!(calls.get(), before);
            apply(&app, View { signing_wait: SigningWait::Ready, ..View::default() });
            assert!(app.get_signing_wait().is_empty());
            assert_eq!(calls.get(), before);
            assert_eq!(button()?.accessible_enabled(), Some(true));
            button()?.invoke_accessible_default_action();
            assert_eq!(calls.get(), before.saturating_add(1));
        }
        Ok(())
    }

    /// A block a minute: for the seconds the wallet takes one in, the owner
    /// may agree to the signature at once. It is made when the block is in.
    /// If it turns out to be more than a block, or the wallet waits for
    /// another reason, nothing is left pending and the window says so.
    #[cfg(feature = "layout-audit")]
    #[test]
    fn a_signature_asked_while_a_block_comes_in_is_made_when_the_block_is_in() -> Result<(), Box<dyn std::error::Error>> {
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(slint::platform::software_renderer::RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_live(true);
        app.set_page(1);
        app.show()?;
        let chain = |state: &str, wallet: u64, selected: u64| crate::sync::Facts {
            state: Some(state.into()), wallet_height: Some(wallet), selected_height: Some(selected),
            confirmed_time: Some(1_800_000_000), status_answered: true, ..Default::default()
        };
        let said = |app: &App, wait: SigningWait, sync: crate::sync::Facts| apply(app, View { signing_wait: wait, sync, ..View::default() });
        let pending = || with(|f| f.deferred.clone());
        app.set_sheet(3);
        with(|f| f.send = Some(SendFlow { op: "aa".into(), slate_id: None }));
        said(&app, SigningWait::Ready, chain("at_tip", 100, 100));
        assert!(!app.get_signing_soon());
        // a block comes: the wallet waits for it, the owner need not
        said(&app, SigningWait::CatchUp, chain("behind", 100, 101));
        assert!(app.get_signing_soon());
        assert!(!app.get_signing_wait().is_empty());
        sign_now(&app, false);
        assert!(matches!(pending(), Some(Deferred::Sign { direct: false, .. })));
        assert!(app.get_sheet_busy());
        // still coming in: nothing changes
        said(&app, SigningWait::CatchUp, chain("behind", 100, 101));
        assert!(matches!(pending(), Some(Deferred::Sign { direct: false, .. })));
        assert!(app.get_sheet_busy());
        // the block is in: the signature is asked of the wallet (there is none here, so nothing stays busy)
        said(&app, SigningWait::Ready, chain("at_tip", 101, 101));
        assert!(pending().is_none());
        assert!(!app.get_sheet_busy());
        // it turns out to be more than a block: nothing is left pending and the wait is said
        said(&app, SigningWait::CatchUp, chain("behind", 101, 102));
        sign_now(&app, true);
        assert!(matches!(pending(), Some(Deferred::Sign { direct: true, .. })));
        said(&app, SigningWait::CatchUp, chain("behind", 101, 110));
        assert!(!app.get_signing_soon());
        assert!(pending().is_none());
        assert!(!app.get_sheet_busy());
        assert_eq!(app.get_signing_wait().as_str(), SigningWait::CatchUp.words());
        sign_now(&app, false);
        assert!(pending().is_none(), "a long wait takes no agreement in advance");
        // another reason is never the short one, block or no block
        said(&app, SigningWait::Ready, chain("at_tip", 110, 110));
        said(&app, SigningWait::Comparison, chain("behind", 110, 111));
        assert!(!app.get_signing_soon());
        sign_now(&app, false);
        assert!(pending().is_none());
        // a window that is closed takes its agreement with it
        said(&app, SigningWait::Ready, chain("at_tip", 111, 111));
        said(&app, SigningWait::CatchUp, chain("behind", 111, 112));
        sign_now(&app, false);
        assert!(pending().is_some());
        app.set_sheet(0);
        said(&app, SigningWait::Ready, chain("at_tip", 112, 112));
        assert!(pending().is_none());
        // so far the wallet was to be asked once, for the payment agreed to at the first block
        let asked = || SIGN_ASKED.with(|asked| asked.borrow().clone());
        assert_eq!(asked(), ["aa"]);

        // The agreement is to one payment. The window is closed and opened on
        // another payment between two looks at the chain: the block comes in
        // and nothing is signed, now or at the next look.
        app.set_sheet(3);
        app.set_sheet_busy(false);
        said(&app, SigningWait::CatchUp, chain("behind", 112, 113));
        sign_now(&app, false);
        assert!(matches!(pending(), Some(Deferred::Sign { ref op, direct: false }) if op == "aa"));
        app.set_sheet(0);
        app.set_sheet_busy(false);
        with(|f| f.send = Some(SendFlow { op: "bb".into(), slate_id: None }));
        app.set_sheet(3);
        said(&app, SigningWait::Ready, chain("at_tip", 113, 113));
        assert!(pending().is_none());
        said(&app, SigningWait::Ready, chain("at_tip", 113, 113));
        assert_eq!(asked(), ["aa"], "the other payment was never agreed to");
        // the owner agrees to it: it is the one asked for, once, however often the chain is looked at
        said(&app, SigningWait::CatchUp, chain("behind", 113, 114));
        sign_now(&app, true);
        assert!(matches!(pending(), Some(Deferred::Sign { ref op, direct: true }) if op == "bb"));
        said(&app, SigningWait::Ready, chain("at_tip", 114, 114));
        said(&app, SigningWait::Ready, chain("at_tip", 114, 114));
        said(&app, SigningWait::CatchUp, chain("behind", 114, 115));
        said(&app, SigningWait::Ready, chain("at_tip", 115, 115));
        assert_eq!(asked(), ["aa", "bb"]);

        // the same for an invoice: the numbers agreed to belong to one invoice
        let invoice = |slate: &str, amount: u64| InvoiceFlow { request_id: None, existing_op: None, slate: slate.into(), amount, fee: 23 };
        app.set_sheet(10);
        app.set_sheet_busy(false);
        with(|f| { f.send = None; f.invoice = Some(invoice("one", 100)); });
        said(&app, SigningWait::CatchUp, chain("behind", 115, 116));
        pay_invoice(&app, invoice("one", 100), false);
        assert!(matches!(pending(), Some(Deferred::Pay(_))));
        assert!(app.get_sheet_busy());
        // another invoice in the window, or the same text with other numbers
        for other in [invoice("two", 100), invoice("one", 101)] {
            with(|f| f.invoice = Some(other));
            said(&app, SigningWait::Ready, chain("at_tip", 116, 116));
            assert!(pending().is_none());
            assert_eq!(asked(), ["aa", "bb"], "an invoice that was not agreed to is not paid");
            app.set_sheet_busy(false);
            with(|f| f.invoice = Some(invoice("one", 100)));
            said(&app, SigningWait::CatchUp, chain("behind", 116, 117));
            pay_invoice(&app, invoice("one", 100), false);
            assert!(pending().is_some());
        }
        said(&app, SigningWait::Ready, chain("at_tip", 117, 117));
        said(&app, SigningWait::Ready, chain("at_tip", 117, 117));
        assert_eq!(asked(), ["aa", "bb", "invoice one"]);
        // a window that is left takes its agreement with it, whatever way it is left
        said(&app, SigningWait::CatchUp, chain("behind", 117, 118));
        app.set_sheet_busy(false);
        pay_invoice(&app, invoice("one", 100), false);
        assert!(pending().is_some());
        close_sheet(&app);
        assert!(pending().is_none());

        // The agreement has an age. A block that takes longer than the owner
        // was told, or a phone that slept meanwhile, ends it: nothing is
        // signed, the window says so, and the owner is asked again.
        app.set_sheet(3);
        app.set_sheet_busy(false);
        with(|f| f.send = Some(SendFlow { op: "cc".into(), slate_id: None }));
        said(&app, SigningWait::Ready, chain("at_tip", 118, 118));
        said(&app, SigningWait::CatchUp, chain("behind", 118, 119));
        sign_now(&app, false);
        assert!(pending().is_some());
        let long_ago = AGREEMENT_HOLD.saturating_add(Duration::from_secs(1));
        with(|f| f.deferred_at = f.deferred_at.and_then(|given| given.wall.checked_sub(long_ago).map(|wall| Given { run: given.run, wall })));
        assert!(with(|f| f.deferred_at.is_some()));
        said(&app, SigningWait::Ready, chain("at_tip", 119, 119));
        assert!(pending().is_none());
        assert!(!app.get_sheet_busy());
        assert!(app.get_sheet_error().contains("nothing was signed"), "{}", app.get_sheet_error());
        assert_eq!(asked(), ["aa", "bb", "invoice one"], "an agreement that grew old signs nothing");
        // agreed to again at the tip, it is signed
        app.set_sheet_error("".into());
        sign_now(&app, false);
        assert_eq!(asked(), ["aa", "bb", "invoice one", "cc"]);
        Ok(())
    }

    /// An agreement given ahead of a block is fresh for half a minute by
    /// both clocks, and never when the clock on the wall went back.
    #[test]
    fn an_agreement_ahead_of_a_block_grows_old() -> Result<(), Box<dyn std::error::Error>> {
        let given = Given::now();
        let later = |run: u64, wall: u64| -> Option<Given> {
            Some(Given { run: given.run.checked_add(Duration::from_secs(run))?, wall: given.wall.checked_add(Duration::from_secs(wall))? })
        };
        assert!(given.fresh(given));
        assert!(given.fresh(later(10, 10).ok_or("time")?));
        assert!(given.fresh(later(30, 30).ok_or("time")?));
        assert!(!given.fresh(later(31, 31).ok_or("time")?));
        // the device slept: the running clock stood still, the wall did not
        assert!(!given.fresh(later(2, 600).ok_or("time")?));
        // the wall was set forward or back while the wallet waited
        assert!(!given.fresh(later(31, 2).ok_or("time")?));
        let back = Given { run: given.run, wall: given.wall.checked_sub(Duration::from_secs(5)).ok_or("time")? };
        assert!(!given.fresh(back));
        Ok(())
    }

    /// An agreement given ahead of a block stands only for the window it was
    /// given in and the payment that window showed.
    #[test]
    fn an_agreement_ahead_of_a_block_is_to_one_payment() {
        let send = |op: &str| SendFlow { op: op.into(), slate_id: None };
        let invoice = |slate: &str, amount: u64, fee: u64| InvoiceFlow { request_id: None, existing_op: None, slate: slate.into(), amount, fee };
        let sign = Deferred::Sign { op: "aa".into(), direct: false };
        assert!(sign.stands(3, Some(&send("aa")), None));
        assert!(!sign.stands(3, Some(&send("bb")), None));
        assert!(!sign.stands(3, None, None));
        assert!(!sign.stands(0, Some(&send("aa")), None));
        assert!(!sign.stands(10, Some(&send("aa")), Some(&invoice("aa", 1, 1))));
        let pay = Deferred::Pay(invoice("one", 100, 23));
        assert!(pay.stands(10, None, Some(&invoice("one", 100, 23))));
        assert!(!pay.stands(10, None, Some(&invoice("two", 100, 23))));
        assert!(!pay.stands(10, None, Some(&invoice("one", 101, 23))));
        assert!(!pay.stands(10, None, Some(&invoice("one", 100, 24))));
        assert!(!pay.stands(10, None, None));
        assert!(!pay.stands(3, Some(&send("one")), Some(&invoice("one", 100, 23))));
    }

    #[test]
    fn recipient_and_chat_keep_foreign_text_notices() {
        let addr = address_of_key(&[7u8; 32], true);
        for (words, expected) in [
            ("Desk 3", ""),
            ("Desk\t3", tr("Text adjusted", "Текст изменён")),
            ("DeskЯ", tr("Look-alike letters", "Похожие буквы")),
            ("DeskЯ\t3", tr("Text adjusted · look-alike letters", "Текст изменён · похожие буквы")),
        ] {
            let mut f = Flow::default();
            f.contacts.push(ContactRec { glaux: false, needs_signed_invite: false, npub: String::new(), key: String::new(), shown: foreign_text(words, 80).text,
                raw_name: words.into(), address: Some(addr.clone()), checked: false, phrase: contact_phrase::Phrase::Idle });
            let (_, note, groups) = who_of(&f, Some(&addr));
            assert_eq!(note, expected);
            assert!(!groups.is_empty());
            let line = chat_line(false, 10, words, "", 11, false);
            assert_eq!(line.state.as_str(), expected);
            assert_eq!(line.warn, !expected.is_empty());
        }
        assert_eq!(chat_line(true, 10, "Desk 3", "relay_accepted", 11, false).kind, 0);
        assert_eq!(chat_line(true, 10, "Desk 3", "relay_accepted", 11, false).state.as_str(),
                   tr("Relay accepted the message", "Релей принял сообщение"));
    }

    #[test]
    fn resumed_signing_displays_the_persisted_recipient() {
        let key = [7u8; 32];
        let addr = address_of_key(&key, true);
        let mut f = Flow::default();
        f.contacts.push(ContactRec { glaux: false, needs_signed_invite: false, npub: String::new(), key: String::new(), shown: "Alice".into(),
            raw_name: "Alice".into(), address: Some(addr.clone()), checked: false, phrase: contact_phrase::Phrase::Idle });
        let flow = SendFlow { op: "fixture".into(), slate_id: None };
        let review = json!({"op": "fixture", "receiver_address": hex(&key)});
        let expected = who_of(&f, Some(&addr));
        assert_eq!(review_recipient(&f, &flow, &review, true), Some(expected.clone()));
        f.op_to.insert(flow.op.clone(), ("Old label".into(), Some(addr)));
        assert_eq!(review_recipient(&f, &flow, &review, true), Some(expected));
        assert_eq!(review_recipient(&f, &flow, &json!({"op": "other", "receiver_address": null}), true), None);
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::*;

    #[test]
    fn wallet_action_supersedes_an_inflight_read_without_an_overlapping_read() {
        let mut refresh = RefreshState::default();
        assert!(refresh.begin(false));
        assert!(!refresh.begin(true));
        assert!(!refresh.begin(false));
        assert!(!refresh.begin(true));
        assert!(!refresh.finish(), "discard the pre-action wallet observation");
        assert!(refresh.begin(true));
        assert!(!refresh.begin(false));
        assert!(refresh.finish(), "a timer tick must not discard a current observation");
        assert!(refresh.begin(false));
    }

    #[test]
    fn periodic_read_keeps_the_chat_open_in_the_window() {
        with(|f| f.chat = Some("test-contact".into()));
        let read = chat_work(|selected, _| selected);
        with(|f| f.chat = None);
        let selected = std::thread::spawn(read).join().ok().flatten();
        assert_eq!(selected.as_deref(), Some("test-contact"));
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn diagnostic_reads_distinguish_empty_lists_failed_reads_and_a_locked_wallet() {
        fn read(host: bool, history: Result<Value, CallError>, contacts: Result<Value, CallError>) -> crate::sync::Facts {
            gather_from(None, None, false, |method, _| match method {
                "host.status" if host => Ok(json!({})),
                "paycore.contacts.list" => contacts.clone(),
                "paycore.history" => history.clone(),
                _ => Err(CallError::Gone),
            }).sync
        }
        let facts = read(true, Ok(json!({"sends":[]})), Ok(json!({"contacts":[]})));
        assert_eq!((facts.history_read, facts.contacts_read), (Some(true), Some(true)));
        let facts = read(true, Err(CallError::Timeout), Ok(json!({"contacts":null})));
        assert_eq!((facts.history_read, facts.contacts_read), (Some(false), Some(false)));
        for reason in ["locked", "busy"] {
            let err = CallError::Rpc { code: -1, name: reason.into(), message: String::new() };
            let facts = read(true, Err(err.clone()), Err(err));
            assert_eq!((facts.history_read, facts.contacts_read), (None, None));
        }
        let facts = read(false, Err(CallError::Gone), Err(CallError::Timeout));
        assert_eq!((facts.history_read, facts.contacts_read), (None, None));
    }

    #[test]
    fn diagnostic_commands_ignore_input_and_waits_and_discard_error_text() {
        use crate::sync::Kind::{MessageSend, PaymentCommand};
        let rpc = |name: &str, message: &str| -> Result<(), CallError> {
            Err(CallError::Rpc { code: -1, name: name.into(), message: message.into() })
        };
        for kind in [MessageSend, PaymentCommand] {
            for normal in ["invalid_params", "locked", "insufficient_funds", "busy", "send_quote_changed", "transport_starting"] {
                assert_eq!(command_failed(kind, &rpc(normal, "ignored")), None);
            }
            assert_eq!(command_failed(kind, &rpc("storage", "private details")), Some(true));
            assert_eq!(command_failed(kind, &Err::<(), _>(CallError::Timeout)), Some(true));
            assert_eq!(command_failed(kind, &Ok(())), Some(false));
        }
        assert_eq!(command_failed(MessageSend, &rpc("refused", "reserved contact comparison message")), None);
        assert_eq!(command_failed(MessageSend, &rpc("refused", "the transport cannot seal now")), Some(true));
    }

    #[test]
    fn diagnostic_journal_starts_empty_after_lock() {
        with(|f| f.journal.operation(123, crate::sync::Kind::PaymentCommand, true));
        assert_eq!(with(|f| f.journal.active_count()), 1);
        end_session(None);
        assert_eq!(with(|f| f.journal.len()), 0);
    }

    #[test]
    fn old_answer_cannot_update_a_reopened_window() {
        let shown = Arc::new(AtomicBool::new(false));
        let marker = shown.clone();
        let late = scoped_callback(move |()| marker.store(true, Ordering::SeqCst));
        end_session(None); // Leave, even when the host lock receipt is unavailable.
        let attempted = std::cell::Cell::new(false);
        let failed = enter_after_lock(true, || Err("lock unavailable"), || { attempted.set(true); Ok(()) });
        assert_eq!(failed, Err("lock unavailable"));
        assert!(!attempted.get());
        let next = enter_after_lock(true, || Ok::<_, &str>(()), || { attempted.set(true); Ok(()) });
        assert!(next.is_ok() && attempted.get());
        end_session(None); // The replacement session.
        late(());
        assert!(!shown.load(Ordering::SeqCst));
        scoped_callback(|()| shown.store(true, Ordering::SeqCst))(());
        assert!(shown.load(Ordering::SeqCst));
    }
}

#[cfg(test)]
mod chip_tests {
    use super::*;

    #[test]
    fn changing_the_payment_outputs_requires_new_consent() -> Result<(), Box<dyn std::error::Error>> {
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer,
        );
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        wire_more(&app);
        let marked = |commit: &str| OutRow {
            commit: commit.into(), value: 1, height: 1, state: "spendable".into(), kept: true, main_account: None, key_index: None,
        };
        let first = marked("aa");
        let second = marked("bb");
        with(|f| {
            f.outputs = vec![first.clone(), second];
            f.picked.clear();
        });
        app.invoke_out_pick(0);
        app.set_spend_kept(true);
        app.invoke_out_pick(-1);
        assert!(app.get_spend_kept());
        app.invoke_out_pick(1);
        assert!(!app.get_spend_kept());
        assert!(with(|f| chosen_params(&f.outputs, &f.picked, app.get_spend_kept())).is_err());

        app.set_spend_kept(true);
        apply(&app, View { outputs: vec![first], ..View::default() });
        assert!(!app.get_spend_kept());
        assert!(with(|f| chosen_params(&f.outputs, &f.picked, app.get_spend_kept())).is_err());

        // a mark put on another chosen output meanwhile: the consent given before it does not cover it
        let plain = OutRow { kept: false, ..marked("dd") };
        with(|f| {
            f.outputs = vec![marked("cc"), plain.clone()];
            f.picked.clear();
        });
        app.invoke_out_pick(0);
        app.invoke_out_pick(1);
        app.set_spend_kept(true);
        apply(&app, View { outputs: vec![marked("cc"), plain], ..View::default() });
        assert!(app.get_spend_kept(), "nothing changed: nothing is asked again");
        apply(&app, View { outputs: vec![marked("cc"), marked("dd")], ..View::default() });
        assert!(!app.get_spend_kept());
        Ok(())
    }

    #[test]
    fn closing_a_send_sheet_forgets_its_selected_outputs() -> Result<(), Box<dyn std::error::Error>> {
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer,
        );
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        wire_sheets(&app);
        wire_more(&app);
        with(|f| {
            f.outputs = vec![OutRow {
                commit: "aa".into(), value: 1, height: 1, state: "spendable".into(), kept: false, main_account: None, key_index: None,
            }];
            f.picked.clear();
        });
        app.set_sheet(1);
        app.invoke_out_pick(0);
        assert_eq!(
            with(|f| chosen_params(&f.outputs, &f.picked, app.get_spend_kept())),
            Ok(Some((vec!["aa".into()], false))),
        );
        app.invoke_sheet_closed(1);
        app.set_sheet(0);
        app.set_sheet(1);
        assert_eq!(with(|f| chosen_params(&f.outputs, &f.picked, app.get_spend_kept())), Ok(None));
        Ok(())
    }

    /// Money held by a payment under way is said in a line of its own, with its amount.
    #[test]
    fn held_money_is_said_in_a_line_of_its_own() {
        assert_eq!(held_line(0, 0, 0), "");
        assert_eq!(held_line(5_994_000_000, 0, 0), "5.994 GRIN held by a payment under way");
        assert_eq!(held_line(0, 60_000_000_000, 0), "60.00 GRIN maturing");
        assert_eq!(held_line(1_000_000_000, 2_000_000_000, 0), "1.00 GRIN held by a payment under way · 2.00 GRIN maturing");
        // O51: what the owner marked is said first
        assert_eq!(held_line(1_000_000_000, 0, 5_000_000_000), "5.00 GRIN marked “not to be spent” · 1.00 GRIN held by a payment under way");
        // O51, K195: the choice for a payment, as the wallet is asked
        let out = |commit: &str, state: &str, kept: bool| OutRow { commit: commit.into(), value: 1, height: 1, state: state.into(), kept, main_account: None, key_index: None };
        let outs = [out("aa", "spendable", false), out("bb", "spendable", true), out("cc", "reserved", false)];
        let pick = |names: &[&str]| names.iter().map(|n| (*n).to_string()).collect::<std::collections::BTreeSet<String>>();
        assert_eq!(chosen_params(&outs, &pick(&[]), true), Ok(None), "nothing chosen: the wallet chooses");
        assert_eq!(chosen_params(&outs, &pick(&["aa"]), false), Ok(Some((vec!["aa".into()], false))));
        assert_eq!(chosen_params(&outs, &pick(&["aa"]), true), Ok(Some((vec!["aa".into()], false))), "the word is said only for a marked one");
        assert!(chosen_params(&outs, &pick(&["aa", "bb"]), false).is_err(), "a marked one needs the owner's word");
        assert_eq!(chosen_params(&outs, &pick(&["aa", "bb"]), true), Ok(Some((vec!["aa".into(), "bb".into()], true))));
        assert_eq!(chosen_params(&outs, &pick(&["zz"]), false), Ok(None), "what the wallet no longer lists is not asked for");
        assert_eq!((out_state("spendable"), out_state("reserved")), ("", "held by a payment under way"));
    }

    /// The sign "show the text again" stands only at a line that has a text to show.
    #[test]
    fn the_sign_to_show_a_text_stands_only_where_there_is_one() {
        assert!(OpRef::Send("op".into()).shows());
        assert!(OpRef::Reply("slate".into()).shows());
        assert!(!OpRef::None.shows());
    }

    /// The pending amount has a larger type size than a regular status chip.
    #[test]
    fn the_incoming_amount_uses_the_larger_chip_size() {
        let app = include_str!("../ui/app.slint");
        assert!(app.contains("Chip { text: root.incoming; text-size: 15px; }"));
        assert!(include_str!("../ui/parts.slint").contains("in property <length> text-size: 13px;"));
    }

    /// The phone's keyboard is asked not to suggest or learn what is typed
    /// into the fields for wallet words: the three words checked after
    /// creation (monospaced fields are plain), the 24 words of a restore
    /// and the two words asked before a wallet is removed.
    #[test]
    fn fields_for_wallet_words_ask_the_keyboard_not_to_learn_them() {
        let flows = include_str!("../ui/flows.slint");
        let quiet = "{ capitalization: CapitalizationMode.none, auto-correct: false, auto-complete: false }";
        assert!(flows.contains("in property <bool> plain: root.mono;"));
        assert!(flows.contains(&format!("input-method-hints: root.plain\n                    ? {quiet}")));
        assert!(flows.contains(&format!("input-method-hints: {quiet};")), "the box for the 24 words");
        let asked: Vec<&str> = flows.lines().filter(|line| line.contains("@tr(\"Word No. \")") && line.contains("Field {")).collect();
        assert_eq!(asked.len(), 3);
        assert!(asked.iter().all(|line| line.contains("mono: true") && line.contains("&& !Device.phone:")), "{asked:?}");
        let pages = include_str!("../ui/pages.slint");
        assert_eq!(pages.lines().filter(|line| line.contains("@tr(\"Word number \")") && line.contains("plain: true")).count(), 2);
        // a phone's keyboard shows its suggestions whatever it is asked: there
        // the words are typed on the wallet's own keys and no field is focused
        let own: Vec<&str> = flows.lines().filter(|line| line.contains("@tr(\"Word No. \")") && line.contains("WordSlot {")).collect();
        assert_eq!(own.len(), 3);
        assert!(own.iter().all(|line| line.contains("&& Device.phone:")), "{own:?}");
        assert!(flows.contains("in-out property <bool> own-keys: Device.phone;"));
        assert!(flows.contains("if !root.own-keys && Device.phone: TextBox {"));
        // 0.5.1G: a computer has 24 numbered cells, each asking the same
        assert!(flows.contains("if !root.own-keys && !Device.phone: restore-grid := WordGrid {"));
        let cell = &flows[flows.find("component WordCell").unwrap_or(0)..flows.find("export component WordGrid").unwrap_or(0)];
        assert!(cell.contains(&format!("input-method-hints: {quiet};")), "the numbered cells for the words");
        assert_eq!(pages.lines().filter(|line| line.contains("@tr(\"Word number \")") && line.contains("WordSlot {")).count(), 2);
        assert!(pages.contains("if !Device.phone: GridLayout {"));
        let pad = include_str!("../ui/word-pad.slint");
        assert!(!pad.contains("TextInput"), "a field of the system would bring the phone's keyboard up");
    }

    /// A block a minute: for a few seconds after each the wallet is a block
    /// behind. Soon after it stood at the tip that is a calm state of its
    /// own, not "catching up"; far behind, long behind, or never at the tip
    /// in this opening, it is what it was.
    #[test]
    fn a_new_block_is_not_catching_up() {
        let facts = |state: &str, wallet: Option<u64>, selected: Option<u64>| crate::sync::Facts {
            state: Some(state.into()), wallet_height: wallet, selected_height: selected,
            confirmed_time: Some(1_800_000_000), status_answered: true, ..Default::default()
        };
        let start = Instant::now();
        let after = |seconds: u64| start + Duration::from_secs(seconds);
        // never at the tip yet: the first catching up is said as it is
        let mut seen = BlockWatch::default();
        assert!(!new_block(&mut seen, &facts("behind", Some(99), Some(100)), start));
        assert!(!new_block(&mut seen, &facts("unknown", None, None), start));
        // at the tip, then a block comes: busy with it, then a block behind
        assert!(!new_block(&mut seen, &facts("at_tip", Some(100), Some(100)), start));
        assert!(new_block(&mut seen, &facts("unknown", Some(100), None), after(5)));
        assert!(new_block(&mut seen, &facts("behind", Some(100), Some(101)), after(6)));
        assert!(new_block(&mut seen, &facts("behind", Some(100), Some(102)), after(7)));
        // no answer in a round says nothing and forgets nothing
        assert!(!new_block(&mut seen, &crate::sync::Facts::default(), after(9)));
        assert!(new_block(&mut seen, &facts("behind", Some(100), Some(101)), after(10)));
        // what verification rests on is lost: that is not a new block, at once
        assert!(!new_block(&mut seen, &facts("behind", Some(100), None), after(11)), "the agreement on a tip is lost");
        assert!(!new_block(&mut seen, &facts("behind", Some(100), Some(100)), after(11)), "the same block and still not at the tip");
        let mut timeless = facts("behind", Some(100), Some(101));
        timeless.confirmed_time = None;
        assert!(!new_block(&mut seen, &timeless, after(11)), "the time is lost");
        // more than a block or two, or longer than the hold, is catching up
        assert!(!new_block(&mut seen, &facts("behind", Some(100), Some(103)), after(12)));
        assert!(!new_block(&mut seen, &facts("unknown", Some(100), None), after(31)), "silent for longer than a busy answer is held");
        assert!(!new_block(&mut seen, &facts("behind", Some(100), Some(101)), after(121)));
        assert!(!new_block(&mut seen, &facts("unknown", Some(100), None), after(121)));
        // the tip again starts the count again
        assert!(!new_block(&mut seen, &facts("at_tip", Some(101), Some(101)), after(130)));
        assert!(new_block(&mut seen, &facts("behind", Some(101), Some(102)), after(240)));

        let (chip, good, line) = chain_chip(Some(("behind", Some(100), Some(101))), true, false, true);
        assert_eq!((chip, good), ("NEW BLOCK", true));
        assert!(line.contains("a new block is being added"), "{line}");
        assert_eq!(chain_chip(Some(("unknown", Some(100), None)), true, false, true).0, "NEW BLOCK");
        // the tip is the tip; a search for old money still closes sending and says so
        assert_eq!(chain_chip(Some(("at_tip", Some(101), Some(101))), true, false, true).0, "VERIFIED");
        assert_eq!(chain_chip(Some(("behind", Some(100), Some(101))), true, true, true).0, "CATCHING UP");
        assert_eq!(chain_chip(Some(("unknown", None, None)), false, false, true).0, "NO CHAIN");
        // a reason of the wallet's own to keep the pen down is said at once: no calm mark stands over it
        for wait in [SigningWait::Comparison, SigningWait::Preliminary, SigningWait::Time, SigningWait::Recovery] {
            assert!(!calm_block(true, wait));
        }
        for wait in [SigningWait::Ready, SigningWait::CatchUp, SigningWait::Connection] {
            assert!(calm_block(true, wait) && !calm_block(false, wait));
        }
    }

    #[test]
    fn only_unsigned_outgoing_rows_offer_cancellation() {
        let pending = SendRow { op: "payment".into(), state: "prepared".into(), ..Default::default() };
        assert!(outgoing_action(&pending).cancels());
        let signed = SendRow { state: "finalized".into(), signed: true, ..pending.clone() };
        assert!(outgoing_action(&signed).shows());
        for row in [
            signed.clone(),
            SendRow { state: "confirmed".into(), ..signed.clone() },
            SendRow { invoice: true, signed: false, ..signed.clone() },
            SendRow { replaced_by: Some("previous return".into()), ..signed },
            SendRow { signed: true, ..pending.clone() },
            SendRow { locked: true, ..pending.clone() },
            SendRow { session_expired: true, ..pending },
        ] {
            assert!(!outgoing_action(&row).cancels());
        }
        assert!(!OpRef::Reply("s".into()).cancels());
    }

    #[test]
    fn an_expired_invoice_is_not_shown_as_received_until_the_chain_confirms_it() {
        // a key already used on the chain, and a recheck still to come
        let reused = IncomingRow { key_reused: true, abandoned: true, ..Default::default() };
        assert_eq!(incoming_words(&reused, Some(15), 3, false), (tr("cancelled: its key is already used by another copy of this wallet. Issue it again.", "отменён: его ключ уже использован другой копией этого кошелька. Выставьте заново.").to_string(), 2));
        let later = IncomingRow { rechecking: true, status: "waiting".into(), ..Default::default() };
        let said = incoming_words(&later, Some(15), 3, false).0;
        assert!(said.contains("earlier coins") || said.contains("прежние монеты"), "{said}");
        let mut row = IncomingRow { session_expired: true, ..Default::default() };
        let (waiting, status) = incoming_words(&row, Some(15), 3, false);
        assert!(waiting.contains("Check the payment"));
        assert_eq!(status, 2);
        row.status = "confirmed".into();
        row.kernel_height = Some(12);
        let (paid, status) = incoming_words(&row, Some(15), 3, false);
        assert!(paid.contains("received"));
        assert_eq!(status, 1);
        assert!(!OpRef::Reply("regular-s1".into()).cancels());
    }

    /// A busy chain layer makes the wallet answer "unknown" between two
    /// "behind" answers. The mark keeps saying "catching up" for a short
    /// while, with the numbers last known; it never keeps "at the tip", and
    /// a silence longer than the hold is shown as it is.
    #[test]
    fn a_busy_chain_layer_does_not_make_the_mark_flicker() {
        let facts = |state: &str, wallet: Option<u64>, selected: Option<u64>| crate::sync::Facts {
            state: Some(state.into()), wallet_height: wallet, selected_height: selected,
            confirmed_time: selected.map(|_| 1_800_000_000), status_answered: true, ..Default::default()
        };
        let start = Instant::now();
        let mut last = None;
        let mut behind = facts("behind", Some(4_118_023), Some(4_120_705));
        steady_chain(&mut last, &mut behind, start);
        assert_eq!(behind.state.as_deref(), Some("behind"));

        // the layer is busy: the wallet knows only its own block
        let mut busy = facts("unknown", Some(4_118_090), None);
        steady_chain(&mut last, &mut busy, start + Duration::from_secs(3));
        assert_eq!((busy.state.as_deref(), busy.wallet_height, busy.selected_height), (Some("behind"), Some(4_118_090), Some(4_120_705)));
        assert_eq!(busy.confirmed_time, Some(1_800_000_000));
        let chain = busy.state.as_deref().map(|state| (state, busy.wallet_height, busy.selected_height));
        assert_eq!(chain_chip(chain, true, false, false).0, "CATCHING UP");

        // a round without any answer changes nothing
        let mut silent = crate::sync::Facts::default();
        steady_chain(&mut last, &mut silent, start + Duration::from_secs(6));
        assert_eq!(silent.state, None);
        assert!(last.is_some());

        // longer than the hold: said as it is, and forgotten
        let mut long = facts("unknown", Some(4_118_090), None);
        steady_chain(&mut last, &mut long, start + CHAIN_HOLD + Duration::from_secs(1));
        assert_eq!((long.state.as_deref(), long.selected_height), (Some("unknown"), None));
        assert_eq!(last, None);

        // "at the tip" is never remembered
        let mut tip = facts("at_tip", Some(4_120_705), Some(4_120_705));
        steady_chain(&mut last, &mut tip, start);
        let mut after = facts("unknown", Some(4_120_705), None);
        steady_chain(&mut last, &mut after, start + Duration::from_secs(3));
        assert_eq!(after.state.as_deref(), Some("unknown"));
        assert_eq!(chain_chip(Some(("unknown", after.wallet_height, None)), true, false, false).0, "CHECKING");
    }

    /// "VERIFIED" is not said while the wallet cannot yet send: neither
    /// behind the tip nor while its old outputs are still looked for. Each
    /// state says where the wallet is and what opens sending.
    #[test]
    fn the_mark_under_the_buttons_says_verified_only_when_the_wallet_can_send() {
        let (chip, good, line) = chain_chip(Some(("at_tip", Some(4_120_636), Some(4_120_636))), true, false, false);
        assert_eq!((chip, good), ("VERIFIED", true));
        assert!(line.contains("4120636") && line.contains("confirmed by public nodes"));
        let (chip, good, line) = chain_chip(Some(("at_tip", Some(4_120_636), Some(4_120_636))), true, true, false);
        assert_eq!((chip, good), ("SEARCHING", false));
        assert!(line.contains("4120636") && line.contains("looking for earlier money"));
        let (chip, good, line) = chain_chip(Some(("behind", Some(4_120_636), None)), true, true, false);
        assert_eq!((chip, good), ("CATCHING UP", false));
        assert!(line.contains("block 4120636") && line.contains("waiting for the tip") && !line.contains("—"));
        let (chip, good, line) = chain_chip(Some(("behind", Some(4_118_023), Some(4_120_705))), true, false, false);
        assert_eq!((chip, good), ("CATCHING UP", false));
        assert!(line.contains("4118023 of 4120705") && line.contains("2682 to go"));
        assert_eq!(chain_chip(Some(("other", None, None)), false, false, false).0, "NO CHAIN");
        assert_eq!(chain_chip(Some(("other", None, None)), true, false, false).0, "CHECKING");
        assert_eq!(chain_chip(None, true, false, false).0, "NO DATA");
        for case in [chain_chip(Some(("other", None, None)), true, true, false), chain_chip(None, true, false, false), chain_chip(Some(("behind", None, None)), true, false, false)] {
            assert!(!case.1);
        }
    }
}

#[cfg(test)]
mod qr_tests {
    use super::*;

    /// The picture given to the window is the code itself: square, one
    /// pixel a module; no text or too long a text gives an empty picture.
    #[test]
    fn the_picture_for_the_window_is_the_code_or_nothing() {
        let shown = qr_picture("grin1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq7zyv4m").size();
        let side = crate::qr::grid("grin1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq7zyv4m").map(|g| g.side()).and_then(|s| u32::try_from(s).ok());
        assert_eq!(Some(shown.width), side);
        assert_eq!(shown.width, shown.height);
        assert!(shown.width > 28);
        assert_eq!(qr_picture("").size().width, 0);
        assert_eq!(qr_picture(&"a".repeat(crate::qr::MAX_BYTES.saturating_add(1))).size().width, 0);
    }

}

#[cfg(test)]
mod tor_ask_tests {
    use super::*;

    /// A payment that waits at the wallet's address is told from one the
    /// message transport brought by its name alone.
    #[test]
    fn a_payment_through_tor_is_known_by_its_name() {
        assert_eq!(tor_ask("tor:7"), Some(7));
        assert_eq!(tor_ask(&format!("{TOR_ASK}{}", u64::MAX)), Some(u64::MAX));
        for other in ["", "tor:", "tor:x", "tor:-1", "7", "ab12", "TOR:7", "tor:7 "] {
            assert_eq!(tor_ask(other), None, "{other}");
        }
    }

    /// The outcome of a payment sent over Tor is shown in the window it was
    /// sent from: the reply opens the signing, a failure says why; a closed
    /// window gets neither.
    #[test]
    fn the_outcome_of_tor_is_shown_where_the_payment_was_sent() {
        assert_eq!(tor_outcome(true, false, None), TorOutcome::Wait);
        assert_eq!(tor_outcome(true, true, None), TorOutcome::Sign);
        assert_eq!(tor_outcome(true, false, Some("no answer")), TorOutcome::Failed("no answer".into()));
        // an earlier failure does not hide a reply that came after a second try
        assert_eq!(tor_outcome(true, true, Some("no answer")), TorOutcome::Sign);
        for (held, failed) in [(false, None), (true, None), (false, Some("no answer"))] {
            assert_eq!(tor_outcome(false, held, failed), TorOutcome::Gone);
        }
    }

    /// Why a payment did not get through is said in the window's words;
    /// what another wallet said is kept after them.
    #[test]
    fn the_reason_tor_failed_is_said_in_the_windows_words() {
        assert!(tor_reason("Tor did not reach the wallet at this address (onion service not found)").starts_with("Tor did not reach the wallet at this address: it is closed"));
        assert_eq!(tor_reason("the wallet at this address refused: busy"), "The wallet at this address refused: busy");
        assert_eq!(tor_reason("the wallet at this address did not answer in time"), "The wallet at this address did not answer in time");
        assert!(tor_reason("Tor gave no outcome; whether the wallet at this address got the payment is not known").contains("is not known"));
        assert_eq!(
            tor_reason("The recipient wallet is busy (HTTP 429). Try again in 002 s."),
            "The recipient wallet is busy (HTTP 429). Try again in 2 s.",
        );
        assert_eq!(
            tor_reason("The recipient wallet is busy (HTTP 503). Try again in -1 s."),
            "The recipient wallet is busy (HTTP 503). Try again later.",
        );
        assert_eq!(tor_reason("something new"), "something new");
    }

    /// A refusal whose reason tells the user what to wait for says so; one
    /// the window does not know keeps the general words and shows nothing
    /// of the wallet's own text.
    #[test]
    fn a_refusal_with_a_known_reason_says_what_to_wait_for() {
        let refusal = |message: &str| say(&CallError::Rpc { code: -32011, name: "refused".into(), message: message.into() });
        assert!(refusal("the search for old outputs is not over").contains("still searching"));
        assert!(refusal("chain state unknown").contains("first block"));
        let general = refusal("refused");
        assert!(general.starts_with("The wallet will not do this now"));
        assert_eq!(refusal("anything <b>else</b>"), general);
        assert_eq!(refusal(""), general);
    }

    /// What Tor to an address refuses is said in words that tell the user
    /// what to do; the wallet's own words are not shown as they are.
    #[test]
    fn refusals_of_tor_are_said_plainly() {
        let refused = |message: &str| CallError::Rpc { code: -32011, name: "refused".into(), message: message.into() };
        assert!(say_tor(&refused("refused: Tor is not ready yet")).contains("still connecting"));
        assert!(say_tor(&refused("the sender no longer waits")).contains("Nothing was signed"));
        assert!(say_tor(&refused("the payment names no address")).contains("by hand"));
        assert_eq!(say_tor(&refused("payment is not prepared")), say(&refused("payment is not prepared")));
        // O54: files held by another process are said as that; another failure names its step
        assert!(profile_io_words("the journal did not open: Io(Kind(WouldBlock))").contains("another GrinSight process"));
        assert!(profile_io_words("the journal did not open: Io(Custom { kind: WouldBlock, error: \"journal is locked\" })").contains("another GrinSight process"));
        assert_eq!(profile_io_words("PermissionDenied"), "The wallet's files could not be read or written (PermissionDenied)");
        assert_eq!(profile_io_words(""), "The wallet's files could not be read or written");
        // O52: a message that is not taken says why, each reason in its own words
        let vague = say(&refused("something the window has no words for"));
        let reasons = ["the wallet has no transport identity", "not a contact", "message is not usable", "too many messages are waiting for this contact", "the transport cannot seal now", "there are not two outputs to collect", "the outputs would not pay the fee of collecting them"];
        let said: std::collections::BTreeSet<String> = reasons.iter().map(|r| say(&refused(r))).collect();
        assert_eq!(said.len(), reasons.len());
        assert!(!said.contains(&vague));
        assert!(say_tor(&CallError::Rpc { code: -32032, name: "no_onion".into(), message: String::new() }).contains("not set up"));
        assert_eq!(say_tor(&CallError::Timeout), say(&CallError::Timeout));
    }
}

#[cfg(test)]
mod incoming_identity_tests {
    use super::*;
    #[test]
    fn a_declared_payment_address_is_not_the_identity_of_the_messenger() {
        let mut f = Flow { testnet: Some(false), ..Flow::default() };
        let declared = [8u8; 32];
        f.contacts.push(ContactRec { glaux: false, needs_signed_invite: false, npub: String::new(), key: "a".into(), shown: "Alice".into(), raw_name: "Alice".into(),
            address: Some(address_of_key(&declared, false)), checked: false, phrase: contact_phrase::Phrase::Idle });
        f.contacts.push(ContactRec { glaux: false, needs_signed_invite: false, npub: String::new(), key: "b".into(), shown: "Bob".into(), raw_name: "Bob".into(), address: None, checked: false, phrase: contact_phrase::Phrase::Idle });
        f.incoming.push(Incoming { id: "delivery".into(), slate: String::new(), from: "b".into() });
        let (manual, _, address) = incoming_sender(&f, None, Some(declared));
        assert!(manual != "Alice" && !address.is_empty());
        let (delivered, _, _) = incoming_sender(&f, Some("delivery"), Some(declared));
        assert_eq!(delivered, "Bob");
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;
    #[test]
    fn a_session_keeps_its_network_and_loses_it_on_leave() {
        // a missing status answer keeps what this session learned; leaving forgets it
        with(|f| f.testnet = Some(true));
        let read = chat_work(|_, network| network);
        assert_eq!(std::thread::spawn(read).join().ok().flatten(), Some(true));
        with(|f| f.testnet = None);
        let read = chat_work(|_, network| network);
        assert_eq!(std::thread::spawn(read).join().ok().flatten(), None);
    }

    #[test]
    fn a_public_key_without_a_recognised_network_has_no_receiving_address() {
        let key = [9u8; 32];
        assert!(view_address(Some(key), network_value(None)).is_none());
        assert!(view_address(Some(key), network_value(Some("future"))).is_none());
        for (network, testnet) in [("main", false), ("test", true)] {
            assert_eq!(view_address(Some(key), network_value(Some(network))), Some(address_of_key(&key, testnet)));
        }
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    /// "All payments" offers the Slatepack text again only where the wallet
    /// can give it: a payment prepared by hand that still waits for its
    /// reply. Not one sent to a contact, not a signed one, not an invoice.
    #[test]
    fn the_text_is_offered_again_only_where_there_is_one() -> Result<(), Box<dyn std::error::Error>> {
        use slint::Model;
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(slint::platform::software_renderer::RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let row = |op: &str, state: &str, to: Option<&str>, invoice: bool, locked: bool| SendRow {
            op: op.into(), state: state.into(), amount: 1_000_000_000, fee: 23_000_000, held: false, invoice, locked, session_expired: false, to: to.map(str::to_string), kernel_height: None, signed: false,
            made: None,
            slate_id: String::new(),
            replaces: None,
            replaced_by: None,
            direct: false,
            ..SendRow::default()
        };
        let same = || View {
            sends: vec![
                row("a", "prepared", None, false, false),
                row("b", "prepared", Some("key"), false, false),
                SendRow { kernel_height: Some(5), ..row("c", "confirmed", None, false, false) },
                row("d", "prepared", None, true, false),
                row("e", "prepared", None, false, true),
                SendRow { made: Some(8), ..row("g", "cancelled", None, false, false) },
            ],
            incoming: vec![IncomingRow { value: 5, status: "confirmed".into(), slate_id: "f".into(), kernel_height: Some(9), ..IncomingRow::default() }],
            found: vec![FoundRow { value: 3, height: 7, ..FoundRow::default() }],
            history_tip: Some(20),
            k_conf: 10,
            ..View::default()
        };
        apply(&app, same());
        // O49: by time, whatever the kind. What is still under way stands
        // on top (e, d, b, a); then the incoming payment in block 9, the
        // cancelled one made at block 8, the money without a record in
        // block 7, the payment in block 5.
        let lines: Vec<(String, bool)> = app.get_all_ops().iter().map(|o| (o.amount.to_string(), o.show)).collect();
        let shown: Vec<bool> = lines.iter().map(|l| l.1).collect();
        // O55: the one sent to a contact (b) opens from its line as well - to be cancelled there
        assert_eq!(shown, vec![false, false, true, true, false, false, false, false]);
        assert_eq!(lines.get(4).map(|l| l.0.as_str()), Some("+0.000000005"));
        assert_eq!(lines.get(6).map(|l| l.0.as_str()), Some("+0.000000003"), "money that came with no record has its line");
        assert_eq!(app.get_all_ops().iter().nth(6).map(|o| o.sub.to_string()).as_deref(), Some("in a block · the wallet is catching up with the tip · no payment record"), "this wallet is not at the tip");
        assert_eq!(with(|f| f.op_rows.get(3).cloned()), Some(OpRef::Send("a".into())));
        assert_eq!((app.get_ops_hidden(), app.get_op_contacts().iter().count()), (0, 0));
        // O50: hidden through block 7, the two that ended by then are left
        // out of the lists and counted; what is under way and what came
        // after stay, each with the same way back to its text
        crate::set_history_hidden(7);
        apply(&app, same());
        crate::set_history_hidden(0);
        let amounts: Vec<String> = app.get_all_ops().iter().map(|o| o.amount.to_string()).collect();
        assert_eq!((amounts.len(), app.get_ops_hidden()), (6, 2), "{amounts:?}");
        assert!(!amounts.contains(&"+0.000000003".to_string()));
        assert_eq!(with(|f| f.op_rows.get(3).cloned()), Some(OpRef::Send("a".into())));
        // the table: the block in digits or a dash, and the direction
        let first = app.get_all_ops().iter().next().map(|o| (o.block.to_string(), o.incoming));
        let fifth = app.get_all_ops().iter().nth(4).map(|o| (o.block.to_string(), o.incoming));
        assert_eq!((first, fifth), (Some(("—".to_string(), false)), Some(("9".to_string(), true))));
        Ok(())
    }

    /// O67: a starting point more than 30 000 blocks below the checked
    /// chain is offered anew under "Waiting for you" - and no longer once
    /// one was made in this opening; a nearer one is only spoken of next to
    /// the button. Nothing is made without the owner.
    #[test]
    fn an_old_starting_point_is_offered_anew() -> Result<(), Box<dyn std::error::Error>> {
        use slint::Model;
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(slint::platform::software_renderer::RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let says = |words: &str| crate::sync::Facts { answered: true,
            chain: crate::sync::Part { configured: true, phase: "ready".into(), problem: words.into(), ..crate::sync::Part::default() },
            checkpoint: checkpoint::Summary::read(&json!({"origin":"release"})),
            ..crate::sync::Facts::default() };
        let offered = |app: &App| app.get_waiting().iter().filter(|w| w.who == "Starting point").map(|w| (w.what.to_string(), w.action.to_string())).collect::<Vec<_>>();
        apply(&app, View { sync: says("headers verified to 4150000 from a release starting point (4115520)"), ..View::default() });
        assert_eq!(offered(&app), [("is 34 480 blocks below the checked chain — with a new one the wallet opens faster next time".to_string(), "Make a new point".to_string())]);
        assert!(app.get_point_hint().contains("noticeably faster"));
        assert_eq!(with(|f| f.waits.iter().filter(|w| matches!(w, Wait::Point(34_480))).count()), 1);
        // nearer than that: spoken of, not offered
        apply(&app, View { sync: says("headers verified to 4140000 from a release starting point (4115520)"), ..View::default() });
        assert!(offered(&app).is_empty() && app.get_point_hint().contains("some time"));
        apply(&app, View { sync: says("headers verified to 4120000 from a release starting point (4115520)"), ..View::default() });
        assert!(offered(&app).is_empty() && app.get_point_hint().contains("almost nothing"));
        // made in this opening: not offered again, though the chain process still counts from the old one
        with(|f| f.point_made = Some("4 147 200".into()));
        apply(&app, View { sync: says("headers verified to 4150000 from a release starting point (4115520)"), ..View::default() });
        assert!(offered(&app).is_empty());
        app.set_point_good(true);
        say_again(&app);
        assert_eq!(app.get_point_note(), "Your own starting point is made: block 4 147 200. The wallet starts from it at the next unlock.");
        Ok(())
    }

    /// O65: the check code is shown only as six of the wallet's own words;
    /// and the address a payment names is said against the saved one.
    #[test]
    fn the_check_code_and_the_address_of_a_payment() {
        assert_eq!(code_line(&json!({"words": ["able", "bird", "cat", "dog", "egg", "fox"]})), "able – bird – cat – dog – egg – fox");
        for bad in [json!({"words": ["able", "bird", "cat", "dog", "egg"]}), json!({"words": ["able", "bird", "cat", "dog", "egg", "<b>"]}), json!({"words": ["able", "bird", "cat", "dog", "egg", ""]}), json!({})] {
            assert_eq!(code_line(&bad), "", "{bad}");
        }
        assert_eq!(address_note(None, false, "grin1a"), "Address declared in the payment");
        assert_eq!(address_note(Some("grin1a"), false, "grin1a"), "Address declared in the payment");
        assert_eq!(address_note(Some("grin1a"), true, "grin1a"), "The address of the payment is the one you checked with this contact");
        assert_eq!(address_note(Some("grin1a"), false, "grin1b"), "The payment names another address than the one saved for this contact");
        assert!(address_note(Some("grin1a"), true, "grin1b").starts_with("Careful: the payment names another address"));
    }

    /// O64: the text pasted for an invoice made here has to be a payer's
    /// answer, and in the window of an invoice - the answer to that one.
    #[test]
    fn the_answer_to_an_invoice_is_checked_before_the_wallet_is_asked() {
        let id = || Some("aa".to_string());
        assert_eq!(invoice_answer(Some("I2"), id(), Some("aa")), Ok("aa".to_string()));
        assert_eq!(invoice_answer(Some("I2"), id(), None), Ok("aa".to_string()));
        assert_eq!(invoice_answer(Some("I2"), id(), Some("bb")), Err("This answers another invoice"));
        assert_eq!(invoice_answer(Some("I2"), None, None), Err("The answer does not name its invoice"));
        for stage in [Some("S1"), Some("S2"), Some("I1"), Some("unknown"), None] {
            assert_eq!(invoice_answer(stage, id(), Some("aa")), Err("This is not a payer's answer to an invoice"), "{stage:?}");
        }
    }

    /// O63: a list of contacts typed as two columns: keys and addresses go
    /// line to line, empty key lines are passed over, an address may be
    /// missing; a wrong line is named and then nothing is asked at all.
    #[test]
    fn a_list_of_contacts_is_read_line_to_line() {
        let address = address_of_key(&[7; 32], false);
        let address = address.as_str();
        let list = contact_list("npub1aa\n\n  npub1bb  \nnpub1cc", &format!("\n\n{address}\n"), false);
        assert!(list.is_ok(), "{list:?}");
        let list = list.unwrap_or_default();
        let seen: Vec<(String, bool)> = list.iter().map(|p| (text(p, "npub").unwrap_or_default(), p.get("address").is_some())).collect();
        assert_eq!(seen, [("npub1aa".to_string(), false), ("npub1bb".to_string(), true), ("npub1cc".to_string(), false)]);
        assert_eq!(contact_list("npub1aa\nkey", "", false), Err("Line 2: a message key starts with npub1".to_string()));
        assert_eq!(contact_list("npub1aa\nnpub1bb", "\ngrin1broken", false), Err("Line 2: the address is broken or of the other network".to_string()));
        assert_eq!(contact_list("npub1aa", address, true), Err("Line 1: the address is broken or of the other network".to_string()), "an address of the other network");
        assert_eq!(contact_list(" \n", address, false), Err("There is no message key in the list".to_string()));
        let many = "npub1x\n".repeat(201);
        assert_eq!(contact_list(&many, "", false), Err("At most 200 contacts at once".to_string()));
        assert_eq!(contact_list(&"npub1x\n".repeat(200), "", false).map(|l| l.len()), Ok(200));
    }

    /// O73: what a "?" says opens in the help window, never as small print
    /// under the thing; the details are a window too, not a card that
    /// unfolds below the fold; the state stands above the money.
    #[test]
    fn help_and_details_open_in_windows_of_their_own() {
        let files = [include_str!("../ui/app.slint"), include_str!("../ui/flows.slint"), include_str!("../ui/pages.slint"), include_str!("../ui/parts.slint")];
        for text in files {
            for (at, _) in text.match_indices("Ask {") {
                let rest = text.get(at..).unwrap_or_default();
                let one = rest.get(..rest.find('}').unwrap_or(rest.len())).unwrap_or_default();
                assert!(one.contains("title:") && one.contains("text:"), "an Ask without its words: {one}");
            }
            for unfolding in ["ask.open", "if root.asked", "if root.point-asked", "if root.parts-asked"] {
                assert!(!text.contains(unfolding), "an answer that unfolds in place: {unfolding}");
            }
            assert!(!text.contains("sync-details"), "the details unfold in the page");
        }
        let app = files[0];
        assert!(app.contains("if Help.open: Rectangle"));
        assert!(app.contains("root.sheet == 15: SyncSheet"));
        assert!(app.contains("root.sheet == 16: SettingsSheet"));
        // the state is the first thing in the balance card, above "Available"
        let card = app.get(app.find("component BalanceCard").unwrap_or(0)..).unwrap_or_default();
        let (state, money) = (card.find("root.verified-chip").unwrap_or(usize::MAX), card.find("@tr(\"Available\")").unwrap_or(0));
        assert!(state < money);
        // the top row: the settings and the lock, nothing else
        assert!(!app.contains("Btn { text: Settings.russian ? \"RU\" : \"EN\""));
    }

    #[test]
    fn old_outputs_rescan_acknowledgement_keeps_the_wallet_open() -> Result<(), Box<dyn std::error::Error>> {
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer,
        );
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let left = std::rc::Rc::new(std::cell::Cell::new(false));
        let left_event = left.clone();
        app.on_leave(move || left_event.set(true));
        app.set_page(1);
        finish_output_rescan(&app, Some(&json!({"state":"done"})));
        assert!(!app.get_search_active());
        assert!(!app.get_search_feedback().is_empty());
        app.set_search_submitting(true);
        finish_output_rescan(&app, Some(&json!({"state":"reading", "next":0})));
        assert!(app.get_search_active());
        assert!(!app.get_search_submitting());
        assert_eq!(app.get_page(), 1);
        assert!(!left.get(), "scanning outputs cannot lock the wallet");
        Ok(())
    }

    /// Contact actions remain available from the full-width conversation,
    /// with a separate confirmation for deletion. Verification settings
    /// stay in Settings.
    #[test]
    fn contacts_and_their_conversation_are_laid_out_as_agreed() -> crate::checked::TestResult {
        use crate::checked::Checked;
        let app = include_str!("../ui/app.slint").replace("\r\n", "\n");
        let pages = include_str!("../ui/pages.slint");
        let panel = app.get(app.find("component ConversationCard").unwrap_or(0)..).unwrap_or_default();
        let panel = panel.get(..panel.find("\n}\n").unwrap_or(panel.len())).unwrap_or_default();
        for sign in ["@tr(\"Send GRIN\")", "Icons.edit; says: @tr(\"Change the contact's details\")", "Icons.trash; says: @tr(\"Delete the contact\")"] {
            assert!(panel.contains(sign), "{sign}");
        }
        assert!(!panel.contains("Sign {"), "the five signs of O63 are gone");
        assert!(panel.contains("menu := PopupWindow") && pages.contains("menu := PopupWindow"));
        assert!(!panel.contains("root.remove("), "a contact is never deleted without the window");
        assert!(app.contains("root.remove-asking >= 0 && root.remove-asking < root.contacts.length: Rectangle"));
        assert_eq!(app.matches("ask-remove(i) => { root.remove-asking = i; }").count(), 1, "the main screen asks in the window");
        assert!(!app.contains("ask-remove(i) => { root.contact-remove"));
        assert!(app.contains("root.menu-for >= 0 && root.menu-for < root.contacts.length: Rectangle"));
        let link = app.get(app.find("component LinkCard").unwrap_or(0)..).unwrap_or_default();
        let link = link.get(..link.find("\n}\n").unwrap_or(link.len())).unwrap_or_default();
        assert!(!link.contains("make-point"), "the own point is not on the main screen");
        let sync = app.get(app.find("component SyncSheet").unwrap_or(0)..).unwrap_or_default();
        let sync = sync.get(..sync.find("\n}\n").unwrap_or(sync.len())).unwrap_or_default();
        let settings = app.split("component SettingsSheet inherits Sheet").nth(1).checked()?.split("\n}\n").next().checked()?;
        // 0.5.2: Recovery keeps the message key and the contact book; of the
        // checkpoint tools only what earlier versions left behind is undone there
        let actions = ["save-book", "remove-waypoint", "decline-transfer", "retry-transfer"];
        for action in actions {
            assert!(settings.contains(&format!("root.{action}()")));
            assert!(!sync.contains(action));
        }
        for gone in ["recheck-history", "choose-comparison", "make-point", "save-checkpoint", "restore-release", "import-checkpoint", "rescan-outputs"] {
            assert!(!settings.contains(gone), "{gone} is back in Settings");
        }
        // 0.5.2B: and "Look for a copy on Nostr"
        assert!(settings.contains("Marketplace.backup(\"look\", false)"));
        assert_eq!(settings.matches("SettingsAction {").count(), actions.len() + 2, "the actions, “Bring a contact book” and the copy on Nostr");
        assert_eq!(settings.matches("explanation: @tr(").count(), actions.len() + 2);
        Ok(())
    }

    /// The host starts at zero on unlock, including when delivery beats the first UI refresh.
    #[test]
    fn new_messages_are_counted_from_what_was_seen() {
        let mut seen = std::collections::BTreeMap::<String, ReadMark>::new();
        assert_eq!(unread(&mut seen, "a", 4), 4, "arrivals before the first refresh are unread");
        seen.entry("a".into()).or_default().acknowledge(4);
        assert_eq!(unread(&mut seen, "a", 4), 0);
        assert_eq!(unread(&mut seen, "a", 6), 2);
        seen.entry("a".into()).or_default().acknowledge(5);
        assert_eq!(unread(&mut seen, "a", 6), 1, "older list cannot acknowledge the newer message");
        seen.entry("a".into()).or_default().acknowledge(7);
        assert_eq!(unread(&mut seen, "a", 6), 0, "a summary behind the actual display is harmless");
        assert_eq!(unread(&mut seen, "a", 8), 1);
        assert_eq!(unread(&mut seen, "a", 3), 3, "a new session starts at zero");
        seen.entry("a".into()).or_default().acknowledge(3);
        assert_eq!(unread(&mut seen, "a", 5), 2);
        assert_eq!(unread(&mut seen, "b", 9), 9);
    }

    #[test]
    fn signed_invoice_notice_expires_on_its_block_timeout_or_lock() -> Result<(), Box<dyn std::error::Error>> {
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer,
        );
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let start = Instant::now();
        let row = |id: &str| IncomingRow { slate_id: id.into(), kernel_height: Some(7), ..Default::default() };
        show_signed_notice(&app, "first".into(), start);
        let next = start + Duration::from_secs(1);
        show_signed_notice(&app, "next".into(), next);
        expire_signed_notice(&app, start + SIGNED_NOTICE_TIME, &[row("first")]);
        assert!(!app.get_signed_notice().is_empty());
        app.set_wait_note("A separate payment error".into());
        apply(&app, View { incoming: vec![row("next")], history_loaded: true, ..Default::default() });
        assert!(app.get_signed_notice().is_empty());
        assert_eq!(app.get_wait_note(), "A separate payment error");
        show_signed_notice(&app, "offline".into(), next);
        expire_signed_notice(&app, next + SIGNED_NOTICE_TIME, &[]);
        assert!(app.get_signed_notice().is_empty());
        show_signed_notice(&app, "closing".into(), next);
        end_session(Some(&app));
        assert!(app.get_signed_notice().is_empty());
        Ok(())
    }

    #[test]
    fn incoming_history_tracks_late_inclusion_reorg_and_reconnect() {
        let mut row = IncomingRow { abandoned: true, status: "preliminary".into(),
            kernel_height: Some(100), ..IncomingRow::default() };
        let late = incoming_words(&row, Some(101), 3, false);
        assert!(late.0.contains("2"), "{late:?}");
        assert_eq!(late.1, 2);
        row.abandoned = false;
        row.status = "confirmed".into();
        assert_eq!(incoming_words(&row, Some(110), 3, false).1, 1);
        assert_eq!(incoming_words(&row, Some(110), 3, true).1, 0);
        row.abandoned = true;
        row.kernel_height = None;
        assert_eq!(incoming_words(&row, Some(99), 3, false).0, tr("abandoned", "брошен"));
    }

    #[test]
    fn incoming_badges_survive_hidden_chats_and_missing_refreshes() -> Result<(), Box<dyn std::error::Error>> {
        use slint::Model;
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer,
        );
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        wire_chat_reader(&app);
        let viewport = app.global::<crate::ui::ChatRead>();
        let reported_visible = || viewport.invoke_displayed("Alice".into(), viewport.get_watermark());
        app.set_page(4);
        app.set_sheet(14);
        let contact = |key: &str| ContactRec {
            key: key.into(), npub: String::new(), shown: key.into(), raw_name: key.into(),
            glaux: false, needs_signed_invite: false, address: None, checked: false,
            phrase: contact_phrase::Phrase::Unavailable,
        };
        let view = |summaries| View {
            contacts_known: true,
            contacts: ["Alice", "Bob", "Chris"].into_iter().map(contact).collect(),
            summaries, chat: Some(("Alice".into(), Vec::new())), ..View::default()
        };
        let summary = |key: &str, count, last_at, received| ConversationSummary {
            key: key.into(), count, last_at, received: Some(received),
        };
        with(|f| f.chat = Some("Alice".into()));
        apply(&app, view(Some(vec![summary("Alice", 100, 1, 0)])));
        assert_eq!(app.get_unread_contacts(), 0);
        apply(&app, view(Some(vec![summary("Alice", 100, 2, 2), summary("Bob", 1, 3, 0), summary("Chris", 1, 4, 0)])));
        assert_eq!(app.get_contacts().iter().map(|c| c.unread).collect::<Vec<_>>(), [2, 0, 0]);
        assert_eq!(app.get_recent_contacts().row_data(0), Some(0), "unread before newer outgoing messages");
        apply(&app, view(None));
        assert_eq!(app.get_unread_contacts(), 2);
        apply(&app, View::default());
        assert_eq!(app.get_contacts().iter().map(|c| c.unread).collect::<Vec<_>>(), [2, 0, 0],
            "a failed address-book read keeps all three contacts and the unread badge");
        app.set_sheet(0);
        apply(&app, view(None));
        assert_eq!(app.get_unread_contacts(), 2, "a hidden window cannot clear the badge");
        app.show()?;
        apply(&app, view(None));
        assert_eq!(app.get_unread_contacts(), 2, "a visible window alone cannot clear the badge");
        app.global::<crate::ui::Settings>().set_choose_language(true);
        let mut covered = view(None);
        covered.chat = Some(("Alice".into(), vec![(false, 1, "first".into(), String::new())]));
        covered.chat_received = Some(1);
        apply(&app, covered);
        reported_visible();
        assert_eq!(app.get_unread_contacts(), 2, "an overlay covers the loaded conversation");
        app.global::<crate::ui::Settings>().set_choose_language(false);
        let mut displayed = view(None);
        displayed.chat = Some(("Alice".into(), vec![(false, 1, "first".into(), String::new())]));
        displayed.chat_received = Some(1);
        apply(&app, displayed);
        #[cfg(target_os = "android")]
        {
            reported_visible();
            assert_eq!(app.get_unread_contacts(), 2, "Android retains the badge until the Activity is ready");
            crate::mobile_visibility::focus_test_surface();
        }
        reported_visible();
        assert_eq!(app.get_unread_contacts(), 1, "the second incoming message was not in that snapshot");
        let mut displayed = view(None);
        displayed.chat = Some(("Alice".into(), vec![(false, 1, "first".into(), String::new()), (false, 2, "second".into(), String::new())]));
        displayed.chat_received = Some(2);
        apply(&app, displayed);
        reported_visible();
        assert_eq!(app.get_unread_contacts(), 0, "reading the conversation cleared its badge");
        app.hide()?;
        Ok(())
    }

    #[test]
    fn embedded_chat_shows_confirmed_payment_on_the_same_refresh() -> Result<(), Box<dyn std::error::Error>> {
        use slint::Model;

        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer,
        );
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        app.set_page(4);
        let key = "Alice";
        with(|f| f.chat = Some(key.into()));
        for _ in 0..2 {
            apply(&app, View {
                contacts_known: true,
                contacts: vec![ContactRec {
                    key: key.into(), npub: String::new(), shown: key.into(), raw_name: key.into(),
                    glaux: false, needs_signed_invite: false, address: None, checked: false,
                    phrase: contact_phrase::Phrase::Unavailable,
                }],
                chat: Some((key.into(), Vec::new())),
                history_loaded: true,
                history_tip: Some(1000),
                sends: vec![SendRow {
                    to: Some(key.into()), state: "confirmed".into(), amount: 500_000_000,
                    kernel_height: Some(990), ..Default::default()
                }],
                received: vec![ReceivedRow {
                    slate_id: "incoming".into(), from: key.into(), value: 250_000_000, at: 1, auto: false,
                }],
                incoming: vec![IncomingRow {
                    slate_id: "incoming".into(), kernel_height: Some(995), ..Default::default()
                }],
                ..Default::default()
            });
            let lines = app.get_chat_lines();
            let mut payments = lines.iter().filter(|line| line.kind == 1);
            assert!(payments.next().is_some_and(|line| line.mine && !line.warn && line.text.contains("0.5")));
            assert!(payments.next().is_some_and(|line| !line.mine && !line.warn && line.text.contains("0.25")));
            assert!(payments.next().is_none(), "refreshing again must not duplicate either payment");
        }
        Ok(())
    }

    /// O75: a payment to the contact stands among the messages by its time,
    /// each day has its line, and only payments to that contact are shown.
    #[test]
    fn payments_and_days_stand_among_the_messages() {
        let day = 86_400u64;
        let now = 10 * day + 3_600;
        let lines: Vec<Said> = vec![(false, 9 * day + 100, "hi".into(), String::new()), (true, 10 * day + 60, "sent".into(), "relay_accepted".into()), (false, now - 60, "got it".into(), String::new())];
        let send = |to: Option<&str>, state: &str, kernel: Option<u64>| SendRow { to: to.map(str::to_string), state: state.into(), amount: 500_000_000, kernel_height: kernel, ..SendRow::default() };
        let all = plaques(&[send(Some("k"), "confirmed", Some(990)), send(Some("k"), "cancelled", None), send(None, "confirmed", Some(995)), send(Some("j"), "prepared", None)], Some(1000), now);
        let pays = all.get("k").cloned().unwrap_or_default();
        assert_eq!(pays.len(), 1, "a cancelled one and one to nobody are not shown");
        assert_eq!(pays.first().map(|p| p.at), Some(now - 10 * 60), "ten blocks back, a minute a block");
        assert!(pays.first().is_some_and(|p| p.state.contains("990") && !p.warn), "a deep payment names its block");
        assert!(all.get("j").is_some_and(|p| p.first().is_some_and(|p| p.at == now && p.warn)), "under way: now, and not yet in a block");
        let view = chat_view(&lines, &pays, now, false);
        let kinds: Vec<i32> = view.iter().map(|l| l.kind).collect();
        assert_eq!(kinds, [2, 0, 2, 0, 1, 0], "the payment stands between the messages by its time");
        assert_eq!(view.first().map(|l| l.text.to_string()), Some(day_words(9 * day, now)));
        assert_eq!(view.get(2).map(|l| l.text.as_str() == tr("Today", "Сегодня")), Some(true));
        assert_eq!(day_words(9 * day + 5, now), tr("Yesterday", "Вчера"));
        assert_eq!(day_words(2 * day, now), "03.01.1970");
        // 0.5.2: a message says its date and time, the year only for another year
        let shown = chat_time(1_796_535_000, 1_796_540_000);
        assert!(shown.len() == 11 && shown.as_bytes().get(2) == Some(&b'.') && shown.as_bytes().get(8) == Some(&b':'), "{shown}");
        assert_eq!(chat_time(2 * day, 1_796_540_000).len(), 16);

        // 0.5.0: what the contact sent stands in the same conversation, on the contact's side
        let got = |slate: &str, from: &str, at: u64, auto: bool| ReceivedRow { slate_id: slate.into(), from: from.into(), value: 1_250_000_000, at, auto };
        let kept = |slate: &str, kernel: Option<u64>, abandoned: bool| IncomingRow { slate_id: slate.into(), value: 1_250_000_000, kernel_height: kernel, abandoned, ..IncomingRow::default() };
        let mut all = plaques(&[send(Some("k"), "confirmed", Some(990))], Some(1000), now);
        received_plaques(&mut all,
            &[got("in-block", "k", now - 5_000, false), got("auto", "k", now - 30, true), got("let-go", "k", now - 20, false), got("other", "j", now - 10, false), got("nobody", "", now, false)],
            &[kept("in-block", Some(995), false), kept("let-go", None, true), kept("other", None, false)], Some(1000), 10, false, now);
        let pays = all.get("k").cloned().unwrap_or_default();
        assert_eq!(pays.iter().map(|p| p.incoming).collect::<Vec<_>>(), [false, true, true], "the one let go is not shown");
        let in_block = pays.get(1).cloned().unwrap_or_default();
        assert_eq!((in_block.at, in_block.warn), (now - 5 * 60, false), "its block gives its time");
        assert!(in_block.text.contains("1.25"), "{}", in_block.text);
        let auto = pays.get(2).cloned().unwrap_or_default();
        assert_eq!((auto.at, auto.warn, auto.state.as_str()), (now - 30, false, tr("accepted automatically", "принят автоматически")));
        assert!(all.get("j").is_some_and(|p| p.first().is_some_and(|p| p.incoming && p.warn)), "answered, not in a block yet");
        assert!(!all.contains_key(""));
        let view = chat_view(&lines, &pays, now, false);
        let sides: Vec<(i32, bool)> = view.iter().filter(|l| l.kind == 1).map(|l| (l.kind, l.mine)).collect();
        assert_eq!(sides, [(1, true), (1, false), (1, false)], "sent is mine, received is theirs");
    }

    /// Completed and pending replacements from older wallets remain readable in history.
    #[test]
    fn a_payment_taken_back_says_so() -> Result<(), Box<dyn std::error::Error>> {
        use slint::Model;
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(slint::platform::software_renderer::RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let row = |op: &str, state: &str| SendRow { op: op.into(), state: state.into(), amount: 2_000_000_000, fee: 23_000_000, signed: true, slate_id: format!("s-{op}"), ..SendRow::default() };
        let plain = SendRow { direct: true, ..row("p", "finalized") };
        let going = SendRow { replaced_by: Some("b".into()), ..row("a", "finalized") };
        let taking = SendRow { replaces: Some("a".into()), ..row("b", "finalized") };
        let all = [plain.clone(), going.clone(), taking.clone()];
        assert_eq!(back_words(&plain, &all), None);
        assert_eq!(back_words(&going, &all), Some("being taken back — one of the two will be in a block"));
        assert_eq!(back_words(&taking, &all), None);
        let unresolved = [SendRow { state: "contested".into(), ..going.clone() },
                          SendRow { state: "contested".into(), ..taking.clone() }];
        assert_eq!((back_words(&unresolved[0], &unresolved), back_words(&unresolved[1], &unresolved)), (None, None));
        // the taking back is in a block
        let won = [SendRow { state: "contested".into(), replaced_by: None, ..going.clone() }, SendRow { state: "confirmed".into(), ..taking.clone() }];
        assert_eq!((back_words(&won[0], &won), back_words(&won[1], &won)), (Some("taken back — the money is yours again"), None));
        // the first payment is
        let lost = [SendRow { state: "confirmed".into(), replaced_by: None, ..going.clone() }, SendRow { state: "dead".into(), ..taking.clone() }];
        assert_eq!((back_words(&lost[0], &lost), back_words(&lost[1], &lost)), (None, Some("did not work: the payment reached a block first")));
        // a contested payment nothing replaced keeps the usual words
        assert_eq!(back_words(&row("c", "contested"), &[row("c", "contested")]), None);

        let incoming = vec![IncomingRow { value: 1, status: "waiting".into(), slate_id: "s-b".into(), ..IncomingRow::default() }];
        let to_contact = SendRow { signed: false, to: Some("key".into()), ..row("u", "prepared") };
        apply(&app, View { sends: vec![plain, going, taking, to_contact], incoming, history_tip: Some(20), k_conf: 10, ..View::default() });
        let rows = with(|f| f.op_rows.clone());
        assert!(rows.iter().filter(|r| matches!(r, OpRef::Signed { .. })).all(|r| !r.cancels()));
        assert!(rows.contains(&OpRef::Send("u".into())));
        assert_eq!(with(|f| f.direct_ops.iter().cloned().collect::<Vec<_>>()), ["p"]);
        let names: Vec<String> = app.get_all_ops().iter().map(|o| o.who.to_string()).collect();
        assert!(names.contains(&"To yourself: taking a payment back".to_string()), "{names:?}");
        assert_eq!(names.len(), 4, "its arrival has no line of its own");
        // O60: the doubt about Tor reaches the window to sign, with the ways out
        let down = crate::sync::Facts { answered: true, transport: crate::sync::Part { configured: true, phase: "down".into(), ..crate::sync::Part::default() }, ..crate::sync::Facts::default() };
        apply(&app, View { sync: down.clone(), ..View::default() });
        assert!(app.get_sign_tor_doubt().starts_with("Tor is not working on this device now. A payment signed now may wait"), "{}", app.get_sign_tor_doubt());
        assert!(!app.get_sign_bridges_offered(), "there is no probe helper on this test setup");
        apply(&app, View { sync: crate::sync::Facts { tor_off: true, ..down.clone() }, ..View::default() });
        assert_eq!(app.get_sign_tor_doubt(), "");
        crate::set_direct(true);
        apply(&app, View { sync: down, ..View::default() });
        crate::set_direct(false);
        assert_eq!(app.get_sign_tor_doubt(), "", "agreed for everything: nothing to ask");
        assert_eq!((resend_params("ab", true), resend_params("ab", false)), (json!({"op": "ab", "direct": true}), json!({"op": "ab"})));
        // K198: the kept agreement is said only where it matters
        assert!(direct_note(true, true, false).starts_with("You agreed"));
        assert_eq!((direct_note(true, false, false), direct_note(false, true, false), direct_note(true, true, true)), ("", "", ""));
        Ok(())
    }

    /// K196: a payment the wallet made to itself - collecting outputs - is
    /// one line: what left is the fee, and its arrival has no line of its
    /// own. Another payment under another number is not touched, and what
    /// the owner is asked says how many, into what, and for what fee.
    #[test]
    fn a_payment_to_itself_is_one_line() -> Result<(), Box<dyn std::error::Error>> {
        use slint::Model;
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(slint::platform::software_renderer::RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let send = |op: &str, slate: &str| SendRow { op: op.into(), state: "confirmed".into(), amount: 7_987_000_000, fee: 13_000_000, kernel_height: Some(50), slate_id: slate.into(), ..SendRow::default() };
        // blocks well above anything another test hides the history through (O50): that setting is one for the program
        let came = |slate: &str, value: u64| IncomingRow { value, status: "confirmed".into(), slate_id: slate.into(), kernel_height: Some(50), ..IncomingRow::default() };
        let sends = vec![send("a", "s1"), send("b", "s2"), send("c", "")];
        // K200: the sender's text is offered for the payment whose text the wallet keeps - not for one given up
        let incoming = vec![came("s1", 7_987_000_000), IncomingRow { request_kept: true, ..came("s9", 4) }, came("", 6), IncomingRow { request_kept: true, abandoned: true, ..came("s8", 2) }];
        assert_eq!(to_self(&sends, &incoming).into_iter().collect::<Vec<_>>(), ["s1"]);
        apply(&app, View { sends, incoming, history_tip: Some(70), k_conf: 10, ..View::default() });
        let mut lines: Vec<(String, String)> = app.get_all_ops().iter().map(|o| (o.who.to_string(), o.amount.to_string())).collect();
        lines.sort();
        assert_eq!(
            lines,
            [
                ("Incoming".to_string(), "+0.000000002".to_string()),
                ("Incoming".to_string(), "+0.000000004".to_string()),
                ("Incoming".to_string(), "+0.000000006".to_string()),
                ("Payment".to_string(), "−8.00".to_string()),
                ("Payment".to_string(), "−8.00".to_string()),
                ("To yourself: outputs collected".to_string(), "−0.013".to_string()),
            ]
        );
        assert_eq!(with(|f| f.requests.iter().cloned().collect::<Vec<_>>()), ["s9"]);
        let asked = collect_words(3, 7_987_000_000, 13_000_000);
        assert!(asked.starts_with("Collect 3 outputs into one of 7.987 GRIN? The fee is 0.013 GRIN."), "{asked}");
        Ok(())
    }

    /// A sum shown while the search for old outputs is still running says so:
    /// it may grow, and nobody should take it for the whole balance.
    #[test]
    fn a_balance_under_search_says_it_is_not_final() -> Result<(), Box<dyn std::error::Error>> {
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(slint::platform::software_renderer::RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        apply(&app, View { balance: Some((6_217_000_000, 0, 0, true)), ..View::default() });
        assert_eq!(app.get_balance(), "6.217");
        assert!(app.get_balance_note().contains("the search for your money is still running"), "{}", app.get_balance_note());
        apply(&app, View { balance: Some((6_218_000_000, 0, 0, false)), ..View::default() });
        assert_eq!(app.get_balance(), "6.218");
        assert!(!app.get_balance_note().contains("search"), "{}", app.get_balance_note());
        Ok(())
    }

    /// The paying window shows the wallet's answer about an invoice whole
    /// or not at all: an amount, a fee, their sum, the cutoff, and whether
    /// it is paid already. A missing or misshapen part, an amount of zero
    /// or a sum that does not fit leave nothing to show.
    #[test]
    fn an_invoice_is_shown_whole_or_not_at_all() {
        let whole = json!({ "slate_id": "aa", "amount": "2000000000", "fee": "23500000", "ttl_cutoff_height": 0, "paid_op": null });
        assert_eq!(invoice_numbers(&whole), Some(InvoiceNumbers { amount: 2_000_000_000, fee: 23_500_000, total: 2_023_500_000, cutoff: 0, paid: false }));
        let with_field = |key: &str, value: Value| {
            let mut changed = whole.clone();
            if let Some(fields) = changed.as_object_mut() {
                fields.insert(key.to_string(), value);
            }
            changed
        };
        let mut paid = with_field("paid_op", json!("00112233445566778899aabbccddeeff"));
        if let Some(fields) = paid.as_object_mut() {
            fields.insert("ttl_cutoff_height".to_string(), json!(1234));
        }
        assert_eq!(invoice_numbers(&paid).map(|n| (n.paid, n.cutoff)), Some((true, 1234)));
        for (key, bad) in [
            ("amount", json!(null)),
            ("amount", json!("0")),
            ("amount", json!(2_000_000_000u64)),
            ("amount", json!("2.0")),
            ("fee", json!(null)),
            ("fee", json!("-1")),
            ("fee", json!(u64::MAX.to_string())),
            ("ttl_cutoff_height", json!(null)),
            ("ttl_cutoff_height", json!("12")),
            ("paid_op", json!(true)),
            ("paid_op", json!("")),
        ] {
            assert_eq!(invoice_numbers(&with_field(key, bad.clone())), None, "{key} = {bad}");
        }
        for key in ["amount", "fee", "ttl_cutoff_height", "paid_op"] {
            let mut missing = whole.clone();
            missing.as_object_mut().map(|fields| fields.remove(key));
            assert_eq!(invoice_numbers(&missing), None, "without {key}");
        }
    }

    /// Paying holds the wallet to both numbers the window showed: the
    /// amount and the fee, as the most the user agreed to.
    #[test]
    fn paying_an_invoice_names_the_amount_and_the_fee_shown() {
        let flow = InvoiceFlow { request_id: None, existing_op: None, slate: "BEGINSLATEPACK. x. ENDSLATEPACK.".into(), amount: 1_500_000_000, fee: 23_500_000 };
        assert_eq!(
            invoice_pay_params(&flow),
            json!({ "slate": "BEGINSLATEPACK. x. ENDSLATEPACK.", "max_amount": "1500000000", "max_fee": "23500000" })
        );
    }

    /// A paid invoice is not said to be "going to the network": this
    /// wallet does not send it. Every other state reads as for a payment.
    #[test]
    fn a_paid_invoice_is_not_said_to_be_on_its_way() {
        assert_eq!(invoice_reply_title(false), tr("Reply ready — send it to the invoice issuer", "Ответ готов — передайте его тому, кто выставил счёт"));
        assert_eq!(invoice_reply_title(true), tr("Saved reply — send it to the invoice issuer", "Ответ сохранён — передайте его тому, кто выставил счёт"));
        assert_ne!(send_state("finalized", true, false).0, send_state("finalized", false, false).0);
        for state in ["prepared", "cancelled", "unknown", "confirmed", "contested", "dead", "?"] {
            assert_eq!(send_state(state, true, false), send_state(state, false, false), "{state}");
        }
    }

    /// Every payment that holds money without a signature has a line in
    /// «Ждут вас» with a way out of it, whoever prepared it and whenever:
    /// a held reply is signed or cancelled; a payment sent to a contact can
    /// be cancelled before the contact answers; one passed on by hand can
    /// be continued or cancelled without this window having prepared it; a
    /// payment locked after a restore has its own line and is never
    /// offered for a signature. What is signed, cancelled or released has
    /// none.
    #[test]
    fn nothing_prepared_is_left_without_a_way_out() {
        let row = |state: &str, held: bool, locked: bool, to: Option<&str>| SendRow {
            op: "aa".into(),
            state: state.into(),
            amount: 1,
            fee: 1,
            held,
            invoice: false,
            locked,
            session_expired: false,
            to: to.map(str::to_string),
            kernel_height: None,
            signed: false,
            made: None,
            slate_id: String::new(),
            replaces: None,
            replaced_by: None,
            direct: false,
            ..SendRow::default()
        };
        let kind = |row: &SendRow| match wait_of(row) {
            None => "none",
            Some(Wait::Sign(_)) => "sign",
            Some(Wait::Reply(_)) => "reply",
            Some(Wait::Sent(_)) => "sent",
            Some(Wait::Locked { .. }) => "locked",
            Some(Wait::Incoming(_)) => "incoming",
            Some(Wait::Unsent(_)) => "unsent",
            Some(Wait::Point(_)) => "point",
            Some(Wait::KernelHistory { .. }) => "kernel history",
        };
        assert_eq!(kind(&row("prepared", false, false, None)), "reply");
        assert_eq!(kind(&row("prepared", false, false, Some("bb"))), "sent");
        assert_eq!(kind(&row("prepared", true, false, Some("bb"))), "sign");
        assert_eq!(kind(&row("prepared", true, false, None)), "sign");
        for (held, to) in [(false, None), (true, None), (false, Some("bb")), (true, Some("bb"))] {
            assert_eq!(kind(&row("prepared", held, true, to)), "locked", "{held} {to:?}");
        }
        for state in ["cancelled", "released", "unknown", "finalized", "confirmed", "contested", "dead", ""] {
            assert_eq!(kind(&row(state, true, true, Some("bb"))), "none", "{state}");
        }
    }

    /// A payment from before a restore is neither "waiting for a reply"
    /// nor "cancelled" on the screen, before the reserve is released or
    /// after; and letting it go says so to the wallet, which an ordinary
    /// cancel never does.
    #[test]
    fn a_payment_from_before_a_restore_is_called_what_it_is() {
        let waiting = send_state("prepared", false, false).0;
        let cancelled = send_state("cancelled", false, false).0;
        let locked = send_state("prepared", false, true).0;
        let released = send_state("released", false, false).0;
        assert!(locked != waiting && locked != cancelled && released != cancelled && released != locked);
        assert_eq!(send_state("released", false, true).0, released);
        assert_eq!(cancel_params("aa", false), json!({ "op": "aa" }));
        assert_eq!(cancel_params("aa", true), json!({ "op": "aa", "release_locked": true }));
    }

    #[test]
    fn ended_signing_sessions_are_distinct_from_uncertain_and_saved_results() -> crate::checked::TestResult {
        use crate::checked::{Checked, TestFailure};
        let history = json!({
            "sends": [
                {"op":"a","state":"prepared","locked":true,"session_expired":true,"reply_held":true},
                {"op":"b","state":"unknown"},
                {"op":"c","state":"finalized","signed":true}
            ],
            "incoming": [
                {"slate_id":"i","session_expired":true},
                {"slate_id":"j","signature_unknown":true},
                {"slate_id":"k","status":"confirmed","kernel_height":10}
            ]
        });
        let view = gather_from(None, None, false, |method, _| Ok(if method == "paycore.history" { history.clone() } else { Value::Null }));
        let [held, uncertain, saved] = view.sends.as_slice() else {
            return Err(TestFailure::new("expected three outgoing rows"));
        };
        assert!(matches!(wait_of(held), Some(Wait::Locked { session_expired: true, .. })));
        assert!(wait_of(uncertain).is_none());
        assert!(wait_of(saved).is_none());
        assert_ne!(outgoing_words(held), outgoing_words(uncertain));
        assert_ne!(outgoing_words(uncertain), outgoing_words(saved));
        let words = |i| -> crate::checked::TestResult<_> {
            Ok(incoming_words(view.incoming.get(i).checked()?, Some(12), 2, false))
        };
        assert_ne!(words(0)?, words(1)?);
        assert_ne!(words(1)?, words(2)?);
        Ok(())
    }

    #[test]
    fn balance_and_verified_status_belong_to_one_wallet_state() {
        // During the refresh an ordinary sync completes. Before it the
        // balance was seven and the wallet behind, afterwards zero and at tip.
        let mut synchronized = false;
        let view = gather_from(None, None, false, |method, _params| {
            let spendable = if synchronized { "0" } else { "7" };
            let balance = json!({"spendable":spendable,"reserved":"0","immature":"0","incomplete":false});
            let status = json!({"state":if synchronized {"at_tip"} else {"behind"},
                                "tip_height":if synchronized {11} else {10},"selected_height":11,
                                "confirmed_time":1800000000,"balance":balance});
            let reply = match method {
                "paycore.balance" => balance,
                "paycore.wallet.chain_status" => status,
                _ => return Ok(Value::Null),
            };
            synchronized = true;
            Ok(reply)
        });
        let seen = view.balance.zip(view.sync.state).map(|(b, state)| (b.0, state));
        assert!(matches!(seen, Some((7, ref s)) if s == "behind")
             || matches!(seen, Some((0, ref s)) if s == "at_tip"), "{seen:?}");
    }

    /// 0.4.9B: the wallet's own record of the balance is read before the
    /// question the chain process answers itself, and the first read of an
    /// opening does not ask that question at all. A chain process busy
    /// applying its kept blocks does not hold the window back.
    #[test]
    fn an_opening_reads_the_balance_without_asking_the_chain_process() {
        let read = |opening: bool| {
            let mut asked = Vec::new();
            let view = gather_from(None, None, opening, |method, _params| {
                asked.push(method.to_string());
                match method {
                    "paycore.wallet.chain_status" => Ok(json!({"state":"unknown",
                        "balance":{"spendable":"7","reserved":"0","immature":"0","incomplete":false}})),
                    // the chain process does not answer
                    "paycore.chain.checkpoint_control" => Err(CallError::Gone),
                    _ => Ok(Value::Null),
                }
            });
            (view.balance.map(|balance| balance.0), view.sync.state, asked)
        };
        let (balance, state, asked) = read(true);
        assert_eq!((balance, state.as_deref()), (Some(7), Some("unknown")));
        assert!(!asked.iter().any(|method| method == "paycore.chain.checkpoint_control"), "{asked:?}");
        let (balance, _, asked) = read(false);
        assert_eq!(balance, Some(7));
        let at = |name: &str| asked.iter().position(|method| method == name);
        assert!(at("paycore.wallet.chain_status").is_some()
            && at("paycore.wallet.chain_status") < at("paycore.chain.checkpoint_control"), "{asked:?}");
    }

    /// The two words asked for are always two different ones among the
    /// wallet's words: 24, and 12 or 18 since 0.5.2.
    #[test]
    fn the_two_words_asked_for_are_different_and_among_the_24() {
        let mut seen = std::collections::BTreeSet::new();
        for from in (0..5000u32).chain([u32::MAX, u32::MAX - 1, 999_999_999]) {
            let (a, b) = super::two_places(from, 24);
            assert!((1..=24).contains(&a) && (1..=24).contains(&b) && a != b, "{from}: {a} {b}");
            seen.insert((a, b));
            for count in [12, 18] {
                let (a, b) = super::two_places(from, count);
                let top = i32::try_from(count).unwrap_or(0);
                assert!((1..=top).contains(&a) && (1..=top).contains(&b) && a != b, "{from} of {count}: {a} {b}");
            }
        }
        // not always the same two
        assert!(seen.len() > 400, "{}", seen.len());
    }
}

#[cfg(test)]
mod part_tests {
    /// O42, K189, K193: what is switched off is not started. Nostr off
    /// takes the message program out. Tor off is said with the chain
    /// program's flag and the programs that need Tor stay named - the
    /// wallet process holds them back until the switch is turned; without
    /// a chain program there is no flag, and they are taken out. The
    /// consent to the direct way is passed as it stands; nothing is said
    /// twice, and nothing about the chain without a chain program.
    #[test]
    fn what_is_switched_off_is_not_started() {
        let v = |words: &[&str]| -> Vec<String> { words.iter().map(|w| (*w).to_string()).collect() };
        let all = v(&["--profile", "p", "--chain", "c", "--onion", "o", "--transport", "m", "--relay", "wss://r"]);
        assert_eq!(crate::chosen_args(&all, false, false, false), all);
        assert_eq!(crate::chosen_args(&all, true, false, false), v(&["--profile", "p", "--chain", "c", "--onion", "o", "--transport", "m", "--relay", "wss://r", "--chain-direct-post"]));
        assert_eq!(crate::chosen_args(&all, false, false, true), v(&["--profile", "p", "--chain", "c", "--onion", "o", "--transport", "m", "--relay", "wss://r", "--nostr-off"]));
        assert_eq!(crate::chosen_args(&all, false, true, false), v(&["--profile", "p", "--chain", "c", "--onion", "o", "--transport", "m", "--relay", "wss://r", "--chain-no-tor"]));
        assert_eq!(crate::chosen_args(&all, true, true, true), v(&["--profile", "p", "--chain", "c", "--onion", "o", "--transport", "m", "--relay", "wss://r", "--chain-no-tor", "--chain-direct-post", "--nostr-off"]));
        // from arguments that already carry the flags: once, and only what is chosen now
        let flagged = v(&["--profile", "p", "--chain", "c", "--chain-no-tor", "--chain-direct-post", "--onion", "o"]);
        assert_eq!(crate::chosen_args(&flagged, false, false, false), v(&["--profile", "p", "--chain", "c", "--onion", "o"]));
        assert_eq!(crate::chosen_args(&flagged, true, true, false), v(&["--profile", "p", "--chain", "c", "--onion", "o", "--chain-no-tor", "--chain-direct-post"]));
        // no chain program: nothing is said about it
        let bare = v(&["--profile", "p", "--transport", "m", "--relay", "wss://r"]);
        assert_eq!(crate::chosen_args(&bare, true, true, false), v(&["--profile", "p"]));
        // a name at the very end, without its value, is dropped alone
        assert_eq!(crate::chosen_args(&v(&["--profile", "p", "--onion"]), false, true, false), v(&["--profile", "p"]));
    }
}

#[cfg(test)]
mod payment_line_tests {
    use super::*;

    #[test]
    fn historical_kernel_confirmation_never_shows_an_archive_bound_as_a_block() {
        let exact = SendRow {
            state: "confirmed".into(),
            kernel_from_history: true,
            kernel_height: Some(100),
            ..SendRow::default()
        };
        assert_eq!(outgoing_caption(&exact, Some(111)).0, "Kernel proved in history · confirmations: 12");
        assert_eq!(exact.exact_kernel_height(), Some(100));
        let bound = SendRow { kernel_height_bound: true, ..exact };
        assert_eq!(outgoing_caption(&bound, Some(111)).0, "Kernel proved in history · at least 11 confirmations");
        let archived_change = SendRow { kernel_from_history: false, ..bound.clone() };
        assert_eq!(outgoing_caption(&archived_change, Some(111)).0, "found by the search for old money · in the chain by block 100");
        assert_eq!(archived_change.exact_kernel_height(), None);
        assert_eq!(bound.exact_kernel_height(), None);
    }

    /// K190: the block a payment is in counts as its first confirmation;
    /// an incoming payment says how many it has of how many make it
    /// "received", and nothing is counted without both blocks.
    #[test]
    fn confirmations_are_counted_and_said() {
        assert_eq!(confirmations(Some(100), Some(100)), Some(1));
        assert_eq!(confirmations(Some(100), Some(109)), Some(10));
        assert_eq!(confirmations(Some(101), Some(100)), None, "a block above the tip");
        assert_eq!(confirmations(None, Some(100)), None);
        assert_eq!(confirmations(Some(100), None), None);
        let row = |status: &str, kernel: Option<u64>| IncomingRow { value: 5, status: status.into(), slate_id: "a".into(), kernel_height: kernel, ..IncomingRow::default() };
        assert_eq!(incoming_words(&row("preliminary", Some(100)), Some(102), 10, false), ("in a block · confirmations: 3 of 10".into(), 2));
        assert_eq!(incoming_words(&row("confirmed", Some(100)), Some(111), 10, false), ("received · in block 100".into(), 1));
        assert_eq!(incoming_words(&row("confirmed", None), Some(111), 10, false), ("received".into(), 1));
        assert_eq!(incoming_words(&row("preliminary", None), Some(111), 10, false), ("preliminary".into(), 2));
        assert_eq!(incoming_words(&row("not_confirmed", Some(100)), Some(111), 10, false), ("not in a block yet".into(), 2));
        // O44: catching up is not "unconfirmed" for a payment that is in a block
        assert_eq!(incoming_words(&row("preliminary", Some(100)), Some(102), 10, true), ("in a block · the wallet is catching up with the tip".into(), 0));
        assert_eq!(incoming_words(&row("not_confirmed", None), Some(102), 10, true), ("not in a block yet".into(), 2));
        assert_eq!(incoming_words(&row("confirmed", Some(100)), Some(111), 10, true).1, 0, "an old confirmed snapshot cannot certify the current branch");
        // O50: hidden is what has ended at or below that block - never
        // what is under way, and nothing while nothing was hidden
        assert_eq!((hidden(7, 0), hidden(0, 0), hidden(7, 7), hidden(8, 7), hidden(u64::MAX, 7), hidden(0, 7)), (false, false, true, false, false, true));
        // O49: money with no payment record has its words, and every
        // operation its place in time
        let found = |height: u64, by_search: bool, coinbase: bool| FoundRow { value: 5, height, by_search, coinbase, ..FoundRow::default() };
        assert_eq!(found_words(&found(100, false, false), Some(111), 10, false), ("received · in block 100".into(), 1));
        assert_eq!(found_words(&found(100, false, false), Some(102), 10, false), ("in a block · confirmations: 3 of 10 · no payment record".into(), 2));
        assert_eq!(found_words(&found(100, false, true), Some(111), 10, false), ("a block reward · in block 100".into(), 1));
        assert_eq!(found_words(&found(100, false, false), Some(102), 10, true), ("in a block · the wallet is catching up with the tip · no payment record".into(), 0));
        assert_eq!(found_words(&found(100, true, false), Some(111), 10, false), ("found by the search for old money · in the chain by block 100".into(), 1));
        assert_eq!(found_words(&found(100, false, false), None, 10, false), ("in a block · no payment record".into(), 2));
        assert_eq!(found_words(&found(100, false, false), Some(100), 0, false).1, 1, "one confirmation is the least");
        assert_eq!((op_time(Some(7), Some(5), true), op_time(None, Some(5), true), op_time(None, Some(5), false), op_time(None, None, false)), (7, u64::MAX, 5, 0));
        // O47: the time of this opening
        assert_eq!((span_words(0), span_words(45), span_words(192), span_words(3725)), ("0 s".into(), "45 s".into(), "3 min 12 s".into(), "1 h 02 min".into()));
        assert_eq!(opening_time(false, 65, None), ("since opening: 1 min 05 s".into(), None));
        assert_eq!(opening_time(true, 192, None), ("synced in 3 min 12 s".into(), Some(192)));
        // once reached it stays, whatever happens later
        assert_eq!(opening_time(true, 900, Some(192)), ("synced in 3 min 12 s".into(), Some(192)));
        assert_eq!(opening_time(false, 900, Some(192)), ("synced in 3 min 12 s".into(), Some(192)));
        // K192: the agreement to the direct way is said only when given
        assert_eq!(resend_params("ab", false), json!({ "op": "ab" }));
        assert_eq!(resend_params("ab", true), json!({ "op": "ab", "direct": true }));
        let expired = IncomingRow { abandoned: true, ..row("not_confirmed", None) };
        assert_eq!(incoming_words(&expired, Some(111), 10, false), ("abandoned".into(), 0));
        let mined_late = IncomingRow { abandoned: true, ..row("confirmed", Some(100)) };
        assert_eq!(incoming_words(&mined_late, Some(111), 10, false), ("received · in block 100".into(), 1));
    }
}

#[cfg(test)]
mod gauge_tests {
    use super::gauge;

    #[test]
    fn the_scale_runs_from_the_start_of_the_opening_to_the_tip() {
        // at the tip from the start: a day of blocks, all of it checked
        assert_eq!(gauge(4_118_626, 4_118_626, 4_118_626), (4_117_186, 4_118_626, 1.0));
        // catching up from far behind: the scale starts where the wallet started
        let (from, tip, share) = gauge(4_000_000, 4_050_000, 4_100_000);
        assert_eq!((from, tip), (4_000_000, 4_100_000));
        assert!((share - 0.5).abs() < 1e-6);
        // a young chain and a wallet ahead of the chosen tip stay on the scale
        assert_eq!(gauge(10, 12, 11), (0, 11, 1.0));
    }
}

/// 0.5.2A «Лента»: the names of the contacts, in the order of the list.
fn contact_names() -> Vec<String> {
    with(|f| f.contacts.iter().map(|c| c.raw_name.clone()).collect())
}

/// 0.5.2A: what the line finds for the words: the command it read first,
/// then the contact it names, then the places of the wallet.
fn command_hits(text: &str) -> Vec<crate::ui::CommandHit> {
    use crate::commands::Command;
    let hit = |title: String, note: &str, id: String| crate::ui::CommandHit { title: title.into(), note: note.into(), id: id.into() };
    let names = contact_names();
    let mut hits = Vec::new();
    let read = crate::commands::parse(text, &names);
    if let Some(command) = &read {
        let says = crate::commands::describe(command, &names, |en, ru| tr(en, ru).to_string());
        hits.push(hit(says, tr("opens the window to check it", "откроет окно для проверки"), "run".into()));
    }
    if !matches!(read, Some(Command::Pay { .. } | Command::Invoice { .. })) {
        if let Some((i, name)) = crate::commands::named(text, &names).and_then(|i| names.get(i).map(|n| (i, n.clone()))) {
            hits.push(hit(name.clone(), tr("pay", "заплатить"), format!("pay:{i}")));
            hits.push(hit(name, tr("write", "написать"), format!("chat:{i}")));
        }
    }
    let shown = read.as_ref().map_or("", crate::commands::place_of);
    for place in crate::commands::places(text).into_iter().filter(|p| p.id != shown) {
        if hits.len() >= 8 {
            break;
        }
        hits.push(hit(place.title.to_string(), place.note, place.id.to_string()));
    }
    hits
}

/// 0.5.2A: one of the line's finds, picked: the window it names opens, or
/// the part of the settings; a command opens its window to check it.
fn pick_place(app: &App, id: &str) {
    let commands = app.global::<crate::ui::Commands>();
    if id == "run" {
        let text = commands.get_text();
        commands.set_open(false);
        run_command(app, &text);
        return;
    }
    if app.get_page() != 1 || app.get_sheet() != 0 || app.get_sheet_busy() {
        return;
    }
    commands.set_open(false);
    commands.set_text(SharedString::new());
    commands.set_selected(0);
    app.set_sheet_error(SharedString::new());
    let modules = |view: i32| {
        let m = app.global::<crate::ui::Marketplace>();
        m.set_modules_view(view);
        m.set_modules_open(true);
    };
    let settings = |pane: i32| {
        commands.set_settings_pane(pane);
        app.set_sheet(16);
    };
    if let Some(i) = id.strip_prefix("pay:").and_then(|i| i.parse::<i32>().ok()) {
        app.invoke_contact_pay(i);
        return;
    }
    if let Some(i) = id.strip_prefix("chat:").and_then(|i| i.parse::<i32>().ok()) {
        app.invoke_open_chat(i);
        return;
    }
    match id {
        "send" => {
            app.set_send_to(-1);
            app.set_sheet(1);
        }
        "receive" | "invoice" => {
            app.global::<crate::ui::InvoiceFor>().set_name(SharedString::new());
            commands.set_invoice_amount(SharedString::new());
            app.set_sheet(4);
        }
        "contacts" => app.set_sheet(14),
        "my-contact" => app.set_sheet(23),
        "message-key" => app.set_sheet(26),
        "glaux" => app.global::<crate::ui::Glaux>().invoke_open(),
        "relays" => app.set_sheet(20),
        "tor" => app.invoke_open_tor(),
        "sync" => app.set_sheet(15),
        "password" => app.set_sheet(7),
        "coins" => app.set_sheet(13),
        "find-coins" => app.set_sheet(22),
        "problems" => app.set_sheet(19),
        "board" => modules(1),
        "exchange" => modules(2),
        "appearance" => settings(0),
        "security" => settings(1),
        "connection" => settings(2),
        "payments" => settings(3),
        "recovery" => settings(4),
        "updates" => settings(5),
        "settings" => settings(-1),
        "lock" => app.invoke_leave(),
        _ => {}
    }
}

/// 0.5.2A «Лента»: the line of plain commands and the wallets on the rail.
pub(crate) fn wire_commands(app: &App) {
    let commands = app.global::<crate::ui::Commands>();
    commands.on_guess(|text| {
        let names = contact_names();
        crate::commands::parse(&text, &names)
            .map(|command| crate::commands::describe(&command, &names, |en, ru| tr(en, ru).to_string()))
            .unwrap_or_default()
            .into()
    });
    commands.on_printable(|text| crate::commands::printable(&text));
    commands.on_search(|text| model(command_hits(&text)));
    let weak = app.as_weak();
    commands.on_pick(move |id| {
        if let Some(app) = weak.upgrade() {
            pick_place(&app, &id);
        }
    });
    let weak = app.as_weak();
    commands.on_enter(move || {
        let Some(app) = weak.upgrade() else { return };
        let commands = app.global::<crate::ui::Commands>();
        let hits = command_hits(&commands.get_text());
        let chosen = usize::try_from(commands.get_selected()).unwrap_or(0).min(hits.len().saturating_sub(1));
        if let Some(hit) = hits.get(chosen) {
            pick_place(&app, &hit.id);
        }
    });
    let weak = app.as_weak();
    commands.on_run(move |text| {
        if let Some(app) = weak.upgrade() {
            run_command(&app, &text);
        }
    });
    let weak = app.as_weak();
    commands.on_switch_wallet(move |number| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 1 || app.get_busy() {
            return;
        }
        let Ok(number) = u32::try_from(number) else { return };
        // the open wallet locks first; the chosen one then asks for its password
        with(|f| { f.switch_to = Some(number); f.switch_password = Zeroizing::new(String::new()); });
        app.invoke_leave();
    });
    // 0.5.2B-ref: the same with the password of the chosen wallet typed over the feed
    let weak = app.as_weak();
    commands.on_switch_wallet_with(move |number, password| {
        let Some(app) = weak.upgrade() else { return };
        let password = Zeroizing::new(password.to_string());
        app.global::<crate::ui::Commands>().set_switch_ask(0);
        if app.get_page() != 1 || app.get_busy() || password.is_empty() {
            return;
        }
        let Some(number) = u32::try_from(number).ok().filter(|number| *number > 0) else { return };
        with(|f| { f.switch_to = Some(number); f.switch_password = password; });
        app.invoke_leave();
    });
}

/// What the line asked for: the window that checks it opens, filled in.
fn run_command(app: &App, text: &str) {
    use crate::commands::Command;
    let names = contact_names();
    let Some(command) = crate::commands::parse(text, &names) else { return };
    if app.get_page() != 1 || app.get_sheet() != 0 || app.get_sheet_busy() {
        return;
    }
    let commands = app.global::<crate::ui::Commands>();
    commands.set_open(false);
    commands.set_text(SharedString::new());
    app.set_sheet_error(SharedString::new());
    let modules = |view: i32| {
        let m = app.global::<crate::ui::Marketplace>();
        m.set_modules_view(view);
        m.set_modules_open(true);
    };
    match command {
        Command::Pay { to, amount } => {
            match to.and_then(|i| i32::try_from(i).ok()) {
                Some(i) => app.invoke_contact_pay(i),
                None => {
                    app.set_send_to(-1);
                    app.set_sheet(1);
                }
            }
            if let Some(amount) = amount {
                app.set_send_amount(amount.into());
            }
        }
        Command::Invoice { amount, .. } => {
            app.global::<crate::ui::InvoiceFor>().set_name(SharedString::new());
            commands.set_invoice_amount(amount.unwrap_or_default().into());
            app.set_sheet(4);
        }
        Command::Receive => {
            app.global::<crate::ui::InvoiceFor>().set_name(SharedString::new());
            app.set_sheet(4);
        }
        Command::FindCoins => app.set_sheet(22),
        Command::Board => modules(1),
        Command::Exchange => modules(2),
        Command::Settings => app.set_sheet(16),
    }
}

/// 0.5.2A: after a lock asked for by the rail, the chosen wallet: another
/// one opens on the page of the password, 0 makes room for a new one.
fn switch_after_lock(app: &App) -> bool {
    // the password goes with this switch only: taken out whatever follows
    let password = with(|f| std::mem::take(&mut f.switch_password));
    let Some(number) = with(|f| f.switch_to.take()) else { return false };
    let Some(notes) = with(|f| f.notes.clone()) else { return false };
    if number != 0 && !password.is_empty() {
        open_wallet_with(app, number, &notes, password);
        return true;
    }
    if number == 0 {
        if let Some(free) = crate::wallets::first().and_then(|first| crate::wallets::free(&first)) {
            open_wallet(app, free, &notes);
        }
    } else {
        open_wallet(app, number, &notes);
    }
    true
}

#[cfg(all(test, feature = "layout-audit"))]
mod mini_compare_tests {
    use super::*;
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};

    /// 0.5.2B: the check code is compared from the conversation on the main
    /// screen as from its own window.
    #[test]
    fn the_check_code_opens_from_the_conversation_on_the_main_screen() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::mini_compare_tests::the_check_code_opens_from_the_conversation_on_the_main_screen")? {
            return Ok(());
        }
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        wire_more(&app);
        app.set_page(1);
        app.set_live(true);
        app.set_nostr_on(true);
        app.set_identity_made(true);
        app.set_address_full(crate::SAMPLE_ADDRESS.into());
        let npub = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";
        apply(&app, View {
            contacts_known: true,
            contacts: vec![ContactRec {
                key: "alice".into(), npub: npub.into(), shown: "Alice".into(), raw_name: "Alice".into(),
                glaux: false, needs_signed_invite: false, address: Some(crate::SAMPLE_ADDRESS.into()),
                checked: false, phrase: contact_phrase::Phrase::Idle,
            }],
            ..Default::default()
        });
        app.set_chat_picked_at_start(0);
        app.show()?;
        window.set_size(slint::PhysicalSize::new(1400, 1000));
        let paint = || {
            slint::platform::update_timers_and_animations();
            let mut frame = vec![PremultipliedRgbaColor::default(); 1400 * 1000];
            window.request_redraw();
            window.draw_if_needed(|renderer| { renderer.render(&mut frame, 1400); });
        };
        paint();
        let labels: Vec<String> = ElementHandle::find_by_accessible_label(&app, "Compare the check code")
            .map(|e| format!("{:?}", e.accessible_role())).collect();
        let mut seen = vec![format!("buttons {labels:?}")];
        if let Some(button) = ElementHandle::find_by_accessible_label(&app, "Compare the check code")
            .find(|e| e.accessible_role() == Some(AccessibleRole::Button)) {
            button.invoke_accessible_default_action();
            paint();
            seen.push(format!("button: sheet {} comparing {}", app.get_sheet(), app.get_contact_comparing()));
            app.set_sheet(0);
            paint();
        }
        // the narrow conversation of Прибор has it under ⋯
        let more = ElementHandle::find_by_accessible_label(&app, "More").find(|e| e.accessible_role() == Some(AccessibleRole::Button));
        seen.push(format!("more {}", more.is_some()));
        if let Some(more) = more {
            more.invoke_accessible_default_action();
            paint();
            if let Some(item) = ElementHandle::find_by_accessible_label(&app, "Compare the check code")
                .find(|e| e.accessible_role() == Some(AccessibleRole::Button)) {
                item.invoke_accessible_default_action();
                paint();
                seen.push(format!("button: sheet {} comparing {}", app.get_sheet(), app.get_contact_comparing()));
                app.set_sheet(0);
                paint();
            }
        }
        app.invoke_contact_compare(0);
        paint();
        seen.push(format!("callback: sheet {} comparing {} busy {} sheet_busy {}", app.get_sheet(), app.get_contact_comparing(), app.get_busy(), app.get_sheet_busy()));
        assert!(app.get_sheet() == 6 && app.get_contact_comparing(), "{seen:?}");
        assert!(seen.iter().any(|line| line == "button: sheet 6 comparing true"), "{seen:?}");
        app.hide()?;
        Ok(())
    }
}
