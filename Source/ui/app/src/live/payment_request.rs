//! Manual GrinSight requests use an ordinary S1/S2 payment after the payer agrees.
use super::*;

const REQUEST: &str = "GRINSIGHT-REQUEST-1:";
const PAYMENT: &str = "GRINSIGHT-REQUEST-S1-1:";

pub(super) fn is_request(s: &str) -> bool { s.starts_with(REQUEST) }
pub(super) fn is_reply(s: &str) -> bool { s.starts_with(PAYMENT) }

pub(super) fn for_contact(app: &App, key: &str) -> bool {
    let contact = with(|f| f.contacts.iter().find(|c| c.key == key).cloned());
    let selected = app.global::<crate::ui::InvoiceFor>();
    selected.set_contact_key(key.into());
    selected.set_address(contact.as_ref().and_then(|c| c.address.clone()).unwrap_or_default().into());
    if let Some(contact) = contact {
        selected.set_name(contact.shown.into());
        true
    } else {
        false
    }
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.global::<crate::ui::InvoiceFor>().on_choose_current(move || {
        let Some(app) = weak.upgrade() else { return };
        let key = with(|f| f.chat.clone()).unwrap_or_default();
        for_contact(&app, &key);
    });
    let weak = app.as_weak();
    app.global::<crate::ui::InvoiceFor>().on_issue(move |typed| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() != 4 || app.get_sheet_busy() { return; }
        let selected = app.global::<crate::ui::InvoiceFor>();
        let key = selected.get_contact_key().to_string();
        let payer = selected.get_address().to_string();
        if selected.get_name().is_empty() || address(&payer).is_err()
            || !with(|f| f.contacts.iter().any(|c| c.key == key && c.address.as_deref() == Some(payer.as_str()))) {
            return sheet_error(&app, tr("Add a wallet address to this contact or choose Slatepack.", "Добавьте контакту адрес кошелька или выберите Slatepack."));
        }
        let value = match parse_amount(&typed) { Ok(n) => n, Err(e) => return sheet_error(&app, amount_error(e)) };
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        spawn(&app, move || client.call("paycore.request.issue", json!({"amount": value.to_string(), "payer": payer}), QUICK), move |app, out| {
            if app.get_sheet() != 4 || app.global::<crate::ui::InvoiceFor>().get_contact_key().as_str() != key { return; }
            let result = match out { Ok(v) => v, Err(e) => return sheet_error(app, error(&e)) };
            let Some(request) = result.get("request").and_then(Value::as_str).filter(|v| is_request(v)) else {
                return sheet_error(app, malformed());
            };
            show_out(app, tr("Payment request", "Запрос платежа"), tr("Send this request to the payer. Paste their payment text in Receive.", "Передайте запрос плательщику. Его ответ вставьте в окно «Получить»."), request, false);
        });
    });
}

fn malformed() -> &'static str {
    tr("Cannot verify the invoice's details", "Не удалось проверить данные счёта")
}

pub(super) fn error(err: &CallError) -> String {
    if let CallError::Rpc { message, .. } = err {
        match message.as_str() {
            "payment request names another wallet" => return tr("This request names a different wallet.", "В этом запросе указан другой кошелёк.").into(),
            "payment request is for another network" => return tr("An address of the other network", "Адрес из другой сети").into(),
            _ => {}
        }
    }
    say(err)
}

pub(super) fn receive(app: &App, envelope: String) {
    let Some(client) = client() else { return };
    if app.get_sheet_busy() { return; }
    app.set_sheet_busy(true);
    spawn(app, move || client.call("paycore.request.receive", json!({"slate":envelope}), SIGN), |app, result| {
        refresh(app);
        if app.get_sheet() != 4 { return; }
        let reply = match result {
            Ok(v) => text(&v, "slate").filter(|s| !s.is_empty()),
            Err(e) => return sheet_error(app, error(&e)),
        };
        let Some(slate) = reply else { return sheet_error(app, malformed()); };
        show_out(app, tr("Reply", "Ответ"), tr("Return this Slatepack to the payer. They sign and submit the payment.", "Передайте этот Slatepack плательщику. Он подпишет платёж и отправит его в сеть."), &slate, false);
    });
}

struct Review {
    id: String,
    recipient: fly_safe_display::Address,
    existing_op: Option<String>,
    value: u64,
    fee: u64,
    total: u64,
    finished: bool,
}

impl Review {
    fn read(v: &Value, testnet: bool) -> Option<Self> {
        let id = text(v, "request_id").filter(|id| !id.is_empty())?;
        let recipient = address(v.get("address")?.as_str()?).ok()?;
        if recipient.testnet != testnet { return None; }
        let value = v.get("amount")?.as_str()?.parse::<u64>().ok().filter(|n| *n > 0)?;
        let fee = v.get("fee")?.as_str()?.parse().ok()?;
        let total = value.checked_add(fee)?;
        let finished = match (v.get("paid_op"), v.get("state")) {
            (None | Some(Value::Null), None | Some(Value::Null)) => false,
            (Some(Value::String(op)), Some(Value::String(state))) if !op.is_empty() => state != "prepared",
            _ => return None,
        };
        Some(Self { id, recipient, existing_op: text(v, "paid_op"), value, fee, total, finished })
    }
}

