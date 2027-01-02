//! Host side of the isolated OrkoSwap process.
mod by_tor;
mod funding;
mod transfer;
pub(crate) use transfer::{ExchangeSnapshot, UNREADABLE};

use fly_paycore_clock::LocalClock;
use crate::connection::{local_seconds as now, Way};
use crate::module_file::{ExchangeFile, ModuleDirectGrant, ModuleFile};
use crate::profile::Secrets;
use crate::session::{HostBridge, Places};
use funding::Wallet;
use crate::{bad_params, fail, HostFail};
use fly_paycore_exchange_pipe::{
    deposit_target, order_id, valid_deposit_address, Amount, Config, ErrorCode, LimitOrder, PipeExchange, Request, Response, Secret,
    Side, Starting, WithdrawalOffer,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use fly_paycore_exchange_pipe::{OrderPage, Recovery, TradePage};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, Instant},
};

const DOMAIN: &[u8] = b"GrinSight OrkoSwap v1";
const START_RETRY: Duration = Duration::from_secs(10);
const MAX_STORE: usize = 256 * 1024;
/// An offer lives at most 600 seconds; the rest is for the clocks and for a
/// request still on its way.
const CLOSE_WITHDRAWAL_AFTER: Duration = Duration::from_secs(900);
/// The recovery window of an order and the margin for the exchange's clock.
const CLOSE_ORDER_AFTER: u64 = 420;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    enabled: bool,
    token: Option<Secret>,
    #[serde(default)]
    movement: Option<funding::Movement>,
    #[serde(default)]
    history: BTreeMap<String, funding::Kind>,
    #[serde(default)]
    history_order: Vec<String>,
    #[serde(default)]
    remembered_owner: Option<String>,
    #[serde(default)]
    pending_order: Option<SentOrder>,
    /// Withdrawals to an address over Tor. Versions before 0.6.8 do not read a
    /// file that has them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    by_tor: Vec<by_tor::TorWithdrawal>,
    /// The owner let the exchange be reached without Tor while the wallet
    /// itself works without Tor. Asked separately from the wallet's choice.
    #[serde(default, rename = "direct_allowed", deserialize_with = "crate::module_file::discard_legacy_grant")]
    _legacy_direct_allowed: bool,
}

/// The sealed state of the exchange inside the profile.
pub(super) fn settings(places: &Places, secrets: &Secrets) -> std::io::Result<ModuleFile> {
    ModuleFile::new(
        crate::session::exchange_dir(&places.profile, &secrets.instance),
        &secrets.root,
        DOMAIN,
        MAX_STORE,
    )
}

/// A new profile starts with the exchange on: prices and the order book need
/// no account. Never overwrites an existing directory. The first opening pins
/// this state in the guard, as it does for a profile without a witness.
pub(super) fn initialize_new(file: ModuleFile) -> std::io::Result<()> {
    crate::session::create_directory(file.directory(), false)?;
    file.save(&Saved { enabled: true, ..Saved::default() })
}

impl Saved {
    fn remember(&mut self, id: &str, kind: funding::Kind) {
        // Legacy entries have no timestamps. Retire these before any new entry.
        if self.history_order.len() != self.history.len() {
            self.history_order = self.history.keys().cloned().collect();
        }
        if !self.history.contains_key(id) {
            while self.history.len() >= 1000 {
                let Some(oldest) = self.history_order.first().cloned() else { return };
                self.history_order.remove(0);
                self.history.remove(&oldest);
            }
            self.history_order.push(id.to_owned());
        }
        self.history.insert(id.to_owned(), kind);
    }

    fn with_token(&self, enabled: bool, token: Option<Secret>) -> Self {
        Self {
            enabled,
            token,
            movement: self.movement.clone(),
            history: self.history.clone(),
            history_order: self.history_order.clone(),
            remembered_owner: self.remembered_owner.clone(),
            pending_order: self.pending_order.clone(),
            by_tor: self.by_tor.clone(),
            _legacy_direct_allowed: false,
        }
    }

    fn copy(&self) -> Self {
        self.with_token(
            self.enabled,
            self.token
                .as_ref()
                .map(|token| Secret::new(token.expose().into())),
        )
    }
}

/// How the helper reaches the exchange. Another path is another helper.
#[derive(Clone, PartialEq, Eq)]
enum Path {
    Tor(String),
    Direct,
}

enum Process {
    Off,
    Starting(Starting),
    Ready(PipeExchange),
    Failed(Instant),
}

#[derive(Clone, Copy)]
enum Work {
    Snapshot,
    Market,
    Login(bool),
    Restore,
    Logout,
    Balances,
    DepositAddress,
    Deposit,
    WithdrawStart,
    WithdrawFinish,
    WithdrawCancel,
    TorQuote,
    TorWithdraw,
    TorList,
    Order,
    RecoverOrders,
    RecoverTrades,
    Orders,
    OrderCancel,
    OwnTrades,
}

// Never serialize an address into Saved or include it in the general status.
// Only an explicit poll from the requesting sheet can read the short-lived result.
struct AddressLookup {
    query: u64,
    asset: String,
    network: String,
    started: Instant,
    result: Option<(String, Amount)>,
}

// The pipe also builds in the transport's separate offline dependency set.
// Verify the checksum here, immediately before exposing an address to the UI.
fn bitcoin_checksum(address: &str) -> bool {
    if address.starts_with(['1', '3']) {
        return bs58::decode(address).with_check(None).into_vec().is_ok_and(|bytes| {
            matches!(bytes.first(), Some(0 | 5)) && bytes.len() == 21
        });
    }
    use bech32::{FromBase32, Variant};
    let Ok((prefix, data, variant)) = bech32::decode(address) else { return false };
    let Some((version, words)) = data.split_first() else { return false };
    let Ok(program) = Vec::<u8>::from_base32(words) else { return false };
    prefix.eq_ignore_ascii_case("bc") && matches!(
        (version.to_u8(), variant, program.len()),
        (0, Variant::Bech32, 20 | 32) | (1, Variant::Bech32m, 32)
    )
}

#[test]
fn btc_address_checksums_and_network() {
    for valid in ["1111111111111111111114oLvT2", "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"] {
        assert!(bitcoin_checksum(valid));
        let mut invalid = String::from(valid);
        invalid.pop();
        invalid.push('5');
        assert!(!bitcoin_checksum(&invalid));
    }
    assert!(!bitcoin_checksum("tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx"));
}

impl AddressLookup {
    fn accept(&mut self, asset: &str, network: &str, address: String, minimum: Amount, now: Instant) -> bool {
        if self.asset != asset || self.network != network || !minimum.is_positive()
            || !valid_deposit_address(asset, network, &address)
            || (asset == "BTC" && !bitcoin_checksum(&address))
            || now.saturating_duration_since(self.started) >= Duration::from_secs(120)
        {
            return false;
        }
        self.result = Some((address, minimum));
        true
    }
}

impl Work {
    const fn funding(self) -> bool {
        matches!(
            self,
            Self::Deposit | Self::WithdrawStart | Self::WithdrawFinish | Self::WithdrawCancel
        )
    }
}

fn review_id() -> Result<String, HostFail> {
    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce).map_err(|_| error("exchange_review_required"))?;
    Ok(hex::encode(nonce))
}

struct ReviewOffer {
    offer: WithdrawalOffer,
    fee_limit: Amount,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SentOrder {
    owner: String,
    submitted_at: u64,
    order: LimitOrder,
    exchange_id: Option<String>,
}

/// What the last check left of an order without an answer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OrderCheck {
    /// An open order with the same terms: it may be this one.
    Listed,
    /// No such open order. `complete`: the exchange said the list is whole.
    Clear { complete: bool },
}

struct DraftOrder {
    id: String,
    terms: LimitOrder,
}

impl SentOrder {
    fn reconcile(&self, mut orders: OrderPage, trades: &TradePage, now: u64) -> Recovery {
        // Exact quantities are submitted unchanged. Another client can place an identical
        // order. A positive match therefore needs the exchange ID from our POST.
        if let Some(id) = &self.exchange_id {
            orders.orders.retain(|row| row.id.to_string() == *id);
        }
        // Its own number in the list is proof, whole list or not: that matters
        // only for an order that is missing.
        if let (Some(_), [row]) = (&self.exchange_id, orders.orders.as_slice()) {
            if row.market == self.order.market && row.side == self.order.side && row.price == self.order.price
                && row.original_qty == self.order.qty && row.qty_remaining.is_positive()
            {
                if let Some(filled) = self.order.qty.checked_sub(row.qty_remaining) {
                    return Recovery::Recognized(fly_paycore_exchange_pipe::OrderStatus {
                        id: Some(row.id), filled, remaining: row.qty_remaining });
                }
            }
        }
        let result = fly_paycore_exchange_pipe::reconcile_submitted_order(
            &self.order, self.submitted_at, &orders, trades, now, false,
        );
        match result {
            Recovery::Recognized(_) if self.exchange_id.is_none() => Recovery::Unknown,
            // An identified submission disappearing from the open book does not prove
            // it was never placed. It could have been cancelled by another client.
            Recovery::Absent if self.exchange_id.is_some() => Recovery::Unknown,
            other => other,
        }
    }
}

impl SentOrder {
    /// The exchange named this order in its answer to the POST, so it was
    /// placed. Once a complete later list of open orders no longer has it,
    /// nothing of it waits in the book: it was traded or cancelled there.
    /// The list is always asked for after that answer; the two minutes are
    /// for an exchange that lists a new order with a delay.
    fn left_the_book(&self, orders: &OrderPage, now: u64) -> bool {
        self.exchange_id.as_ref().is_some_and(|id| {
            orders.complete
                && now >= self.submitted_at.saturating_add(120)
                && !orders.orders.iter().any(|row| row.id.to_string() == *id)
        })
    }

    /// Whether the owner may close this order after a look at the exchange.
    /// `asked_at`: when the open orders were asked for, by the clock that
    /// stamped the submission. The page itself may carry no time.
    fn close_check(&self, orders: &OrderPage, asked_at: u64) -> Option<OrderCheck> {
        if asked_at < self.submitted_at.saturating_add(CLOSE_ORDER_AFTER) {
            return None;
        }
        // Its number tells one order from another; without it, only the terms do.
        let listed = orders.orders.iter().any(|row| match &self.exchange_id {
            Some(id) => row.id.to_string() == *id,
            None => row.market == self.order.market && row.side == self.order.side
                && row.price == self.order.price && row.original_qty == self.order.qty,
        });
        Some(if listed { OrderCheck::Listed } else { OrderCheck::Clear { complete: orders.complete } })
    }
}

impl DraftOrder {
    fn require(&self, params: &Value) -> Result<(), HostFail> {
        if params.get("draft_id").and_then(Value::as_str) == Some(self.id.as_str()) {
            Ok(())
        } else {
            Err(error("exchange_review_required"))
        }
    }
}

#[derive(Serialize)]
struct FeeChange {
    expected: Amount,
    offered: Amount,
    cancelled: bool,
}

#[derive(Clone, Copy)]
enum LogoutStatus {
    Pending,
    Confirmed,
    Unconfirmed,
    Forgotten,
}

impl LogoutStatus {
    const fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Confirmed => "confirmed",
            Self::Unconfirmed => "unconfirmed",
            Self::Forgotten => "forgotten",
        }
    }
}

pub(super) struct Service {
    clock: LocalClock,
    tor: crate::chain::TorSwitch,
    network: crate::profile::Network,
    program: Option<PathBuf>,
    file: Option<ExchangeFile>,
    direct_grant: ModuleDirectGrant,
    direct_address: ModuleDirectGrant,
    // The owner chose to reach the exchange only directly, without Tor,
    // whatever way the wallet itself goes; the wallet's own traffic is not touched
    direct_only: ModuleDirectGrant,
    witness: Option<[u8; 16]>,
    saved: Saved,
    damaged: bool,
    process: Process,
    active_route: Option<Path>,
    work: Option<Work>,
    restore_attempted: bool,
    signed_in: bool,
    logout: Option<LogoutStatus>,
    snapshot: Option<Value>,
    market: Option<Value>,
    balances: Option<Value>,
    address_lookup: Option<AddressLookup>,
    problem: Option<ErrorCode>,
    cooldown: Option<(Instant, u64)>,
    funding_id: Option<String>,
    /// What the exchange said of an accepted withdrawal, by its number, when
    /// it was not simply on its way. Not stored: older versions must read the file.
    receipt: Option<(u64, &'static str)>,
    next_reconcile: Option<Instant>,
    server_retry_known: Option<bool>,
    deposit: Option<funding::Deposit>,
    offer: Option<ReviewOffer>,
    fee_change: Option<FeeChange>,
    /// The part of each asset no open order holds, as the exchange said last.
    available: Option<Value>,
    /// A limit order shown to the owner and not yet confirmed.
    order: Option<DraftOrder>,
    // Owner identity is attached only after authentication. Pending reconciliations
    // must not consult a different exchange account after reopening a wallet.
    login_owner: Option<String>,
    active_owner: Option<String>,
    recovery_orders: Option<OrderPage>,
    recovery_asked_at: u64,
    order_check: Option<OrderCheck>,
    /// When the owner may close a withdrawal the exchange did not answer for.
    /// Counted anew in every run: a stored time would make the file
    /// unreadable for older versions.
    close_at: Option<Instant>,
    /// The last closing waits for the wallet to finish reading the chain.
    close_held: bool,
    recover_on_login: bool,
    /// How the last confirmed order ended.
    placed: Option<Value>,
    orders: Option<Value>,
    own_trades: Option<Value>,
    reread_orders: bool,
    reread_balances: bool,
    tor_draft: Option<by_tor::TorDraft>,
    tor_read_at: Option<Instant>,
    /// Since when one without an answer is looked for, in this run.
    tor_doubt_since: Option<Instant>,
    /// Why the last one was not ordered, until the next is prepared.
    tor_said: Option<&'static str>,
    /// Requests that were tried and could not be answered.
    tor_tried: std::collections::BTreeSet<u64>,
    tor_answered_at: Option<Instant>,
    tor_answers: u32,
    /// The sums the wallet was told to keep a place for.
    tor_told: Option<std::collections::BTreeSet<u64>>,
}

fn helper() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let directory = executable.parent()?;
    ["fly-exchange", "grinsight-exchange", "libfly_exchange.so"]
        .into_iter()
        .map(|name| directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
        .find(|path| path.is_file())
}

fn error(code: &'static str) -> HostFail {
    fail(-32056, code, "")
}

fn field<'a>(params: &'a Value, name: &str) -> Result<&'a str, HostFail> {
    params
        .get(name)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty() && text.len() <= 1024)
        .ok_or_else(|| bad_params(name))
}

fn close_deadline(movement: Option<&funding::Movement>, now: Instant) -> Option<Instant> {
    movement.filter(|movement| movement.closable())
        .and_then(|_| now.checked_add(CLOSE_WITHDRAWAL_AFTER))
}

fn yes(params: &Value, key: &str) -> bool {
    params.get(key).and_then(Value::as_bool) == Some(true)
}

impl Service {
    #[cfg(test)]
    pub(super) fn new(places: &Places, secrets: &Secrets) -> Self {
        Self::with_witness(places, secrets, crate::module_file::RouteWitnesses::load(places, secrets).exchange)
    }

