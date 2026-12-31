//! Isolated OrkoSwap transport: on GrinSight's dedicated Tor client, or
//! straight to the exchange's public name when the host says the owner
//! allowed that.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

mod http;
mod model;

#[cfg(feature = "native-tor")]
pub use http::{DirectApi, TorApi};
pub use http::{
    account_request, account_request_to, request, request_to, AccountCall, Api, Endpoint, Failure,
    Reply,
};

use fly_paycore_exchange_pipe::{
    order_id, simple_id, Amount, ErrorCode, LimitOrder, Request, Response, Secret, WithdrawalOffer, WithdrawalRow,
};
use std::time::{Duration, SystemTime};
use tokio::time::Instant;

const MIN_INTERVAL: Duration = Duration::from_secs(2);
const PUBLIC_FOREGROUND: Duration = Duration::from_secs(5);
const PUBLIC_BACKGROUND: Duration = Duration::from_secs(10);
const LONGEST_PAUSE_SECS: u64 = 3600;

pub struct Client<A> {
    api: A,
    rate: Rate,
    next_snapshot: Option<Instant>,
    next_market: Option<Instant>,
    session: Option<Secret>,
    offer: Option<ActiveOffer>,
    wait_to_withdraw_until: Option<Instant>,
}

struct ActiveOffer {
    finish_key: Secret,
    slate_id: String,
    amount: Amount,
    fee: Amount,
    receive: Amount,
    expires_at: u64,
    deadline: Instant,
}

impl ActiveOffer {
    fn new(offer: &WithdrawalOffer, began: Instant, started_at: u64) -> Result<Self, Failure> {
        let deadline = began
            .checked_add(Duration::from_secs(
                offer.expires_at.saturating_sub(started_at),
            ))
            .ok_or(Failure::InvalidResponse)?;
        Ok(Self {
            finish_key: Secret::new(offer.finish_key.expose().to_owned()),
            slate_id: offer.slate_id.clone(),
            amount: offer.amount,
            fee: offer.fee,
            receive: offer.receive,
            expires_at: offer.expires_at,
            deadline,
        })
    }

    fn valid(&self, key: &Secret, now: u64) -> bool {
        self.finish_key.expose() == key.expose()
            && now < self.expires_at
            && Instant::now() < self.deadline
    }
}

struct Rate {
    next: Instant,
    cooldown: Option<(Option<Instant>, bool)>,
}

fn left(until: Instant) -> u64 {
    let remaining = until.saturating_duration_since(Instant::now());
    remaining
        .as_secs()
        .saturating_add(u64::from(remaining.subsec_nanos() != 0))
}

fn now_unix() -> Result<u64, Failure> {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|span| span.as_secs())
        .map_err(|_| Failure::Unavailable)
}

impl Rate {
    async fn wait(&mut self) -> Result<(), Failure> {
        if let Some((until, known)) = self.cooldown {
            if until.is_none_or(|until| left(until) > 0) {
                return Err(Failure::RateLimited(
                    known.then_some(until.map_or(u64::MAX, left)),
                ));
            }
            self.cooldown = None;
        }
        tokio::time::sleep_until(self.next).await;
        let now = Instant::now();
        self.next = now.checked_add(MIN_INTERVAL).ok_or(Failure::Unavailable)?;
        Ok(())
    }

    fn note(&mut self, result: Result<Reply, Failure>) -> Result<Reply, Failure> {
        if let Err(Failure::RateLimited(server)) = result {
            let now = Instant::now();
            // The exchange may ask again after an hour, but not lock itself away for ever.
            let secs = server.unwrap_or(PUBLIC_BACKGROUND.as_secs()).min(LONGEST_PAUSE_SECS);
            let until = now.checked_add(Duration::from_secs(secs).max(MIN_INTERVAL));
            self.cooldown = Some((until, server.is_some()));
        }
        result
    }
}

