//! Presentation of exchange snapshots, order books and balances.
//! Orders and funding requests remain in the controller.
use super::*;

pub(super) use fly_ui_rules::market::{fresh_book, market_name, safe_asset, safe_decimal};

pub(super) fn quote(value: &Value, detail: Option<&Value>, now: u64) -> Option<ExchangeQuote> {
    let market = market_name(field(value, "name"))?;
    let base = safe_asset(field(value, "base"))?;
    let asset = safe_asset(field(value, "quote"))?;
    if base != "GRIN" || format!("{base}-{asset}") != market {
        return None;
    }
    let detail = detail.unwrap_or(&Value::Null);
    let traded_at = detail
        .get("traded_at")
        .and_then(Value::as_u64)
        .filter(|time| *time != 0 && *time <= now && now.saturating_sub(*time) <= 86_400);
    let checked_at = detail
        .get("checked_at")
        .and_then(Value::as_u64)
        .filter(|time| *time != 0 && *time <= now && now.saturating_sub(*time) <= 86_400);
    let (words, rate, at, stale) = match (field(detail, "status"), traded_at, checked_at) {
        ("recent", Some(time), Some(_)) => {
            let price = safe_decimal(field(detail, "price"))?;
            let clock = crate::sync::clock(time);
            (
                format!("≈ {price} {asset} · OrkoSwap · {clock}"),
                price,
                clock,
                now.saturating_sub(time) > 900,
            )
        }
        ("no_recent_trades", _, Some(time)) => {
            let clock = crate::sync::clock(time);
            let words = tr("No trades in the last 24 hours", "Сделок за сутки не было");
            (format!("{words} · OrkoSwap · {clock}"), "", String::new(), true)
        }
        _ => (
            tr("Exchange quote unavailable", "Котировка биржи недоступна").to_owned(),
            "",
            String::new(),
            true,
        ),
    };
    let shown = |key| view::price_text(field(value, key), asset).unwrap_or_default();
    Some(ExchangeQuote {
        market: market.into(),
        asset: asset.into(),
        message: words.into(),
        stale,
        rate: rate.into(),
        at: at.into(),
        last: shown("last_price").into(),
        bid: shown("best_bid").into(),
        ask: shown("best_ask").into(),
        checked: checked_at.map(crate::sync::clock).unwrap_or_default().into(),
    })
}

/// Fills the tables of the market the owner is looking at: the chosen one,
/// or the first listed while nothing is chosen.
pub(super) fn show_market(app: &App) {
    let m = app.global::<Marketplace>();
    let wanted = m.get_market_name();
    let quotes = m.get_quotes();
    let chosen = quotes
        .iter()
        .find(|quote| quote.market == wanted)
        .or_else(|| quotes.iter().next());
    let Some(quote) = chosen else {
        m.set_chosen(ExchangeQuote::default());
        m.set_book_known(false);
        m.set_book_asks(model(Vec::new()));
        m.set_book_bids(model(Vec::new()));
        m.set_book_buy_share(0);
        m.set_tape(model(Vec::new()));
        m.set_tape_line("".into());
        m.set_funds_base("".into());
        m.set_funds_quote("".into());
        return;
    };
    if quote.market != wanted {
        m.set_market_name(quote.market.clone());
    }
    let now = unix_now();
    let (book, tape) = STATE.with_borrow(|state| {
        let detail = state.market_details.get(quote.market.as_str());
        (
            detail.filter(|row| fresh_book(row, now)).and_then(|row| view::book(row, &quote.asset)),
            detail.map(|detail| view::tape(detail, &quote.asset, now)),
        )
    });
    m.set_book_known(book.is_some());
    m.set_book_turn(m.get_book_turn().wrapping_add(1));
    let (asks, bids, share) = book.map_or((Vec::new(), Vec::new(), 0), |book| {
        (book.asks, book.bids, book.buy_share)
    });
    m.set_book_asks(model(asks));
    m.set_book_bids(model(bids));
    m.set_book_buy_share(share);
    let (rows, line) = tape.map_or((Vec::new(), String::new()), |tape| (tape.rows, tape.line));
    m.set_tape(model(rows));
    m.set_tape_line(line.into());
    // A total balance may include locked funds. Only use an explicit free amount.
    let held = |asset: &str| {
        STATE
            .with_borrow(|state| state.free.get(asset).cloned())
            .map(SharedString::from)
            .unwrap_or_default()
    };
    m.set_funds_base(held("GRIN"));
    m.set_funds_quote(held(&quote.asset));
    m.set_chosen(quote);
}