    pub(super) fn with_witness(places: &Places, secrets: &Secrets, witness: Option<[u8; 16]>) -> Self {
        let file = settings(places, secrets).and_then(|data| {
            let directory = crate::session::guard_path(places, &secrets.instance)?.join("exchange-state");
            let witness = ModuleFile::new(directory, &secrets.root, b"GrinSight exchange state witness v1", 256)?;
            Ok(ExchangeFile { data, witness })
        }).ok();
        let saved = file
            .as_ref()
            .and_then(|file| file.load::<Saved>().ok())
            .map(|mut saved| {
                if let Some(movement) = &mut saved.movement {
                    if movement.stage == funding::Stage::Starting {
                        movement.stage = funding::Stage::Unknown;
                    }
                }
                saved
            });
        let damaged = saved.is_none();
        let close_at = saved.as_ref().and_then(|saved| close_deadline(saved.movement.as_ref(), places.clock.now()));
        let legacy = places.tor.route().filter(|r| {
            r.exchange_choice.is_none() && saved.as_ref().is_some_and(|s| s.enabled)
                && r.way != Way::Pending && !r.exchange_forced_tor()
        });
        let direct_grant = ModuleDirectGrant::new(
            crate::session::guard_path(places, &secrets.instance),
            "exchange-direct", &secrets.root, b"GrinSight exchange direct grant v1",
        ).retain_if(legacy.as_ref().is_some_and(|r| r.way == Way::Direct));
        let direct_address = ModuleDirectGrant::new(
            crate::session::guard_path(places, &secrets.instance),
            "exchange-direct-address", &secrets.root, b"GrinSight exchange direct address grant v1",
        ).retain_if(legacy.as_ref().is_some_and(|r| r.way.uses_tor() && r.exchange_direct()));
        let direct_only = ModuleDirectGrant::new(
            crate::session::guard_path(places, &secrets.instance),
            "exchange-direct-only", &secrets.root, b"GrinSight exchange direct only v1",
        ).retain_if(legacy.is_some());
        Self {
            clock: places.clock.clone(),
            tor: places.tor.clone(),
            network: secrets.network,
            program: helper(),
            file,
            direct_grant,
            direct_address,
            direct_only,
            witness,
            saved: saved.unwrap_or_default(),
            damaged,
            process: Process::Off,
            active_route: None,
            work: None,
            signed_in: false,
            logout: None,
            restore_attempted: false,
            snapshot: None,
            market: None,
            balances: None,
            address_lookup: None,
            problem: None,
            cooldown: None,
            funding_id: None,
            receipt: None,
            next_reconcile: None,
            server_retry_known: None,
            deposit: None,
            offer: None,
            fee_change: None,
            available: None,
            order: None,
            login_owner: None,
            active_owner: None,
            recovery_orders: None,
            recovery_asked_at: 0,
            order_check: None,
            close_at,
            close_held: false,
            recover_on_login: false,
            placed: None,
            orders: None,
            own_trades: None,
            reread_orders: false,
            reread_balances: false,
            tor_draft: None,
            tor_read_at: None,
            tor_doubt_since: None,
            tor_said: None,
            tor_tried: std::collections::BTreeSet::new(),
            tor_answered_at: None,
            tor_answers: 0,
            tor_told: None,
        }
    }

    fn save(&mut self, saved: Saved) -> Result<(), HostFail> {
        if self.damaged {
            return Err(error("exchange_storage"));
        }
        let stored = self.file
            .as_ref()
            .ok_or_else(|| error("exchange_storage"))?
            .save(&saved);
        if stored.is_err() {
            // The new digest may already be durable. Reopen before issuing
            // another operation so this process cannot replace it from stale RAM.
            self.damaged = true;
            self.pause();
            return Err(error("exchange_storage"));
        }
        self.saved = saved;
        Ok(())
    }

    pub(super) fn running_direct(&self) -> bool {
        self.active_route == Some(Path::Direct) && self.route() == Some(Path::Direct)
    }

    pub(super) fn pause(&mut self) {
        if matches!(self.work, Some(Work::Logout)) {
            self.logout = Some(LogoutStatus::Unconfirmed);
        }
        self.process = Process::Off;
        self.active_route = None;
        self.work = None;
        self.restore_attempted = false;
        self.snapshot = None;
        self.market = None;
        self.forget_account();
    }

    /// A review can only be confirmed under the session that prepared it.
    /// Keep the durable movement and pending order for reconciliation.
    fn forget_account(&mut self) {
        self.signed_in = false;
        self.address_lookup = None;
        self.balances = None;
        self.deposit = None;
        self.offer = None;
        self.funding_id = None;
        self.fee_change = None;
        self.login_owner = None;
        self.active_owner = None;
        self.recovery_orders = None;
        self.order_check = None;
        self.recover_on_login = false;
        self.available = None;
        self.order = None;
        self.tor_draft = None;
        self.placed = None;
        self.orders = None;
        self.own_trades = None;
        self.reread_orders = false;
        self.reread_balances = false;
    }

    fn session_expired(&mut self) {
        self.forget_account();
        let _ = self.save(self.saved.with_token(self.saved.enabled, None));
    }

    fn connection_lost(&mut self) {
        if matches!(self.work, Some(Work::Logout)) {
            self.logout = Some(LogoutStatus::Unconfirmed);
        }
        self.forget_account();
        self.work = None;
        self.restore_attempted = false;
        self.process = Process::Failed(self.clock.now());
    }

    fn enabled(&self) -> bool {
        use crate::connection::ServiceRoute;
        self.tor.service_choice(|r| r.exchange_choice)
            .map_or(self.saved.enabled, |m| m.effective(self.witness) != ServiceRoute::Off)
    }

    fn direct_allowed(&self, route: &crate::connection::Route) -> bool {
        if route.way == Way::Pending || route.exchange_forced_tor() { return false; }
        if let Some(choice) = route.exchange_choice {
            return !self.damaged && choice.effective(self.witness) == crate::connection::ServiceRoute::Direct;
        }
        self.direct_only.allowed() || (route.exchange_direct() && if route.way == Way::Direct {
            self.direct_grant.allowed()
        } else {
            self.direct_address.allowed()
        })
    }

    // A per-exchange override may change an online route, never go online
    // while offline or while only temporary chain sync is authorised.
    fn route(&self) -> Option<Path> {
        if self.damaged || !self.enabled() || self.program.is_none() {
            return None;
        }
        let route = self.tor.route()?;
        if route.way == Way::Pending {
            return None;
        }
        if self.direct_allowed(&route) {
            return Some(Path::Direct);
        }
        if route.exchange_direct() {
            None
        } else if route.way.uses_tor() {
            Some(Path::Tor(route.bridges))
        } else {
            None
        }
    }

    fn configure(&mut self, params: &Value) -> Result<(), HostFail> {
        if self.tor.route().is_some_and(|r| r.exchange_choice.is_some()) {
            return Err(bad_params("use the connection form to change the exchange route"));
        }
        let enabled = params.get("enabled").and_then(Value::as_bool)
            .ok_or_else(|| bad_params("enabled"))?;
        if enabled && !yes(params, "confirmed") {
            return Err(error("exchange_notice_required"));
        }
        let direct = params.get("direct_allowed").and_then(Value::as_bool);
        let only = params.get("direct_only").and_then(Value::as_bool);
        let revoke = !enabled || direct == Some(false) || only == Some(false);
        if revoke {
            if !enabled || self.active_route == Some(Path::Direct) { self.pause(); }
            // Either stop button revokes every scope, even on a storage error.
            let regular = self.direct_grant.set(false);
            let separate = self.direct_only.set(false);
            let address = self.direct_address.set(false);
            regular.and(separate).and(address).map_err(|_| error("exchange_storage"))?;
        }
        let token = self.saved.token.as_ref().filter(|_| enabled)
            .map(|token| Secret::new(token.expose().into()));
        self.save(self.saved.with_token(enabled, token))?;
        if !revoke {
            if direct == Some(true) {
                let grant = if self.tor.route().is_some_and(|r| r.way.uses_tor() && r.exchange_direct()) {
                    &mut self.direct_address
                } else {
                    &mut self.direct_grant
                };
                grant.set(true).map_err(|_| error("exchange_storage"))?;
            }
            if only == Some(true) {
                self.direct_only.set(true).map_err(|_| error("exchange_storage"))?;
            }
        }
        Ok(())
    }

    fn direct_consent_missing(&self) -> bool {
        self.tor.route().is_some_and(|route| route.exchange_direct() && !self.direct_allowed(&route))
    }

    fn connection(&mut self) {
        let route = self.route();
        if route != self.active_route {
            self.pause();
            self.active_route = route;
        }
        let (Some(route), Some(program), Some(file)) =
            (&self.active_route, &self.program, &self.file)
        else {
            return;
        };
        match &mut self.process {
            Process::Starting(starting) => match starting.poll() {
                Some(Ok(pipe)) => self.process = Process::Ready(pipe),
                Some(Err(_)) => self.process = Process::Failed(self.clock.now()),
                None => {}
            },
            Process::Ready(pipe) if !pipe.alive() => self.connection_lost(),
            Process::Off | Process::Failed(_) => {
                if matches!(self.process, Process::Failed(at) if self.clock.since(at) < START_RETRY) {
                    return;
                }
                let Ok(data_dir) = crate::private_dir(&file.directory().join("network")) else {
                    self.process = Process::Failed(self.clock.now());
                    return;
                };
                let config = Config {
                    data_dir,
                    tor_bridges: match route {
                        Path::Tor(bridges) => bridges.clone(),
                        Path::Direct => String::new(),
                    },
                    start_timeout_secs: 120,
                    direct: *route == Path::Direct,
                };
                self.process = PipeExchange::spawn_begin(program, &config)
                    .map(Process::Starting)
                    .unwrap_or_else(|_| Process::Failed(self.clock.now()));
            }
            Process::Ready(_) => {}
        }
    }

    fn retry_seconds(&self) -> Option<u64> {
        let (since, seconds) = self.cooldown?;
        seconds.checked_sub(self.clock.since(since).as_secs()).filter(|s| *s > 0)
    }

    fn limit_requests(&mut self, seconds: u64, known: Option<bool>) {
        self.cooldown = Some((self.clock.now(), seconds.max(1)));
        self.server_retry_known = known;
        self.problem = Some(ErrorCode::RateLimited);
    }

    fn require_funding_review(&self, params: &Value) -> Result<(), HostFail> {
        if self.funding_id.as_deref().is_some_and(|id| params.get("draft_id").and_then(Value::as_str) == Some(id)) {
            Ok(())
        } else {
            Err(error("exchange_review_required"))
        }
    }

    fn status(&self) -> Value {
        let retry = self.retry_seconds();
        let ready = matches!(self.process, Process::Ready(_)) && retry.is_none();
        let (phase, reason) = match (&self.process, self.enabled()) {
            (_, _) if self.damaged => ("unavailable", "exchange_storage"),
            (_, false) => ("off", ""),
            (Process::Ready(_), _) => ("ready", ""),
            (Process::Starting(_), _) => ("starting", ""),
            (Process::Failed(_), _) => ("unavailable", "exchange_transport"),
            (Process::Off, _) if self.direct_consent_missing() => {
                ("unavailable", "exchange_direct_consent")
            }
            (Process::Off, _) => ("unavailable", "exchange_needs_tor"),
        };
        let path = match self.route() {
            Some(Path::Tor(_)) => "tor",
            Some(Path::Direct) => "direct",
            None => "offline",
        };
        // A review stays in sight while the market is read again; what it leads to
        // starts only when nothing else is at work.
        let draft = self.order.as_ref();
        let idle = self.work.is_none();
        let order = draft.map(|draft| {
            let order = &draft.terms;
            json!({"draft_id":draft.id,"market":order.market,"side":order.side,"price":order.price,"qty":order.qty,
                   "total":order.total(),"needs":order.needs().map(|(asset, amount)| json!({"asset":asset,"amount":amount}))})
        });
        let amount_min = self.asset_amount("min_deposit");
        let deposit = self.deposit;
        let offer = self
            .offer
            .as_ref()
            .map(|review| &review.offer);
        let free = self.funding_can_start();
        let placed = if matches!(self.work, Some(Work::Order)) {
            None
        } else if self.saved.pending_order.is_some() && self.signed_in {
            // only the account it was sent from can ask about it
            Some(json!({"state":if self.doubtful_order().is_some() { "unknown" } else { "other_account" }}))
        } else {
            self.placed.clone()
        };
        let operation = if let Some(deposit) = deposit {
            Some(
                json!({"kind":"deposit","stage":"review","draft_id":self.funding_id,"amount":deposit.amount,"fee":funding::amount(deposit.fee),
                        "debit":funding::amount(deposit.debit)}),
            )
        } else if let Some(offer) = offer {
            Some(
                json!({"kind":"withdrawal","stage":"review","draft_id":self.funding_id,"amount":offer.amount,"fee":offer.fee,
                        "receive":offer.receive,"expires_at":offer.expires_at}),
            )
        } else {
            self.saved.movement.as_ref().filter(|m| self.signed_in && m.owner.as_ref()
                .is_none_or(|owner| self.active_owner.as_ref() == Some(owner))).map(|movement| {
                    let mut shown = movement.public();
                    let receipt = self.receipt.filter(|(id, _)| movement.withdrawal_id == Some(*id));
                    if let (Some((_, word)), Some(fields)) = (receipt, shown.as_object_mut()) {
                        fields.insert("receipt".into(), json!(word));
                    }
                    if let (Some(wait), Some(fields)) = (self.close_withdrawal_wait(), shown.as_object_mut()) {
                        fields.insert("close_after".into(), json!(wait));
                        fields.insert("close_held".into(), json!(self.close_held));
                    }
                    shown
                })
        };
        json!({
            "available":self.program.is_some() && !self.damaged,"enabled":self.enabled(),"phase":phase,
            "reason":reason,"route":path,"direct_allowed":self.tor.route().is_some_and(|r| self.direct_allowed(&r)),
            "direct_only":self.tor.service_choice(|r| r.exchange_choice).is_none() && self.direct_only.allowed(),
            "signed_in":self.signed_in,"busy":self.work.is_some(),"snapshot":self.snapshot,
            "remembered":self.saved.token.is_some(),"logout":self.logout.map(LogoutStatus::name),
            // the funds no order holds have a key of their own: the first key says whether
            // the module can be used at all, and a second one of that name would replace it
            "market":self.market,"balances":self.balances,"free":self.available,
            "order":order,"placed":placed,"orders":self.orders,"own_trades":self.own_trades,
            "problem":self.problem.filter(|p| !matches!(p, ErrorCode::RateLimited) || retry.is_some()),
            "retry_after_secs":retry,
            "server_retry_known":self.server_retry_known.filter(|_| retry.is_some()),
            "operation":operation, "minimum_deposit":amount_min,
            "withdraw_fee":offer.map(|offer| offer.fee),
            "withdraw_fee_change":self.fee_change,
            "actions": {"snapshot":ready,"market":ready,"login":ready && !self.signed_in,
                        "deposit_address":ready && self.trading_allowed(),
                        "deposit":free && self.asset_open("deposit") && amount_min.is_some(),
                        "confirm_deposit":ready && idle && deposit.is_some(),"cancel_deposit":idle && deposit.is_some(),
                        "withdraw":free && self.asset_open("withdrawal"),
                        "confirm_withdraw":ready && idle && offer.is_some_and(|offer| offer.expires_at > now()),
                        "cancel_withdraw":ready && idle && offer.is_some_and(|offer| offer.expires_at > now()),
                        "trade":self.trading_allowed(),
                        "order":self.trading_can_start() && self.saved.pending_order.is_none() && self.order.is_none(),
                        "confirm_order":draft.is_some() && self.trading_can_start(),
                        "orders":ready && self.signed_in},
            // Whether a deposit or a withdrawal can be opened, apart from the
            // work of a moment (the market is read again every minute, and the
            // buttons must not come and go with it), and why not
            "funding":self.funding(amount_min.is_some()),
            "order_close":self.order_close_view(),
            "by_tor":self.tor_view(),
        })
    }

