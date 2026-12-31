//! Protocol between the wallet and its isolated OrkoSwap helper.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

mod amount;
mod deposit;
mod orders;
mod trading;

pub use amount::Amount;
pub use deposit::{deposit_target, valid_deposit_address};
pub use orders::{
    reconcile_submitted_order, CancelCandidate, Fill, OrderPage, OrderStatus, Recovery, Side, TradePage,
};

pub use trading::{order_id, order_places, LimitOrder, OpenOrder, OwnTrade, Placed};

use fly_paycore_pipe_link::{self as wire, Exchange, Link};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use zeroize::{Zeroize, Zeroizing};

const VERSION: u8 = 4;

/// A helper of an earlier version does not know every request of this one:
/// the wallet refuses it at the start instead of finding out in the middle.
#[test]
fn a_helper_of_another_version_is_refused_at_the_start() {
    let greeted = |version: u8| {
        let mut ready = Vec::new();
        assert!(wire::write_ready(&mut ready, version, MAX_FRAME).is_ok());
        let started = Link::connect_begin(io::Cursor::new(ready), io::sink(), &mut [0u8; 4], VERSION, Duration::from_secs(5), MAX_FRAME);
        started.and_then(wire::Starting::wait).is_ok()
    };
    assert!(greeted(VERSION));
    for other in [2, VERSION - 1, VERSION + 1] {
        assert!(!greeted(other), "{other}");
    }
}
const REQUEST: u8 = 0x20;
const RESPONSE: u8 = 0xa0;
const MAX_FRAME: usize = 256 * 1024;
const REQUEST_BUDGET: Duration = Duration::from_secs(120);

/// Built-in Tor destination. No request type accepts a destination.
pub const ONION: &str = "orkoowht3omiom3pvfmsehmiqml5z6nmpo5htj66eozc7lpoomtzfhad.onion";

/// Secret field that erases its own bytes when dropped.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Start-up is through Tor unless `direct` is set; an empty bridge list is
/// still Tor. The host sets `direct` only when the wallet itself works
/// without Tor and the owner allowed the exchange to do the same.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub data_dir: PathBuf,
    pub tor_bridges: String,
    pub start_timeout_secs: u16,
    #[serde(default)]
    pub direct: bool,
}

/// The exchange's public name, used only for the direct route.
pub const DIRECT_HOST: &str = "orkoswap.io";

/// Per-attempt deadline of a withdrawal offer is independently verified by the host.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WithdrawalOffer {
    pub slate_id: String,
    pub amount: Amount,
    pub fee: Amount,
    pub receive: Amount,
    pub expires_at: u64,
    pub slatepack: Secret,
    pub finish_key: Secret,
}

impl WithdrawalOffer {
    /// Must be followed by the wallet's normal Slatepack validation before receipt.
    pub fn matches(&self, amount: Amount, fee_limit: Amount, now: u64) -> bool {
        self.fee <= fee_limit && self.terms_match(amount, now)
    }

    /// Check whether an offer is internally consistent before contact with the wallet.
    pub fn terms_match(&self, amount: Amount, now: u64) -> bool {
        amount.is_positive()
            && self.amount == amount
            && self.fee < self.amount
            && self.amount.checked_sub(self.fee) == Some(self.receive)
            && self.expires_at > now
            && self.expires_at <= now.saturating_add(600)
    }
}

