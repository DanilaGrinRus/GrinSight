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
    let weak = app.as_weak();
    let timer = slint::Timer::default();
    app.on_send_quote(move || {
        let weak = weak.clone();
        timer.start(slint::TimerMode::SingleShot, Duration::from_millis(130), move || {
            if let Some(app) = weak.upgrade() {
                update(&app, false);
            }
        });
    });
}

fn clear(app: &App, message: &str) {
    app.set_send_quote_ready(false);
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
        if typed.trim().is_empty() {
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
        Some(changed)
    });
    let Some(changed) = start else { return };
    if changed {
        let waiting = with(|f| f.send_fee.requested.is_some());
        clear(app, if waiting { tr("Calculating network fee…", "Считаем комиссию сети…") } else { message });
    }
    // Keep a failed quote's explanation visible while refreshing the same request.
    read(app);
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
        f.send_fee.requested = Some(Request { entered: quote.entered, ..request });
        f.send_fee.shown = Some(quote);
    });
    if resized {
        app.set_send_amount(entered.into());
    }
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