    /// Orders move the owner's funds at the exchange, so they follow the
    /// same rule as deposits: not from a test profile, one thing at a time.
    fn trading_can_start(&self) -> bool {
        self.trading_allowed() && self.work.is_none() && self.retry_seconds().is_none()
    }

    /// Whether orders are possible at all, whatever is in progress.
    fn trading_allowed(&self) -> bool {
        self.signed_in
            && self.route().is_some()
            && matches!(self.process, Process::Ready(_))
            && self.network != crate::profile::Network::Test
    }

    fn known_market(&self, market: &str) -> bool {
        self.snapshot
            .as_ref()
            .filter(|v| v.get("checked_at").and_then(Value::as_u64).is_some_and(|at| now().abs_diff(at) <= 900))
            .and_then(|value| value.get("markets"))
            .and_then(Value::as_array)
            .is_some_and(|markets| {
                markets
                    .iter()
                    .any(|item| item.get("name").and_then(Value::as_str) == Some(market))
            })
    }

    fn free_funds(&self, asset: &str) -> Option<Amount> {
        self.available.as_ref()?.get(asset)?.as_str()?.parse().ok()
    }

    /// Checks an order and keeps it for the owner to read. Nothing is sent.
    fn order_prepare(&mut self, params: &Value) -> Result<Value, HostFail> {
        self.connection();
        if !self.trading_can_start() || self.active_owner.is_none() || self.saved.pending_order.is_some() {
            return Err(error("exchange_order_unavailable"));
        }
        let market = field(params, "market")?;
        if !self.known_market(market) {
            return Err(bad_params("market"));
        }
        let side = match field(params, "side")? {
            "buy" => Side::Buy,
            "sell" => Side::Sell,
            _ => return Err(bad_params("side")),
        };
        let price: Amount = field(params, "price")?
            .parse()
            .map_err(|_| bad_params("price"))?;
        let qty: Amount = field(params, "quantity")?
            .parse()
            .map_err(|_| bad_params("quantity"))?;
        let order = LimitOrder::checked(market, side, price, qty)
            .ok_or_else(|| error("exchange_order_precision"))?;
        let (asset, needed) = order
            .needs()
            .ok_or_else(|| error("exchange_order_precision"))?;
        // The exchange decides in the end; a known shortage is said at once.
        if self.free_funds(asset).is_some_and(|free| needed > free) {
            return Err(error("exchange_order_funds"));
        }
        self.order = Some(DraftOrder { id: review_id()?, terms: order });
        self.placed = None;
        Ok(self.status())
    }

    /// Sends the order the owner has just read, once.
    fn order_confirm(&mut self, params: &Value) -> Result<Value, HostFail> {
        self.connection();
        let draft = self.order.as_ref().ok_or_else(|| error("exchange_review_required"))?;
        draft.require(params)?;
        if !self.trading_can_start() || self.saved.pending_order.is_some() || !self.known_market(&draft.terms.market) {
            return Err(error("exchange_order_unavailable"));
        }
        let owner = self.active_owner.clone().ok_or_else(|| error("exchange_order_unavailable"))?;
        let order = draft.terms.clone();
        let (asset, needed) = order.needs().ok_or_else(|| error("exchange_order_precision"))?;
        if self.free_funds(asset).is_some_and(|free| needed > free) {
            return Err(error("exchange_order_funds"));
        }
        let mut saved = self.saved.copy();
        saved.pending_order = Some(SentOrder { owner, order: order.clone(), submitted_at: now(), exchange_id: None });
        self.save(saved)?;
        self.order = None;
        self.placed = None;
        let result = self.start(Work::Order, Request::PlaceOrder { order });
        if result.is_err() {
            // begin failed before enqueue. Once enqueued, only a definitive reply can clear it.
            self.finish_order(json!({"state":"failed"}));
        }
        result
    }

    fn order_cancel(&mut self, params: &Value) -> Result<Value, HostFail> {
        let id = field(params, "id")?;
        let listed = self
            .orders
            .as_ref()
            .and_then(|orders| orders.get("list"))
            .and_then(Value::as_array)
            .is_some_and(|list| {
                list.iter()
                    .any(|order| order.get("id").and_then(Value::as_str) == Some(id))
            });
        if !order_id(id) || !listed {
            return Err(bad_params("id"));
        }
        if !self.trading_can_start() {
            return Err(error("exchange_order_unavailable"));
        }
        self.start(Work::OrderCancel, Request::CancelOpenOrder { id: id.into() })
    }

    fn finish_order(&mut self, result: Value) {
        let mut saved = self.saved.copy();
        saved.pending_order = None;
        self.order_check = None;
        if self.save(saved).is_ok() {
            self.placed = Some(result);
        } else {
            self.problem = Some(ErrorCode::OutcomeUnknown);
        }
    }

    fn start_order_recovery(&mut self) -> Result<Value, HostFail> {
        self.connection();
        let pending = self.saved.pending_order.as_ref()
            .filter(|p| self.signed_in && self.active_owner.as_ref() == Some(&p.owner))
            .ok_or_else(|| error("exchange_order_unavailable"))?;
        let market = pending.order.market.clone();
        let asked_at = now();
        let started = self.start(Work::RecoverOrders, Request::OpenOrders { market });
        if started.is_ok() {
            self.recovery_asked_at = asked_at;
            self.order_check = None;
            return Ok(self.status());
        }
        started
    }

    /// The order of this account whose outcome is not known. A list the
    /// exchange calls whole settles one with a number by itself; an exchange
    /// that never says so must not hold back every later order for ever.
    fn doubtful_order(&self) -> Option<&SentOrder> {
        self.saved.pending_order.as_ref().filter(|pending| self.signed_in
            && self.active_owner.as_ref() == Some(&pending.owner))
    }

    fn order_close_view(&self) -> Option<Value> {
        let pending = self.doubtful_order().filter(|_| !matches!(self.work, Some(Work::Order)))?;
        let (check, complete) = match self.order_check {
            Some(OrderCheck::Listed) => (Some("listed"), None),
            Some(OrderCheck::Clear { complete }) => (Some("clear"), Some(complete)),
            None => (None, None),
        };
        Some(json!({"market":pending.order.market,"side":pending.order.side,"price":pending.order.price,
            "qty":pending.order.qty,"check":check,"complete":complete,
            "wait":pending.submitted_at.saturating_add(CLOSE_ORDER_AFTER).saturating_sub(now())}))
    }

    /// The trades carry no order number, so an order that was carried out after
    /// its answer was lost stays in doubt for ever. The owner ends it after a
    /// look at the exchange. Nothing is sent, and nothing is sent again.
    fn order_close(&mut self, params: &Value) -> Result<Value, HostFail> {
        if !yes(params, "confirmed") {
            return Err(error("exchange_review_required"));
        }
        if self.work.is_some() {
            return Err(error("exchange_busy"));
        }
        if self.doubtful_order().is_none() || !matches!(self.order_check, Some(OrderCheck::Clear { .. })) {
            return Err(error("exchange_order_unavailable"));
        }
        self.finish_order(json!({"state":"closed_unproved"}));
        if self.saved.pending_order.is_some() {
            return Err(error("exchange_storage"));
        }
        self.problem = None;
        self.reread_orders = true;
        self.reread_balances = true;
        Ok(self.status())
    }

    fn recover_order(&mut self, trades: &TradePage) {
        let Some(orders) = self.recovery_orders.take() else { return };
        let Some(pending) = self.saved.pending_order.as_ref()
            .filter(|p| self.active_owner.as_ref() == Some(&p.owner)) else { return };
        let left = pending.left_the_book(&orders, now()).then(|| pending.exchange_id.clone());
        let check = pending.close_check(&orders, self.recovery_asked_at);
        match pending.reconcile(orders, trades, now()) {
            Recovery::Recognized(status) => self.finish_order(json!({"state":"placed",
                "id":status.id.map(|id| id.to_string()),"filled":status.filled,"resting":status.remaining})),
            Recovery::Absent => self.finish_order(json!({"state":"absent"})),
            Recovery::Unknown => match left {
                // placed for certain; how much of it was traded is not known
                Some(id) => self.finish_order(json!({"state":"placed","id":id,"filled":null,"resting":"0"})),
                None => {
                    self.problem = Some(ErrorCode::OutcomeUnknown);
                    self.order_check = check;
                }
            },
        }
    }

    fn start(&mut self, work: Work, request: Request) -> Result<Value, HostFail> {
        self.connection();
        if self.retry_seconds().is_some() && !matches!(work, Work::Logout) {
            return Err(error("exchange_busy"));
        }
        let Process::Ready(pipe) = &mut self.process else {
            return Err(error("exchange_needs_tor"));
        };
        if self.work.is_some() {
            return Err(error("exchange_busy"));
        }
        pipe.begin(&request)
            .map_err(|_| error("exchange_transport"))?;
        self.work = Some(work);
        if matches!(work, Work::Login(_)) {
            self.logout = None;
        }
        self.problem = None;
        if self.retry_seconds().is_none() {
            self.cooldown = None;
            self.server_retry_known = None;
        }
        Ok(self.status())
    }

    fn asset(&self) -> Option<&Value> {
        let snapshot = self.snapshot.as_ref()?;
        let checked = snapshot.get("checked_at")?.as_u64()?;
        (now().saturating_sub(checked) <= 900).then_some(())?;
        snapshot.get("assets")?.get("GRIN")
    }

    fn asset_amount(&self, field: &str) -> Option<Amount> {
        self.asset()?.get(field)?.as_str()?.parse().ok()
    }

    fn asset_open(&self, field: &str) -> bool {
        self.asset()
            .and_then(|asset| asset.get(field))
            .and_then(Value::as_str)
            == Some("open")
    }

    /// What opens a deposit or a withdrawal on the screen, and the reason when
    /// it does not open. A request in flight is no reason: the step itself
    /// still waits for it (see `funding_can_start`).
    fn funding(&self, minimum_known: bool) -> Value {
        let closed = if !self.signed_in {
            Some("signed_out")
        } else if self.network == crate::profile::Network::Test {
            Some("test_network")
        } else if self.route().is_none() || !matches!(self.process, Process::Ready(_)) {
            Some("offline")
        } else if self.deposit.is_some()
            || self.offer.is_some()
            || self.saved.movement.as_ref().is_some_and(funding::Movement::awaiting)
        {
            let other = self.deposit.is_none() && self.offer.is_none() && self.saved.movement.as_ref()
                .is_some_and(|m| m.owner.as_ref().is_some_and(|owner| self.active_owner.as_ref() != Some(owner)));
            Some(if other { "other_account" } else { "operation" })
        } else if self.asset().is_none() {
            Some("no_snapshot")
        } else {
            None
        };
        let deposit = closed.is_none() && self.asset_open("deposit") && minimum_known;
        let withdraw = closed.is_none() && self.asset_open("withdrawal");
        let reason = closed.unwrap_or(match (deposit, withdraw) {
            (true, true) => "",
            (false, false) => "closed",
            (false, true) => "deposit_closed",
            (true, false) => "withdrawal_closed",
        });
        json!({"deposit":deposit,"withdraw":withdraw,"reason":reason})
    }

    fn funding_can_start(&self) -> bool {
        self.signed_in
            && self.route().is_some()
            && matches!(self.process, Process::Ready(_))
            && self.network != crate::profile::Network::Test
            && self.work.is_none()
            && self.retry_seconds().is_none()
            && self.deposit.is_none()
            && self.offer.is_none()
            && !self
                .saved
                .movement
                .as_ref()
                .is_some_and(funding::Movement::awaiting)
    }

    fn movement(&mut self, movement: funding::Movement) -> Result<(), HostFail> {
        let mut saved = self.saved.copy();
        if let Some(id) = &movement.wallet_id {
            saved.remember(id, movement.kind);
        }
        let deadline = close_deadline(Some(&movement), self.clock.now());
        saved.movement = Some(movement);
        self.save(saved)?;
        // the wait goes on from the first doubt about the same withdrawal
        self.close_at = deadline.map(|new| self.close_at.unwrap_or(new));
        self.close_held = false;
        Ok(())
    }

    /// Seconds until the owner may close the withdrawal in doubt; none when
    /// there is nothing of this account to close.
    fn close_withdrawal_wait(&self) -> Option<u64> {
        self.saved.movement.as_ref().filter(|movement| self.signed_in && !self.work.is_some_and(Work::funding)
            && movement.closable()
            && movement.owner.as_ref().is_none_or(|owner| self.active_owner.as_ref() == Some(owner)))?;
        Some(self.close_at?.saturating_duration_since(self.clock.now()).as_secs())
    }

    /// The exchange may refuse the signed answer without a word that proves it,
    /// and then no payment ever comes to settle the withdrawal. The owner ends
    /// it after a look at the exchange. The wallet keeps its own draft and the
    /// id in the history: a late payment is still received and recognised.
    fn funding_close(&mut self, bridge: &mut dyn Wallet, params: &Value) -> Result<Value, HostFail> {
        if !yes(params, "confirmed") {
            return Err(error("exchange_review_required"));
        }
        if self.work.is_some() {
            return Err(error("exchange_busy"));
        }
        let id = self.saved.movement.as_ref().filter(|_| self.close_withdrawal_wait() == Some(0))
            .and_then(|movement| movement.wallet_id.clone())
            .ok_or_else(|| error("exchange_withdraw_unavailable"))?;
        let stage = match funding::incoming(bridge, &id) {
            funding::Incoming::Confirmed => funding::Stage::Confirmed,
            funding::Incoming::Absent => funding::Stage::Cancelled,
            funding::Incoming::Unsettled => {
                self.close_held = true;
                return Ok(self.status());
            }
        };
        self.mark(stage);
        if self.saved.movement.as_ref().is_some_and(funding::Movement::awaiting) {
            return Err(error("exchange_storage"));
        }
        self.problem = None;
        self.reread_balances = true;
        Ok(self.status())
    }

    fn mark(&mut self, stage: funding::Stage) {
        if let Some(mut movement) = self.saved.movement.clone() {
            movement.stage = stage;
            if self.movement(movement).is_err() {
                self.problem = Some(ErrorCode::OutcomeUnknown);
            }
        }
    }