/// Complete requests allowed over the private pipe. No free-form URL or body.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    PublicSnapshot {
        foreground: bool,
    },
    Market {
        market: String,
        foreground: bool,
    },
    Login {
        username: Secret,
        password: Secret,
        totp: Secret,
        remember: bool,
    },
    RestoreSession {
        token: Secret,
    },
    Logout,
    Balances,
    /// Account-specific read only. GRIN continues to use the Slatepack flow.
    DepositAddress {
        asset: String,
        network: String,
    },
    Deposit {
        amount: Amount,
        slatepack: Secret,
    },
    WithdrawStart {
        amount: Amount,
        totp: Secret,
    },
    WithdrawFinish {
        finish_key: Secret,
        slatepack: Secret,
    },
    WithdrawCancel {
        finish_key: Secret,
    },
    /// What a withdrawal to an address over Tor would cost, and the account's
    /// withdrawals so far. Read only.
    TorWithdrawalQuote {
        amount: Amount,
    },
    /// GRIN to an address, paid by the exchange over Tor. Sent once, never
    /// repeated; `receive` is what the owner read, and the exchange refuses
    /// any other figure.
    TorWithdrawal {
        amount: Amount,
        receive: Amount,
        address: String,
        totp: Secret,
    },
    /// The account's latest GRIN withdrawals.
    Withdrawals,
    OpenOrders {
        market: String,
    },
    OwnTrades {
        market: String,
    },
    /// A limit order the owner confirmed. Sent once, never repeated.
    PlaceOrder {
        order: LimitOrder,
    },
    /// The owner's orders that are still in the book.
    Orders,
    CancelOpenOrder {
        id: String,
    },
    /// The owner's latest trades.
    MyTrades,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Open,
    Closed,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reserves {
    Covered,
    NotCovered,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub deposit: Availability,
    pub withdrawal: Availability,
    pub reserves: Reserves,
    pub min_deposit: Option<Amount>,
    pub min_withdrawal: Option<Amount>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Market {
    pub name: String,
    pub base: String,
    pub quote: String,
    pub best_bid: Option<Amount>,
    pub best_ask: Option<Amount>,
    pub last_price: Option<Amount>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Level {
    pub price: Amount,
    pub qty: Amount,
}

/// One public trade of a market, as the exchange lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicTrade {
    pub time: u64,
    pub side: Side,
    pub price: Amount,
    pub qty: Amount,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriceStatus {
    Recent,
    NoRecentTrades,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Invalid,
    Unavailable,
    Unsupported,
    RateLimited,
    SessionExpired,
    ResponseInvalid,
    OutcomeUnknown,
    Busy,
    /// The exchange plainly refused: an order, its cancellation, a deposit
    /// or the start of a withdrawal. Never said of a withdrawal's finish.
    Rejected,
}

/// One GRIN withdrawal as the exchange lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WithdrawalRow {
    pub id: u64,
    pub amount: Amount,
    /// Empty when the exchange shows no whole `grin1` address.
    pub address: String,
    /// Made with a Slatepack, not to an address.
    pub by_hand: bool,
    pub status: WithdrawalStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WithdrawalStatus {
    Requested,
    Sending,
    Sent,
    /// Not sent; the amount is back at the exchange.
    Failed,
    NeedsReview,
    /// A word this version does not know.
    Other,
}

/// Replies never include peer-provided errors. Tokens travel only to the host.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    PublicSnapshot {
        markets: Vec<Market>,
        assets: BTreeMap<String, Asset>,
        checked_at: u64,
        zero_fee_trading: bool,
    },
    Market {
        market: String,
        checked_at: u64,
        traded_at: Option<u64>,
        status: PriceStatus,
        price: Option<Amount>,
        bids: Vec<Level>,
        asks: Vec<Level>,
        /// The newest public trades, newest first.
        #[serde(default)]
        trades: Vec<PublicTrade>,
    },
    Session {
        active: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        token: Option<Secret>,
    },
    Balances {
        assets: BTreeMap<String, Amount>,
        /// The part of each asset that no open order holds.
        #[serde(default)]
        available: BTreeMap<String, Amount>,
    },
    DepositAddress {
        asset: String,
        network: String,
        address: String,
        minimum: Amount,
    },
    OrderPlaced {
        placed: Placed,
    },
    /// The POST named this exact order, but supplied insufficient evidence of its fills.
    OrderReference { id: String, order: LimitOrder },
    /// Only a local cooldown before invoking the API, never an HTTP response.
    OrderDeferred { retry_after_secs: u64, server_retry_known: bool },
    Orders {
        orders: Vec<OpenOrder>,
        checked_at: u64,
    },
    MyTrades {
        trades: Vec<OwnTrade>,
    },
    DepositAnswer {
        amount: Amount,
        slatepack: Secret,
    },
    /// The helper stopped during the read-only checks, before withdraw/start,
    /// or before the only POST of withdraw/finish, or could not connect for
    /// that POST: nothing was written.
    WithdrawalNotStarted { code: ErrorCode },
    Withdrawal {
        offer: WithdrawalOffer,
        fee_limit: Amount,
    },
    WithdrawalFeeChanged {
        expected: Amount,
        offered: Amount,
        cancelled: bool,
    },
    WithdrawalSubmitted {
        withdrawal_id: u64,
        status: String,
        fee: Amount,
        receive: Amount,
    },
    TorWithdrawalQuote {
        amount: Amount,
        fee: Amount,
        receive: Amount,
        /// The highest number of a withdrawal of this account, of any asset.
        last_id: u64,
    },
    /// Newest first; `last_id` as in the quote.
    Withdrawals {
        rows: Vec<WithdrawalRow>,
        last_id: u64,
    },
    OpenOrders {
        page: OrderPage,
    },
    OwnTrades {
        page: TradePage,
    },
    Acknowledged,
    Error {
        code: ErrorCode,
        #[serde(skip_serializing_if = "Option::is_none")]
        retry_after_secs: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_retry_known: Option<bool>,
    },
}