/// What an amount takes from the book kept here, all of it, while it is fresh.
pub(super) fn book_sweep(market: &str, asset: &str, buy: bool, typed: &str, money: bool, own: Option<&str>) -> crate::ui::BookSweep {
    if let Some(price) = own {
        return fly_ui_rules::market::at_price(asset, buy, typed, money, price).map(sweep_shown).unwrap_or_default();
    }
    let now = unix_now();
    STATE.with_borrow(|state| {
        let Some(detail) = state.market_details.get(market).filter(|row| fresh_book(row, now)) else {
            return crate::ui::BookSweep { state: 3, ..Default::default() };
        };
        let count = if money { fly_ui_rules::market::sweep_money } else { fly_ui_rules::market::sweep };
        count(detail, asset, buy, typed).map(sweep_shown).unwrap_or_default()
    })
}

pub(crate) fn sweep_shown(it: fly_ui_rules::market::Sweep) -> crate::ui::BookSweep {
    crate::ui::BookSweep {
        state: if it.enough { 1 } else { 2 },
        held: it.held.into(), total: it.total.into(), average: it.average.into(), last: it.last.into(), shift: it.shift.into(),
        order_qty: it.order_qty.into(), order_price: it.order_price.into(), order_needs: it.order_needs.into(),
        steep: it.steep, reached: i32::try_from(it.reached).unwrap_or(i32::MAX),
    }
}

/// The two sides of the price on the main page: USDT, or the first market
/// there is, and BTC when that is another market with a price of its own.
pub(super) fn price_sides(quotes: &[ExchangeQuote]) -> (String, String) {
    let words = |quote: &ExchangeQuote| format!("{} {}", quote.last, quote.asset);
    let priced = || quotes.iter().filter(|quote| !quote.last.is_empty());
    let Some(first) = priced().min_by_key(|quote| u8::from(quote.asset.as_str() != "USDT")) else { return Default::default() };
    let other = priced().find(|quote| quote.asset == "BTC" && first.asset != "BTC").map(words);
    (words(first), other.unwrap_or_default())
}

pub(super) fn listing_quote(price: &str, quote: &ExchangeQuote) -> Option<String> {
    let sum = fly_ui_rules::market::worth(&price.replace('\u{202f}', ""), &quote.rate);
    (!sum.is_empty()).then(|| format!("≈ {sum} {} · OrkoSwap · {}", quote.asset, quote.at))
}