    fn reconcile_funding(&mut self, bridge: &mut dyn Wallet) {
        if self.damaged || self.work.is_some() || self.offer.is_some() { return; }
        let Some(mut movement) = self.saved.movement.clone() else { return };
        if movement.preparing && movement.kind == funding::Kind::Deposit {
            let Some(id) = movement.wallet_id.as_deref() else { return };
            let Some(stage) = funding::recover_preparation(bridge, id) else { return };
            movement.preparing = false;
            movement.stage = stage;
            let _ = self.movement(movement);
            return;
        }
        // Absence of a wallet ID is conclusive only before accepting a
        // withdrawal offer. Start the full offer lifetime at detection, not
        // request creation. The local signer never saw an offer in this case.
        if movement.awaiting() && movement.kind == funding::Kind::Withdrawal
            && movement.wallet_id.is_none() && movement.unsigned_expires.is_none()
        {
            movement.unsigned_expires = Some(now().saturating_add(600));
            movement.stage = funding::Stage::Unknown;
            let _ = self.movement(movement);
            return;
        }
        if let Some(stage) = movement.reconcile(bridge, now()) {
            self.mark(stage);
        }
    }

    fn deposit_prepare(
        &mut self,
        bridge: &mut dyn Wallet,
        params: &Value,
    ) -> Result<Value, HostFail> {
        self.connection();
        if !self.funding_can_start() || !self.asset_open("deposit") {
            return Err(error("exchange_deposit_unavailable"));
        }
        let entered: Amount = field(params, "amount")?
            .parse()
            .map_err(|_| bad_params("amount"))?;
        // "all": the wallet's whole spendable sum, the network fee
        // taken out of it, as "Send all" does
        let all = yes(params, "all");
        let minimum = self.asset_amount("min_deposit");
        if !all && minimum.is_none_or(|minimum| entered < minimum) {
            return Err(error("exchange_deposit_minimum"));
        }
        let quote = funding::quote(bridge, entered, all)?;
        if minimum.is_none_or(|minimum| quote.amount < minimum) {
            return Err(error("exchange_deposit_minimum"));
        }
        self.funding_id = Some(review_id()?);
        self.deposit = Some(quote);
        Ok(self.status())
    }

    fn deposit_confirm(&mut self, bridge: &mut dyn Wallet, params: &Value) -> Result<Value, HostFail> {
        self.connection();
        self.require_funding_review(params)?;
        if self.work.is_some() || self.retry_seconds().is_some() { return Err(error("exchange_busy")); }
        let quote = self
            .deposit
            .take()
            .ok_or_else(|| error("exchange_review_required"))?;
        if !self.funding_can_start()
            || !self.asset_open("deposit")
            || self
                .asset_amount("min_deposit")
                .is_none_or(|minimum| quote.amount < minimum)
        {
            return Err(error("exchange_deposit_unavailable"));
        }
        self.funding_id = None;
        let op = funding::intent(bridge)?;
        let mut movement = funding::Movement {
            owner: self.active_owner.clone(), withdrawal_id: None, preparing: true,
            kind: funding::Kind::Deposit,
            stage: funding::Stage::Starting,
            amount: quote.amount,
            fee: funding::amount(quote.fee),
            receive: None,
            wallet_id: Some(op.clone()),
            unsigned_expires: None,
        };
        self.movement(movement.clone())?;
        let slatepack = match funding::prepare(bridge, quote, &op) {
            Ok(slate) => slate,
            Err(e) => {
                self.reconcile_funding(bridge);
                return Err(e);
            }
        };
        movement.preparing = false;
        if let Err(error) = self.movement(movement) {
            let _ = funding::through_bridge(bridge, "paycore.send.cancel", json!({"op":op}));
            return Err(error);
        }
        let result = self.start(
            Work::Deposit,
            Request::Deposit {
                amount: quote.amount,
                slatepack: Secret::new(slatepack),
            },
        );
        if result.is_err() {
            self.deposit_unsent(bridge);
        }
        result
    }

    /// The exchange has no answer for the wallet to finalize: the payment was
    /// only prepared. Its outputs are freed; the core refuses that once
    /// anything was signed, and then the outcome stays unknown.
    fn deposit_unsent(&mut self, bridge: &mut dyn Wallet) {
        let op = self.saved.movement.as_ref()
            .filter(|movement| movement.kind == funding::Kind::Deposit && !movement.preparing)
            .and_then(|movement| movement.wallet_id.clone());
        let freed = op.is_some_and(|op| {
            funding::through_bridge(bridge, "paycore.send.cancel", json!({"op":op})).is_ok()
        });
        self.mark(if freed { funding::Stage::Cancelled } else { funding::Stage::Unknown });
    }

    fn withdraw_prepare(&mut self, amount: Amount, totp: Secret) -> Result<Value, HostFail> {
        self.connection();
        if self.asset_amount("min_withdrawal").is_some_and(|minimum| amount < minimum) {
            return Err(error("exchange_withdraw_minimum"));
        }
        if !self.funding_can_start()
            || !self.asset_open("withdrawal")
            || funding::nano(amount).is_none_or(|n| n == 0)
            || self
                .asset_amount("min_withdrawal")
                .is_none_or(|minimum| amount < minimum)
            || !six_digit_code(totp.expose())
        {
            return Err(error("exchange_withdraw_unavailable"));
        }
        self.funding_id = Some(review_id()?);
        self.movement(funding::Movement {
            owner: self.active_owner.clone(), withdrawal_id: None, preparing: false,
            kind: funding::Kind::Withdrawal,
            stage: funding::Stage::Starting,
            amount,
            fee: None,
            receive: None,
            wallet_id: None,
            unsigned_expires: None,
        })?;
        self.fee_change = None;
        let result = self.start(Work::WithdrawStart, Request::WithdrawStart { amount, totp });
        if result.is_err() {
            // Pipe::begin did not enqueue the request.
            self.mark(funding::Stage::Cancelled);
        }
        result
    }

    fn withdrawal_not_started(&mut self, code: ErrorCode) {
        self.problem = Some(code);
        if self.saved.movement.as_ref().is_some_and(|movement|
            movement.kind == funding::Kind::Withdrawal && movement.stage == funding::Stage::Starting
                && movement.wallet_id.is_none())
            && matches!(code, ErrorCode::Unavailable | ErrorCode::ResponseInvalid | ErrorCode::Invalid)
        {
            self.mark(funding::Stage::Cancelled);
        } else if self.saved.movement.as_ref().is_some_and(|movement|
            movement.kind == funding::Kind::Withdrawal && movement.stage == funding::Stage::Starting
                && movement.wallet_id.is_some())
        {
            // The helper stopped before withdraw/finish. An offer lives at most 600 seconds.
            self.withdrawal_unsent(now().saturating_add(600));
        }
    }

    fn check_withdraw_offer(&mut self, bridge: &mut dyn Wallet, review: ReviewOffer) {
        let Some(mut movement) = self.saved.movement.clone() else {
            self.problem = Some(ErrorCode::OutcomeUnknown);
            return;
        };
        let offer = &review.offer;
        let Ok(id) = funding::check_offer(bridge, offer, movement.amount, review.fee_limit, now())
        else {
            if self
                .start(
                    Work::WithdrawCancel,
                    Request::WithdrawCancel {
                        finish_key: review.offer.finish_key,
                    },
                )
                .is_err()
            {
                self.mark(funding::Stage::Unknown);
            }
            self.problem = Some(ErrorCode::ResponseInvalid);
            return;
        };
        movement.wallet_id = Some(id);
        movement.fee = Some(offer.fee);
        movement.receive = Some(offer.receive);
        movement.stage = funding::Stage::Offered;
        movement.unsigned_expires = Some(offer.expires_at);
        if self.movement(movement).is_err() {
            let _ = self.start(
                Work::WithdrawCancel,
                Request::WithdrawCancel {
                    finish_key: review.offer.finish_key,
                },
            );
            self.problem = Some(ErrorCode::OutcomeUnknown);
            return;
        }
        self.offer = Some(review);
    }

    fn finish_offer(&mut self, bridge: &mut dyn Wallet, cancel: bool, params: &Value) -> Result<Value, HostFail> {
        self.connection();
        self.require_funding_review(params)?;
        if self.retry_seconds().is_some() { return Err(error("exchange_busy")); }
        if self.work.is_some() || !self.signed_in || !matches!(self.process, Process::Ready(_)) {
            return Err(error("exchange_withdraw_unavailable"));
        }
        let ReviewOffer { offer, fee_limit } = self
            .offer
            .take()
            .ok_or_else(|| error("exchange_review_required"))?;
        self.funding_id = None;
        if offer.expires_at <= now() {
            self.mark(funding::Stage::Cancelled);
            return Err(error("exchange_offer_expired"));
        }
        let expires = offer.expires_at;
        let mut work = Work::WithdrawCancel;
        let request = if cancel {
            Request::WithdrawCancel {
                finish_key: offer.finish_key,
            }
        } else {
            let mut movement = self.saved.movement.clone().ok_or_else(|| error("exchange_review_required"))?;
            let supplied = funding::check_offer(bridge, &offer, movement.amount, fee_limit, now())
                .is_ok_and(|id| movement.wallet_id.as_ref() == Some(&id));
            if supplied {
                // Persist before invoking the signer. Unknown signed outcomes never expire locally.
                movement.stage = funding::Stage::Starting;
                movement.unsigned_expires = None;
                self.movement(movement)?;
            }
            match supplied
                .then(|| funding::receive(bridge, &offer))
                .transpose()
            {
                Ok(Some(slatepack)) => {
                    work = Work::WithdrawFinish;
                    Request::WithdrawFinish {
                        finish_key: offer.finish_key,
                        slatepack: Secret::new(slatepack),
                    }
                }
                _ => {
                    if supplied {
                        // the wallet gave no answer to send: the offer is unsigned again
                        self.withdrawal_unsent(expires);
                    }
                    Request::WithdrawCancel {
                        finish_key: offer.finish_key,
                    }
                }
            }
        };
        let result = self.start(work, request);
        if result.is_err() {
            // Pipe::begin did not enqueue the request.
            self.withdrawal_unsent(expires);
        }
        result
    }

    /// The wallet's answer to the offer did not leave for the exchange, so
    /// the offer can only run out there. `until` is no earlier than its end;
    /// the movement is cancelled then (`Movement::reconcile`).
    fn withdrawal_unsent(&mut self, until: u64) {
        let Some(mut movement) = self.saved.movement.clone()
            .filter(|movement| movement.kind == funding::Kind::Withdrawal && movement.awaiting())
        else {
            self.mark(funding::Stage::Unknown);
            return;
        };
        movement.stage = funding::Stage::Unknown;
        movement.unsigned_expires.get_or_insert(until);
        if self.movement(movement).is_err() {
            self.problem = Some(ErrorCode::OutcomeUnknown);
        }
    }

    pub(super) fn decorate_history(&self, raw: &str) -> Option<String> {
        if self.saved.history.is_empty() {
            return None;
        }
        let mut data: Value = serde_json::from_str(raw).ok()?;
        let result = data.get_mut("result")?;
        for (group, field) in [("sends", "op"), ("incoming", "slate_id")] {
            if let Some(entries) = result.get_mut(group).and_then(Value::as_array_mut) {
                for entry in entries {
                    let labelled = entry
                        .get(field)
                        .and_then(Value::as_str)
                        .is_some_and(|id| self.saved.history.contains_key(id));
                    if labelled {
                        if let Some(fields) = entry.as_object_mut() {
                            fields.insert("service".into(), Value::String("OrkoSwap".into()));
                        }
                    }
                }
            }
        }
        Some(data.to_string())
    }

    pub(super) fn call(
        &mut self,
        bridge: &mut HostBridge,
        method: &str,
        wire: &str,
    ) -> Result<Value, HostFail> {
        if method == "login" {
            if self.signed_in { return Err(error("exchange_busy")); }
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Login {
                username: Secret,
                password: Secret,
                totp: Secret,
                #[serde(default)]
                remember: bool,
            }
            let Login {
                username,
                password,
                totp,
                remember,
            } = serde_json::from_str(wire).map_err(|_| bad_params("exchange login"))?;
            if !(1..=128).contains(&username.expose().len())
                || !(1..=512).contains(&password.expose().len())
                || !six_digit_code(totp.expose())
            {
                return Err(bad_params("exchange login"));
            }
            self.restore_attempted = true;
            let owner = hex::encode(Sha256::digest(username.expose().as_bytes()));
            let result = self.start(
                Work::Login(remember),
                Request::Login {
                    username,
                    password,
                    totp,
                    remember,
                },
            );
            if result.is_ok() { self.login_owner = Some(owner); }
            return result;
        }
        // Each of these ends in a signature of this wallet. Said before anything
        // is asked of the exchange or given up there (ADR-098).
        if bridge.core().money_locked() && matches!(method, "withdraw_prepare" | "withdraw_confirm"
            | "tor_withdraw_prepare" | "tor_withdraw_confirm" | "deposit_prepare" | "deposit_confirm") {
            return Err(fail(-32027, "money_locked", ""));
        }
        if method == "withdraw_prepare" {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Withdraw {
                #[serde(default)]
                asset: String,
                amount: Amount,
                totp: Secret,
            }
            let Withdraw {
                asset,
                amount,
                totp,
            } = serde_json::from_str(wire).map_err(|_| bad_params("withdrawal"))?;
            if asset != "GRIN" {
                return Err(error("exchange_network_unconfirmed"));
            }
            return self.withdraw_prepare(amount, totp);
        }
        if method == "tor_withdraw_confirm" {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Confirm {
                draft_id: String,
                totp: Secret,
            }
            let Confirm { draft_id, totp } = serde_json::from_str(wire).map_err(|_| bad_params("withdrawal"))?;
            return self.tor_confirm(bridge, &draft_id, totp);
        }
        let params: Value = serde_json::from_str(wire).map_err(|_| bad_params("params"))?;
        match method {
            "status" => {
                self.poll(bridge);
                let mut view = self.status();
                if let Some(query) = params.get("deposit_query").and_then(Value::as_u64) {
                    let lookup = self.address_lookup.as_ref().filter(|item| {
                        item.query == query && self.trading_allowed()
                    });
                    let result = match lookup {
                        Some(_) if matches!(self.work, Some(Work::DepositAddress)) =>
                            json!({"query": query, "waiting": true}),
                        Some(AddressLookup { asset, network, result: Some((address, minimum)), .. }) =>
                            json!({"query": query, "asset": asset, "network": network,
                                   "address": address, "minimum": minimum}),
                        _ => json!({"query": query}),
                    };
                    view.as_object_mut()
                        .ok_or_else(|| error("exchange_deposit_unavailable"))?
                        .insert("deposit_result".into(), result);
                }
                Ok(view)
            }
            "deposit_address" => {
                // A rejected retry invalidates a completed result, never an ongoing call.
                if !matches!(self.work, Some(Work::DepositAddress)) {
                    self.address_lookup = None;
                }
                self.connection();
                if !self.trading_can_start() {
                    return Err(error("exchange_busy"));
                }
                let asset = field(&params, "asset")?;
                let network = params.get("network").and_then(Value::as_str).ok_or_else(|| bad_params("network"))?;
                let query = params.get("query").and_then(Value::as_u64).filter(|q| *q > 0)
                    .ok_or_else(|| bad_params("query"))?;
                if !deposit_target(asset, network) {
                    return Err(bad_params("deposit target"));
                }
                let status = self.start(Work::DepositAddress,
                    Request::DepositAddress { asset: asset.into(), network: network.into() })?;
                self.address_lookup = Some(AddressLookup {
                    query, asset: asset.into(), network: network.into(), started: self.clock.now(), result: None,
                });
                Ok(status)
            }
            "configure" => {
                self.configure(&params)?;
                self.connection();
                Ok(self.status())
            }
            "snapshot" => self.start(
                Work::Snapshot,
                Request::PublicSnapshot {
                    foreground: yes(&params, "foreground"),
                },
            ),
            "market" => {
                let market = field(&params, "market")?;
                if !self.known_market(market) {
                    return Err(bad_params("market"));
                }
                self.start(
                    Work::Market,
                    Request::Market {
                        market: market.into(),
                        foreground: yes(&params, "foreground"),
                    },
                )
            }
            "order_prepare" => self.order_prepare(&params),
            "order_confirm" => self.order_confirm(&params),
            "order_discard" => {
                self.order.as_ref().ok_or_else(|| error("exchange_review_required"))?.require(&params)?;
                self.order = None;
                Ok(self.status())
            }
            "order_cancel" => self.order_cancel(&params),
            "orders" if self.signed_in => self.start(Work::Orders, Request::Orders),
            "order_reconcile" => self.start_order_recovery(),
            "order_close" => self.order_close(&params),
            "own_trades" if self.signed_in => self.start(Work::OwnTrades, Request::MyTrades),
            "logout" => {
                self.connection();
                if self.work.is_some() {
                    return Err(error("exchange_busy"));
                }
                self.address_lookup = None;
                self.logout = Some(LogoutStatus::Unconfirmed);
                if self.signed_in && self.start(Work::Logout, Request::Logout).is_ok() {
                    self.logout = Some(LogoutStatus::Pending);
                }
                Ok(self.status())
            }
            "forget" => {
                if self.work.is_some() {
                    return Err(error("exchange_busy"));
                }
                self.save(self.saved.with_token(self.saved.enabled, None))?;
                self.pause();
                self.logout = Some(LogoutStatus::Forgotten);
                Ok(self.status())
            }
            "balances" if self.signed_in => self.start(Work::Balances, Request::Balances),
            "deposit_prepare" => self.deposit_prepare(bridge, &params),
            "funding_reconcile" => {
                if self.work.is_some() { return Err(error("exchange_busy")); }
                self.reconcile_funding(bridge);
                Ok(self.status())
            }
            "funding_close" => self.funding_close(bridge, &params),
            "tor_withdraw_prepare" => self.tor_prepare(bridge, &params),
            "tor_withdraw_discard" => Ok(self.tor_discard()),
            "tor_withdraw_close" => self.tor_close(bridge, &params),
            "deposit_confirm" => self.deposit_confirm(bridge, &params),
            "deposit_cancel" => {
                self.require_funding_review(&params)?;
                self.deposit.take().ok_or_else(|| error("exchange_review_required"))?;
                self.funding_id = None;
                Ok(self.status())
            }
            "withdraw_confirm" | "withdraw_cancel" => {
                self.finish_offer(bridge, method == "withdraw_cancel", &params)
            }
            _ => Err(fail(-32601, "method_not_found", "")),
        }
    }