async fn account<A: Api>(
    api: &mut A,
    rate: &mut Rate,
    call: AccountCall<'_>,
) -> Result<Reply, Failure> {
    rate.wait().await?;
    rate.note(api.account(call).await)
}

fn credentials(username: &Secret, password: &Secret, totp: &Secret) -> bool {
    let username = username.expose();
    let password = password.expose();
    let totp = totp.expose();
    // Б6: the 2FA code is mandatory; recovery codes are used on the site.
    let valid_code = valid_totp(totp);
    (3..=32).contains(&username.len())
        && simple_id(username)
        && (1..=512).contains(&password.len())
        && valid_code
}

fn valid_totp(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit())
}

/// After a write a lost or unreadable answer leaves its outcome unknown.
/// `NotSent` stays itself: there was no connection to write to.
fn write_result<T>(result: Result<T, Failure>) -> Result<T, Failure> {
    result.map_err(|failure| match failure {
        Failure::Unavailable | Failure::InvalidResponse => Failure::OutcomeUnknown,
        other => other,
    })
}

impl<A: Api> Client<A> {
    pub fn new(api: A) -> Self {
        Self {
            api,
            rate: Rate {
                next: Instant::now(),
                cooldown: None,
            },
            next_snapshot: None,
            next_market: None,
            session: None,
            offer: None,
            wait_to_withdraw_until: None,
        }
    }

    async fn fetch(&mut self, endpoint: Endpoint) -> Result<Reply, Failure> {
        self.rate.wait().await?;
        self.rate.note(self.api.fetch(endpoint).await)
    }

    pub async fn handle(&mut self, request: Request) -> Response {
        let result = match request {
            Request::PublicSnapshot { foreground } => {
                if let Some(seconds) = poll_slot(&mut self.next_snapshot, foreground) {
                    return Response::rate_limited(seconds, false);
                }
                self.snapshot().await
            }
            Request::Market { market, foreground } => {
                if !simple_id(&market) {
                    return Response::error(ErrorCode::Invalid);
                }
                if let Some(seconds) = poll_slot(&mut self.next_market, foreground) {
                    return Response::rate_limited(seconds, false);
                }
                self.market(market).await
            }
            Request::Login {
                username,
                password,
                totp,
                remember,
            } => self.login(&username, &password, &totp, remember).await,
            Request::RestoreSession { token } => self.restore(token).await,
            Request::Logout => self.logout().await,
            Request::Balances => self.balances().await,
            Request::DepositAddress { asset, network } => self.deposit_address(asset, network).await,
            Request::Deposit { amount, slatepack } => self.deposit(amount, &slatepack).await,
            Request::WithdrawStart { amount, totp } => self.withdraw_start(amount, &totp).await,
            Request::WithdrawFinish {
                finish_key,
                slatepack,
            } => self.withdraw_finish(&finish_key, &slatepack).await,
            Request::WithdrawCancel { finish_key } => self.withdraw_cancel(&finish_key).await,
            Request::TorWithdrawalQuote { amount } => self.tor_quote(amount).await,
            Request::TorWithdrawal { amount, receive, address, totp } =>
                self.tor_withdrawal(amount, receive, &address, &totp).await,
            Request::Withdrawals => self.withdrawals().await
                .map(|(rows, last_id)| Response::Withdrawals { rows, last_id }),
            Request::PlaceOrder { order } => self.place_order(&order).await,
            Request::Orders => self.open_orders().await,
            Request::OpenOrders { market } if simple_id(&market) => {
                let token = self.session.as_ref();
                match token {
                    Some(token) => account(&mut self.api, &mut self.rate, AccountCall::Orders { token }).await
                        .and_then(|reply| model::recovery_orders(&reply, &market)).map(|page| Response::OpenOrders { page }),
                    None => Err(Failure::SessionExpired),
                }
            }
            Request::OwnTrades { market } if simple_id(&market) => {
                let token = self.session.as_ref();
                match token {
                    Some(token) => account(&mut self.api, &mut self.rate, AccountCall::MyTrades { token }).await
                        .and_then(|reply| model::recovery_trades(&reply, &market)).map(|page| Response::OwnTrades { page }),
                    None => Err(Failure::SessionExpired),
                }
            }
            Request::CancelOpenOrder { id } => self.cancel_order(&id).await,
            Request::MyTrades => self.my_trades().await,
            // Wallet signing and the durable order journal have their own
            // gates in the host. Only enabled workflows are dispatched here.
            _ => return Response::error(ErrorCode::Unsupported),
        };
        match result {
            Ok(response) => response,
            Err(Failure::Unavailable | Failure::NotSent) => Response::error(ErrorCode::Unavailable),
            Err(Failure::InvalidResponse) => Response::error(ErrorCode::ResponseInvalid),
            Err(Failure::InvalidCredentials) => Response::error(ErrorCode::Invalid),
            Err(Failure::SessionExpired) => {
                self.session = None;
                self.offer = None;
                Response::error(ErrorCode::SessionExpired)
            }
            Err(Failure::Unsupported) => Response::error(ErrorCode::Unsupported),
            Err(Failure::OutcomeUnknown) => Response::error(ErrorCode::OutcomeUnknown),
            Err(Failure::Rejected) => Response::error(ErrorCode::Rejected),
            Err(Failure::RateLimited(secs)) => {
                let next = self
                    .rate
                    .cooldown
                    .and_then(|(until, _)| until)
                    .map_or(u64::MAX, left);
                Response::rate_limited(next, secs.is_some())
            }
        }
    }