fn exchange_operation(value: &Value) -> &'static str {
    let step = field(value, "stage");
    let kind = field(value, "kind");
    if matches!(kind, "deposit" | "withdrawal") {
        return match (kind, step) {
            ("deposit", "review") => tr("Review deposit", "Проверьте ввод средств"),
            ("withdrawal", "review") => tr("Review withdrawal", "Проверьте вывод средств"),
            ("deposit", "starting") => tr("Deposit in progress", "Идёт ввод средств"),
            ("withdrawal", "starting") => tr("Withdrawal in progress", "Идёт вывод средств"),
            (_, "awaiting_chain") => {
                tr("Waiting for the verified chain", "Ожидаем проверенную цепь")
            }
            (_, "submitted") if field(value, "receipt") == "failed" => tr(
                "The exchange reports that this withdrawal failed",
                "Биржа сообщает, что этот вывод не удался",
            ),
            (_, "submitted") if field(value, "receipt") == "needs_review" => tr(
                "The exchange is reviewing this withdrawal",
                "Биржа проверяет этот вывод",
            ),
            (_, "submitted") => tr(
                "Submitted, awaiting confirmation",
                "Передано, ожидаем подтверждения",
            ),
            (_, "unknown") => tr("Transfer outcome is unknown", "Исход перевода неизвестен"),
            (_, "confirmed") => tr("Transfer confirmed by the wallet", "Перевод подтверждён кошельком"),
            ("withdrawal", "cancelled") if flag(value, "closed") => tr(
                "Withdrawal closed in the wallet. If the exchange still sends it, the coins will arrive as usual.",
                "Вывод закрыт в кошельке. Если биржа всё же отправит его, монеты придут как обычно.",
            ),
            (_, "cancelled") => tr("Transfer cancelled", "Перевод отменён"),
            (_, "offered") => tr("Waiting for the unsigned offer to expire", "Ждём истечения предложения без подписи"),
            _ => "",
        };
    }
    match (step, field(value, "state")) {
        (_, "outcome_unknown") => tr("Order outcome is unknown", "Исход заявки неизвестен"),
        ("deposit", _) => tr("Deposit in progress", "Идёт ввод средств"),
        ("order", "partial") => tr("Partially filled order", "Заявка исполнена частично"),
        ("order", _) => tr("Order in progress", "Идёт исполнение заявки"),
        ("execution", _) => tr("Executing exchange", "Идёт обмен"),
        ("withdrawal", "manual") => tr(
            "Waiting for the exchange operator",
            "Ожидаем оператора биржи",
        ),
        ("withdrawal", _) => tr("Withdrawal in progress", "Идёт вывод средств"),
        _ => "",
    }
}

fn exchange_review(value: &Value) -> Option<Vec<ExchangeLine>> {
    if field(value, "stage") != "review" {
        return None;
    }
    let amount = safe_decimal(field(value, "amount"))?;
    let fee = safe_decimal(field(value, "fee"))?;
    let row = |label: &str, number: &str| ExchangeLine {
        asset: label.into(),
        value: format!("{number} GRIN").into(),
        stale: false,
    };
    let mut rows = vec![
        row(tr("Amount", "Сумма"), amount),
        row(tr("Fee", "Комиссия"), fee),
    ];
    match field(value, "kind") {
        "deposit" => {
            let debit = safe_decimal(field(value, "debit"))?;
            rows.push(row(tr("Total debit", "Всего к списанию"), debit));
        }
        "withdrawal" => {
            let receive = safe_decimal(field(value, "receive"))?;
            let expires = value.get("expires_at").and_then(Value::as_u64)?;
            if expires <= unix_now() {
                return None;
            }
            rows.push(row(tr("You get", "Получаете"), receive));
            rows.push(ExchangeLine {
                asset: tr("Expires", "Истекает").into(),
                value: crate::sync::clock(expires).into(),
                stale: false,
            });
        }
        _ => return None,
    }
    Some(rows)
}

fn show_address(m: &Marketplace<'_>, result: &Value) {
    let Some(query) = result.get("query").and_then(Value::as_u64) else { return };
    if !m.get_address_open() || m.get_address_query().parse::<u64>() != Ok(query)
        || flag(result, "waiting") || !m.get_address_value().is_empty()
    {
        return;
    }
    let address = field(result, "address");
    let minimum = safe_decimal(field(result, "minimum")).filter(|s| s.bytes().any(|c| matches!(c, b'1'..=b'9')));
    if let Some(minimum) = minimum.filter(|_| {
        field(result, "asset") == m.get_address_asset().as_str()
            && field(result, "network") == m.get_address_network().as_str()
            && (26..=108).contains(&address.len()) && address.bytes().all(|c| c.is_ascii_alphanumeric())
    }) {
        m.set_address_minimum(minimum.into());
        m.set_address_value(address.into());
    } else {
        m.set_address_query("".into());
        m.set_address_failed(true);
    }
}