    pub(super) fn poll(&mut self, bridge: &mut HostBridge) {
        use funding::Wallet;
        bridge.expect_offer(self.saved.movement.as_ref().is_some_and(|m| m.kind == funding::Kind::Withdrawal
            && matches!(m.stage, funding::Stage::Starting | funding::Stage::Offered)));
        self.connection();
        if self.address_lookup.as_ref().is_some_and(|q| self.clock.since(q.started) >= Duration::from_secs(120)) {
            self.address_lookup = None;
        }
        if self
            .offer
            .as_ref()
            .is_some_and(|review| review.offer.expires_at <= now())
        {
            self.offer = None;
            self.funding_id = None;
            self.mark(funding::Stage::Cancelled);
        }
        if self.work.is_none() && self.next_reconcile.is_none_or(|at| self.clock.since(at) >= Duration::from_secs(5)) {
            self.next_reconcile = Some(self.clock.now());
            self.reconcile_funding(bridge);
        }
        let response = match (&mut self.process, &self.work) {
            (Process::Ready(pipe), Some(_)) => pipe.poll(),
            _ => None,
        };
        self.answered(bridge, response);
        self.tor_receive(bridge);
        self.follow_up();
    }

    /// What one answer of the helper changes.
    fn answered(&mut self, bridge: &mut dyn Wallet, response: Option<Result<Response, ErrorCode>>) {
        if let Some(response) = response {
            let work = self.work.take();
            if matches!(work, Some(Work::Balances)) && !matches!(&response, Ok(Response::Balances { .. })) {
                self.balances = None;
                self.available = None;
            }
            match (work, response) {
                // Old helpers return Session(active=false) even when logout
                // failed. Only the explicit acknowledgement counts.
                (Some(Work::Logout), Ok(Response::Acknowledged)) => {
                    self.pause();
                    if self.save(self.saved.with_token(self.saved.enabled, None)).is_ok() {
                        self.logout = Some(LogoutStatus::Confirmed);
                    } else {
                        // Do not attempt to restore the revoked token in this session.
                        self.saved.token = None;
                        self.logout = Some(LogoutStatus::Confirmed);
                        self.problem = Some(ErrorCode::Unavailable);
                    }
                }
                (Some(Work::Logout), result) => {
                    self.logout = Some(LogoutStatus::Unconfirmed);
                    if result.is_err() {
                        self.pause();
                        self.process = Process::Failed(self.clock.now());
                    }
                }
                (Some(Work::Snapshot), Ok(value @ Response::PublicSnapshot { .. })) => {
                    self.snapshot = serde_json::to_value(value).ok();
                }
                (Some(Work::Market), Ok(value @ Response::Market { .. })) => {
                    self.market = serde_json::to_value(value).ok();
                }
                (Some(Work::Balances), Ok(Response::Balances { assets, available })) => {
                    self.balances = serde_json::to_value(assets).ok();
                    self.available = serde_json::to_value(available).ok();
                }
                (Some(Work::DepositAddress), Ok(Response::DepositAddress { asset, network, address, minimum })) => {
                    let now = self.clock.now();
                    if !self.signed_in || !self.address_lookup.as_mut().is_some_and(|q|
                        q.accept(&asset, &network, address, minimum, now))
                    {
                        self.address_lookup = None;
                        self.problem = Some(ErrorCode::ResponseInvalid);
                    }
                }
                (Some(Work::Order), Ok(Response::OrderDeferred { retry_after_secs, server_retry_known })) => {
                    self.limit_requests(retry_after_secs, Some(server_retry_known));
                    self.finish_order(json!({"state":"failed"}));
                }
                (Some(Work::Order), Ok(Response::OrderPlaced { placed })) => {
                    let valid = self.saved.pending_order.as_ref().is_some_and(|p|
                        placed.id.as_deref().is_some_and(order_id)
                        && placed.resting.and_then(|r| r.checked_add(placed.filled)) == Some(p.order.qty));
                    if valid {
                        self.finish_order(json!({"state":"placed","id":placed.id,
                            "filled":placed.filled,"resting":placed.resting}));
                    }
                    self.reread_orders = true;
                    self.reread_balances = true;
                }
                (Some(Work::Order), Ok(Response::OrderReference { id, order })) => {
                    let mut saved = self.saved.copy();
                    if let Some(pending) = saved.pending_order.as_mut()
                        .filter(|p| p.order == order && order_id(&id)) {
                        pending.exchange_id = Some(id);
                        let _ = self.save(saved);
                    }
                    self.problem = Some(ErrorCode::OutcomeUnknown);
                    self.reread_orders = true;
                }
                (Some(Work::RecoverOrders), Ok(Response::OpenOrders { page })) => {
                    if let Some(pending) = self.saved.pending_order.as_ref()
                        .filter(|p| self.active_owner.as_ref() == Some(&p.owner)) {
                        let market = pending.order.market.clone();
                        self.recovery_orders = Some(page);
                        // The trades may not come; the list alone says whether
                        // the owner may close the order.
                        self.order_check = self.saved.pending_order.as_ref().zip(self.recovery_orders.as_ref())
                            .and_then(|(p, page)| p.close_check(page, self.recovery_asked_at));
                        let _ = self.start(Work::RecoverTrades, Request::OwnTrades { market });
                    }
                }
                (Some(Work::RecoverTrades), Ok(Response::OwnTrades { page })) => self.recover_order(&page),
                (Some(Work::Orders), Ok(Response::Orders { orders, checked_at })) => {
                    // The order is there after all: it is not to be closed as lost.
                    if self.saved.pending_order.as_ref().is_some_and(|p| orders.iter().any(|row| match &p.exchange_id {
                        Some(id) => row.id == *id,
                        None => row.market == p.order.market && row.side == p.order.side
                            && row.price == p.order.price && row.qty.is_none_or(|qty| qty == p.order.qty),
                    })) && self.order_check.is_some() {
                        self.order_check = Some(OrderCheck::Listed);
                    }
                    self.orders = Some(json!({"list":orders,"checked_at":checked_at}));
                }
                (Some(Work::OwnTrades), Ok(Response::MyTrades { trades })) => {
                    self.own_trades = serde_json::to_value(trades).ok();
                }
                (Some(Work::OrderCancel), Ok(Response::Acknowledged)) => {
                    self.reread_orders = true;
                    self.reread_balances = true;
                }
                (Some(Work::Login(remember)), Ok(Response::Session { active, token })) => {
                    self.signed_in = active;
                    self.reread_orders = active;
                    if active {
                        let enabled = self.saved.enabled;
                        self.active_owner = self.login_owner.take();
                        self.recover_on_login = self.saved.pending_order.as_ref()
                            .is_some_and(|pending| Some(&pending.owner) == self.active_owner.as_ref());
                        let mut saved = self.saved.with_token(enabled, if remember { token } else { None });
                        saved.remembered_owner = self.active_owner.clone().filter(|_| remember);
                        if self.save(saved).is_err() {
                            self.pause();
                            self.problem = Some(ErrorCode::Unavailable);
                            return;
                        }
                        let _ = self.start(Work::Balances, Request::Balances);
                    }
                }
                (Some(Work::Restore), Ok(Response::Session { active, .. })) => {
                    self.active_owner = self.saved.remembered_owner.clone().filter(|_| active);
                    self.recover_on_login = active && self.saved.pending_order.as_ref()
                        .is_some_and(|pending| Some(&pending.owner) == self.active_owner.as_ref());
                    self.signed_in = active;
                    self.reread_orders = active;
                    if active {
                        let _ = self.start(Work::Balances, Request::Balances);
                    }
                }
                (Some(Work::Deposit), Ok(Response::DepositAnswer { amount, slatepack })) => {
                    let verified = self.saved.movement.as_ref().is_some_and(|movement| {
                        funding::finalize_deposit(bridge, movement, amount, slatepack.expose())
                            .is_ok()
                    });
                    self.mark(if verified {
                        funding::Stage::AwaitingChain
                    } else {
                        funding::Stage::Unknown
                    });
                    if !verified {
                        self.problem = Some(ErrorCode::OutcomeUnknown);
                    }
                }
                (Some(Work::WithdrawStart), Ok(Response::Withdrawal { offer, fee_limit })) => {
                    self.check_withdraw_offer(bridge, ReviewOffer { offer, fee_limit });
                }
                (
                    Some(Work::WithdrawStart),
                    Ok(Response::WithdrawalFeeChanged {
                        expected,
                        offered,
                        cancelled,
                    }),
                ) if offered > expected => {
                    self.fee_change = Some(FeeChange {
                        expected,
                        offered,
                        cancelled,
                    });
                    self.mark(if cancelled {
                        funding::Stage::Cancelled
                    } else {
                        funding::Stage::Unknown
                    });
                }
                (
                    Some(Work::WithdrawFinish),
                    Ok(Response::WithdrawalSubmitted {
                        fee,
                        receive,
                        status,
                        withdrawal_id,
                    }),
                ) => {
                    // A number with the agreed terms is the exchange's receipt, whatever
                    // it says of the payment then. Only the chain can finish it, and it
                    // must not hold back other deposits and withdrawals.
                    if let Some(mut movement) = self.saved.movement.clone().filter(|movement|
                        withdrawal_id > 0 && movement.kind == funding::Kind::Withdrawal
                            && movement.fee == Some(fee) && movement.receive == Some(receive))
                    {
                        self.receipt = match status.as_str() {
                            "failed" => Some((withdrawal_id, "failed")),
                            "needs_review" => Some((withdrawal_id, "needs_review")),
                            _ => None,
                        };
                        movement.withdrawal_id = Some(withdrawal_id);
                        // One that failed is over: the money stayed at the exchange.
                        // Kept as closed, it holds nothing back, and is still
                        // recognised should the exchange send it after all.
                        movement.stage = if status == "failed" { funding::Stage::Cancelled } else { funding::Stage::Submitted };
                        if status == "failed" { movement.unsigned_expires = None; }
                        if self.movement(movement).is_err() {
                            self.problem = Some(ErrorCode::OutcomeUnknown);
                        }
                    } else {
                        self.mark(funding::Stage::Unknown);
                    }
                }
                (Some(Work::WithdrawStart | Work::WithdrawFinish), Ok(Response::WithdrawalNotStarted { code })) => {
                    self.withdrawal_not_started(code);
                    match code {
                        ErrorCode::RateLimited => self.limit_requests(10, None),
                        ErrorCode::SessionExpired => self.session_expired(),
                        _ => {}
                    }
                }
                (Some(Work::TorQuote), Ok(Response::TorWithdrawalQuote { amount, fee, receive, last_id })) =>
                    self.tor_quoted(amount, fee, receive, last_id),
                (Some(Work::TorWithdraw), Ok(Response::WithdrawalSubmitted { withdrawal_id, status, receive, .. })) =>
                    self.tor_made(withdrawal_id, &status, receive),
                (Some(Work::TorWithdraw), Ok(Response::WithdrawalNotStarted { code })) => {
                    self.tor_not_made(match code {
                        ErrorCode::Invalid => "code",
                        ErrorCode::SessionExpired => "session",
                        _ => "not_sent",
                    });
                    // an ended session shows at the next reading
                    self.reread_balances = true;
                    match code {
                        ErrorCode::RateLimited => self.limit_requests(10, None),
                        ErrorCode::SessionExpired => self.session_expired(),
                        _ => {}
                    }
                }
                (Some(Work::TorList), Ok(Response::Withdrawals { rows })) => self.tor_listed(&rows, now()),
                (Some(Work::WithdrawCancel), Ok(Response::Acknowledged)) => {
                    self.mark(funding::Stage::Cancelled)
                }
                (
                    _,
                    Ok(Response::Error {
                        code,
                        retry_after_secs,
                        server_retry_known,
                    }),
                ) => {
                    self.problem = Some(code);
                    if matches!(code, ErrorCode::RateLimited) {
                        self.limit_requests(retry_after_secs.unwrap_or(10), server_retry_known);
                    }
                    if matches!(work, Some(Work::Order)) {
                        // Only a lost answer leaves the order in doubt; the
                        // lists are read again either way.
                        let state = match code {
                            ErrorCode::OutcomeUnknown => "unknown",
                            ErrorCode::Rejected => "rejected",
                            _ => "failed",
                        };
                        self.placed = Some(json!({"state":state}));
                        if code == ErrorCode::Rejected {
                            self.finish_order(json!({"state":"rejected"}));
                        } else if matches!(code, ErrorCode::Invalid | ErrorCode::SessionExpired
                            | ErrorCode::Unsupported | ErrorCode::Unavailable) {
                            // The helper did not send the order (it says Unavailable only
                            // before the POST), or the exchange did not accept whose
                            // request it was (401): no order was taken.
                            self.finish_order(json!({"state":"failed"}));
                        }
                    }
                    if matches!(work, Some(Work::Order | Work::OrderCancel)) {
                        self.reread_orders = true;
                        self.reread_balances = true;
                    }
                    if code == ErrorCode::SessionExpired {
                        self.session_expired();
                    }
                    if matches!(work, Some(Work::TorQuote)) {
                        self.tor_draft = None;
                        self.tor_said = Some("no_terms");
                    }
                    // a refusal, or an account that was not let in: no withdrawal was made
                    if matches!(work, Some(Work::TorWithdraw))
                        && matches!(code, ErrorCode::Rejected | ErrorCode::SessionExpired | ErrorCode::Invalid)
                    {
                        self.tor_not_made("refused");
                    }
                    if matches!(work, Some(Work::WithdrawStart))
                        && matches!(
                            code,
                            ErrorCode::Invalid
                                | ErrorCode::SessionExpired
                                | ErrorCode::RateLimited
                                // a plain refusal: no offer came back, nothing can be signed
                                | ErrorCode::Rejected
                        )
                    {
                        self.mark(funding::Stage::Cancelled);
                    } else if matches!(work, Some(Work::Deposit))
                        && matches!(code, ErrorCode::Rejected | ErrorCode::Unavailable | ErrorCode::Invalid
                            | ErrorCode::ResponseInvalid | ErrorCode::SessionExpired | ErrorCode::RateLimited) {
                        // a plain refusal, or the helper stopped before the POST (a loss or an
                        // unreadable answer after it is OutcomeUnknown): nothing can be finalized
                        self.deposit_unsent(bridge);
                    } else if work.is_some_and(Work::funding) {
                        self.mark(funding::Stage::Unknown);
                    }
                }
                (_, Err(code)) => {
                    self.problem = Some(code);
                    self.connection_lost();
                    if matches!(work, Some(Work::Order)) {
                        self.placed = Some(json!({"state":"unknown"}));
                    }
                    if work.is_some_and(Work::funding) {
                        self.mark(funding::Stage::Unknown);
                    }
                }
                _ => {
                    self.problem = Some(ErrorCode::ResponseInvalid);
                    if work.is_some_and(Work::funding) {
                        self.mark(funding::Stage::Unknown);
                    }
                    if matches!(work, Some(Work::Order)) {
                        self.placed = Some(json!({"state":"unknown"}));
                        self.reread_orders = true;
                        self.reread_balances = true;
                    }
                }
            }
        }
    }