    async fn login(
        &mut self,
        username: &Secret,
        password: &Secret,
        totp: &Secret,
        remember: bool,
    ) -> Result<Response, Failure> {
        if !credentials(username, password, totp) {
            return Err(Failure::InvalidCredentials);
        }
        if self.session.is_some() {
            return Err(Failure::InvalidCredentials);
        }
        let reply = account(
            &mut self.api,
            &mut self.rate,
            AccountCall::Login {
                username,
                password,
                totp,
            },
        )
        .await?;
        let token = model::token(&reply)?;
        let saved = remember.then(|| Secret::new(token.expose().to_owned()));
        self.session = Some(token);
        Ok(Response::Session {
            active: true,
            token: saved,
        })
    }

    async fn restore(&mut self, token: Secret) -> Result<Response, Failure> {
        if self.session.is_some() || !http::valid_token(&token) {
            return Err(Failure::InvalidCredentials);
        }
        let reply = account(
            &mut self.api,
            &mut self.rate,
            AccountCall::Balances { token: &token },
        )
        .await?;
        model::balances(&reply)?;
        self.session = Some(token);
        Ok(Response::Session {
            active: true,
            token: None,
        })
    }

    async fn balances(&mut self) -> Result<Response, Failure> {
        let token = self.session.as_ref().ok_or(Failure::SessionExpired)?;
        let reply = account(
            &mut self.api,
            &mut self.rate,
            AccountCall::Balances { token },
        )
        .await?;
        let funds = model::funds(&reply)?;
        Ok(Response::Balances {
            assets: funds.totals,
            available: funds.free,
        })
    }

    async fn deposit_address(&mut self, asset: String, network: String) -> Result<Response, Failure> {
        if !fly_paycore_exchange_pipe::deposit_target(&asset, &network) {
            return Err(Failure::Unsupported);
        }
        if self.session.is_none() {
            return Err(Failure::SessionExpired);
        }
        // Never reuse a market snapshot or an address from another request.
        // A pause can apply to just one USDT network.
        let status = self.fetch(Endpoint::Status).await?;
        let fees = self.fetch(Endpoint::Fees).await?;
        let minimum = model::deposit_minimum(&status, &fees, &asset, &network)?;
        let token = self.session.as_ref().ok_or(Failure::SessionExpired)?;
        let reply = account(
            &mut self.api,
            &mut self.rate,
            AccountCall::DepositAddress { token, asset: &asset, network: &network },
        ).await?;
        let address = model::deposit_address(&reply, &asset, &network)?;
        Ok(Response::DepositAddress { asset, network, address, minimum })
    }