pub(super) fn show_exchange(app: &App, value: &Value) {
    let m = app.global::<Marketplace>();
    let available = flag(value, "available");
    let enabled = available && flag(value, "enabled");
    let ready = enabled && field(value, "phase") == "ready";
    let signed_in = ready && flag(value, "signed_in");
    m.set_exchange_available(available);
    m.set_exchange_enabled(enabled);
    m.set_exchange_ready(ready);
    m.set_exchange_worker_busy(enabled && flag(value, "busy"));
    m.set_exchange_phase(
        match field(value, "phase") {
            "ready" if ready => "ready",
            "starting" if enabled => "starting",
            "unavailable" if enabled => "unavailable",
            _ => "off",
        }
        .into(),
    );
    m.set_exchange_reason(
        match field(value, "reason") {
            "exchange_storage" => "exchange_storage",
            "exchange_transport" => "exchange_transport",
            "exchange_direct_consent" if enabled => "exchange_direct_consent",
            _ => "",
        }
        .into(),
    );
    m.set_exchange_route(
        match field(value, "route") {
            "tor" if enabled => "tor",
            "direct" if enabled => "direct",
            _ => "offline",
        }
        .into(),
    );
    m.set_signed_in(signed_in);
    if !enabled || signed_in {
        m.set_login_open(false);
        m.set_register_open(false);
    }
    m.set_exchange_direct_only(enabled && flag(value, "direct_only"));
    m.set_remembered_exchange_login(enabled && flag(value, "remembered"));
    m.set_exchange_logout_status(
        match field(value, "logout") {
            phase @ ("pending" | "confirmed" | "unconfirmed" | "forgotten") if enabled => phase,
            _ => "",
        }.into(),
    );
    let actions = value.get("actions").unwrap_or(&Value::Null);
    m.set_can_address(signed_in && flag(actions, "deposit_address"));
    if !signed_in || matches!(field(value, "logout"), "pending" | "unconfirmed") {
        m.invoke_close_address();
    } else if let Some(result) = value.get("deposit_result") {
        show_address(&m, result);
    }
    let operation = value.get("operation").unwrap_or(&Value::Null);
    let draft_id = field(operation, "draft_id");
    let review = if signed_in && !draft_id.is_empty() {
        exchange_review(operation)
    } else {
        None
    };
    let reviewed = review.is_some();
    m.set_funding_draft_id(if reviewed { draft_id } else { "" }.into());
    m.set_can_snapshot(ready && flag(actions, "snapshot"));
    m.set_can_market(ready && flag(actions, "market"));
    m.set_can_login(ready && flag(actions, "login"));
    m.set_can_deposit(signed_in && flag(actions, "deposit"));
    m.set_can_confirm_deposit(
        reviewed && field(operation, "kind") == "deposit" && flag(actions, "confirm_deposit"),
    );
    m.set_can_cancel_deposit(reviewed && field(operation, "kind") == "deposit" && flag(actions, "cancel_deposit"));
    m.set_can_withdraw(signed_in && flag(actions, "withdraw"));
    let funding = value.get("funding").unwrap_or(&Value::Null);
    m.set_funding_reason(
        match field(funding, "reason") {
            reason @ ("operation" | "other_account" | "offline" | "test_network" | "no_snapshot" | "closed" | "deposit_closed"
            | "withdrawal_closed") if signed_in => reason,
            _ => "",
        }
        .into(),
    );
    m.set_can_order(signed_in && flag(actions, "order"));
    m.set_can_orders(signed_in && flag(actions, "orders"));
    m.set_can_trade(signed_in && flag(actions, "trade"));
    show_trading(app, value, signed_in);
    show_tor_withdrawals(&m, value.get("by_tor").filter(|_| signed_in));
    m.set_can_confirm_order(signed_in && flag(actions, "confirm_order"));
    m.set_can_confirm_withdraw(
        reviewed && field(operation, "kind") == "withdrawal" && flag(actions, "confirm_withdraw"),
    );
    m.set_can_cancel_withdraw(reviewed && field(operation, "kind") == "withdrawal" && flag(actions, "cancel_withdraw"));
    m.set_minimum_deposit(
        safe_decimal(field(value, "minimum_deposit"))
            .unwrap_or_default()
            .into(),
    );
    m.set_withdraw_fee(
        safe_decimal(field(value, "withdraw_fee"))
            .unwrap_or_default()
            .into(),
    );
    let fee_change = value.get("withdraw_fee_change").filter(|_| enabled);
    let expected = fee_change.and_then(|change| safe_decimal(field(change, "expected")));
    let offered = fee_change.and_then(|change| safe_decimal(field(change, "offered")));
    m.set_withdraw_fee_expected(expected.unwrap_or_default().into());
    m.set_withdraw_fee_offered(offered.unwrap_or_default().into());
    m.set_withdraw_fee_cancelled(fee_change.is_some_and(|change| flag(change, "cancelled")));
    m.set_exchange_review(model(review.unwrap_or_default()));
    let stage = field(operation, "stage");
    let pending = matches!(stage, "unknown" | "starting" | "offered" | "awaiting_chain" | "submitted");
    m.set_can_recheck_funding(signed_in && pending);
    let close_after = operation.get("close_after").and_then(Value::as_u64)
        .filter(|_| signed_in && field(operation, "kind") == "withdrawal");
    m.set_can_close_funding(close_after == Some(0));
    m.set_close_funding_wait(close_after.filter(|wait| *wait > 0)
        .map(super::super::span_words).unwrap_or_default().into());
    m.set_close_funding_held(close_after == Some(0) && flag(operation, "close_held"));
    let unsigned = operation.get("unsigned_expires").and_then(Value::as_u64)
        .filter(|_| enabled && field(operation, "kind") == "withdrawal"
            && matches!(stage, "unknown" | "offered" | "starting"));
    m.set_exchange_operation(if let Some(end) = unsigned {
        let wait = super::super::span_words(end.saturating_sub(unix_now()));
        format!("{} · {}", tr("Waiting for the unsigned offer to expire",
            "Ждём истечения предложения без подписи"), wait).into()
    } else if enabled {
        exchange_operation(operation).into()
    } else {
        "".into()
    });
    let direction = match field(operation, "kind") {
        "deposit" if enabled => "deposit",
        "withdrawal" if enabled => "withdrawal",
        _ => "",
    };
    let order_active = m.get_has_draft() || m.get_placed_state() == "unknown";
    m.set_exchange_progress(match direction {
        "deposit" if pending || reviewed => 1,
        "withdrawal" if pending || reviewed => 3,
        _ if order_active => 2,
        _ => 0,
    });
    m.set_exchange_deposit_confirmed(direction == "deposit" && stage == "confirmed");
    let retry = value
        .get("retry_after_secs")
        .and_then(Value::as_u64)
        .filter(|seconds| *seconds > 0);
    m.set_exchange_retry(retry.map(super::super::span_words).unwrap_or_default().into());
    if let Some(message) = value
        .get("problem")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
    {
        // before the sign-in there is only one thing to be wrong
        let code = safe_exchange_error(message);
        m.set_exchange_error(if code == "invalid" && !signed_in { "login" } else { code }.into());
    } else if retry.is_none() && m.get_exchange_error() == "rate_limited" {
        m.set_exchange_error("".into());
    }
    if !enabled {
        m.set_exchange_open(false);
        STATE.with_borrow_mut(|state| {
            state.market_details.clear();
            state.markets.clear();
            state.exchange_snapshot_at = 0;
            state.next_snapshot = None;
            state.next_book = None;
            state.refresh = Refresh::Idle;
        });
    }
    STATE.with_borrow_mut(|state| {
        // the funds no order holds; the key read above says only whether the exchange can be used
        state.free = value
            .get("free")
            .and_then(Value::as_object)
            .filter(|_| signed_in)
            .into_iter()
            .flatten()
            .take(30)
            .filter_map(|(asset, amount)| {
                Some((
                    safe_asset(asset)?.to_owned(),
                    safe_decimal(amount.as_str()?)?.to_owned(),
                ))
            })
            .collect();
    });
    let snapshot = value.get("snapshot").unwrap_or(value);
    let checked_at = snapshot
        .get("checked_at")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let now = unix_now();
    let quotes = STATE.with_borrow_mut(|state| {
        if !enabled {
            return Vec::new();
        }
        if let Some(detail) = value.get("market") {
            if let Some(name) = market_name(field(detail, "market")) {
                if state.market_details.len() < 30 || state.market_details.contains_key(name) {
                    state.market_details.insert(name.to_owned(), detail.clone());
                }
            }
        }
        let quotes = snapshot
            .get("markets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(30)
            .filter_map(|row| quote(row, state.market_details.get(field(row, "name")), now))
            .collect::<Vec<_>>();
        state.exchange_snapshot_at = checked_at;
        state.markets = quotes
            .iter()
            .map(|quote| quote.market.to_string())
            .collect();
        quotes
    });
    let statuses = snapshot
        .get("assets")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .take(30)
        .filter_map(|(key, data)| exchange_asset_status(key, data))
        .collect::<Vec<_>>();
    let balances = value
        .get("balances")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .take(30)
        .filter_map(|(key, data)| {
            Some(ExchangeLine {
                asset: safe_asset(key)?.into(),
                value: safe_decimal(data.as_str()?)?.into(),
                stale: false,
            })
        })
        .collect::<Vec<_>>();
    // The tile on the main page: the last price, in USDT where the exchange has it
    let (tile, other) = if enabled { price_sides(&quotes) } else { Default::default() };
    m.set_price_line(tile.into());
    m.set_price_btc(other.into());
    let last = |asset: &str| quotes.iter().find(|quote| enabled && quote.asset == asset && !quote.last.is_empty());
    m.set_last_usdt(last("USDT").map(|quote| quote.last.clone()).unwrap_or_default());
    m.set_last_btc(last("BTC").map(|quote| quote.last.clone()).unwrap_or_default());
    // the time belongs to the trade whose price is shown; the time of a look at the market is not one
    m.set_last_at(last("USDT").or_else(|| last("BTC"))
        .filter(|quote| view::price_text(&quote.rate, &quote.asset).is_some_and(|price| price == quote.last.as_str()))
        .map(|quote| quote.at.clone()).unwrap_or_default());
    m.set_quotes(model(if enabled { quotes } else { Vec::new() }));
    m.set_exchange_status(model(if enabled { statuses } else { Vec::new() }));
    let held: Vec<ExchangeLine> = balances
        .iter()
        .filter(|line| line.value.chars().any(|c| c.is_ascii_digit() && c != '0'))
        .cloned()
        .collect();
    m.set_exchange_held(model(if signed_in { held } else { Vec::new() }));
    m.set_exchange_balances(model(if signed_in { balances } else { Vec::new() }));
    show_market(app);
    // A request that waited for the exchange goes now, if it can
    send_pending_funding(app);
    send_pending_ask(app);
}

/// A `grin1` address as the host gives it; anything else is not shown.
fn grin_address(text: &str) -> Option<&str> {
    (text.len() == 63 && text.starts_with("grin1") && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())).then_some(text)
}