    fn follow_up(&mut self) {
        // After an order or its cancellation the exchange is asked again
        // what stands in the book and what is free: one request at a time.
        if self.work.is_none() && self.signed_in && self.retry_seconds().is_none()
            && matches!(self.process, Process::Ready(_)) {
            let problem = self.problem;
            let started = if self.reread_orders {
                self.reread_orders = false;
                self.start(Work::Orders, Request::Orders).is_ok()
            } else if self.reread_balances {
                self.reread_balances = false;
                self.start(Work::Balances, Request::Balances).is_ok()
            } else if self.tor_list_due() {
                self.start(Work::TorList, Request::Withdrawals).is_ok()
            } else if self.recover_on_login {
                self.recover_on_login = false;
                self.start_order_recovery().is_ok()
            } else {
                false
            };
            if started {
                // a follow-up read does not hide what the owner has not seen yet
                self.problem = problem;
            }
        }
        if !self.restore_attempted
            && self.retry_seconds().is_none()
            && self.work.is_none()
            && matches!(self.process, Process::Ready(_))
        {
            self.restore_attempted = true;
            // A remembered session from before account binding requires one fresh login.
            // Its transient bearer token cannot identify that account after token rotation.
            if let Some(token) = self.saved.token.as_ref().filter(|_| self.saved.remembered_owner.is_some()) {
                let token = Secret::new(token.expose().into());
                let _ = self.start(Work::Restore, Request::RestoreSession { token });
            }
        }
    }
}

/// Б6/Б8: login and every withdrawal need a fresh six-digit 2FA code.
/// An empty or malformed code never reaches the exchange.
fn six_digit_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod status_tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    #[test]
    fn route_pause_discards_the_in_flight_deposit_address_query() -> TestResult {
        let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.active_route = Some(Path::Direct);
        service.signed_in = true;
        service.work = Some(Work::DepositAddress);
        service.address_lookup = Some(AddressLookup {
            query: 7, asset: "USDT".into(), network: "polygon".into(),
            started: Instant::now(), result: None,
        });
        service.pause();
        assert!(service.address_lookup.is_none());
        assert!(service.work.is_none());
        assert!(!service.signed_in && service.active_route.is_none());
        Ok(())
    }

    #[test]
    fn session_end_discards_reviews_but_preserves_submitted_work() -> TestResult {
        let endings: [fn(&mut Service); 3] = [Service::session_expired, Service::connection_lost, Service::pause];
        for end in endings {
            let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
            let mut service = Service::new(&places, &secrets);
            let amount: Amount = "4".parse().checked()?;
            let fee: Amount = "1".parse().checked()?;
            let order = LimitOrder::checked("GRIN-BTC", Side::Sell, "0.0000003".parse().checked()?, amount).checked()?;
            let sent = SentOrder { owner: "A".into(), submitted_at: 100, order: order.clone(), exchange_id: None };
            let movement = funding::Movement {
                owner: Some("A".into()), withdrawal_id: None, preparing: false,
                kind: funding::Kind::Deposit, stage: funding::Stage::Unknown,
                amount, fee: Some(fee), receive: None, wallet_id: Some("prior".into()), unsigned_expires: None,
            };
            service.save(Saved {
                pending_order: Some(sent), movement: Some(movement), ..Default::default()
            }).map_err(|e| e.kind)?;
            service.signed_in = true;
            service.active_owner = Some("A".into());
            service.available = Some(json!({"GRIN":"4"}));
            service.orders = Some(json!([{"id":41}]));
            service.order = Some(DraftOrder { id: "draft-A".into(), terms: order });
            service.deposit = Some(funding::Deposit { amount, fee: 1, debit: 4_000_000_001, all: false });
            service.offer = Some(ReviewOffer {
                fee_limit: fee,
                offer: WithdrawalOffer {
                    slate_id: "offer-A".into(), amount, fee, receive: "3".parse().checked()?,
                    expires_at: u64::MAX, slatepack: Secret::new(String::new()), finish_key: Secret::new(String::new()),
                },
            });
            service.fee_change = Some(FeeChange { expected: fee, offered: amount, cancelled: false });
            let mut lookup = AddressLookup {
                query: 1, asset: "USDT".into(), network: "polygon".into(),
                started: Instant::now(), result: None,
            };
            let address = format!("0x{}", "a".repeat(40));
            assert!(!lookup.accept("USDT", "ethereum", address.clone(), amount, Instant::now()));
            assert!(!lookup.accept("USDT", "polygon", address.clone(), Amount::ZERO, Instant::now()));
            assert!(lookup.accept("USDT", "polygon", address.clone(), amount, Instant::now()));
            service.address_lookup = Some(lookup);
            assert!(!service.status().to_string().contains(&address));
            end(&mut service);
            assert!(service.address_lookup.is_none());
            assert!(!service.signed_in && service.active_owner.is_none());
            service.active_owner = Some("B".into());
            service.signed_in = true;
            let status = service.status();
            for field in ["free", "orders", "order", "withdraw_fee", "withdraw_fee_change", "operation"] {
                assert!(status.get(field).checked()?.is_null(), "{field}");
            }
            for action in ["confirm_order", "confirm_deposit", "confirm_withdraw"] {
                assert_eq!(status.get("actions").checked()?.get(action).and_then(Value::as_bool), Some(false));
            }
            assert!(service.deposit.is_none() && service.offer.is_none() && service.order.is_none());
            drop(service);
            let reopened = Service::new(&places, &secrets);
            assert_eq!(reopened.saved.pending_order.as_ref().checked()?.owner, "A");
            assert_eq!(reopened.saved.movement.as_ref().checked()?.wallet_id.as_deref(), Some("prior"));
        }
        Ok(())
    }

    #[test]
    fn a_cooldown_only_expires_on_the_monotonic_clock() -> TestResult {
        let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.limit_requests(9, Some(true));
        assert!(service.retry_seconds().is_some());
        service.cooldown = Some((Instant::now().checked_sub(Duration::from_secs(10)).checked()?, 9));
        assert!(service.retry_seconds().is_none());
        assert!(service.status()["problem"].is_null());
        Ok(())
    }

    /// The pause the exchange itself asked for ends to the second.
    #[test]
    fn the_pause_an_exchange_asked_for_ends_on_time() -> TestResult {
        let hands = fly_paycore_clock::FakeClock::new();
        let (_home, mut places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        places.clock = hands.clock();
        let mut service = Service::new(&places, &secrets);
        service.limit_requests(9, Some(true));
        hands.set_wall(std::time::SystemTime::UNIX_EPOCH);
        hands.advance(Duration::from_secs(8));
        assert_eq!(service.retry_seconds(), Some(1));
        hands.advance(Duration::from_secs(1));
        assert_eq!(service.retry_seconds(), None);
        Ok(())
    }

    #[test]
    fn transport_loss_during_logout_does_not_claim_success() -> TestResult {
        let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.signed_in = true;
        service.work = Some(Work::Logout);
        service.logout = Some(LogoutStatus::Pending);
        service.connection_lost();
        assert!(matches!(service.logout, Some(LogoutStatus::Unconfirmed)));
        assert!(!service.signed_in && service.work.is_none());
        Ok(())
    }

    #[test]
    fn explicit_exchange_route_survives_restart_without_borrowing_board_access() -> TestResult {
        use crate::connection::{Route, ServiceChoice};
        let mut tor = Route::tor(Way::Tor, String::new(), 1, None).checked()?;
        let (_home, places, secrets) = crate::module_file::fixture(tor.clone())?;
        let ids = crate::module_file::RouteWitnesses::load(&places, &secrets);
        let open = || {
            let mut service = Service::new(&places, &secrets);
            service.program = Some(PathBuf::from("fixture"));
            service
        };
        tor.exchange_choice = Some(ServiceChoice::Direct(ids.board.checked()?));
        places.tor.replace_route(tor.clone());
        assert!(open().route().is_none());
        tor.exchange_choice = Some(ServiceChoice::Direct(ids.exchange.checked()?));
        places.tor.replace_route(tor.clone());
        assert!(open().route() == Some(Path::Direct));
        tor.exchange_choice = Some(ServiceChoice::Tor);
        places.tor.replace_route(tor.clone());
        assert!(matches!(open().route(), Some(Path::Tor(_))));
        let mut direct = Route::direct(3, 1, false).checked()?;
        direct.inherit_profile(&tor);
        places.tor.replace_route(direct);
        assert!(open().route().is_none());
        tor.exchange_choice = Some(ServiceChoice::Off);
        places.tor.replace_route(tor);
        assert!(open().route().is_none());
        Ok(())
    }

    #[test]
    fn direct_and_address_exchange_grants_are_separate_across_restarts() -> TestResult {
        use crate::connection::{Route, RouteProfile};
        let direct = Route::direct(1, 1, false).checked()?;
        let tor = Route::tor(Way::Tor, String::new(), 2, None).checked()?;
        let address = tor.select_profile(RouteProfile::Address, 3, 10).checked()?;
        let private = tor.select_profile(RouteProfile::AllTor, 4, 11).checked()?;
        let (_home, places, secrets) = crate::module_file::fixture(direct.clone())?;
        let open = || {
            let mut service = Service::new(&places, &secrets);
            service.program = Some(PathBuf::from("fixture"));
            service
        };
        let approve = json!({"enabled":true,"confirmed":true,"direct_allowed":true});
        for stop in ["direct_allowed", "direct_only"] {
            let mut service = open();
            service.configure(&approve).map_err(|e| e.kind)?;
            assert!(service.route() == Some(Path::Direct));
            places.tor.replace_route(address.clone());
            let mut service = open();
            assert!(service.route().is_none() && service.direct_consent_missing());
            service.configure(&approve).map_err(|e| e.kind)?;
            let mut service = open();
            assert!(service.route() == Some(Path::Direct));
            places.tor.replace_route(address.clone().individual(5));
            assert!(service.route() == Some(Path::Direct));
            service.active_route = Some(Path::Direct);
            assert!(service.running_direct());
            places.tor.replace_route(private.clone());
            assert!(!service.running_direct());
            assert!(matches!(service.route(), Some(Path::Tor(_))));
            service.configure(&json!({"enabled":true,"confirmed":true,(stop):false})).map_err(|e| e.kind)?;
            places.tor.replace_route(address.clone());
            let mut service = open();
            assert!(service.route().is_none() && service.direct_consent_missing());
            service.configure(&approve).map_err(|e| e.kind)?;
            assert!(service.route() == Some(Path::Direct));
            places.tor.replace_route(direct.clone());
            assert!(service.route().is_none() && service.direct_consent_missing());
            service.configure(&json!({"enabled":false})).map_err(|e| e.kind)?;
        }
        Ok(())
    }

    #[test]
    fn direct_override_never_opens_an_offline_route_and_either_stop_revokes_both() -> TestResult {
        use crate::connection::Route;
        let (_home, places, secrets) = crate::module_file::fixture(Route::pending(1))?;
        for stop in ["direct_allowed", "direct_only"] {
            let mut service = Service::new(&places, &secrets);
            service.program = Some(PathBuf::from("fixture"));
            for grant in ["direct_allowed", "direct_only"] {
                service.configure(&json!({"enabled":true, "confirmed":true, (grant):true}))
                    .map_err(|e| e.kind)?;
            }
            places.tor.replace_route(Route::pending_answered(2));
            places.tor.set_temporary_sync(true);
            assert!(service.route().is_none());
            places.tor.replace_route(Route::tor(Way::Tor, String::new(), 3, None).checked()?);
            assert!(service.route() == Some(Path::Direct));
            let custom = places.tor.route().checked()?;
            places.tor.replace_route(custom.select_profile(crate::connection::RouteProfile::AllTor, 4, 10).checked()?);
            assert!(matches!(service.route(), Some(Path::Tor(_))));
            places.tor.replace_route(custom);
            service.active_route = Some(Path::Direct);
            service.configure(&json!({"enabled":true, "confirmed":true, (stop):false}))
                .map_err(|e| e.kind)?;
            assert!(service.active_route.is_none());
            assert!(matches!(service.route(), Some(Path::Tor(_))));
            drop(service);
            places.tor.replace_route(Route::direct(4, 1_800_000_000, false).checked()?);
            let mut reopened = Service::new(&places, &secrets);
            reopened.program = Some(PathBuf::from("fixture"));
            assert!(reopened.saved.enabled && !reopened.damaged);
            assert!(!reopened.direct_only.allowed() && !reopened.direct_grant.allowed());
            assert!(reopened.route().is_none() && reopened.direct_consent_missing());
        }
        Ok(())
    }

    #[test]
    fn only_a_read_failure_clears_the_withdrawal_after_restart() -> TestResult {
        let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        for (code, blocked) in [(ErrorCode::Unavailable, false), (ErrorCode::ResponseInvalid, false), (ErrorCode::OutcomeUnknown, true)] {
            let mut service = Service::new(&places, &secrets);
            service.movement(funding::Movement {
                owner: None, withdrawal_id: None, preparing: false,
                kind: funding::Kind::Withdrawal, stage: funding::Stage::Starting,
                amount: "2".parse().checked()?, fee: None, receive: None,
                wallet_id: None, unsigned_expires: None,
            }).map_err(|e| e.kind)?;
            service.withdrawal_not_started(code);
            drop(service);
            let mut reopened = Service::new(&places, &secrets);
            assert!(!reopened.damaged);
            assert_eq!(reopened.saved.movement.as_ref().checked()?.awaiting(), blocked);
            if blocked {
                reopened.withdrawal_not_started(ErrorCode::Unavailable);
                assert!(reopened.saved.movement.as_ref().checked()?.stage == funding::Stage::Unknown);
            }
        }
        Ok(())
    }

    #[test]
    fn exchange_refuses_an_older_local_backup_after_reopening() -> TestResult {
        let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.save(Saved::default()).map_err(|e| e.kind)?;
        let path = service.file.as_ref().checked()?.directory().join("state.bin");
        let before = std::fs::read(&path).checked()?;
        service.save(Saved { enabled: true, ..Default::default() }).map_err(|e| e.kind)?;
        drop(service);
        let current = Service::new(&places, &secrets);
        assert!(!current.damaged && current.saved.enabled);
        drop(current);
        std::fs::write(path, before).checked()?;
        let restored = Service::new(&places, &secrets);
        assert!(restored.damaged, "an older snapshot must not silently replace the current state");
        assert_eq!(restored.status().get("reason").and_then(Value::as_str), Some("exchange_storage"));
        Ok(())
    }

    #[test]
    fn pending_order_requires_an_exchange_id_to_attribute_a_matching_open_order() -> TestResult {
        let qty: Amount = "4".parse().checked()?;
        let price: Amount = "0.0000003".parse().checked()?;
        let order = LimitOrder::checked("GRIN-BTC", Side::Sell, price, qty).checked()?;
        // the exchange's clock is not the computer's: absence takes a page well past the submission
        let mut sent = SentOrder { owner: "test-owner".into(), submitted_at: 1000, order, exchange_id: None };
        let mut page = OrderPage { complete: true, checked_at: 1420, orders: vec![fly_paycore_exchange_pipe::CancelCandidate {
            id: 41, market: "GRIN-BTC".into(), side: Side::Sell, price, original_qty: qty, qty_remaining: qty,
        }] };
        let trades = TradePage { complete: true, from: 700, through: 1420, trades: vec![] };
        assert_eq!(sent.reconcile(page.clone(), &trades, 1420), Recovery::Unknown);
        sent.exchange_id = Some("42".into());
        assert_eq!(sent.reconcile(page.clone(), &trades, 1420), Recovery::Unknown);
        page.orders.first_mut().checked()?.id = 42;
        assert!(matches!(sent.reconcile(page.clone(), &trades, 1420), Recovery::Recognized(_)));
        page.orders.clear();
        assert_eq!(sent.reconcile(page.clone(), &trades, 1420), Recovery::Unknown);
        sent.exchange_id = None;
        page.checked_at = 1419;
        assert_eq!(sent.reconcile(page.clone(), &trades, 1420), Recovery::Unknown);
        page.checked_at = 1420;
        assert_eq!(sent.reconcile(page.clone(), &trades, 1420), Recovery::Absent);
        page.complete = false;
        assert_eq!(sent.reconcile(page, &trades, 1420), Recovery::Unknown);
        Ok(())
    }

    #[test]
    fn only_the_draft_visible_at_review_can_be_confirmed_or_discarded() -> TestResult {
        let terms = LimitOrder::checked("GRIN-BTC", Side::Sell, "0.0000003".parse().checked()?, "4".parse().checked()?).checked()?;
        let draft = DraftOrder { id: "current".into(), terms };
        assert!(draft.require(&json!({})).is_err());
        assert!(draft.require(&json!({"draft_id":"previous"})).is_err());
        assert!(draft.require(&json!({"draft_id":"current"})).is_ok());
        Ok(())
    }

    /// The window reads "available" as whether the exchange can be used at
    /// all. The funds no order holds once went out under the same key and
    /// replaced it: the exchange vanished from every window.
    #[test]
    fn the_status_has_one_key_for_whether_the_exchange_can_be_used() -> TestResult {
        let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.available = Some(json!({"GRIN":"4"}));
        for (helper, damaged, expected) in [(false, false, false), (true, false, true), (true, true, false)] {
            service.program = helper.then(|| PathBuf::from("fixture"));
            service.damaged = damaged;
            let status = service.status();
            assert_eq!(status.get("available").and_then(Value::as_bool), Some(expected));
            assert_eq!(status.get("free"), service.available.as_ref());
        }
        Ok(())
    }
}

