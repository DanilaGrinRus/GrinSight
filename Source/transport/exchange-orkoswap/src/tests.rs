use super::*;
use fly_paycore_exchange_pipe::{Availability, PriceStatus, Reserves, Secret, Side, ONION};
use std::io;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

struct Fixture {
    calls: Vec<(Endpoint, Instant)>,
    failure: Option<Failure>,
}

impl Api for Fixture {
    async fn fetch(&mut self, endpoint: Endpoint) -> Result<Reply, Failure> {
        self.calls.push((endpoint.clone(), Instant::now()));
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        let json = match endpoint {
            Endpoint::Markets => {
                r#"{"markets":[{"name":"GRIN-BTC","base":"GRIN","quote":"BTC","best_bid":"0.01","best_ask":"0.012","last_price":"0.012"}]}"#
            }
            Endpoint::Status => {
                r#"{"kill_switch":true,"assets":{"GRIN":{"deposits":"ok","withdrawals":"ok"}}}"#
            }
            Endpoint::Fees => {
                r#"{"min_deposit":{"GRIN":"1","USDT-ETH":"5"},"min_withdrawal":{"GRIN":"1"},"zero_fee_trading":true}"#
            }
            Endpoint::Reserves => {
                r#"{"assets":[{"asset":"GRIN","held":"10","owed":"8","status":"covered"}],"generated_ms":1000}"#
            }
            Endpoint::Depth(_) => {
                r#"{"bids":[{"price":"0.01","qty":"10"}],"asks":[{"price":"0.012","qty":"2"}]}"#
            }
            Endpoint::Trades(_) => r#"{"trades":[]}"#,
        };
        Ok(reply(json, now_unix().ok()))
    }
}

fn reply(json: &str, date: Option<u64>) -> Reply {
    Reply {
        body: Zeroizing::new(json.as_bytes().to_vec()),
        date,
    }
}