fn show_tor_withdrawals(m: &Marketplace<'_>, value: Option<&Value>) {
    let draft = value.and_then(|v| v.get("draft")).and_then(|draft| {
        let sum = |name| safe_decimal(field(draft, name)).unwrap_or_default();
        let (fee, receive) = (sum("fee"), sum("receive"));
        Some(TorDraftView {
            id: Some(field(draft, "draft_id")).filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))?.into(),
            amount: safe_decimal(field(draft, "amount"))?.into(),
            address: grin_address(field(draft, "address"))?.into(),
            own: flag(draft, "own"),
            ready: flag(draft, "ready") && !fee.is_empty() && !receive.is_empty(),
            fee: fee.into(),
            receive: receive.into(),
        })
    });
    m.set_tor_draft(draft.unwrap_or_default());
    // the host says it until the next one is prepared
    if let Some(code) = match value.map(|v| field(v, "said")) {
        Some("code") => Some("tor_code"),
        Some("refused") => Some("tor_refused"),
        Some("session") => Some("session_expired"),
        Some("not_sent") => Some("tor_not_sent"),
        Some("no_terms") => Some("tor_no_terms"),
        _ => None,
    } {
        m.set_tor_error(code.into());
    }
    let rows = value.and_then(|v| v.get("list")).and_then(Value::as_array).into_iter().flatten().take(12).filter_map(|one| {
        Some(TorWithdrawalRow {
            key: Some(field(one, "key")).filter(|key| (1..=64).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric()))?.into(),
            awaited: flag(one, "awaited"),
            other: flag(one, "other"),
            over: flag(one, "over"),
            closable: flag(one, "closable"),
            receive: safe_decimal(field(one, "receive"))?.into(),
            address: grin_address(field(one, "address"))?.into(),
            own: flag(one, "own"),
            stand: match field(one, "stand") {
                word @ ("requested" | "sending" | "needs_review" | "sent" | "failed" | "absent") => word,
                _ => "unknown",
            }.into(),
            answered: flag(one, "answered"),
        })
    }).collect::<Vec<_>>();
    m.set_tor_withdrawals(model(rows));
}