    /// Sends a confirmed limit order once. A lost or unreadable connection
    /// after that leaves the outcome unknown; nothing is sent again.
    async fn place_order(&mut self, order: &LimitOrder) -> Result<Response, Failure> {
        if !order.valid() {
            return Err(Failure::InvalidCredentials);
        }
        let token = self.session.as_ref().ok_or(Failure::SessionExpired)?;
        match self.rate.wait().await {
            Err(Failure::RateLimited(seconds)) => return Ok(Response::OrderDeferred {
                retry_after_secs: self.rate.cooldown.and_then(|(until, _)| until).map_or(u64::MAX, left),
                server_retry_known: seconds.is_some(),
            }),
            result => result?,
        }
        let result = self
            .api
            .account(AccountCall::PlaceOrder { token, order })
            .await;
        let reply = write_result(self.rate.note(result))?;
        match model::placed(&reply, order) {
            Ok(placed) => Ok(Response::OrderPlaced { placed }),
            Err(error) => match model::order_reference(&reply, order) {
                Some(id) => Ok(Response::OrderReference { id, order: order.clone() }),
                None => Err(error),
            },
        }
    }

    async fn open_orders(&mut self) -> Result<Response, Failure> {
        let token = self.session.as_ref().ok_or(Failure::SessionExpired)?;
        let reply = account(&mut self.api, &mut self.rate, AccountCall::Orders { token }).await?;
        Ok(Response::Orders {
            orders: model::open_orders(&reply)?,
            checked_at: now_unix()?,
        })
    }

    async fn cancel_order(&mut self, id: &str) -> Result<Response, Failure> {
        if !order_id(id) {
            return Err(Failure::InvalidCredentials);
        }
        let token = self.session.as_ref().ok_or(Failure::SessionExpired)?;
        self.rate.wait().await?;
        let result = self
            .api
            .account(AccountCall::CancelOrder { token, id })
            .await;
        let reply = write_result(self.rate.note(result))?;
        model::cancel_ack(&reply, id)?;
        Ok(Response::Acknowledged)
    }

    async fn my_trades(&mut self) -> Result<Response, Failure> {
        let token = self.session.as_ref().ok_or(Failure::SessionExpired)?;
        let reply =
            account(&mut self.api, &mut self.rate, AccountCall::MyTrades { token }).await?;
        Ok(Response::MyTrades {
            trades: model::own_trades(&reply)?,
        })
    }

    async fn logout(&mut self) -> Result<Response, Failure> {
        let token = self.session.as_ref().ok_or(Failure::SessionExpired)?;
        match write_result(
            account(
                &mut self.api,
                &mut self.rate,
                AccountCall::Logout { token },
            )
            .await,
        ) {
            Ok(reply) => {
                if !reply.body.is_empty() {
                    let value: serde_json::Value =
                        model::parse(&reply).map_err(|_| Failure::OutcomeUnknown)?;
                    if !value.as_object().is_some_and(|object| {
                        !object.contains_key("error")
                            && object.get("success").is_none_or(|success| success.as_bool() == Some(true))
                    }) {
                        return Err(Failure::OutcomeUnknown);
                    }
                }
            }
            // The server rejected the old token as inactive.
            Err(Failure::SessionExpired) => {}
            Err(error) => return Err(error),
        }
        self.session = None;
        self.offer = None;
        Ok(Response::Acknowledged)
    }

    async fn grin_ready(&mut self, amount: Amount, withdrawal: bool) -> Result<Reply, Failure> {
        if self.session.is_none() {
            return Err(Failure::SessionExpired);
        }
        let state = self.fetch(Endpoint::Status).await?;
        let fees = self.fetch(Endpoint::Fees).await?;
        if model::grin_ready(&state, &fees, withdrawal, amount)? {
            Ok(fees)
        } else {
            Err(Failure::InvalidCredentials)
        }
    }

