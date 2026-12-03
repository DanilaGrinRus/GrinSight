//! Host side of the isolated OrkoSwap process.
mod funding;

use crate::connection::Way;
use crate::module_file::ModuleFile;
use crate::profile::Secrets;
use crate::session::{HostBridge, Places};
use crate::{bad_params, fail, HostFail};
use fly_paycore_exchange_pipe::{
    order_id, Amount, Config, ErrorCode, LimitOrder, PipeExchange, Request, Response, Secret,
    Side, Starting, WithdrawalOffer,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const DOMAIN: &[u8] = b"GrinSight OrkoSwap v1";
const START_RETRY: Duration = Duration::from_secs(10);
const MAX_STORE: usize = 256 * 1024;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    enabled: bool,
    token: Option<Secret>,
    #[serde(default)]
    movement: Option<funding::Movement>,
    #[serde(default)]
    history: BTreeMap<String, funding::Kind>,
    /// The owner let the exchange be reached without Tor while the wallet
    /// itself works without Tor. Asked separately from the wallet's choice.
    #[serde(default)]
    direct_allowed: bool,
}

impl Saved {
    fn with_token(&self, enabled: bool, token: Option<Secret>) -> Self {
        Self {
            enabled,
            token,
            movement: self.movement.clone(),
            history: self.history.clone(),
            direct_allowed: self.direct_allowed,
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
    Balances,
    Deposit,
    WithdrawStart,
    WithdrawFinish,
    WithdrawCancel,
    Order,
    Orders,
    OrderCancel,
    OwnTrades,
}

impl Work {
    const fn funding(self) -> bool {
        matches!(
            self,
            Self::Deposit | Self::WithdrawStart | Self::WithdrawFinish | Self::WithdrawCancel
        )
    }
}

struct ReviewOffer {
    offer: WithdrawalOffer,
    fee_limit: Amount,
}

#[derive(Serialize)]
struct FeeChange {
    expected: Amount,
    offered: Amount,
    cancelled: bool,
}

pub(super) struct Service {
    tor: crate::chain::TorSwitch,
    network: crate::profile::Network,
    program: Option<PathBuf>,
    file: Option<ModuleFile>,
    saved: Saved,
    damaged: bool,
    process: Process,
    active_route: Option<Path>,
    work: Option<Work>,
    restore_attempted: bool,
    signed_in: bool,
    snapshot: Option<Value>,
    market: Option<Value>,
    balances: Option<Value>,
    problem: Option<ErrorCode>,
    retry_after_secs: Option<u64>,
    server_retry_known: Option<bool>,
    deposit: Option<funding::Deposit>,
    offer: Option<ReviewOffer>,
    fee_change: Option<FeeChange>,
    /// The part of each asset no open order holds, as the exchange said last.
    available: Option<Value>,
    /// A limit order shown to the owner and not yet confirmed.
    order: Option<LimitOrder>,
    /// How the last confirmed order ended.
    placed: Option<Value>,
    orders: Option<Value>,
    own_trades: Option<Value>,
    reread_orders: bool,
    reread_balances: bool,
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

fn yes(params: &Value, key: &str) -> bool {
    params.get(key).and_then(Value::as_bool) == Some(true)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

impl Service {
    pub(super) fn new(places: &Places, secrets: &Secrets) -> Self {
        let file = ModuleFile::new(
            crate::session::exchange_dir(&places.profile, &secrets.instance),
            &secrets.root,
            DOMAIN,
            MAX_STORE,
        )
        .ok();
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
        Self {
            tor: places.tor.clone(),
            network: secrets.network,
            program: helper(),
            file,
            saved: saved.unwrap_or_default(),
            damaged,
            process: Process::Off,
            active_route: None,
            work: None,
            signed_in: false,
            restore_attempted: false,
            snapshot: None,
            market: None,
            balances: None,
            problem: None,
            retry_after_secs: None,
            server_retry_known: None,
            deposit: None,
            offer: None,
            fee_change: None,
            available: None,
            order: None,
            placed: None,
            orders: None,
            own_trades: None,
            reread_orders: false,
            reread_balances: false,
        }
    }

    fn save(&mut self, saved: Saved) -> Result<(), HostFail> {
        if self.damaged {
            return Err(error("exchange_storage"));
        }
        self.file
            .as_ref()
            .ok_or_else(|| error("exchange_storage"))?
            .save(&saved)
            .map_err(|_| error("exchange_storage"))?;
        self.saved = saved;
        Ok(())
    }

    pub(super) fn pause(&mut self) {
        self.process = Process::Off;
        self.active_route = None;
        self.work = None;
        self.restore_attempted = false;
        self.signed_in = false;
        self.snapshot = None;
        self.market = None;
        self.balances = None;
        self.deposit = None;
        self.offer = None;
        self.fee_change = None;
        self.forget_account();
    }

    /// What was read under a session is not shown under another one.
    fn forget_account(&mut self) {
        self.available = None;
        self.order = None;
        self.placed = None;
        self.orders = None;
        self.own_trades = None;
        self.reread_orders = false;
        self.reread_balances = false;
    }

    /// The exchange follows the wallet's own way to the network: through Tor
    /// when the wallet uses Tor; directly only when the wallet works without
    /// Tor and the owner allowed that for the exchange as well.
    fn route(&self) -> Option<Path> {
        if self.damaged || !self.saved.enabled || self.program.is_none() {
            return None;
        }
        let route = self.tor.route()?;
        if route.way.uses_tor() {
            Some(Path::Tor(route.bridges))
        } else if route.way == Way::Direct && self.saved.direct_allowed {
            Some(Path::Direct)
        } else {
            None
        }
    }

    fn direct_consent_missing(&self) -> bool {
        !self.saved.direct_allowed && self.tor.way() == Some(Way::Direct)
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
                Some(Err(_)) => self.process = Process::Failed(Instant::now()),
                None => {}
            },
            Process::Ready(pipe) if !pipe.alive() => {
                self.signed_in = false;
                self.balances = None;
                self.work = None;
                self.restore_attempted = false;
                self.process = Process::Failed(Instant::now());
            }
            Process::Off | Process::Failed(_) => {
                if matches!(self.process, Process::Failed(at) if at.elapsed() < START_RETRY) {
                    return;
                }
                let Ok(data_dir) = crate::private_dir(&file.directory().join("network")) else {
                    self.process = Process::Failed(Instant::now());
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
                    .unwrap_or_else(|_| Process::Failed(Instant::now()));
            }
            Process::Ready(_) => {}
        }
    }

    fn status(&self) -> Value {
        let ready = matches!(self.process, Process::Ready(_));
        let (phase, reason) = match (&self.process, self.saved.enabled) {
            (_, false) if self.damaged => ("unavailable", "exchange_storage"),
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
        let draft = self.order.as_ref().filter(|_| self.work.is_none());
        let order = draft.map(|order| {
            json!({"market":order.market,"side":order.side,"price":order.price,"qty":order.qty,
                   "total":order.total(),"needs":order.needs().map(|(asset, amount)| json!({"asset":asset,"amount":amount}))})
        });
        let amount_min = self.asset_amount("min_deposit");
        let deposit = self.deposit.filter(|_| self.work.is_none());
        let offer = self
            .offer
            .as_ref()
            .filter(|_| self.work.is_none())
            .map(|review| &review.offer);
        let free = self.funding_can_start();
        let operation = if let Some(deposit) = deposit {
            Some(
                json!({"kind":"deposit","stage":"review","amount":deposit.amount,"fee":funding::amount(deposit.fee),
                        "debit":funding::amount(deposit.debit)}),
            )
        } else if let Some(offer) = offer {
            Some(
                json!({"kind":"withdrawal","stage":"review","amount":offer.amount,"fee":offer.fee,
                        "receive":offer.receive,"expires_at":offer.expires_at}),
            )
        } else {
            self.saved.movement.as_ref().map(funding::Movement::public)
        };
        json!({
            "available":self.program.is_some() && !self.damaged,"enabled":self.saved.enabled,"phase":phase,
            "reason":reason,"route":path,"direct_allowed":self.saved.direct_allowed,
            "signed_in":self.signed_in,"busy":self.work.is_some(),"snapshot":self.snapshot,
            // the funds no order holds have a key of their own: the first key says whether
            // the module can be used at all, and a second one of that name would replace it
            "market":self.market,"balances":self.balances,"free":self.available,
            "order":order,"placed":self.placed,"orders":self.orders,"own_trades":self.own_trades,
            "problem":self.problem,
            "retry_after_secs":self.retry_after_secs,
            "server_retry_known":self.server_retry_known,
            "operation":operation, "minimum_deposit":amount_min,
            "withdraw_fee":offer.map(|offer| offer.fee),
            "withdraw_fee_change":self.fee_change,
            "actions": {"snapshot":ready,"market":ready,"login":ready && !self.signed_in,
                        "deposit":free && self.asset_open("deposit") && amount_min.is_some(),
                        "confirm_deposit":deposit.is_some(),"cancel_deposit":deposit.is_some(),
                        "withdraw":free && self.asset_open("withdrawal"),
                        "confirm_withdraw":offer.is_some_and(|offer| offer.expires_at > now()),
                        "cancel_withdraw":offer.is_some_and(|offer| offer.expires_at > now()),
                        "trade":self.trading_allowed(),
                        "order":self.trading_can_start() && self.order.is_none(),
                        "confirm_order":draft.is_some() && self.trading_can_start(),
                        "orders":ready && self.signed_in},
        })
    }

    /// Orders move the owner's funds at the exchange, so they follow the
    /// same rule as deposits: not from a test profile, one thing at a time.
    fn trading_can_start(&self) -> bool {
        self.trading_allowed() && self.work.is_none()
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
        if !self.trading_can_start() {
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
        self.order = Some(order);
        self.placed = None;
        Ok(self.status())
    }

    /// Sends the order the owner has just read, once.
    fn order_confirm(&mut self) -> Result<Value, HostFail> {
        self.connection();
        let order = self
            .order
            .take()
            .ok_or_else(|| error("exchange_review_required"))?;
        if !self.trading_can_start() {
            return Err(error("exchange_order_unavailable"));
        }
        self.placed = None;
        self.start(Work::Order, Request::PlaceOrder { order })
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

    fn start(&mut self, work: Work, request: Request) -> Result<Value, HostFail> {
        self.connection();
        let Process::Ready(pipe) = &mut self.process else {
            return Err(error("exchange_needs_tor"));
        };
        if self.work.is_some() {
            return Err(error("exchange_busy"));
        }
        pipe.begin(&request)
            .map_err(|_| error("exchange_transport"))?;
        self.work = Some(work);
        self.problem = None;
        self.retry_after_secs = None;
        self.server_retry_known = None;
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

    fn funding_can_start(&self) -> bool {
        self.signed_in
            && self.route().is_some()
            && matches!(self.process, Process::Ready(_))
            && self.network != crate::profile::Network::Test
            && self.work.is_none()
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
            if saved.history.len() >= 1000 && !saved.history.contains_key(id) {
                saved.history.pop_first();
            }
            saved.history.insert(id.clone(), movement.kind);
        }
        saved.movement = Some(movement);
        self.save(saved)
    }

    fn mark(&mut self, stage: funding::Stage) {
        if let Some(mut movement) = self.saved.movement.clone() {
            movement.stage = stage;
            if self.movement(movement).is_err() {
                self.problem = Some(ErrorCode::OutcomeUnknown);
            }
        }
    }

    fn deposit_prepare(
        &mut self,
        bridge: &mut HostBridge,
        params: &Value,
    ) -> Result<Value, HostFail> {
        self.connection();
        if !self.funding_can_start() || !self.asset_open("deposit") {
            return Err(error("exchange_deposit_unavailable"));
        }
        let entered: Amount = field(params, "amount")?
            .parse()
            .map_err(|_| bad_params("amount"))?;
        if self
            .asset_amount("min_deposit")
            .is_none_or(|minimum| entered < minimum)
        {
            return Err(error("exchange_deposit_minimum"));
        }
        self.deposit = Some(funding::quote(bridge, entered)?);
        Ok(self.status())
    }

    fn deposit_confirm(&mut self, bridge: &mut HostBridge) -> Result<Value, HostFail> {
        self.connection();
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
        let (op, slatepack) = funding::prepare(bridge, quote)?;
        let movement = funding::Movement {
            kind: funding::Kind::Deposit,
            stage: funding::Stage::Starting,
            amount: quote.amount,
            fee: funding::amount(quote.fee),
            receive: None,
            wallet_id: Some(op.clone()),
        };
        if let Err(error) = self.movement(movement) {
            let _ = crate::board::through_bridge(bridge, "paycore.send.cancel", json!({"op":op}));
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
            self.mark(funding::Stage::Unknown);
        }
        result
    }

    fn withdraw_prepare(&mut self, amount: Amount, totp: Secret) -> Result<Value, HostFail> {
        self.connection();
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
        self.movement(funding::Movement {
            kind: funding::Kind::Withdrawal,
            stage: funding::Stage::Starting,
            amount,
            fee: None,
            receive: None,
            wallet_id: None,
        })?;
        self.fee_change = None;
        let result = self.start(Work::WithdrawStart, Request::WithdrawStart { amount, totp });
        if result.is_err() {
            self.mark(funding::Stage::Unknown);
        }
        result
    }

    fn check_withdraw_offer(&mut self, bridge: &mut HostBridge, review: ReviewOffer) {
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

    fn finish_offer(&mut self, bridge: &mut HostBridge, cancel: bool) -> Result<Value, HostFail> {
        self.connection();
        if self.work.is_some() || !self.signed_in || !matches!(self.process, Process::Ready(_)) {
            return Err(error("exchange_withdraw_unavailable"));
        }
        let ReviewOffer { offer, fee_limit } = self
            .offer
            .take()
            .ok_or_else(|| error("exchange_review_required"))?;
        if offer.expires_at <= now() {
            self.mark(funding::Stage::Unknown);
            return Err(error("exchange_offer_expired"));
        }
        let mut work = Work::WithdrawCancel;
        let request = if cancel {
            Request::WithdrawCancel {
                finish_key: offer.finish_key,
            }
        } else {
            let supplied = self.saved.movement.as_ref().is_some_and(|movement| {
                funding::check_offer(bridge, &offer, movement.amount, fee_limit, now()).is_ok()
            });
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
                _ => Request::WithdrawCancel {
                    finish_key: offer.finish_key,
                },
            }
        };
        let result = self.start(work, request);
        if result.is_err() {
            self.mark(funding::Stage::Unknown);
        }
        result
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
            return self.start(
                Work::Login(remember),
                Request::Login {
                    username,
                    password,
                    totp,
                    remember,
                },
            );
        }
        if method == "withdraw_prepare" {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Withdraw {
                #[serde(default)]
                asset: String,
                amount: Amount,
                totp: Secret,
                #[serde(default, rename = "address")]
                _address: String,
                #[serde(default, rename = "address_confirmed")]
                _address_confirmed: bool,
            }
            let Withdraw {
                asset,
                amount,
                totp,
                ..
            } = serde_json::from_str(wire).map_err(|_| bad_params("withdrawal"))?;
            if asset != "GRIN" {
                return Err(error("exchange_network_unconfirmed"));
            }
            return self.withdraw_prepare(amount, totp);
        }
        let params: Value = serde_json::from_str(wire).map_err(|_| bad_params("params"))?;
        match method {
            "status" => {
                self.poll(bridge);
                Ok(self.status())
            }
            "configure" => {
                let enabled = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| bad_params("enabled"))?;
                if enabled {
                    if !yes(&params, "confirmed") {
                        return Err(error("exchange_notice_required"));
                    }
                    let token = self
                        .saved
                        .token
                        .as_ref()
                        .map(|token| Secret::new(token.expose().into()));
                    let mut saved = self.saved.with_token(true, token);
                    if let Some(direct) = params.get("direct_allowed").and_then(Value::as_bool) {
                        saved.direct_allowed = direct;
                    }
                    self.save(saved)?;
                } else {
                    self.pause();
                    let mut saved = self.saved.with_token(false, None);
                    saved.direct_allowed = false;
                    self.save(saved)?;
                }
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
            "order_confirm" => self.order_confirm(),
            "order_discard" => {
                self.order = None;
                Ok(self.status())
            }
            "order_cancel" => self.order_cancel(&params),
            "orders" if self.signed_in => self.start(Work::Orders, Request::Orders),
            "own_trades" if self.signed_in => self.start(Work::OwnTrades, Request::MyTrades),
            "logout" | "forget" => {
                self.pause();
                self.save(self.saved.with_token(self.saved.enabled, None))?;
                Ok(self.status())
            }
            "balances" if self.signed_in => self.start(Work::Balances, Request::Balances),
            "deposit_prepare" => self.deposit_prepare(bridge, &params),
            "deposit_confirm" => self.deposit_confirm(bridge),
            "deposit_cancel" => {
                self.deposit = None;
                Ok(self.status())
            }
            "withdraw_confirm" | "withdraw_cancel" => {
                self.finish_offer(bridge, method == "withdraw_cancel")
            }
            _ => Err(fail(-32601, "method_not_found", "")),
        }
    }

    pub(super) fn poll(&mut self, bridge: &mut HostBridge) {
        self.connection();
        if self
            .offer
            .as_ref()
            .is_some_and(|review| review.offer.expires_at <= now())
        {
            self.offer = None;
            self.mark(funding::Stage::Unknown);
        }
        let response = match (&mut self.process, &self.work) {
            (Process::Ready(pipe), Some(_)) => pipe.poll(),
            _ => None,
        };
        if let Some(response) = response {
            let work = self.work.take();
            match (work, response) {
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
                (Some(Work::Order), Ok(Response::OrderPlaced { placed })) => {
                    self.placed = Some(json!({"state":"placed","id":placed.id,
                        "filled":placed.filled,"resting":placed.resting}));
                    self.reread_orders = true;
                    self.reread_balances = true;
                }
                (Some(Work::Orders), Ok(Response::Orders { orders, checked_at })) => {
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
                        if self
                            .save(
                                self.saved
                                    .with_token(enabled, if remember { token } else { None }),
                            )
                            .is_err()
                        {
                            self.pause();
                            self.problem = Some(ErrorCode::Unavailable);
                            return;
                        }
                        let _ = self.start(Work::Balances, Request::Balances);
                    }
                }
                (Some(Work::Restore), Ok(Response::Session { active, .. })) => {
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
                        ..
                    }),
                ) => {
                    let verified = self.saved.movement.as_ref().is_some_and(|movement| {
                        status != "failed"
                            && movement.fee == Some(fee)
                            && movement.receive == Some(receive)
                    });
                    self.mark(if verified {
                        funding::Stage::Submitted
                    } else {
                        funding::Stage::Unknown
                    });
                }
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
                    self.retry_after_secs = retry_after_secs;
                    self.server_retry_known = server_retry_known;
                    if matches!(work, Some(Work::Order)) {
                        // Only a lost answer leaves the order in doubt; the
                        // lists are read again either way.
                        let state = match code {
                            ErrorCode::OutcomeUnknown => "unknown",
                            ErrorCode::Rejected => "rejected",
                            _ => "failed",
                        };
                        self.placed = Some(json!({"state":state}));
                    }
                    if matches!(work, Some(Work::Order | Work::OrderCancel)) {
                        self.reread_orders = true;
                        self.reread_balances = true;
                    }
                    if code == ErrorCode::SessionExpired {
                        self.signed_in = false;
                        self.balances = None;
                        self.forget_account();
                        let _ = self.save(self.saved.with_token(self.saved.enabled, None));
                    }
                    if matches!(work, Some(Work::WithdrawStart))
                        && matches!(
                            code,
                            ErrorCode::Invalid
                                | ErrorCode::SessionExpired
                                | ErrorCode::RateLimited
                                | ErrorCode::ResponseInvalid
                        )
                    {
                        self.mark(funding::Stage::Cancelled);
                    } else if work.is_some_and(Work::funding) {
                        self.mark(funding::Stage::Unknown);
                    }
                }
                (_, Err(code)) => {
                    self.problem = Some(code);
                    self.signed_in = false;
                    self.balances = None;
                    self.forget_account();
                    if matches!(work, Some(Work::Order)) {
                        self.placed = Some(json!({"state":"unknown"}));
                    }
                    self.restore_attempted = false;
                    self.process = Process::Failed(Instant::now());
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
        // After an order or its cancellation the exchange is asked again
        // what stands in the book and what is free: one request at a time.
        if self.work.is_none() && self.signed_in && matches!(self.process, Process::Ready(_)) {
            let problem = self.problem;
            let retry = (self.retry_after_secs, self.server_retry_known);
            let started = if self.reread_orders {
                self.reread_orders = false;
                self.start(Work::Orders, Request::Orders).is_ok()
            } else if self.reread_balances {
                self.reread_balances = false;
                self.start(Work::Balances, Request::Balances).is_ok()
            } else {
                false
            };
            if started {
                // a follow-up read does not hide what the owner has not seen yet
                self.problem = problem;
                (self.retry_after_secs, self.server_retry_known) = retry;
            }
        }
        if !self.restore_attempted
            && self.work.is_none()
            && matches!(self.process, Process::Ready(_))
        {
            self.restore_attempted = true;
            if let Some(token) = &self.saved.token {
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
    /// The window reads "available" as whether the exchange can be used at
    /// all. The funds no order holds once went out under the same key and
    /// replaced it: the exchange vanished from every window.
    #[test]
    fn the_status_has_one_key_for_whether_the_exchange_can_be_used() {
        let source = include_str!("exchange.rs");
        let status = source.split("fn status(&self) -> Value {").nth(1).and_then(|rest| rest.split("\n    }\n").next()).unwrap_or_default();
        assert_eq!(status.matches("\"available\":").count(), 1, "{status}");
        assert!(status.contains("\"available\":self.program.is_some() && !self.damaged"));
        assert!(status.contains("\"free\":self.available"));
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