fn pair(value: &str) -> Option<(&str, &str)> {
    let (base, quote) = value.split_once('-')?;
    Some((safe_asset(base)?, safe_asset(quote)?))
}

fn buying(value: &Value) -> Option<bool> {
    match field(value, "side") {
        "buy" => Some(true),
        "sell" => Some(false),
        _ => None,
    }
}

/// The owner's order under review, how the last one ended, the open orders
/// and the latest trades, as the host passed them.
fn show_trading(app: &App, value: &Value, signed_in: bool) {
    let m = app.global::<Marketplace>();
    let draft = value.get("order").filter(|_| signed_in).and_then(|order| {
        let (_, quote) = pair(field(order, "market"))?;
        let needs = order.get("needs")?;
        Some(OrderDraft {
            market: field(order, "market").replace('-', " / ").into(),
            buy: buying(order)?,
            price: safe_decimal(field(order, "price"))?.into(),
            qty: safe_decimal(field(order, "qty"))?.into(),
            total: safe_decimal(field(order, "total"))?.into(),
            asset: quote.into(),
            needs: format!(
                "{} {}",
                safe_decimal(field(needs, "amount"))?,
                safe_asset(field(needs, "asset"))?
            )
            .into(),
        })
    });
    m.set_has_draft(draft.is_some());
    m.set_order_draft_id(value.pointer("/order/draft_id").and_then(Value::as_str).unwrap_or_default().into());
    m.set_draft(draft.unwrap_or_default());
    let placed = value.get("placed").filter(|_| signed_in);
    let text = |key| {
        placed
            .and_then(|placed| safe_decimal(field(placed, key)))
            .unwrap_or_default()
    };
    m.set_placed_state(
        match placed.map(|placed| field(placed, "state")) {
            Some("placed") => "placed",
            Some("unknown") => "unknown",
            Some("other_account") => "other_account",
            Some("absent") => "absent",
            Some("closed_unproved") => "closed",
            Some("rejected") => "rejected",
            Some("failed") => "failed",
            _ => "",
        }
        .into(),
    );
    show_order_close(&m, value.get("order_close").filter(|_| signed_in).unwrap_or(&Value::Null));
    m.set_placed_filled(text("filled").into());
    m.set_placed_resting(text("resting").into());
    let listed = value
        .get("orders")
        .filter(|_| signed_in)
        .and_then(|orders| orders.get("list"))
        .and_then(Value::as_array);
    m.set_orders_known(listed.is_some());
    let orders = listed
        .into_iter()
        .flatten()
        .take(200)
        .filter_map(|order| {
            let id = field(order, "id");
            let market = field(order, "market");
            let (_, quote) = pair(market)?;
            if id.is_empty() || id.len() > 64 || !id.bytes().all(|byte| byte.is_ascii_alphanumeric())
            {
                return None;
            }
            Some(OpenOrderRow {
                id: id.into(),
                market: market.replace('-', " / ").into(),
                buy: buying(order)?,
                price: view::price_text(field(order, "price"), quote)?.into(),
                left: safe_decimal(field(order, "qty_remaining"))?.into(),
            })
        })
        .collect::<Vec<_>>();
    m.set_orders(model(orders));
    let trades = value
        .get("own_trades")
        .filter(|_| signed_in)
        .and_then(Value::as_array);
    m.set_own_trades_known(trades.is_some());
    let now = unix_now();
    let rows = trades
        .into_iter()
        .flatten()
        .take(200)
        .filter_map(|trade| {
            let market = field(trade, "market");
            let (_, quote) = pair(market)?;
            Some(OwnTradeRow {
                time: view::when(trade.get("time").and_then(Value::as_u64)?, now).into(),
                market: market.replace('-', " / ").into(),
                buy: buying(trade)?,
                price: view::price_text(field(trade, "price"), quote)?.into(),
                qty: safe_decimal(field(trade, "qty"))?.into(),
            })
        })
        .collect::<Vec<_>>();
    m.set_own_trades(model(rows));
}