    async fn deposit(&mut self, amount: Amount, slatepack: &Secret) -> Result<Response, Failure> {
        if !amount.is_positive() || !model::slatepack(slatepack) {
            return Err(Failure::InvalidCredentials);
        }
        self.grin_ready(amount, false).await?;
        let token = self.session.as_ref().ok_or(Failure::SessionExpired)?;
        let result = account(
            &mut self.api,
            &mut self.rate,
            AccountCall::Deposit { token, slatepack },
        )
        .await;
        let reply = write_result(result)?;
        let answer = write_result(model::deposit(&reply, amount))?;
        Ok(Response::DepositAnswer {
            amount: answer.amount,
            slatepack: answer.slatepack,
        })
    }

    async fn withdraw_start(&mut self, amount: Amount, totp: &Secret) -> Result<Response, Failure> {
        if !amount.is_positive() || !valid_totp(totp.expose()) {
            return Err(Failure::InvalidCredentials);
        }
        if self
            .wait_to_withdraw_until
            .is_some_and(|until| Instant::now() < until)
            || self
                .offer
                .as_ref()
                .is_some_and(|offer| Instant::now() < offer.deadline)
        {
            return Err(Failure::OutcomeUnknown);
        }
        // Only the read-only part may report that no withdrawal was sent.
        // A lost response after the write remains ambiguous.
        let check = self.grin_ready(amount, true).await
            .and_then(|fees| model::grin_withdrawal_fee(&fees, amount))
            .and_then(|fee| now_unix().map(|now| (fee, now)));
        let (fee_limit, now) = match check {
            Ok(checked) => checked,
            Err(Failure::Unavailable) => return Ok(Response::WithdrawalNotStarted { code: ErrorCode::Unavailable }),
            Err(Failure::InvalidResponse) => return Ok(Response::WithdrawalNotStarted { code: ErrorCode::ResponseInvalid }),
            Err(other) => return Err(other),
        };
        let token = self.session.as_ref().ok_or(Failure::SessionExpired)?;
        let began = Instant::now();
        let result = account(
            &mut self.api,
            &mut self.rate,
            AccountCall::WithdrawStart {
                token,
                amount,
                totp,
            },
        )
        .await;
        if matches!(&result, Err(Failure::NotSent)) {
            return Ok(Response::WithdrawalNotStarted { code: ErrorCode::Unavailable });
        }
        // A wrong code is answered as an ended session is: no offer was made,
        // and nobody is signed out for a mistyped digit.
        if matches!(&result, Err(Failure::SessionExpired)) {
            return Ok(Response::WithdrawalNotStarted { code: ErrorCode::Invalid });
        }
        let offered = write_result(result)
            .and_then(|reply| write_result(model::withdrawal(&reply, amount, now, now_unix()?)));
        if matches!(&offered, Err(Failure::OutcomeUnknown)) {
            self.wait_to_withdraw_until = Instant::now().checked_add(Duration::from_secs(600));
        }
        let offer = offered?;
        self.offer = Some(ActiveOffer::new(&offer, began, now)?);
        if offer.fee > fee_limit {
            let cancellation = self.withdraw_cancel(&offer.finish_key).await;
            let cancelled = matches!(cancellation, Ok(Response::Acknowledged));
            self.offer = None;
            if !cancelled {
                self.wait_to_withdraw_until = began.checked_add(Duration::from_secs(600));
            }
            return Ok(Response::WithdrawalFeeChanged {
                expected: fee_limit,
                offered: offer.fee,
                cancelled,
            });
        }
        Ok(Response::Withdrawal { offer, fee_limit })
    }