#[tokio::test(start_paused = true)]
async fn public_api_timing_and_cross_asset_isolation() -> io::Result<()> {
    let mut client = Client::new(Fixture {
        calls: Vec::new(),
        failure: None,
    });
    let result = client
        .handle(Request::PublicSnapshot { foreground: false })
        .await;
    let Response::PublicSnapshot {
        markets,
        assets,
        zero_fee_trading,
        ..
    } = result
    else {
        return Err(io::Error::other("snapshot unavailable"));
    };
    assert_eq!(markets.len(), 1);
    assert!(zero_fee_trading);
    assert_eq!(
        assets
            .get("GRIN")
            .map(|grin| (grin.deposit, grin.withdrawal, grin.reserves)),
        Some((
            Availability::Closed,
            Availability::Closed,
            Reserves::Covered
        ))
    );
    assert_eq!(
        assets.get("USDT-ETH").map(|usdt| usdt.reserves),
        Some(Reserves::Unknown)
    );
    let second = client
        .handle(Request::PublicSnapshot { foreground: true })
        .await;
    assert!(matches!(
        second,
        Response::Error {
            code: ErrorCode::RateLimited,
            retry_after_secs: Some(4),
            server_retry_known: Some(false)
        }
    ));
    let market = client
        .handle(Request::Market {
            market: "GRIN-BTC".into(),
            foreground: true,
        })
        .await;
    assert!(matches!(
        market,
        Response::Market {
            status: PriceStatus::Unknown,
            price: None,
            ..
        }
    ));
    assert_eq!(client.api.calls.len(), 6);
    for pair in client.api.calls.windows(2) {
        let (Some((_, before)), Some((_, after))) = (pair.first(), pair.last()) else {
            return Err(io::Error::other("call history"));
        };
        assert!(after.duration_since(*before) >= Duration::from_secs(2));
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn rate_limit_and_unconfirmed_contract_do_not_hit_the_network() {
    let mut client = Client::new(Fixture {
        calls: Vec::new(),
        failure: Some(Failure::RateLimited(Some(21))),
    });
    let first = client
        .handle(Request::PublicSnapshot { foreground: true })
        .await;
    assert!(matches!(
        first,
        Response::Error {
            code: ErrorCode::RateLimited,
            retry_after_secs: Some(21),
            server_retry_known: Some(true)
        }
    ));
    let market = client
        .handle(Request::Market {
            market: "GRIN-BTC".into(),
            foreground: true,
        })
        .await;
    assert!(matches!(
        market,
        Response::Error {
            code: ErrorCode::RateLimited,
            retry_after_secs: Some(21),
            server_retry_known: Some(true)
        }
    ));
    let start = client
        .handle(Request::WithdrawAddress {
            asset: "USDT".into(),
            amount: "2".parse().unwrap_or_default(),
            address: Secret::new("synthetic-address".into()),
            totp: Secret::new("000000".into()),
        })
        .await;
    assert!(matches!(
        start,
        Response::Error {
            code: ErrorCode::Unsupported,
            ..
        }
    ));
    assert_eq!(client.api.calls.len(), 1);
}

#[test]
fn price_requires_fresh_trade_or_proven_empty_window() -> io::Result<()> {
    let now = 100_000;
    let trade = reply(
        r#"{"trades":[{"id":3,"price":"0.2","qty":"1","side":"sell","time":99999}]}"#,
        Some(now),
    );
    let recent = model::price(&trade, now).map_err(|_| io::Error::other("recent"))?;
    assert_eq!(recent.0, PriceStatus::Recent);
    assert_eq!(recent.1, Some(99_999));
    let empty = reply(r#"{"trades":[]}"#, Some(now));
    assert_eq!(
        model::price(&empty, now),
        Ok((PriceStatus::Unknown, None, None))
    );
    let stale = reply(
        r#"{"trades":[{"id":3,"price":"0.2","qty":"1","side":"sell","time":9999}]}"#,
        Some(now),
    );
    let older = model::price(&stale, now).map_err(|_| io::Error::other("old"))?;
    assert_eq!(older.0, PriceStatus::NoRecentTrades);
    let bad = reply(
        r#"{"trades":[{"id":3,"price":"0.2","qty":"1","side":"???","time":99999}]}"#,
        Some(now),
    );
    assert_eq!(model::price(&bad, now), Err(Failure::InvalidResponse));
    Ok(())
}

#[test]
fn future_trade_cannot_hide_a_valid_trade_or_prove_an_empty_day() -> io::Result<()> {
    let future = serde_json::json!({"id":9,"price":"0.3","qty":"1","side":"sell","time":100001});
    let valid = serde_json::json!({"id":8,"price":"0.2","qty":"1","side":"sell","time":99999});
    let page = |rows| reply(&serde_json::json!({"trades":rows, "complete_since":0}).to_string(), Some(100_000));
    let mixed = page(vec![future.clone(), valid]);
    assert!(matches!(model::price(&mixed, 100_000), Ok((PriceStatus::Recent, Some(99_999), _))));
    let shown = model::recent_trades(&mixed).map_err(|_| io::Error::other("trades"))?;
    assert_eq!(shown.len(), 1);
    assert_eq!(shown.first().map(|row| row.time), Some(99_999));
    assert_eq!(model::price(&page(vec![future]), 100_000), Ok((PriceStatus::Unknown, None, None)));
    Ok(())
}

#[test]
fn recent_trades_come_newest_first_with_their_side() -> io::Result<()> {
    let list = reply(
        r#"{"trades":[{"id":3,"price":"0.2","qty":"1","side":"sell","time":50},{"id":5,"price":"0.3","qty":"2.5","side":"buy","time":70},{"id":4,"price":"0.25","qty":"4","side":"buy","time":70}]}"#,
        Some(100),
    );
    let shown = model::recent_trades(&list).map_err(|_| io::Error::other("trades"))?;
    let order: Vec<_> = shown
        .iter()
        .map(|trade| (trade.time, trade.side, trade.price.to_string(), trade.qty.to_string()))
        .collect();
    assert_eq!(
        order,
        [
            (70, Side::Buy, "0.3".to_owned(), "2.5".to_owned()),
            (70, Side::Buy, "0.25".to_owned(), "4".to_owned()),
            (50, Side::Sell, "0.2".to_owned(), "1".to_owned()),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn canned_wire_pins_onion_and_rejects_redirects() -> io::Result<()> {
    let (client, mut server) = tokio::io::duplex(4096);
    let fixture = tokio::spawn(async move {
        let mut header = [0; 1024];
        let count = server.read(&mut header).await?;
        let raw = header
            .get(..count)
            .ok_or_else(|| io::Error::other("header overflow"))?;
        let request = std::str::from_utf8(raw).map_err(io::Error::other)?;
        assert!(request.starts_with("GET /markets/GRIN-BTC/depth HTTP/1.1\r\n"));
        assert!(request.contains(&format!("\r\nHost: {ONION}\r\n")));
        assert!(!request.contains("Cookie:") && !request.contains("Authorization:"));
        server
            .write_all(
                b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
            )
            .await?;
        server.shutdown().await
    });
    let response = request(client, Endpoint::Depth("GRIN-BTC".into())).await;
    assert!(matches!(response, Err(Failure::InvalidResponse)));
    fixture.await.map_err(io::Error::other)??;
    Ok(())
}

#[test]
fn refuses_truncation_ambiguity_and_unsupported_encoding() {
    let now = SystemTime::now();
    let incomplete =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n{}";
    let duplicate = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}";
    let ambiguous = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n{}";
    let compressed =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Encoding: gzip\r\n\r\n{}";
    for wire in [
        incomplete.as_slice(),
        duplicate.as_slice(),
        ambiguous.as_slice(),
        compressed.as_slice(),
    ] {
        assert!(matches!(
            http::decode(wire, true, now),
            Err(Failure::InvalidResponse)
        ));
    }
    let chunked = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n";
    assert!(
        matches!(http::decode(chunked, true, now), Ok(reply) if reply.body.as_slice() == b"{}")
    );
    let limit = b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 17\r\nContent-Length: 0\r\n\r\n";
    assert!(matches!(
        http::decode(limit, true, now),
        Err(Failure::RateLimited(Some(17)))
    ));
}

#[derive(Default)]
struct SignedFixture {
    posted: Vec<&'static str>,
    checked: Vec<&'static str>,
    malformed_login: bool,
    expired: bool,
    lost_logout_response: bool,
    wrong_deposit: bool,
    lost_withdrawal_response: bool,
    lost_read: Option<Endpoint>,
    lost_start: bool,
    missing_withdrawal_fee: bool,
    high_withdrawal_fee: bool,
    cannot_confirm_cancel: bool,
    offer_time: u64,
    lost_order_response: bool,
    refuse_order: bool,
    order_answer: Option<serde_json::Value>,
}

const TEST_SLATE_ID: &str = "2e601064-cd99-45fa-b594-aa2ed20300dd";
const TEST_SLATEPACK: &str = "BEGINSLATEPACK. synthetic ENDSLATEPACK.";
const TEST_TOKEN: &str = "synthetic-session-only";
const FINISH: &str = "synthetic-finish-key";

fn secret(value: &str) -> Secret {
    Secret::new(value.to_owned())
}

impl Api for SignedFixture {
    async fn fetch(&mut self, endpoint: Endpoint) -> Result<Reply, Failure> {
        if self.lost_read.as_ref() == Some(&endpoint) { return Err(Failure::Unavailable); }
        let json = match endpoint {
            Endpoint::Status => {
                self.checked.push("status");
                r#"{"kill_switch":false,"assets":{
                    "GRIN":{"deposits":"ok","withdrawals":"ok"},
                    "BTC":{"deposits":"ok","withdrawals":"ok"},
                    "USDT-ETH":{"deposits":"ok","withdrawals":"ok","networks":{
                        "ethereum":{"deposits":"ok"},"bsc":{"deposits":"paused"}
                    }}
                }}"#
            }
            Endpoint::Fees => {
                self.checked.push("fees");
                if self.missing_withdrawal_fee {
                    r#"{"min_deposit":{"GRIN":"1"},"min_withdrawal":{"GRIN":"1"},"zero_fee_trading":false}"#
                } else {
                    r#"{"min_deposit":{"GRIN":"1","BTC":"0.0001","USDT-ETH":"5"},
                        "min_withdrawal":{"GRIN":"1"},"zero_fee_trading":false,
                        "withdraw_fixed":{"GRIN":"0.02","BTC":null},"withdraw_percent":{"GRIN":"0.3","BTC":"0.3"},
                        "usdt_networks":[{"network":"ethereum","deposits":"ok","min_deposit":"10"},
                            {"network":"bsc","deposits":"ok","min_deposit":"5"}]}"#
                }
            }
            _ => return Err(Failure::Unsupported),
        };
        Ok(reply(json, now_unix().ok()))
    }

    async fn account(&mut self, call: AccountCall<'_>) -> Result<Reply, Failure> {
        let now = now_unix()?;
        let value = match call {
            AccountCall::Login {
                username,
                password,
                totp,
            } => {
                assert_eq!(username.expose(), "fixture_user");
                assert_eq!(password.expose(), "synthetic");
                assert_eq!(totp.expose(), "012345");
                self.posted.push("login");
                if self.malformed_login {
                    serde_json::json!({ "token": TEST_TOKEN })
                } else {
                    serde_json::json!({ "token": TEST_TOKEN, "totp_enabled": true })
                }
            }
            AccountCall::Balances { token } => {
                assert_eq!(token.expose(), TEST_TOKEN);
                if self.expired {
                    return Err(Failure::SessionExpired);
                }
                serde_json::json!({"balances": [{"asset":"GRIN", "available":"4", "locked":"1"}]})
            }
            AccountCall::DepositAddress { token, asset, network } => {
                assert_eq!(token.expose(), TEST_TOKEN);
                self.checked.push("deposit_address");
                if self.expired {
                    return Err(Failure::SessionExpired);
                }
                match (asset, network) {
                    ("BTC", "") => serde_json::json!({"asset":"BTC", "address":format!("bc1q{}", "q".repeat(38))}),
                    ("USDT", "ethereum") => serde_json::json!({
                        "asset":"USDT", "address":format!("0x{}", "a".repeat(40)),
                        "network":"ethereum", "network_label":"Ethereum (ERC20)"
                    }),
                    _ => return Err(Failure::Unsupported),
                }
            }
            AccountCall::Logout { token } => {
                assert_eq!(token.expose(), TEST_TOKEN);
                self.posted.push("logout");
                if self.lost_logout_response {
                    return Err(Failure::Unavailable);
                }
                serde_json::json!({})
            }
            AccountCall::Deposit { token, slatepack } => {
                assert_eq!(token.expose(), TEST_TOKEN);
                assert_eq!(slatepack.expose(), TEST_SLATEPACK);
                self.posted.push("deposit");
                serde_json::json!({
                    "amount": if self.wrong_deposit { "3" } else { "2" },
                    "slatepack": TEST_SLATEPACK,
                })
            }
            AccountCall::WithdrawStart {
                token,
                amount,
                totp,
            } => {
                assert_eq!(token.expose(), TEST_TOKEN);
                assert_eq!(amount.to_string(), "2");
                assert_eq!(totp.expose(), "123456");
                self.posted.push("withdraw_start");
                if self.lost_start { return Err(Failure::Unavailable); }
                self.checked.push("withdraw_start");
                self.offer_time = now;
                let (fee, receive) = if self.high_withdrawal_fee {
                    ("0.026000001", "1.973999999")
                } else {
                    ("0.02", "1.98")
                };
                serde_json::json!({
                    "amount":"2", "fee":fee, "receive":receive, "expires_in_seconds":600,
                    "slate_id": TEST_SLATE_ID, "slatepack": TEST_SLATEPACK, "finish_key": FINISH,
                })
            }
            AccountCall::WithdrawFinish {
                token,
                finish_key,
                slatepack,
            } => {
                assert_eq!(token.expose(), TEST_TOKEN);
                assert_eq!(finish_key.expose(), FINISH);
                assert_eq!(slatepack.expose(), TEST_SLATEPACK);
                self.posted.push("withdraw_finish");
                if self.lost_withdrawal_response {
                    return Err(Failure::Unavailable);
                }
                serde_json::json!({"withdrawal_id":1,"status":"requested","fee":"0.02","receive":"1.98"})
            }
            AccountCall::Withdrawals { token } => {
                assert_eq!(token.expose(), TEST_TOKEN);
                serde_json::json!({"offers":[{"slate_id":TEST_SLATE_ID,
                    "amount":"2","time_ms":self.offer_time.saturating_mul(1000)}]})
            }
            AccountCall::WithdrawCancel { token } => {
                assert_eq!(token.expose(), TEST_TOKEN);
                self.posted.push("withdraw_cancel");
                if self.cannot_confirm_cancel {
                    return Err(Failure::Unavailable);
                }
                return Ok(reply("", Some(now)));
            }
            AccountCall::PlaceOrder { token, order } => {
                assert_eq!(token.expose(), TEST_TOKEN);
                assert_eq!(order.market, "GRIN-BTC");
                self.posted.push("order");
                if self.lost_order_response {
                    return Err(Failure::Unavailable);
                }
                if self.refuse_order {
                    return Err(Failure::Rejected);
                }
                self.order_answer.clone().unwrap_or_else(|| {
                    serde_json::json!({"order_id": 77, "market": "GRIN-BTC", "side": "buy",
                        "trades": [{"qty": "50", "price": "0.00000027"}], "resting_qty": "100"})
                })
            }
            AccountCall::Orders { token } => {
                assert_eq!(token.expose(), TEST_TOKEN);
                serde_json::json!({"orders": [{"order_id": 77, "market": "GRIN-BTC", "side": "buy",
                    "price": "0.00000027", "qty": "150", "qty_remaining": "100",
                    "time_ms": 1_796_200_000_123u64, "extra": true}]})
            }
            AccountCall::CancelOrder { token, id } => {
                assert_eq!(token.expose(), TEST_TOKEN);
                assert_eq!(id, "77");
                self.posted.push("cancel_order");
                return Ok(reply("", Some(now)));
            }
            AccountCall::MyTrades { token } => {
                assert_eq!(token.expose(), TEST_TOKEN);
                serde_json::json!({"trades": [
                    {"time_ms": 1_796_100_000_000u64, "market": "GRIN-BTC", "side": "sell", "role": "maker",
                     "price": "0.0000003", "qty": "10", "total": "0.000003", "fee": "0", "fee_asset": "BTC"},
                    {"time_ms": 1_796_200_000_999u64, "market": "GRIN-BTC", "side": "buy", "role": "taker",
                     "price": "0.00000027", "qty": "50", "total": "0.0000135", "fee": "0", "fee_asset": "GRIN"}]})
            }
        };
        Ok(reply(&value.to_string(), Some(now)))
    }
}

fn login(remember: bool) -> Request {
    Request::Login {
        username: secret("fixture_user"),
        password: secret("synthetic"),
        totp: secret("012345"),
        remember,
    }
}

#[tokio::test(start_paused = true)]
async fn deposit_address_checks_the_session_asset_network_and_fresh_minimum() {
    let read = |asset: &str, network: &str| Request::DepositAddress {
        asset: asset.into(),
        network: network.into(),
    };
    let mut client = Client::new(SignedFixture::default());
    assert!(matches!(client.handle(read("BTC", "")).await,
        Response::Error { code: ErrorCode::SessionExpired, .. }));
    assert!(matches!(client.handle(login(false)).await, Response::Session { active: true, .. }));
    for request in [read("GRIN", ""), read("USDT", ""), read("BTC", "ethereum")] {
        assert!(matches!(client.handle(request).await,
            Response::Error { code: ErrorCode::Unsupported, .. }));
    }
    assert!(client.api.checked.is_empty());
    assert!(matches!(client.handle(read("USDT", "bsc")).await,
        Response::Error { code: ErrorCode::Unavailable, .. }));
    assert_eq!(client.api.checked, ["status", "fees"]);
    client.api.checked.clear();
    for (coin, chain, limit) in [("BTC", "", "0.0001"), ("USDT", "ethereum", "10")] {
        assert!(matches!(client.handle(read(coin, chain)).await,
            Response::DepositAddress { asset, network, address, minimum }
            if asset == coin && network == chain && minimum.to_string() == limit
                && fly_paycore_exchange_pipe::valid_deposit_address(coin, chain, &address)));
    }
    assert_eq!(client.api.checked, ["status", "fees", "deposit_address", "status", "fees", "deposit_address"]);
    client.api.expired = true;
    assert!(matches!(client.handle(read("BTC", "")).await,
        Response::Error { code: ErrorCode::SessionExpired, .. }));
    assert!(client.session.is_none());
    assert_eq!(client.api.posted, ["login"]);
}

#[test]
fn ambiguous_or_paused_networks_never_use_the_global_usdt_minimum() {
    let status = r#"{"kill_switch":false,"assets":{"USDT-ETH":{"deposits":"ok","networks":{"tron":{"deposits":"ok"}}}}}"#;
    let network = r#"{"network":"tron","deposits":"ok","min_deposit":"20"}"#;
    let check = |state: &str, rows: &str| {
        let fees = format!(r#"{{"min_deposit":{{"USDT-ETH":"5"}},"usdt_networks":[{rows}]}}"#);
        model::deposit_minimum(&reply(state, None), &reply(&fees, None), "USDT", "tron")
    };
    assert!(matches!(check(status, network), Ok(amount) if amount.to_string() == "20"));
    assert!(check(&status.replace("false", "true"), network).is_err());
    assert!(check(&status.replacen("ok", "paused", 1), network).is_err());
    assert!(check(status, &network.replace("ok", "paused")).is_err());
    assert!(check(status, &network.replace("20", "0")).is_err());
    assert!(check(status, "").is_err());
    assert!(check(status, &format!("{network},{network}")).is_err());
}

#[test]
fn a_deposit_address_cannot_change_the_asset_or_require_an_unshown_memo() {
    let address = format!("0x{}", "a".repeat(40));
    for invalid in [
        serde_json::json!({"asset":"BTC","network":"polygon","address":address}),
        serde_json::json!({"asset":"USDT","network":"ethereum","address":address}),
        serde_json::json!({"asset":"USDT","address":address}),
        serde_json::json!({"asset":"USDT","network":"polygon","address":address,"memo":"required"}),
        serde_json::json!({"asset":"USDT","network":"polygon","address":"https://example.invalid"}),
    ] {
        assert!(model::deposit_address(&reply(&invalid.to_string(), None), "USDT", "polygon").is_err());
    }
}

#[tokio::test(start_paused = true)]
async fn logout_keeps_the_session_until_the_server_confirms() {
    let mut client = Client::new(SignedFixture {
        lost_logout_response: true,
        ..Default::default()
    });
    assert!(matches!(client.handle(login(false)).await, Response::Session { active: true, .. }));
    assert!(matches!(
        client.handle(Request::Logout).await,
        Response::Error { code: ErrorCode::OutcomeUnknown, .. }
    ));
    assert!(client.session.is_some());
    client.api.lost_logout_response = false;
    assert!(matches!(
        client.handle(Request::Logout).await,
        Response::Acknowledged
    ));
    assert!(client.session.is_none());
    assert_eq!(client.api.posted, ["login", "logout", "logout"]);
}

#[tokio::test(start_paused = true)]
async fn bearer_is_validated_and_handed_to_host_only_when_requested() -> io::Result<()> {
    let mut client = Client::new(SignedFixture {
        malformed_login: true,
        ..Default::default()
    });
    assert!(matches!(
        client.handle(login(false)).await,
        Response::Error {
            code: ErrorCode::ResponseInvalid,
            ..
        }
    ));
    assert!(matches!(
        client.handle(Request::Balances).await,
        Response::Error {
            code: ErrorCode::SessionExpired,
            ..
        }
    ));
    client.api.malformed_login = false;
    assert!(matches!(
        client.handle(login(false)).await,
        Response::Session {
            active: true,
            token: None
        }
    ));
    let Response::Balances { assets, available } = client.handle(Request::Balances).await else {
        return Err(io::Error::other("valid balance response was refused"));
    };
    assert_eq!(
        assets.get("GRIN").map(ToString::to_string).as_deref(),
        Some("5")
    );
    assert_eq!(
        available.get("GRIN").map(ToString::to_string).as_deref(),
        Some("4")
    );
    assert!(matches!(
        client.handle(Request::Logout).await,
        Response::Acknowledged
    ));
    assert!(matches!(client.handle(login(true)).await,
        Response::Session { active: true, token: Some(token) } if token.expose() == TEST_TOKEN));
    client.api.expired = true;
    assert!(matches!(
        client.handle(Request::Balances).await,
        Response::Error {
            code: ErrorCode::SessionExpired,
            ..
        }
    ));
    assert!(client.session.is_none());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn money_calls_require_matching_reply_and_never_repeat_finish() -> io::Result<()> {
    let mut client = Client::new(SignedFixture {
        wrong_deposit: true,
        ..Default::default()
    });
    let amount = "2".parse::<Amount>().map_err(io::Error::other)?;
    assert!(matches!(
        client.handle(login(false)).await,
        Response::Session { active: true, .. }
    ));
    let deposit = || Request::Deposit {
        amount,
        slatepack: secret(TEST_SLATEPACK),
    };
    assert!(matches!(
        client.handle(deposit()).await,
        Response::Error {
            code: ErrorCode::OutcomeUnknown,
            ..
        }
    ));
    client.api.wrong_deposit = false;
    assert!(
        matches!(client.handle(deposit()).await, Response::DepositAnswer { amount: agreed, .. } if agreed == amount)
    );
    let start = || Request::WithdrawStart {
        amount,
        totp: secret("123456"),
    };
    let result = client.handle(start()).await;
    assert!(
        matches!(result, Response::Withdrawal { offer, fee_limit } if offer.amount == amount && offer.slate_id == TEST_SLATE_ID && fee_limit.to_string() == "0.026")
    );
    let finish = |key| Request::WithdrawFinish {
        finish_key: secret(key),
        slatepack: secret(TEST_SLATEPACK),
    };
    assert!(matches!(
        client.handle(finish("wrong")).await,
        Response::Error {
            code: ErrorCode::Invalid,
            ..
        }
    ));
    client.api.lost_withdrawal_response = true;
    assert!(matches!(
        client.handle(finish(FINISH)).await,
        Response::Error {
            code: ErrorCode::OutcomeUnknown,
            ..
        }
    ));
    assert!(matches!(
        client.handle(finish(FINISH)).await,
        Response::Error {
            code: ErrorCode::Invalid,
            ..
        }
    ));
    assert!(matches!(
        client.handle(start()).await,
        Response::Error {
            code: ErrorCode::OutcomeUnknown,
            ..
        }
    ));
    assert_eq!(
        client.api.posted,
        [
            "login",
            "deposit",
            "deposit",
            "withdraw_start",
            "withdraw_finish"
        ]
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_fee_above_fresh_grin_tariff_cancels_before_slate_exchange() -> io::Result<()> {
    for cancellation_known in [true, false] {
        let mut client = Client::new(SignedFixture {
            high_withdrawal_fee: true,
            cannot_confirm_cancel: !cancellation_known,
            ..Default::default()
        });
        assert!(matches!(
            client.handle(login(false)).await,
            Response::Session { active: true, .. }
        ));
        let amount = "2".parse::<Amount>().map_err(io::Error::other)?;
        let start = || Request::WithdrawStart {
            amount,
            totp: secret("123456"),
        };
        assert!(matches!(client.handle(start()).await,
            Response::WithdrawalFeeChanged { expected, offered, cancelled }
                if expected.to_string() == "0.026" && offered.to_string() == "0.026000001"
                    && cancelled == cancellation_known));
        assert_eq!(client.api.checked, ["status", "fees", "withdraw_start"]);
        assert!(matches!(
            client
                .handle(Request::WithdrawFinish {
                    finish_key: secret(FINISH),
                    slatepack: secret(TEST_SLATEPACK),
                })
                .await,
            Response::Error {
                code: ErrorCode::Invalid,
                ..
            }
        ));
        if !cancellation_known {
            assert!(matches!(
                client.handle(start()).await,
                Response::Error {
                    code: ErrorCode::OutcomeUnknown,
                    ..
                }
            ));
        }
        assert_eq!(
            client.api.posted,
            ["login", "withdraw_start", "withdraw_cancel"]
        );
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn only_a_failed_read_proves_the_withdrawal_was_not_sent() -> io::Result<()> {
    let mut client = Client::new(SignedFixture::default());
    let amount = "2".parse::<Amount>().map_err(io::Error::other)?;
    let start = || Request::WithdrawStart { amount, totp: secret("123456") };
    assert!(matches!(client.handle(login(false)).await, Response::Session { active: true, .. }));
    for lost in [Endpoint::Status, Endpoint::Fees] {
        client.api.lost_read = Some(lost);
        assert!(matches!(client.handle(start()).await,
            Response::WithdrawalNotStarted { code: ErrorCode::Unavailable }));
        assert_eq!(client.api.posted, ["login"]);
    }
    client.api.lost_read = None;
    client.api.lost_start = true;
    for _ in 0..2 {
        assert!(matches!(client.handle(start()).await,
            Response::Error { code: ErrorCode::OutcomeUnknown, .. }));
    }
    assert_eq!(client.api.posted, ["login", "withdraw_start"]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn missing_grin_tariff_does_not_open_an_offer() -> io::Result<()> {
    let mut client = Client::new(SignedFixture {
        missing_withdrawal_fee: true,
        ..Default::default()
    });
    assert!(matches!(
        client.handle(login(false)).await,
        Response::Session { active: true, .. }
    ));
    let amount = "2".parse::<Amount>().map_err(io::Error::other)?;
    assert!(matches!(
        client
            .handle(Request::WithdrawStart {
                amount,
                totp: secret("123456")
            })
            .await,
        Response::WithdrawalNotStarted { code: ErrorCode::ResponseInvalid }
    ));
    assert_eq!(client.api.checked, ["status", "fees"]);
    assert_eq!(client.api.posted, ["login"]);
    Ok(())
}

#[test]
fn grin_tariff_rounds_up_to_one_nanogrin() -> io::Result<()> {
    let fees = reply(
        r#"{"withdraw_fixed":{"BTC":null,"GRIN":"0.02"},"withdraw_percent":{"GRIN":"0.3"}}"#,
        None,
    );
    let amount = "2.000000001".parse::<Amount>().map_err(io::Error::other)?;
    let expected = "0.026000001".parse::<Amount>().map_err(io::Error::other)?;
    assert!(matches!(model::grin_withdrawal_fee(&fees, amount), Ok(fee) if fee == expected));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn cancelling_requires_the_same_current_offer() -> io::Result<()> {
    let mut client = Client::new(SignedFixture::default());
    let amount = "2".parse::<Amount>().map_err(io::Error::other)?;
    assert!(matches!(
        client.handle(login(false)).await,
        Response::Session { active: true, .. }
    ));
    let start = Request::WithdrawStart {
        amount,
        totp: secret("123456"),
    };
    assert!(matches!(
        client.handle(start).await,
        Response::Withdrawal { .. }
    ));
    assert!(matches!(
        client
            .handle(Request::WithdrawCancel {
                finish_key: secret("wrong")
            })
            .await,
        Response::Error {
            code: ErrorCode::Invalid,
            ..
        }
    ));
    assert!(matches!(
        client
            .handle(Request::WithdrawCancel {
                finish_key: secret(FINISH)
            })
            .await,
        Response::Acknowledged
    ));
    assert_eq!(
        client.api.posted,
        ["login", "withdraw_start", "withdraw_cancel"]
    );
    Ok(())
}

#[test]
fn login_requires_six_digit_two_factor_code() {
    let user = Secret::new("synthetic".into());
    let pass = Secret::new("fixture".into());
    assert!(credentials(&user, &pass, &Secret::new("123456".into())));
    for bad in ["", "12345", "abcde-fghij", "12345a"] {
        assert!(!credentials(&user, &pass, &Secret::new(bad.into())), "{bad:?}");
    }
}

fn limit_order(price: &str, qty: &str) -> io::Result<Request> {
    let order = fly_paycore_exchange_pipe::LimitOrder {
        market: "GRIN-BTC".into(),
        side: Side::Buy,
        price: price.parse().map_err(io::Error::other)?,
        qty: qty.parse().map_err(io::Error::other)?,
    };
    Ok(Request::PlaceOrder { order })
}

#[tokio::test(start_paused = true)]
async fn local_order_cooldown_never_posts_or_reports_a_remote_outcome() -> io::Result<()> {
    let mut client = Client::new(SignedFixture::default());
    assert!(matches!(client.handle(login(false)).await, Response::Session { active: true, .. }));
    let _ = client.rate.note(Err(Failure::RateLimited(Some(9))));
    let order = || limit_order("0.00000027", "150");
    assert!(matches!(client.handle(order()?).await, Response::OrderDeferred {
        retry_after_secs: 9, server_retry_known: true
    }));
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(client.api.posted, ["login"]);
    assert!(matches!(client.handle(order()?).await, Response::OrderPlaced { .. }));
    assert_eq!(client.api.posted, ["login", "order"]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_order_is_sent_once_and_its_answer_is_read() -> io::Result<()> {
    let mut client = Client::new(SignedFixture::default());
    // nothing is sent without a session, or with more digits than the exchange takes
    assert!(matches!(
        client.handle(limit_order("0.00000027", "150")?).await,
        Response::Error { code: ErrorCode::SessionExpired, .. }
    ));
    assert!(matches!(client.handle(login(false)).await, Response::Session { active: true, .. }));
    assert!(matches!(
        client.handle(limit_order("0.000000271", "150")?).await,
        Response::Error { code: ErrorCode::Invalid, .. }
    ));
    assert!(!client.api.posted.contains(&"order"));
    let Response::OrderPlaced { placed } = client.handle(limit_order("0.00000027", "150")?).await
    else {
        return Err(io::Error::other("the order was not placed"));
    };
    assert_eq!(placed.id.as_deref(), Some("77"));
    assert_eq!(placed.filled.to_string(), "50");
    assert_eq!(placed.resting.map(|left| left.to_string()).as_deref(), Some("100"));
    // A positive HTTP status cannot vouch for an unreadable trading receipt.
    client.api.order_answer = Some(serde_json::json!(["unexpected"]));
    assert!(matches!(client.handle(limit_order("0.00000027", "150")?).await,
        Response::Error { code: ErrorCode::OutcomeUnknown, .. }));
    // more traded than ordered is not believed
    client.api.order_answer = Some(serde_json::json!({"order_id": "78", "trades": [{"qty": "151"}]}));
    assert!(matches!(client.handle(limit_order("0.00000027", "150")?).await,
        Response::Error { code: ErrorCode::OutcomeUnknown, .. }));
    for contradictory in [
        serde_json::json!({"id":77,"order_id":78,"market":"GRIN-BTC","side":"buy","trades":[],"resting_qty":"150"}),
        serde_json::json!({"id":77,"market":"GRIN-BTC","side":"sell","trades":[],"resting_qty":"150"}),
        serde_json::json!({"id":77,"market":"GRIN-BTC","side":"buy","error":"failed","trades":[],"resting_qty":"150"}),
        serde_json::json!({"id":77,"market":"GRIN-BTC","side":"buy","trades":[{"price":"0.00000028","qty":"50"}],"resting_qty":"100"}),
    ] {
        client.api.order_answer = Some(contradictory);
        assert!(matches!(client.handle(limit_order("0.00000027", "150")?).await,
            Response::Error { code: ErrorCode::OutcomeUnknown, .. }));
    }
    client.api.order_answer = Some(serde_json::json!({"id":77,"market":"GRIN-BTC","side":"buy",
        "price":"0.00000027","original_qty":"150","trades":null}));
    assert!(matches!(client.handle(limit_order("0.00000027", "150")?).await,
        Response::OrderReference { ref id, .. } if id == "77"));
    assert_eq!(client.api.posted.iter().filter(|call| **call == "order").count(), 8);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_lost_order_answer_is_unknown_and_a_refusal_is_final() -> io::Result<()> {
    let mut client = Client::new(SignedFixture {
        lost_order_response: true,
        ..Default::default()
    });
    assert!(matches!(client.handle(login(false)).await, Response::Session { active: true, .. }));
    assert!(matches!(
        client.handle(limit_order("0.00000027", "150")?).await,
        Response::Error { code: ErrorCode::OutcomeUnknown, .. }
    ));
    // the helper does not try again by itself
    assert_eq!(client.api.posted.iter().filter(|call| **call == "order").count(), 1);
    client.api.lost_order_response = false;
    client.api.refuse_order = true;
    assert!(matches!(
        client.handle(limit_order("0.00000027", "150")?).await,
        Response::Error { code: ErrorCode::Rejected, .. }
    ));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn open_orders_and_own_trades_are_listed_and_an_order_is_cancelled() -> io::Result<()> {
    let mut client = Client::new(SignedFixture::default());
    assert!(matches!(client.handle(login(false)).await, Response::Session { active: true, .. }));
    let Response::Orders { orders, checked_at } = client.handle(Request::Orders).await else {
        return Err(io::Error::other("orders"));
    };
    assert!(checked_at > 0);
    let order = orders.first().ok_or_else(|| io::Error::other("no order"))?;
    assert_eq!(order.id, "77");
    assert_eq!(order.qty_remaining.to_string(), "100");
    assert_eq!(order.qty.map(|qty| qty.to_string()).as_deref(), Some("150"));
    assert_eq!(order.time, Some(1_796_200_000));
    let Response::MyTrades { trades } = client.handle(Request::MyTrades).await else {
        return Err(io::Error::other("trades"));
    };
    let newest = trades.first().ok_or_else(|| io::Error::other("no trade"))?;
    assert_eq!((newest.time, newest.side, newest.maker), (1_796_200_000, Side::Buy, Some(false)));
    assert_eq!(trades.len(), 2);
    for bad in ["", "7/7", "../x"] {
        assert!(matches!(
            client.handle(Request::CancelOpenOrder { id: bad.into() }).await,
            Response::Error { code: ErrorCode::Invalid, .. }
        ));
    }
    assert!(!client.api.posted.contains(&"cancel_order"));
    assert!(matches!(
        client.handle(Request::CancelOpenOrder { id: "77".into() }).await,
        Response::Acknowledged
    ));
    assert!(client.api.posted.contains(&"cancel_order"));
    Ok(())
}

#[test]
fn partial_order_recovery_never_uses_a_conflicting_quantity_or_timestamp() -> io::Result<()> {
    use fly_paycore_exchange_pipe::{reconcile_submitted_order, Recovery};
    use serde_json::json;
    let Request::PlaceOrder { order } = limit_order("0.00000027", "4")? else {
        return Err(io::Error::other("limit order"));
    };
    let history = reply(r#"{"trades":[],"complete":true,"from":0,"through":221}"#, Some(221));
    let trades = model::recovery_trades(&history, &order.market)
        .map_err(|_| io::Error::other("trade history"))?;
    let orders = |rows| {
        let data = json!({"orders":rows, "complete":true, "checked_at":221});
        model::recovery_orders(&reply(&data.to_string(), Some(221)), &order.market)
    };
    let check = |page| reconcile_submitted_order(&order, 100, &page, &trades, 221, true);
    let row = json!({"id":7, "market":"GRIN-BTC", "side":"buy", "price":"0.00000027",
        "original_qty":"4", "qty":"4.0", "qty_remaining":"2", "time":101, "time_ms":101999});
    let partial = orders(vec![row.clone()]).map_err(|_| io::Error::other("partial"))?;
    assert!(matches!(check(partial), Recovery::Recognized(s) if s.filled.to_string() == "2"));
    let empty = orders(vec![]).map_err(|_| io::Error::other("empty"))?;
    assert_eq!(check(empty), Recovery::Absent);
    for (field, value) in [
        ("qty", json!("2")), ("qty", json!(null)), ("qty_remaining", json!("5")),
        ("time_ms", json!(100999)), ("time", json!("101")),
    ] {
        let mut bad = row.clone();
        bad.as_object_mut().ok_or_else(|| io::Error::other("order row"))?.insert(field.into(), value);
        assert!(matches!(orders(vec![bad]), Err(Failure::InvalidResponse)));
    }
    Ok(())
}

#[test]
fn failed_or_truncated_history_never_proves_absence() {
    for body in [
        r#"{"orders":[],"trades":[],"complete":true,"error":"failure"}"#,
        r#"{"orders":[],"trades":[],"complete":true,"success":false}"#,
    ] {
        let page = reply(body, Some(221));
        assert!(model::recovery_orders(&page, "GRIN-BTC").is_err());
        assert!(model::recovery_trades(&page, "GRIN-BTC").is_err());
    }
    for body in [
        r#"{"orders":[],"trades":[],"complete":true,"from":0,"through":221,"next_cursor":"abc"}"#,
        r#"{"orders":[],"trades":[],"complete":true,"from":0,"through":221,"has_more":true}"#,
    ] {
        let page = reply(body, Some(221));
        assert!(model::recovery_orders(&page, "GRIN-BTC").is_ok_and(|p| !p.complete));
        assert!(model::recovery_trades(&page, "GRIN-BTC").is_ok_and(|p| !p.complete));
    }
    let mixed_time = reply(r#"{"complete":true,"from":0,"through":221,"trades":[
        {"id":1,"market":"GRIN-BTC","side":"buy","price":"0.00000027","qty":"2","time":101,"time_ms":99000}
    ]}"#, Some(221));
    assert!(model::recovery_trades(&mixed_time, "GRIN-BTC").is_err());
}

#[test]
fn receipt_counts_only_distinct_executions() -> io::Result<()> {
    use serde_json::json;
    let Request::PlaceOrder { order } = limit_order("0.00000027", "4")? else {
        return Err(io::Error::other("limit order"));
    };
    let receipt = |second: serde_json::Value| {
        let data = json!({"id":24,"market":"GRIN-BTC","side":"buy","price":"0.00000027",
            "original_qty":"4","resting_qty":"0","trades":[
            {"id":71,"price":"0.00000027","qty":"2"},second]});
        reply(&data.to_string(), None)
    };
    for repeated in [
        json!({"id":71,"price":"0.00000027","qty":"2"}),
        json!({"id":"71","price":"0.00000026","qty":"2"}),
        json!({"trade_id":71,"price":"0.00000027","qty":"2"}),
        json!({"id":72,"trade_id":71,"price":"0.00000027","qty":"2"}),
    ] {
        let bad = receipt(repeated);
        assert!(matches!(model::placed(&bad, &order), Err(Failure::OutcomeUnknown)));
        assert_eq!(model::order_reference(&bad, &order).as_deref(), Some("24"));
    }
    let two = receipt(json!({"id":"72","price":"0.00000027","qty":"2"}));
    assert!(model::placed(&two, &order).is_ok_and(|placed| placed.filled == order.qty));
    Ok(())
}

#[test]
fn cancellation_ack_checks_the_body_and_order_id() {
    for body in ["", "{}", r#"{"ok":true,"order_id":77}"#, r#"{"status":"cancelled","id":"77"}"#] {
        assert_eq!(model::cancel_ack(&reply(body, None), "77"), Ok(()));
    }
    for body in [
        r#"{"error":"not cancelled"}"#, r#"{"success":false}"#, r#"{"status":"failed"}"#,
        r#"{"ok":true,"id":78}"#, r#"{"success":true,"id":77,"order_id":78}"#,
        r#"{"message":"unknown"}"#, "null", "not JSON",
    ] {
        assert_eq!(model::cancel_ack(&reply(body, None), "77"), Err(Failure::OutcomeUnknown));
    }
}

#[test]
fn an_order_list_with_an_unreadable_entry_is_refused_whole() {
    let broken = reply(
        r#"{"orders":[{"order_id":1,"market":"GRIN-BTC","side":"buy","price":"0.1","qty_remaining":"1"},{"order_id":2,"market":"GRIN-BTC","side":"hold","price":"0.1","qty_remaining":"1"}]}"#,
        Some(1),
    );
    assert!(matches!(model::open_orders(&broken), Err(Failure::InvalidResponse)));
    let missing = reply(r#"{"trades":[]}"#, Some(1));
    assert!(matches!(model::open_orders(&missing), Err(Failure::InvalidResponse)));
    let empty = reply(r#"{"orders":[]}"#, Some(1));
    assert!(matches!(model::open_orders(&empty), Ok(list) if list.is_empty()));
}

#[tokio::test]
async fn deposit_address_get_names_only_the_selected_network() -> io::Result<()> {
    let token = secret(TEST_TOKEN);
    for (asset, network, path) in [
        ("BTC", "", "/deposit-address/BTC"),
        ("USDT", "tron", "/deposit-address/USDT?network=tron"),
    ] {
        let (client, mut server) = tokio::io::duplex(4096);
        server.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
        ).await?;
        server.shutdown().await?;
        let call = AccountCall::DepositAddress { token: &token, asset, network };
        assert!(account_request(client, call).await.is_ok());
        let mut request = String::new();
        server.read_to_string(&mut request).await?;
        assert!(request.starts_with(&format!("GET {path} HTTP/1.1\r\nHost: {ONION}\r\n")));
        assert!(request.contains("\r\nAuthorization: Bearer synthetic-session-only\r\n"));
        assert!(request.ends_with("\r\n\r\n"));
    }
    let (client, mut server) = tokio::io::duplex(4096);
    let invalid = AccountCall::DepositAddress {
        token: &token, asset: "USDT", network: "tron&network=polygon",
    };
    assert!(matches!(account_request(client, invalid).await, Err(Failure::Unsupported)));
    assert_eq!(server.read_to_end(&mut Vec::new()).await?, 0);
    Ok(())
}

#[tokio::test]
async fn an_order_goes_out_as_the_exchange_reads_it_and_a_refusal_is_told_apart() -> io::Result<()> {
    let (client, mut server) = tokio::io::duplex(4096);
    let fixture = tokio::spawn(async move {
        // the header and the body arrive as separate writes
        let mut raw = Vec::new();
        while !raw.ends_with(b"}") {
            let mut part = [0; 1024];
            let count = server.read(&mut part).await?;
            if count == 0 {
                return Err(io::Error::other("the request ended early"));
            }
            raw.extend_from_slice(part.get(..count).ok_or_else(|| io::Error::other("overflow"))?);
        }
        let request = std::str::from_utf8(&raw).map_err(io::Error::other)?;
        assert!(request.starts_with("POST /orders HTTP/1.1\r\nHost: orkoswap.io\r\n"));
        assert!(request.contains("\r\nAuthorization: Bearer synthetic-session-only\r\n"));
        assert!(request.ends_with(
            r#"{"market":"GRIN-BTC","side":"sell","price":"0.0000004","qty":"75.5"}"#
        ));
        server
            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: 21\r\n\r\n{\"error\":\"too small\"}")
            .await?;
        server.shutdown().await
    });
    let order = fly_paycore_exchange_pipe::LimitOrder {
        market: "GRIN-BTC".into(),
        side: Side::Sell,
        price: "0.0000004".parse().map_err(io::Error::other)?,
        qty: "75.5".parse().map_err(io::Error::other)?,
    };
    let token = secret(TEST_TOKEN);
    let answer = crate::account_request_to(
        client,
        "orkoswap.io",
        AccountCall::PlaceOrder { token: &token, order: &order },
    )
    .await;
    assert!(matches!(answer, Err(Failure::Rejected)));
    fixture.await.map_err(io::Error::other)??;
    Ok(())
}

/// Reads the public market list straight from the exchange. It needs the
/// network and shows this machine's address to the exchange, so it runs
/// only when asked for by name.
#[cfg(feature = "native-tor")]
#[tokio::test]
#[ignore = "talks to the live exchange without Tor"]
async fn live_direct_route_reads_the_public_markets() -> io::Result<()> {
    let mut api = crate::DirectApi::new().map_err(|_| io::Error::other("tls"))?;
    let reply = api
        .fetch(Endpoint::Markets)
        .await
        .map_err(|failure| io::Error::other(format!("{failure:?}")))?;
    let markets = model::markets(&reply).map_err(|_| io::Error::other("markets"))?;
    assert!(markets.iter().any(|market| market.name == "GRIN-BTC"));
    Ok(())
}