/// An order whose answer was lost: what is missing before the owner may close it.
fn show_order_close(m: &Marketplace<'_>, value: &Value) {
    let terms = (|| {
        let (_, quote) = pair(field(value, "market"))?;
        let side = if buying(value)? { tr("Buy", "Купить") } else { tr("Sell", "Продать") };
        Some(format!("{side} · {} GRIN · {} {quote}",
            safe_decimal(field(value, "qty"))?, safe_decimal(field(value, "price"))?))
    })();
    let wait = value.get("wait").and_then(Value::as_u64).unwrap_or(0);
    let step = match (&terms, field(value, "check")) {
        // what cannot be shown cannot be agreed to
        (None, _) => "",
        (_, "listed") => "listed",
        (_, "clear") if flag(value, "complete") => "clear",
        (_, "clear") => "cut",
        _ if wait > 0 => "wait",
        _ => "check",
    };
    m.set_order_close(step.into());
    m.set_order_close_wait(if step == "wait" { super::super::span_words(wait) } else { String::new() }.into());
    m.set_order_close_terms(terms.unwrap_or_default().into());
}

fn exchange_asset_status(asset: &str, value: &Value) -> Option<ExchangeLine> {
    let asset = safe_asset(asset)?;
    let deposit = match field(value, "deposit") {
        "open" | "ok" => tr("Deposits open", "Ввод открыт"),
        "closed" | "disabled" => tr("Deposits closed", "Ввод закрыт"),
        _ => tr("Deposit status unknown", "Статус ввода неизвестен"),
    };
    let withdrawal = match field(value, "withdrawal") {
        "open" | "ok" => tr("Withdrawals open", "Вывод открыт"),
        "closed" | "disabled" => tr("Withdrawals closed", "Вывод закрыт"),
        _ => tr("Withdrawal status unknown", "Статус вывода неизвестен"),
    };
    let reserves = match field(value, "reserves") {
        "covered" => tr(
            "Reserves covered, according to OrkoSwap",
            "Резервы покрыты, по данным OrkoSwap",
        ),
        "shortfall" | "not_covered" => tr(
            "Reserves short, according to OrkoSwap",
            "Резервов недостаточно, по данным OrkoSwap",
        ),
        _ => tr("Reserve status unknown", "Состояние резервов неизвестно"),
    };
    Some(ExchangeLine {
        asset: asset.into(),
        value: format!("{deposit} · {withdrawal} · {reserves}").into(),
        stale: false,
    })
}