    /// The checks before the only POST of a finish. A failure here means the
    /// signed Slatepack has not left this process.
    async fn finish_ready(
        &mut self,
        finish_key: &Secret,
        slatepack: &Secret,
    ) -> Result<ActiveOffer, Failure> {
        if !model::slatepack(slatepack) {
            return Err(Failure::InvalidCredentials);
        }
        let now = now_unix()?;
        if !self
            .offer
            .as_ref()
            .is_some_and(|offer| offer.valid(finish_key, now))
        {
            return Err(Failure::InvalidCredentials);
        }
        if self.session.is_none() {
            return Err(Failure::SessionExpired);
        }
        self.rate.wait().await?;
        let now = now_unix()?;
        if !self
            .offer
            .as_ref()
            .is_some_and(|offer| offer.valid(finish_key, now))
        {
            return Err(Failure::InvalidCredentials);
        }
        self.offer.take().ok_or(Failure::InvalidCredentials)
    }

    async fn withdraw_finish(
        &mut self,
        finish_key: &Secret,
        slatepack: &Secret,
    ) -> Result<Response, Failure> {
        let offer = match self.finish_ready(finish_key, slatepack).await {
            Ok(offer) => offer,
            Err(failure) => {
                let code = match failure {
                    Failure::SessionExpired => {
                        self.session = None;
                        self.offer = None;
                        ErrorCode::SessionExpired
                    }
                    Failure::RateLimited(_) => ErrorCode::RateLimited,
                    Failure::Unavailable => ErrorCode::Unavailable,
                    _ => ErrorCode::Invalid,
                };
                return Ok(Response::WithdrawalNotStarted { code });
            }
        };
        let token = self.session.as_ref().ok_or(Failure::OutcomeUnknown)?;
        let result = self
            .api
            .account(AccountCall::WithdrawFinish {
                token,
                finish_key,
                slatepack,
            })
            .await;
        if matches!(&result, Err(Failure::NotSent)) {
            // The offer still stands at the exchange, as after the checks above.
            self.offer = Some(offer);
            return Ok(Response::WithdrawalNotStarted { code: ErrorCode::Unavailable });
        }
        let response = write_result(self.rate.note(result))
            .and_then(|reply| write_result(model::submitted(&reply, offer.fee, offer.receive)));
        if matches!(&response, Err(Failure::OutcomeUnknown)) {
            self.wait_to_withdraw_until = Instant::now().checked_add(Duration::from_secs(600));
        }
        let outcome = response?;
        Ok(Response::WithdrawalSubmitted {
            withdrawal_id: outcome.withdrawal_id,
            status: outcome.status,
            fee: outcome.fee,
            receive: outcome.receive,
        })
    }

    async fn withdraw_cancel(&mut self, finish_key: &Secret) -> Result<Response, Failure> {
        let now = now_unix()?;
        let offer = self
            .offer
            .as_ref()
            .filter(|offer| offer.valid(finish_key, now))
            .ok_or(Failure::InvalidCredentials)?;
        let token = self.session.as_ref().ok_or(Failure::SessionExpired)?;
        let list = account(
            &mut self.api,
            &mut self.rate,
            AccountCall::Withdrawals { token },
        )
        .await?;
        if !model::current_offer(&list, &offer.slate_id, offer.amount, now_unix()?)? {
            return Err(Failure::InvalidCredentials);
        }
        self.rate.wait().await?;
        if !offer.valid(finish_key, now_unix()?) {
            return Err(Failure::InvalidCredentials);
        }
        self.offer = None;
        let result = self
            .api
            .account(AccountCall::WithdrawCancel { token })
            .await;
        let response = write_result(self.rate.note(result))?;
        if response.body.is_empty() {
            Ok(Response::Acknowledged)
        } else {
            Err(Failure::OutcomeUnknown)
        }
    }

    async fn withdrawals(&mut self) -> Result<(Vec<WithdrawalRow>, u64), Failure> {
        let token = self.session.as_ref().ok_or(Failure::SessionExpired)?;
        let list = account(&mut self.api, &mut self.rate, AccountCall::Withdrawals { token }).await?;
        model::withdrawals(&list)
    }