impl Response {
    pub fn error(code: ErrorCode) -> Self {
        Self::Error {
            code,
            retry_after_secs: None,
            server_retry_known: None,
        }
    }

    pub fn rate_limited(seconds: u64, server_retry_known: bool) -> Self {
        Self::Error {
            code: ErrorCode::RateLimited,
            retry_after_secs: Some(seconds),
            server_retry_known: Some(server_retry_known),
        }
    }
}

/// Private pipe to the helper. Holding this handle keeps its process alive.
pub struct PipeExchange {
    link: Link,
}

/// Non-blocking helper start. Drop to cancel start-up.
pub struct Starting(wire::Starting);

impl Starting {
    pub fn poll(&mut self) -> Option<Result<PipeExchange, String>> {
        self.0
            .poll()
            .map(|result| result.map(|link| PipeExchange { link }))
    }
}

impl PipeExchange {
    pub fn spawn_begin(program: &Path, config: &Config) -> Result<Starting, String> {
        validate_config(config).map_err(|_| "invalid exchange configuration")?;
        let mut hello = encoded(config).map_err(|_| "invalid exchange configuration")?;
        let timeout = Duration::from_secs(u64::from(config.start_timeout_secs).saturating_add(4));
        Link::spawn_begin(program, &mut hello, VERSION, timeout, MAX_FRAME).map(Starting)
    }

    pub fn alive(&self) -> bool {
        self.link.alive()
    }

    pub fn begin(&mut self, request: &Request) -> Result<(), ErrorCode> {
        let body = encoded(request).map_err(|_| ErrorCode::Invalid)?;
        if self.link.begin_exchange(REQUEST, &body, REQUEST_BUDGET) {
            Ok(())
        } else if self.link.alive() {
            Err(ErrorCode::Busy)
        } else {
            Err(ErrorCode::Unavailable)
        }
    }

    /// No wait on the host's worker. A failed request may have reached the exchange.
    pub fn poll(&mut self) -> Option<Result<Response, ErrorCode>> {
        match self.link.wait_exchange(Duration::ZERO) {
            Exchange::Pending => None,
            Exchange::Complete(Some((RESPONSE, raw))) => {
                let body = Zeroizing::new(raw);
                let reply = serde_json::from_slice(&body).map_err(|_| ErrorCode::ResponseInvalid);
                if reply.is_err() {
                    self.link.hang_up();
                }
                Some(reply)
            }
            Exchange::Complete(Some((_, raw))) => {
                drop(Zeroizing::new(raw));
                self.link.hang_up();
                Some(Err(ErrorCode::ResponseInvalid))
            }
            Exchange::Complete(None) => Some(Err(ErrorCode::OutcomeUnknown)),
        }
    }
}

fn validate_config(config: &Config) -> io::Result<()> {
    if config.data_dir.is_absolute()
        && config.tor_bridges.len() <= 32768
        && (1..=180).contains(&config.start_timeout_secs)
    {
        Ok(())
    } else {
        Err(invalid())
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid exchange frame")
}

fn encoded<T: Serialize>(value: &T) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut body = Zeroizing::new(Vec::new());
    serde_json::to_writer(&mut *body, value).map_err(|_| invalid())?;
    if body.len() >= MAX_FRAME {
        return Err(invalid());
    }
    Ok(body)
}

/// Helper end of the same bounded link. EOF drops the transport.
pub fn serve<S>(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    start: impl FnOnce(Config) -> Result<S, &'static str>,
    mut handle: impl FnMut(&mut S, Request) -> Response,
) -> io::Result<()> {
    let hello = Zeroizing::new(wire::read_hello(reader, MAX_FRAME)?);
    let config = serde_json::from_slice(&hello).map_err(|_| invalid())?;
    drop(hello);
    validate_config(&config)?;
    let mut transport = match start(config) {
        Ok(value) => value,
        Err(reason) => return wire::write_failed(writer, reason, MAX_FRAME),
    };
    wire::write_ready(writer, VERSION, MAX_FRAME)?;
    while let Some((tag, raw)) = wire::read_frame(reader, MAX_FRAME)? {
        let raw = Zeroizing::new(raw);
        if tag != REQUEST {
            return Err(invalid());
        }
        let request = serde_json::from_slice(&raw).map_err(|_| invalid())?;
        drop(raw);
        let response = handle(&mut transport, request);
        wire::write_frame(writer, RESPONSE, &encoded(&response)?, MAX_FRAME)?;
    }
    Ok(())
}

/// Restricts path identifiers to a single expected ASCII segment.
pub fn simple_id(value: &str) -> bool {
    (1..=40).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