pub(super) fn reviewed(app: &App, request: String, review: &Value) {
    let Some(view) = with(|f| f.testnet).and_then(|network| Review::read(review, network)) else { return sheet_error(app, malformed()); };
    app.set_inv_address(view.recipient.full.into());
    app.set_inv_groups(model(view.recipient.groups.into_iter().map(Into::into).collect()));
    app.set_inv_resume(!view.finished && view.existing_op.is_some());
    app.set_inv_finished(view.finished);
    app.set_inv_amount(amount(view.value).into());
    app.set_inv_fee(amount(view.fee).into());
    app.set_inv_total(amount(view.total).into());
    app.set_inv_until(SharedString::new());
    app.set_inv_reviewed(true);
    with(|f| {
        f.receive = None;
        f.invoice = (!view.finished).then_some(InvoiceFlow {
            request_id: Some(view.id), existing_op: view.existing_op, slate: request, amount: view.value, fee: view.fee,
        });
    });
    app.set_sheet_busy(false);
    app.set_sheet_error(SharedString::new());
    app.set_sheet(10);
}

pub(super) fn paid(app: &App, flow: &InvoiceFlow, paid: &Value) {
    if !with(|f| f.invoice.as_ref() == Some(flow)) || app.get_sheet() != 10 { return; }
    if paid.get("request_id").and_then(Value::as_str) != flow.request_id.as_deref() { return sheet_error(app, malformed()); }
    let Some(op) = text(paid, "op").filter(|s| !s.is_empty()) else { return sheet_error(app, malformed()); };
    if flow.existing_op.as_ref().is_some_and(|existing| existing != &op) { return sheet_error(app, malformed()); }
    show_payment_text(app, op, paid);
}

pub(super) fn show_payment_text(app: &App, op: String, result: &Value) {
    let Some(slate) = result.get("slate").and_then(Value::as_str).filter(|s| is_reply(s)) else { return sheet_error(app, malformed()); };
    with(|f| { f.invoice = None; f.send = Some(SendFlow { op, slate_id: text(result, "slate_id") }); });
    show_out(app, tr("Payment text", "Текст платежа"), tr("Send the payment text to the recipient, then paste their reply to sign.", "Передайте текст платежа получателю, затем вставьте его ответ для подписи."), slate, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_review_binds_amount_fee_recipient_and_replay_to_the_recorded_op() -> crate::checked::TestResult {
        use crate::checked::Checked;
        let address = address_of_key(&[7; 32], true);
        let mut v = json!({"address": address, "amount":"2000000000", "fee":"23000000", "request_id":"r", "paid_op":null, "state":null});
        let new = Review::read(&v, true).checked()?;
        assert_eq!(new.recipient.full, address);
        assert_eq!(new.total, 2_023_000_000);
        assert!(!new.finished && new.existing_op.is_none());
        assert!(Review::read(&v, false).is_none());
        *v.get_mut("paid_op").checked()? = json!("first");
        assert!(Review::read(&v, true).is_none());
        *v.get_mut("state").checked()? = json!("prepared");
        let existing = Review::read(&v, true).checked()?;
        assert_eq!(existing.existing_op.as_deref(), Some("first"));
        assert!(!existing.finished);
        for state in ["session_expired", "cancelled", "released", "unknown", "finalized", "confirmed", "contested", "dead", "future"] {
            *v.get_mut("state").checked()? = json!(state);
            assert!(Review::read(&v, true).checked()?.finished);
        }
        let mut flow = InvoiceFlow { slate: format!("{REQUEST}body"), request_id: Some("r".into()), existing_op: None,
            amount: 2_000_000_000, fee: 23_000_000 };
        let fresh = invoice_pay_params(&flow);
        assert_eq!(fresh, json!({"request":flow.slate,"max_amount":"2000000000","max_fee":"23000000"}));
        flow.existing_op = Some("first".into());
        assert_eq!(invoice_pay_params(&flow).get("existing_op").and_then(Value::as_str), Some("first"));
        assert!(is_request(&flow.slate) && !is_reply(&flow.slate));
        assert!(!is_request(PAYMENT) && is_reply(PAYMENT));
        Ok(())
    }

    #[test]
    fn saved_payment_text_is_presented_only_for_the_reviewed_request_and_op() -> Result<(), Box<dyn std::error::Error>> {
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(slint::platform::software_renderer::RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let flow = InvoiceFlow { slate: format!("{REQUEST}request"), request_id: Some("r".into()),
            existing_op: Some("first".into()), amount: 2_000_000_000, fee: 23_000_000 };
        with(|f| f.invoice = Some(flow.clone()));
        app.set_sheet(10);
        let mut result = json!({"request_id":"other","op":"first","slate": format!("{PAYMENT}payment")});
        paid(&app, &flow, &result);
        assert_eq!(app.get_sheet(), 10);
        *result.get_mut("request_id").ok_or("missing request_id")? = json!("r");
        *result.get_mut("op").ok_or("missing op")? = json!("second");
        paid(&app, &flow, &result);
        assert_eq!(app.get_sheet(), 10);
        *result.get_mut("op").ok_or("missing op")? = json!("first");
        *result.get_mut("slate").ok_or("missing slate")? = json!("BEGINSLATEPACK. unbound-payment");
        paid(&app, &flow, &result);
        assert_eq!(app.get_sheet(), 10);
        *result.get_mut("slate").ok_or("missing slate")? = json!(format!("{PAYMENT}payment"));
        paid(&app, &flow, &result);
        assert_eq!(app.get_sheet(), 2);
        assert_eq!(app.get_out_text().as_str(), format!("{PAYMENT}payment"));
        assert!(app.get_out_wants_reply());
        assert!(!app.get_out_can_tor() && !app.get_out_can_resend());
        assert!(with(|f| f.send.as_ref().is_some_and(|op| op.op == "first")));
        Ok(())
    }
}