#[cfg(test)]
mod two_factor_tests {
    use super::six_digit_code;

    #[test]
    fn two_factor_code_is_required_and_six_digits() {
        assert!(six_digit_code("123456"));
        for bad in ["", "12345", "1234567", "12345a", "abcde-fghij", " 23456"] {
            assert!(!six_digit_code(bad), "{bad:?}");
        }
    }
}

#[test]
fn history_retires_legacy_before_new_and_keeps_insertion_order() -> Result<(), serde_json::Error> {
    let mut s = Saved::default();
    for i in 0..1000 { s.history.insert(format!("legacy{i:04}"), funding::Kind::Deposit); }
    s.remember("0000", funding::Kind::Withdrawal);
    let mut s: Saved = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    s.remember("0000", funding::Kind::Withdrawal);
    s.remember("ffff", funding::Kind::Deposit);
    assert!(s.history.contains_key("0000"));
    assert_eq!(s.history.len(), 1000);
    assert_eq!(s.history_order.len(), 1000);
    for i in 0..998 { s.remember(&format!("new{i}"), funding::Kind::Deposit); }
    assert!(s.history.contains_key("0000"));
    s.remember("last", funding::Kind::Deposit);
    assert!(!s.history.contains_key("0000") && s.history.contains_key("ffff"));
    Ok(())
}

