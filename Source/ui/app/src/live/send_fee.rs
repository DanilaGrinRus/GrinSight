//! Keep the displayed fee tied to the entered amount, flags and inputs.
use super::{amount, amount_error, chosen_params, client, fill, json, say, sheet_error, spawn, tr, with, App, ComponentHandle, SharedString, Value, QUICK, REFRESH};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq, Eq)]
struct Request {
    entered: u64,
    inputs: Option<(Vec<String>, bool)>,
    includes_fee: bool,
    auto_fee: bool,
    retry: Option<String>,
}

impl Request {
    fn from_form(app: &App, entered: u64) -> Result<Self, &'static str> {
        Ok(Self {
            entered,
            inputs: with(|f| chosen_params(&f.outputs, &f.picked, app.get_spend_kept()))?,
            includes_fee: app.get_send_includes_fee(),
            auto_fee: app.get_send_auto_fee(),
            retry: with(|f| f.retry.as_ref().map(|retry| retry.op.clone())),
        })
    }

    fn write(&self, params: &mut Value) {
        let Some(fields) = params.as_object_mut() else { return };
        fields.insert("amount_includes_fee".into(), json!(self.includes_fee));
        fields.insert("auto_fee".into(), json!(self.auto_fee));
        if let Some((inputs, spend_kept)) = &self.inputs {
            fields.insert("inputs".into(), json!(inputs));
            if *spend_kept {
                fields.insert("spend_kept".into(), json!(true));
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Quote {
    entered: u64,
    amount: u64,
    fee: u64,
    debit: u64,
}

impl Quote {
    fn read(value: &Value, request: &Request) -> Option<Self> {
        let number = |key| value.get(key).and_then(Value::as_str)?.parse::<u64>().ok();
        let quote = Self { entered: number("entered")?, amount: number("amount")?, fee: number("fee")?, debit: number("debit")? };
        let entered = if request.includes_fee { quote.debit } else { quote.amount };
        if quote.amount == 0
            || quote.amount.checked_add(quote.fee) != Some(quote.debit)
            || entered != quote.entered
            || entered > request.entered
            || (entered != request.entered && !request.auto_fee)
        {
            return None;
        }
        Some(quote)
    }
}

#[derive(Default)]
pub(super) struct Preview {
    requested: Option<Request>,
    shown: Option<Quote>,
    revision: u64,
    reading: bool,
    retry_after: Option<Instant>,
}

impl Preview {
    fn covers(&self, request: Option<&Request>, now: Instant) -> bool {
        request.is_some() && self.requested.as_ref() == request
            && (self.reading || self.shown.is_some() || self.retry_after.is_some_and(|when| now < when))
    }
}

pub(super) fn attach(app: &App) {
    app.on_limit_send_precision(|typed| limit_precision(&typed).into());
    app.on_send_memo_amount(|amount, memo| memo_amount(&amount, &memo).into());
    app.on_send_memo_matches(|amount, memo| memo_matches(&amount, &memo));
    let share_app = app.as_weak();
    app.on_use_send_share(move |typed| share_app.upgrade().is_some_and(|app| use_share(&app, &typed)));
    let weak = app.as_weak();
    app.on_send_quote(move || {
        // Start immediately. read() already coalesces intermediate edits.
        if let Some(app) = weak.upgrade() { update(&app, false); }
    });
}

fn limit_precision(typed: &str) -> String {
    let mut after_separator = false;
    let mut digits = 0u8;
    typed.chars().filter(|ch| {
        if matches!(*ch, '.' | ',') {
            after_separator = true;
        }
        if after_separator && ch.is_ascii_digit() {
            digits = digits.saturating_add(1);
            return digits <= 9;
        }
        true
    }).collect()
}

/// 0.5.3: a MEMO of an exchange such as Gate: the decimals of the amount,
/// one to nine digits (GRIN has nine places).
fn memo_digits(memo: &str) -> Option<&str> {
    let memo = memo.trim();
    (1..=9).contains(&memo.len()).then_some(memo).filter(|m| m.bytes().all(|b| b.is_ascii_digit()))
}

/// The amount with the whole GRIN as typed and the MEMO as its decimals;
/// empty when the MEMO cannot be decimals of a GRIN amount.
fn memo_amount(amount: &str, memo: &str) -> String {
    let Some(memo) = memo_digits(memo) else { return String::new() };
    let whole = amount.trim().split(['.', ',']).next().unwrap_or("")
        .replace([' ', '\u{00A0}', '\u{202F}'], "");
    if !whole.bytes().all(|b| b.is_ascii_digit()) { return String::new(); }
    let whole = whole.trim_start_matches('0');
    format!("{}.{memo}", if whole.is_empty() { "0" } else { whole })
}

/// Whether the decimals of the amount are exactly the MEMO, digit for digit.
fn memo_matches(amount: &str, memo: &str) -> bool {
    let Some(memo) = memo_digits(memo) else { return false };
    let mut parts = amount.trim().splitn(2, ['.', ',']);
    let whole = parts.next().unwrap_or("");
    let decimals = parts.next().unwrap_or("");
    !whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit()) && decimals == memo
}

const FULL_SHARE: u64 = 100 * fly_safe_display::NANO;

fn share_amount(available: u64, share: u64) -> Option<u64> {
    if share > FULL_SHARE { return None; }
    let product = u128::from(available).checked_mul(u128::from(share))?;
    u64::try_from(product.checked_div(u128::from(FULL_SHARE))?).ok()
}

fn use_share(app: &App, typed: &str) -> bool {
    if app.get_sheet() != 1 || app.get_sheet_busy() || app.get_send_contact_retry() { return false; }
    if typed.trim().is_empty() { return true; }
    let share = match super::parse_amount(typed) {
        Ok(value) if value <= FULL_SHARE => value,
        Err(super::AmountError::Zero) => 0,
        _ => {
            clear(app, "");
            app.set_send_amount(SharedString::new());
            return false;
        }
    };
    let picked = app.get_picked_sum();
    let base = if picked.is_empty() { app.get_balance() } else { picked };
    let available = super::parse_amount(&base).unwrap_or_default();
    let value = share_amount(available, share).unwrap_or_default();
    let text: SharedString = if value > 0 { amount(value).into() } else { SharedString::new() };
    let include_fee = share == FULL_SHARE && value > 0 && !app.get_send_includes_fee();
    if include_fee || super::parse_amount(&app.get_send_amount()).ok() != Some(value) {
        clear(app, "");
    }
    if include_fee {
        app.set_send_includes_fee(true);
    }
    app.set_send_amount(text);
    true
}

fn clear(app: &App, message: &str) {
    app.set_send_quote_ready(false);
    app.set_send_quote_adjusted(SharedString::new());
    app.set_send_quote_line(SharedString::new());
    app.set_send_quote_note(message.into());
}

pub(super) fn close(app: &App) {
    with(|f| {
        let state = &mut f.send_fee;
        state.revision = state.revision.saturating_add(1);
        state.requested = None;
        state.shown = None;
        state.retry_after = None;
    });
    clear(app, "");
}

pub(super) fn update(app: &App, force: bool) {
    if app.get_sheet_busy() { return; }
    let form = if app.get_sheet() == 1 {
        let typed = app.get_send_amount();
        let input = typed.trim();
        if input.is_empty() || matches!(input, "0" | "0." | "0,") {
            Ok(None)
        } else {
            super::parse_amount(&typed).map_err(amount_error)
                .and_then(|entered| Request::from_form(app, entered)).map(Some)
        }
    } else {
        Ok(None)
    };
    let (requested, message) = match form {
        Ok(requested) => (requested, ""),
        Err(message) => (None, message),
    };
    let start = with(|f| {
        let state = &mut f.send_fee;
        // Compare against the entire request, including the owner's exact input choice.
        if !force && state.covers(requested.as_ref(), Instant::now()) {
            return None;
        }
        let changed = force || requested.is_none() || state.requested != requested;
        state.revision = state.revision.saturating_add(1);
        state.requested = requested;
        state.shown = None;
        state.retry_after = None;
        Some((changed, state.revision, state.requested.is_some()))
    });
    let Some((changed, revision, valid)) = start else { return };
    if changed { clear(app, message); }
    if !valid { return; }
    // Keep a failed quote's explanation visible while refreshing the same request.
    read(app);
    if changed {
        // Delay only the progress text. Fast replies go straight to the fee.
        let weak = app.as_weak();
        slint::Timer::single_shot(Duration::from_millis(120), move || {
            let Some(app) = weak.upgrade() else { return };
            if app.get_sheet() == 1 && with(|f| f.send_fee.revision == revision && f.send_fee.reading) {
                app.set_send_quote_line(tr("Calculating network fee…", "Считаем комиссию сети…").into());
            }
        });
    }
}

/// Only one read is in flight. An obsolete result never becomes the displayed quote.
fn read(app: &App) {
    let Some(client) = client() else { return };
    let Some((request, revision)) = with(|f| {
        let state = &mut f.send_fee;
        if state.reading { return None; }
        let request = state.requested.clone()?;
        state.reading = true;
        Some((request, state.revision))
    }) else { return };
    let mut params = json!({ "amount": request.entered.to_string() });
    request.write(&mut params);
    if let (Some(op), Some(fields)) = (&request.retry, params.as_object_mut()) {
        fields.insert("expired_contact_op".into(), json!(op));
    }
    spawn(app, move || client.call("paycore.send.quote", params, QUICK), move |app, result| {
        let current = with(|f| {
            f.send_fee.reading = false;
            f.send_fee.revision == revision
        });
        if !current {
            read(app);
            return;
        }
        if app.get_sheet() != 1 || app.get_sheet_busy() || super::parse_amount(&app.get_send_amount())
            .ok().and_then(|entered| Request::from_form(app, entered).ok()).as_ref() != Some(&request) {
            with(|f| f.send_fee.requested = None);
            return;
        }
        let quote = match result {
            Ok(value) => Quote::read(&value, &request),
            Err(error) => {
                with(|f| f.send_fee.retry_after = Instant::now().checked_add(REFRESH));
                return clear(app, &say(&error));
            }
        };
        let Some(quote) = quote else {
            with(|f| f.send_fee.retry_after = Instant::now().checked_add(REFRESH));
            return clear(app, tr("Cannot read the network fee", "Не удалось получить комиссию сети"));
        };
        show(app, request, quote);
    });
}

fn show(app: &App, request: Request, quote: Quote) {
    let resized = quote.entered < request.entered;
    let entered = amount(quote.entered);
    let fee = amount(quote.fee);
    let line = fill(
        tr("Network fee {} GRIN · recipient gets {} · total debit {}", "Комиссия сети {} GRIN · получатель получит {} · спишется {}"),
        &[&fee, &amount(quote.amount), &amount(quote.debit)],
    );
    let note = if resized {
        fill(tr("Amount reduced to the maximum: {}. The fee is {}", "Сумма уменьшена до наибольшей: {}. На комиссию нужно {}"), &[&entered, &fee])
    } else {
        String::new()
    };
    with(|f| {
        f.send_fee.requested = Some(request);
        f.send_fee.shown = Some(quote);
    });
    // A reply can arrive between keystrokes. Never rewrite the editable
    // field or move its caret. The review step shows the adjusted figure.
    app.set_send_quote_adjusted(if resized { entered.into() } else { SharedString::new() });
    app.set_send_quote_line(line.into());
    app.set_send_quote_note(note.into());
    app.set_send_quote_ready(true);
}

/// A button click approves exactly the amount and fee last drawn for this form.
pub(super) fn approve(app: &App, entered: u64, params: &mut Value) -> bool {
    let request = match Request::from_form(app, entered) {
        Ok(request) => request,
        Err(message) => {
            sheet_error(app, message);
            return false;
        }
    };
    let shown = with(|f| {
        let state = &f.send_fee;
        if state.requested.as_ref() != Some(&request) { return None; }
        state.shown.as_ref().map(|q| (q.amount, q.fee))
    });
    let Some((amount, fee)) = shown else {
        update(app, true);
        return false;
    };
    request.write(params);
    if let Some(fields) = params.as_object_mut() {
        fields.insert("expected_amount".into(), json!(amount.to_string()));
        fields.insert("expected_fee".into(), json!(fee.to_string()));
    }
    true
}

#[cfg(test)]
#[test]
fn quote_rejects_numbers_that_do_not_match_the_form() {
    let request = Request { entered: 1_000, inputs: None, includes_fee: true, auto_fee: true, retry: None };
    let result = json!({"entered": "1000", "amount": "850", "fee": "150", "debit": "1000"});
    assert_eq!(Quote::read(&result, &request), Some(Quote { entered: 1_000, amount: 850, fee: 150, debit: 1_000 }));
    assert_eq!(Quote::read(&result, &Request { includes_fee: false, ..request.clone() }), None);
    assert_eq!(Quote::read(&result, &Request { entered: 2_000, auto_fee: false, ..request }), None);
}

#[test]
fn fee_edits_invalidate_the_previous_result_without_waiting() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    attach(&app);
    app.set_sheet(1);
    app.set_send_amount("0,1".into());
    app.invoke_send_quote();
    let request = with(|f| f.send_fee.requested.clone()).ok_or("fee request deferred")?;
    assert_eq!(request.entered, 100_000_000);
    show(&app, request, Quote { entered: 100_000_000, amount: 100_000_000, fee: 23_000_000, debit: 123_000_000 });
    assert!(app.get_send_quote_ready() && app.get_send_quote_line().contains("0.123"));
    app.set_send_includes_fee(true);
    app.invoke_send_quote();
    assert!(!app.get_send_quote_ready() && app.get_send_quote_line().is_empty());
    let request = with(|f| f.send_fee.requested.clone()).ok_or("missing new fee request")?;
    assert!(request.includes_fee);
    show(&app, request, Quote { entered: 100_000_000, amount: 77_000_000, fee: 23_000_000, debit: 100_000_000 });
    assert!(app.get_send_quote_line().contains("0.077"));
    app.set_send_amount("0,".into());
    app.invoke_send_quote();
    assert!(!app.get_send_quote_ready() && app.get_send_quote_line().is_empty() && app.get_send_quote_note().is_empty());
    assert!(with(|f| f.send_fee.requested.is_none()));
    app.set_send_includes_fee(false);
    app.set_send_auto_fee(true);
    app.set_send_amount("1,2".into());
    app.invoke_send_quote();
    let request = with(|f| f.send_fee.requested.clone()).ok_or("missing resize request")?;
    show(&app, request, Quote { entered: 900_000_000, amount: 900_000_000, fee: 23_000_000, debit: 923_000_000 });
    assert_eq!(app.get_send_amount().as_str(), "1,2");
    assert_eq!(app.get_send_quote_adjusted().as_str(), "0.90");
    let mut params = json!({"amount": "1200000000"});
    assert!(approve(&app, 1_200_000_000, &mut params));
    assert_eq!(params["expected_amount"], "900000000");
    assert_eq!(params["expected_fee"], "23000000");
    app.set_send_amount("1,23".into());
    app.invoke_send_quote();
    assert!(!app.get_send_quote_ready() && app.get_send_quote_adjusted().is_empty());
    close(&app);
    Ok(())
}

#[test]
fn failed_quote_does_not_stall_an_unchanged_form() {
    let request = Request { entered: 1_000, inputs: None, includes_fee: true, auto_fee: true, retry: None };
    let changed = Request { entered: 2_000, ..request.clone() };
    let now = Instant::now();
    let retry_after = now.checked_add(REFRESH);
    let mut preview = Preview { requested: Some(request.clone()), retry_after, ..Preview::default() };
    assert!(preview.covers(Some(&request), now));
    assert!(!preview.covers(Some(&changed), now));
    assert!(!preview.covers(Some(&request), retry_after.unwrap_or(now)));
    preview.reading = true;
    assert!(preview.covers(Some(&request), retry_after.unwrap_or(now)));
}

#[test]
fn limits_only_the_fraction_of_a_typed_or_pasted_amount() {
    assert_eq!(limit_precision("05"), "05");
    assert_eq!(limit_precision("0005"), "0005");
    assert_eq!(limit_precision("0,1325124855"), "0,132512485");
    // 0.5.3: Gate's MEMO is the decimals of the amount
    assert_eq!(memo_amount("10", "722413"), "10.722413");
    assert_eq!(memo_amount("10.5", "722413"), "10.722413");
    assert_eq!(memo_amount("", "722413"), "0.722413");
    assert_eq!(memo_amount("010", "1598438"), "10.1598438");
    assert_eq!(memo_amount("10", "1234567890"), "", "ten digits do not fit nine places");
    assert_eq!(memo_amount("10", "72a413"), "");
    assert_eq!(memo_amount("1a2", "123"), "");
    assert_eq!(memo_amount("10\u{202F}001.00", "03"), "10001.03");
    assert!(memo_matches("10.722413", "722413"));
    assert!(memo_matches("10,722413", "722413"));
    assert!(!memo_matches("10.7224130", "722413"), "a zero more is another amount to the exchange's eye");
    assert!(!memo_matches("10.72241", "722413"));
    assert!(!memo_matches(".722413", "722413"));
    assert!(!memo_matches("10.722413", ""));
    assert_eq!(limit_precision("12 345.12345678961"), "12 345.123456789");
    assert_eq!(limit_precision("123456789012"), "123456789012");
    assert_eq!(limit_precision("1.1234567890e3"), "1.123456789e");
}

#[test]
fn balance_shares_round_down_to_a_nanogrin() {
    let balance = 8_312_879_942;
    assert_eq!(share_amount(balance, 10 * fly_safe_display::NANO), Some(831_287_994));
    assert_eq!(share_amount(balance, 25 * fly_safe_display::NANO), Some(2_078_219_985));
    assert_eq!(share_amount(11, 37_500_000_000), Some(4));
    assert_eq!(share_amount(u64::MAX, FULL_SHARE), Some(u64::MAX));
    assert_eq!(share_amount(balance, FULL_SHARE.saturating_add(1)), None);
}