    async fn tor_quote(&mut self, amount: Amount) -> Result<Response, Failure> {
        if !amount.is_positive() {
            return Err(Failure::InvalidCredentials);
        }
        let fees = self.grin_ready(amount, true).await?;
        let fee = model::grin_withdrawal_fee(&fees, amount)?;
        let receive = amount.checked_sub(fee).ok_or(Failure::InvalidResponse)?;
        let (_, last_id) = self.withdrawals().await?;
        Ok(Response::TorWithdrawalQuote { amount, fee, receive, last_id })
    }

    /// One POST. Before it nothing is sent, and that is said apart; a lost or
    /// unreadable answer after it leaves the outcome to the list.
    async fn tor_withdrawal(&mut self, amount: Amount, receive: Amount, address: &str, totp: &Secret) -> Result<Response, Failure> {
        let fee = amount.checked_sub(receive).filter(|_| receive.is_positive());
        let Some(fee) = fee.filter(|_| valid_totp(totp.expose()) && model::grin_address(address)) else {
            return Ok(Response::WithdrawalNotStarted { code: ErrorCode::Invalid });
        };
        if let Err(failure) = self.rate.wait().await {
            return match failure {
                Failure::RateLimited(_) => Ok(Response::WithdrawalNotStarted { code: ErrorCode::RateLimited }),
                other => Err(other),
            };
        }
        let Some(token) = self.session.as_ref() else {
            return Ok(Response::WithdrawalNotStarted { code: ErrorCode::SessionExpired });
        };
        let result = self.api.account(AccountCall::TorWithdrawal { token, amount, receive, address, totp }).await;
        if matches!(&result, Err(Failure::NotSent)) {
            return Ok(Response::WithdrawalNotStarted { code: ErrorCode::Unavailable });
        }
        // The exchange says the same of a wrong code and of an ended session.
        // Neither made a withdrawal; the next reading shows which it was.
        if matches!(&result, Err(Failure::SessionExpired)) {
            return Ok(Response::WithdrawalNotStarted { code: ErrorCode::Invalid });
        }
        let reply = write_result(self.rate.note(result))?;
        let made = write_result(model::submitted(&reply, fee, receive))?;
        Ok(Response::WithdrawalSubmitted { withdrawal_id: made.withdrawal_id, status: made.status, fee: made.fee, receive: made.receive })
    }

    async fn snapshot(&mut self) -> Result<Response, Failure> {
        let markets = model::markets(&self.fetch(Endpoint::Markets).await?)?;
        let status = self.fetch(Endpoint::Status).await?;
        let fees = self.fetch(Endpoint::Fees).await?;
        let reserves = self.fetch(Endpoint::Reserves).await?;
        let (assets, zero_fee_trading) = model::assets(&status, &fees, &reserves)?;
        Ok(Response::PublicSnapshot {
            markets,
            assets,
            checked_at: now_unix()?,
            zero_fee_trading,
        })
    }

    async fn market(&mut self, market: String) -> Result<Response, Failure> {
        let depth = model::depth(&self.fetch(Endpoint::Depth(market.clone())).await?)?;
        let trades = self.fetch(Endpoint::Trades(market.clone())).await?;
        let now = now_unix()?;
        let model::MarketTrades { status, traded_at, price, recent } =
            model::market_trades(&trades, now)?;
        Ok(Response::Market {
            market,
            checked_at: now,
            traded_at,
            status,
            price,
            bids: depth.bids,
            asks: depth.asks,
            trades: recent,
        })
    }
}

fn poll_slot(next: &mut Option<Instant>, foreground: bool) -> Option<u64> {
    let now = Instant::now();
    if let Some(seconds) = next.map(left).filter(|seconds| *seconds > 0) {
        return Some(seconds);
    }
    let interval = if foreground {
        PUBLIC_FOREGROUND
    } else {
        PUBLIC_BACKGROUND
    };
    *next = now.checked_add(interval);
    None
}

#[cfg(test)]
mod tests;