/// Outcomes that leave nothing in doubt must not stay "unknown" (A3.8, A3.9).
#[cfg(test)]
mod outcome_tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    /// The wallet in these tests: it records what it was asked.
    #[derive(Default)]
    struct Recorded {
        asked: Vec<String>,
        refuses: bool,
    }

    impl Wallet for Recorded {
        fn call(&mut self, _request: &str) -> String {
            String::new()
        }

        fn through(&mut self, method: &str, _params: Value) -> Result<Value, HostFail> {
            self.asked.push(method.to_owned());
            if self.refuses { Err(error("exchange_storage")) } else { Ok(json!({})) }
        }
    }

    const OP: &str = "000102030405060708090a0b0c0d0e0f";

    fn started(kind: funding::Kind, wallet_id: Option<&str>) -> TestResult<(tempfile::TempDir, Service)> {
        let (home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.movement(funding::Movement {
            owner: None, withdrawal_id: None, preparing: false, kind, stage: funding::Stage::Starting,
            amount: "2".parse().checked()?, fee: None, receive: None,
            wallet_id: wallet_id.map(str::to_owned), unsigned_expires: None,
        }).map_err(|e| e.kind)?;
        Ok((home, service))
    }

    fn stage(service: &Service) -> Option<funding::Stage> {
        service.saved.movement.as_ref().map(|movement| movement.stage)
    }

    fn answer(service: &mut Service, wallet: &mut Recorded, work: Work, response: Response) {
        service.work = Some(work);
        service.answered(wallet, Some(Ok(response)));
    }

    #[test]
    fn a_refused_deposit_frees_the_prepared_payment() -> TestResult {
        for code in [ErrorCode::Rejected, ErrorCode::Unavailable, ErrorCode::Invalid,
            ErrorCode::ResponseInvalid, ErrorCode::SessionExpired, ErrorCode::RateLimited] {
            let (_home, mut service) = started(funding::Kind::Deposit, Some(OP))?;
            let mut wallet = Recorded::default();
            answer(&mut service, &mut wallet, Work::Deposit, Response::error(code));
            assert_eq!(wallet.asked, ["paycore.send.cancel"], "{code:?}");
            assert!(stage(&service) == Some(funding::Stage::Cancelled), "{code:?}");
            assert!(!service.saved.movement.as_ref().checked()?.awaiting());
        }
        // the wallet would not free it (something was signed): this stays in doubt
        let (_home, mut service) = started(funding::Kind::Deposit, Some(OP))?;
        let mut wallet = Recorded { refuses: true, ..Default::default() };
        answer(&mut service, &mut wallet, Work::Deposit, Response::error(ErrorCode::Rejected));
        assert!(stage(&service) == Some(funding::Stage::Unknown));
        // a lost answer is no refusal: nothing is cancelled
        let (_home, mut service) = started(funding::Kind::Deposit, Some(OP))?;
        let mut wallet = Recorded::default();
        answer(&mut service, &mut wallet, Work::Deposit, Response::error(ErrorCode::OutcomeUnknown));
        assert!(wallet.asked.is_empty());
        assert!(stage(&service) == Some(funding::Stage::Unknown));
        Ok(())
    }

    #[test]
    fn a_deposit_that_never_reached_the_helper_frees_the_prepared_payment() -> TestResult {
        let (_home, mut service) = started(funding::Kind::Deposit, Some(OP))?;
        let mut wallet = Recorded::default();
        service.deposit_unsent(&mut wallet);
        assert_eq!(wallet.asked, ["paycore.send.cancel"]);
        assert!(stage(&service) == Some(funding::Stage::Cancelled));
        Ok(())
    }

    #[test]
    fn a_refused_withdrawal_start_is_over() -> TestResult {
        let (_home, mut service) = started(funding::Kind::Withdrawal, None)?;
        let mut wallet = Recorded::default();
        answer(&mut service, &mut wallet, Work::WithdrawStart, Response::error(ErrorCode::Rejected));
        assert!(stage(&service) == Some(funding::Stage::Cancelled));
        assert!(wallet.asked.is_empty());
        Ok(())
    }

    #[test]
    fn a_finish_that_was_not_sent_ends_with_its_offer() -> TestResult {
        // the helper stopped before its POST
        let (_home, mut service) = started(funding::Kind::Withdrawal, Some(OP))?;
        let mut wallet = Recorded::default();
        let before = now();
        answer(&mut service, &mut wallet, Work::WithdrawFinish,
            Response::WithdrawalNotStarted { code: ErrorCode::Invalid });
        let movement = service.saved.movement.clone().checked()?;
        assert!(movement.stage == funding::Stage::Unknown);
        let end = movement.unsigned_expires.checked()?;
        assert!((before.saturating_add(600)..=now().saturating_add(600)).contains(&end));
        assert!(movement.reconcile(&mut wallet, end.saturating_sub(1)).is_none());
        assert!(movement.reconcile(&mut wallet, end) == Some(funding::Stage::Cancelled));
        assert!(wallet.asked.is_empty());
        // the request never reached the helper
        let (_home, mut service) = started(funding::Kind::Withdrawal, Some(OP))?;
        service.withdrawal_unsent(700);
        let movement = service.saved.movement.clone().checked()?;
        assert!(movement.stage == funding::Stage::Unknown && movement.unsigned_expires == Some(700));
        assert!(movement.unsigned_expired(700));
        // an answer lost after the POST stays in doubt, with no end of its own
        let (_home, mut service) = started(funding::Kind::Withdrawal, Some(OP))?;
        answer(&mut service, &mut wallet, Work::WithdrawFinish, Response::error(ErrorCode::OutcomeUnknown));
        let movement = service.saved.movement.clone().checked()?;
        assert!(movement.stage == funding::Stage::Unknown && movement.unsigned_expires.is_none());
        Ok(())
    }

    #[test]
    fn a_failed_connection_does_not_leave_a_movement_in_doubt() -> TestResult {
        let mut wallet = Recorded::default();
        let (_home, mut service) = started(funding::Kind::Deposit, Some(OP))?;
        answer(&mut service, &mut wallet, Work::Deposit, Response::error(ErrorCode::Unavailable));
        assert_eq!(wallet.asked, ["paycore.send.cancel"]);
        assert!(stage(&service) == Some(funding::Stage::Cancelled));
        let (_home, mut service) = started(funding::Kind::Withdrawal, None)?;
        answer(&mut service, &mut wallet, Work::WithdrawStart,
            Response::WithdrawalNotStarted { code: ErrorCode::Unavailable });
        assert!(stage(&service) == Some(funding::Stage::Cancelled));
        // a signed answer that did not leave: over once the offer has run out
        let (_home, mut service) = started(funding::Kind::Withdrawal, Some(OP))?;
        answer(&mut service, &mut wallet, Work::WithdrawFinish,
            Response::WithdrawalNotStarted { code: ErrorCode::Unavailable });
        let movement = service.saved.movement.clone().checked()?;
        assert!(movement.unsigned_expired(movement.unsigned_expires.checked()?));
        Ok(())
    }

    #[test]
    fn every_valid_receipt_of_a_withdrawal_keeps_its_number_and_blocks_nothing() -> TestResult {
        for (word, told) in [("requested", None), ("failed", Some("failed")), ("needs_review", Some("needs_review"))] {
            for (fee, valid) in [("0.02", true), ("0.03", false)] {
                let (_home, mut service) = started(funding::Kind::Withdrawal, Some(OP))?;
                let mut movement = service.saved.movement.clone().checked()?;
                movement.fee = Some("0.02".parse().checked()?);
                movement.receive = Some("1.98".parse().checked()?);
                service.movement(movement).map_err(|e| e.kind)?;
                service.signed_in = true;
                answer(&mut service, &mut Recorded::default(), Work::WithdrawFinish, Response::WithdrawalSubmitted {
                    withdrawal_id: 7, status: word.into(), fee: fee.parse().checked()?, receive: "1.98".parse().checked()?,
                });
                let movement = service.saved.movement.clone().checked()?;
                assert_eq!(movement.awaiting(), !valid, "{word} {fee}");
                assert_eq!(movement.withdrawal_id, valid.then_some(7), "{word} {fee}");
                // one that failed is over and lets the transfer file through; one under review can be ended by the owner
                assert_eq!(movement.stage == funding::Stage::Cancelled, valid && word == "failed", "{word} {fee}");
                assert!(!valid || word == "failed" || movement.closable());
                let status = service.status();
                assert_eq!(status.pointer("/operation/receipt").and_then(Value::as_str), told.filter(|_| valid));
                if valid {
                    // the chain still finishes it
                    struct Seen;
                    impl Wallet for Seen {
                        fn call(&mut self, _request: &str) -> String { String::new() }
                        fn through(&mut self, _method: &str, _params: Value) -> Result<Value, HostFail> {
                            Ok(json!({"known":true,"status":"confirmed"}))
                        }
                    }
                    assert!(movement.reconcile(&mut Seen, now()) == Some(funding::Stage::Confirmed));
                }
            }
        }
        Ok(())
    }

    fn pending(service: &mut Service, exchange_id: Option<&str>, submitted_at: u64) -> TestResult<LimitOrder> {
        let order = LimitOrder::checked("GRIN-BTC", Side::Sell, "0.0000003".parse().checked()?, "4".parse().checked()?).checked()?;
        let sent = SentOrder { owner: "A".into(), submitted_at, order: order.clone(), exchange_id: exchange_id.map(str::to_owned) };
        service.save(Saved { pending_order: Some(sent), ..Default::default() }).map_err(|e| e.kind)?;
        service.active_owner = Some("A".into());
        Ok(order)
    }

    fn placed_state(service: &Service) -> Option<&str> {
        service.placed.as_ref()?.get("state")?.as_str()
    }

    #[test]
    fn an_order_that_was_not_taken_is_not_pending() -> TestResult {
        for code in [ErrorCode::Invalid, ErrorCode::SessionExpired, ErrorCode::Unsupported, ErrorCode::Unavailable] {
            let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
            let mut service = Service::new(&places, &secrets);
            pending(&mut service, None, now())?;
            answer(&mut service, &mut Recorded::default(), Work::Order, Response::error(code));
            assert!(service.saved.pending_order.is_none(), "{code:?}");
            // the end of a session clears every view of the account, this note with them
            if code != ErrorCode::SessionExpired {
                assert_eq!(placed_state(&service), Some("failed"));
            }
        }
        // a lost answer, or a limit met after the POST, leaves the order in doubt
        for response in [Response::error(ErrorCode::OutcomeUnknown), Response::rate_limited(9, true)] {
            let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
            let mut service = Service::new(&places, &secrets);
            pending(&mut service, None, now())?;
            answer(&mut service, &mut Recorded::default(), Work::Order, response);
            assert!(service.saved.pending_order.is_some());
        }
        Ok(())
    }

    #[test]
    fn an_order_the_exchange_named_is_not_pending_once_it_left_the_book() -> TestResult {
        let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        let now = now();
        let order = pending(&mut service, Some("42"), now.saturating_sub(1000))?;
        // its own trade: the trades carry no order number, so they prove nothing either way
        let trades = TradePage { complete: true, from: now.saturating_sub(2000), through: now, trades: vec![
            fly_paycore_exchange_pipe::Fill { id: 7, market: order.market.clone(), side: order.side,
                price: order.price, qty: order.qty, time: now.saturating_sub(990) }] };
        service.recovery_orders = Some(OrderPage { complete: false, checked_at: now, orders: vec![] });
        service.recover_order(&trades);
        assert!(service.saved.pending_order.is_some(), "a cut list proves nothing");
        service.recovery_orders = Some(OrderPage { complete: true, checked_at: now, orders: vec![] });
        service.recover_order(&trades);
        assert!(service.saved.pending_order.is_none());
        let placed = service.placed.clone().checked()?;
        assert_eq!(placed.get("state").and_then(Value::as_str), Some("placed"));
        assert_eq!(placed.get("id").and_then(Value::as_str), Some("42"));
        assert_eq!(placed.get("resting").and_then(Value::as_str), Some("0"));
        assert!(placed.get("filled").checked()?.is_null());
        // without a number from the exchange the same pages stay in doubt
        let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        pending(&mut service, None, now.saturating_sub(1000))?;
        service.recovery_orders = Some(OrderPage { complete: true, checked_at: now, orders: vec![] });
        service.recover_order(&trades);
        assert!(service.saved.pending_order.is_some());
        Ok(())
    }

    /// The wallet's answer about one incoming payment.
    struct Told(Value);

    impl Wallet for Told {
        fn call(&mut self, _request: &str) -> String {
            self.0.to_string()
        }

        fn through(&mut self, _method: &str, _params: Value) -> Result<Value, HostFail> {
            self.0.get("result").cloned().ok_or_else(|| error("exchange_storage"))
        }
    }

    fn told(status: &str) -> Told {
        Told(json!({"result":{"known":true,"status":status}}))
    }

    /// A wallet that reads the offered Slatepack and knows, or not, its payment.
    struct Offered { known: bool }
    impl Wallet for Offered {
        fn call(&mut self, _request: &str) -> String {
            if self.known { json!({"result":{"known":true,"status":"confirmed"}}) }
            else { json!({"error":{"code":-32012}}) }.to_string()
        }
        fn through(&mut self, _method: &str, _params: Value) -> Result<Value, HostFail> {
            Ok(json!({"slate_id":OP,"stage":"S1","amount":"1900000000"}))
        }
    }

    /// Otherwise the earlier payment would confirm the new withdrawal.
    #[test]
    fn an_offer_with_a_payment_the_wallet_has_already_received_is_refused() -> TestResult {
        let (two, fee) = ("2".parse().checked()?, "0.1".parse().checked()?);
        let offer = WithdrawalOffer { slate_id: OP.into(), amount: two, fee, receive: "1.9".parse().checked()?,
            expires_at: 1300, slatepack: Secret::new("S1".into()), finish_key: Secret::new("k".into()) };
        let check = |known| funding::check_offer(&mut Offered { known }, &offer, two, fee, 1000).ok();
        assert_eq!(check(false).as_deref(), Some(OP));
        assert_eq!(check(true), None);
        Ok(())
    }

    #[test]
    fn a_withdrawal_without_an_answer_is_closed_only_by_the_owner_after_the_offer() -> TestResult {
        let sure = json!({"confirmed":true});
        let (_home, mut service) = started(funding::Kind::Withdrawal, Some(OP))?;
        service.signed_in = true;
        answer(&mut service, &mut Recorded::default(), Work::WithdrawFinish, Response::error(ErrorCode::OutcomeUnknown));
        // the offer may still be good at the exchange
        let wait = service.status().pointer("/operation/close_after").and_then(Value::as_u64).checked()?;
        assert!((890..=900).contains(&wait), "{wait}");
        assert!(service.funding_close(&mut told("not_confirmed"), &sure).is_err());
        service.close_at = Some(Instant::now());
        assert_eq!(service.status().pointer("/operation/close_after").and_then(Value::as_u64), Some(0));
        assert!(service.funding_close(&mut told("not_confirmed"), &json!({})).is_err(), "not without the owner's word");
        service.active_owner = Some("B".into());
        let mut movement = service.saved.movement.clone().checked()?;
        movement.owner = Some("A".into());
        service.movement(movement).map_err(|e| e.kind)?;
        assert!(service.funding_close(&mut told("not_confirmed"), &sure).is_err(), "another account");
        service.active_owner = Some("A".into());
        // a chain that is behind, or a payment that is settling, proves nothing yet
        let held = service.funding_close(&mut told("preliminary"), &sure).map_err(|e| e.kind)?;
        assert_eq!(held.pointer("/operation/close_held").and_then(Value::as_bool), Some(true));
        assert!(stage(&service) == Some(funding::Stage::Unknown));
        let closed = service.funding_close(&mut told("not_confirmed"), &sure).map_err(|e| e.kind)?;
        assert_eq!(closed.pointer("/operation/closed").and_then(Value::as_bool), Some(true));
        assert!(closed.pointer("/operation/close_after").is_none());
        let movement = service.saved.movement.clone().checked()?;
        assert!(movement.stage == funding::Stage::Cancelled && !movement.awaiting());
        assert!(service.saved.history.contains_key(OP));
        // a late payment is still seen
        assert!(movement.reconcile(&mut told("not_confirmed"), now()).is_none());
        assert!(movement.reconcile(&mut told("confirmed"), now()) == Some(funding::Stage::Confirmed));
        Ok(())
    }

    #[test]
    fn closing_a_withdrawal_first_asks_the_wallet_and_leaves_other_movements_alone() -> TestResult {
        let sure = json!({"confirmed":true});
        for (reply, expected) in [
            (json!({"result":{"known":true,"status":"confirmed"}}), funding::Stage::Confirmed),
            (json!({"error":{"code":-32012}}), funding::Stage::Cancelled),
            (json!({"error":{"code":-32000}}), funding::Stage::Unknown),
        ] {
            let (_home, mut service) = started(funding::Kind::Withdrawal, Some(OP))?;
            service.signed_in = true;
            service.mark(funding::Stage::Unknown);
            service.close_at = Some(Instant::now());
            service.funding_close(&mut Told(reply), &sure).map_err(|e| e.kind)?;
            assert!(stage(&service) == Some(expected));
        }
        // a deposit has its own way out, an unsigned offer runs out by itself
        for (kind, expires) in [(funding::Kind::Deposit, None), (funding::Kind::Withdrawal, Some(u64::MAX))] {
            let (_home, mut service) = started(kind, Some(OP))?;
            let mut movement = service.saved.movement.clone().checked()?;
            movement.unsigned_expires = expires;
            service.movement(movement).map_err(|e| e.kind)?;
            service.signed_in = true;
            assert!(service.close_at.is_none());
            service.close_at = Some(Instant::now());
            assert!(service.funding_close(&mut told("not_confirmed"), &sure).is_err());
        }
        Ok(())
    }

    #[test]
    fn a_withdrawal_in_doubt_can_be_closed_after_a_restart_too() -> TestResult {
        let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.movement(funding::Movement {
            owner: None, withdrawal_id: None, preparing: false, kind: funding::Kind::Withdrawal,
            stage: funding::Stage::Unknown, amount: "2".parse().checked()?, fee: None, receive: None,
            wallet_id: Some(OP.into()), unsigned_expires: None,
        }).map_err(|e| e.kind)?;
        drop(service);
        let mut reopened = Service::new(&places, &secrets);
        reopened.signed_in = true;
        assert!(reopened.close_withdrawal_wait().is_some_and(|wait| wait > 800));
        reopened.close_at = Some(Instant::now());
        reopened.funding_close(&mut told("not_confirmed"), &json!({"confirmed":true})).map_err(|e| e.kind)?;
        drop(reopened);
        let last = Service::new(&places, &secrets);
        assert!(!last.damaged && last.close_at.is_none());
        assert!(last.saved.movement.as_ref().checked()?.closed_by_owner());
        Ok(())
    }

    #[test]
    fn a_filled_order_without_an_answer_can_be_closed_by_the_owner() -> TestResult {
        let sure = json!({"confirmed":true});
        let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        let now = now();
        let order = pending(&mut service, None, now.saturating_sub(1000))?;
        service.signed_in = true;
        let trades = TradePage { complete: false, from: 0, through: 0, trades: vec![
            fly_paycore_exchange_pipe::Fill { id: 7, market: order.market.clone(), side: order.side,
                price: order.price, qty: order.qty, time: now.saturating_sub(990) }] };
        let same = fly_paycore_exchange_pipe::CancelCandidate { id: 9, market: order.market.clone(), side: order.side,
            price: order.price, original_qty: order.qty, qty_remaining: order.qty };
        // the page of the real exchange may say neither its time nor that it is whole
        let page = |orders| OrderPage { complete: false, checked_at: 0, orders };
        assert!(service.order_close(&sure).is_err(), "never without a check");
        // lists asked for too soon after the submission
        service.recovery_asked_at = now.saturating_sub(700);
        service.recovery_orders = Some(page(vec![]));
        service.recover_order(&trades);
        assert!(service.order_check.is_none() && service.order_close(&sure).is_err());
        // an open order with the same terms may be this one
        service.recovery_asked_at = now;
        service.recovery_orders = Some(page(vec![same]));
        service.recover_order(&trades);
        assert_eq!(service.order_check, Some(OrderCheck::Listed));
        assert!(service.order_close(&sure).is_err());
        service.recovery_orders = Some(page(vec![]));
        service.recover_order(&trades);
        assert!(service.saved.pending_order.is_some(), "the lists alone settle nothing");
        let view = service.status().get("order_close").cloned().checked()?;
        assert_eq!(view.get("check").and_then(Value::as_str), Some("clear"));
        assert_eq!(view.get("complete").and_then(Value::as_bool), Some(false));
        assert!(service.order_close(&json!({})).is_err(), "not without the owner's word");
        service.active_owner = Some("B".into());
        assert!(service.order_close(&sure).is_err(), "another account");
        service.active_owner = Some("A".into());
        service.order_close(&sure).map_err(|e| e.kind)?;
        assert!(service.saved.pending_order.is_none() && service.order_check.is_none());
        assert_eq!(placed_state(&service), Some("closed_unproved"));
        assert!(service.status().get("order_close").checked()?.is_null());
        assert!(service.transfer_section(false).is_ok());
        Ok(())
    }

    /// The exchange named the order and then never calls its list whole.
    #[test]
    fn an_order_with_a_number_is_closed_once_the_list_no_longer_has_it() -> TestResult {
        let sure = json!({"confirmed":true});
        let (_home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        let now = now();
        let order = pending(&mut service, Some("42"), now.saturating_sub(1000))?;
        service.signed_in = true;
        service.recovery_asked_at = now;
        let trades = TradePage { complete: false, from: 0, through: 0, trades: vec![] };
        let row = |id| fly_paycore_exchange_pipe::CancelCandidate { id, market: order.market.clone(), side: order.side,
            price: order.price, original_qty: order.qty, qty_remaining: order.qty };
        let page = |orders| OrderPage { complete: false, checked_at: 0, orders };
        // its number with other terms: it is there, but nothing is settled
        let mut odd = row(42);
        odd.original_qty = odd.original_qty.checked_add(odd.original_qty).checked()?;
        service.recovery_orders = Some(page(vec![odd]));
        service.recover_order(&trades);
        assert_eq!(service.order_check, Some(OrderCheck::Listed));
        assert!(service.order_close(&sure).is_err(), "it still waits at the exchange");
        // another order with the same terms is not this one
        service.recovery_orders = Some(page(vec![row(43)]));
        service.recover_order(&trades);
        assert!(service.saved.pending_order.is_some(), "the list alone settles nothing");
        assert!(service.order_close(&json!({})).is_err(), "not without the owner's word");
        service.order_close(&sure).map_err(|e| e.kind)?;
        assert!(service.saved.pending_order.is_none());
        // its number and its terms in the list are proof, whole list or not
        pending(&mut service, Some("42"), now.saturating_sub(1000))?;
        service.recovery_orders = Some(page(vec![row(42)]));
        service.recover_order(&trades);
        assert!(service.saved.pending_order.is_none());
        assert_eq!(placed_state(&service), Some("placed"));
        Ok(())
    }
}
