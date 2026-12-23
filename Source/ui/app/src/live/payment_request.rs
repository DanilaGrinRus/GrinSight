//! Manual GrinSight requests use an ordinary S1/S2 payment after the payer agrees.
use super::*;

const REQUEST: &str = "GRINSIGHT-REQUEST-1:";
const PAYMENT: &str = "GRINSIGHT-REQUEST-S1-1:";

pub(super) fn is_request(s: &str) -> bool { s.starts_with(REQUEST) }
pub(super) fn is_reply(s: &str) -> bool { s.starts_with(PAYMENT) }

pub(super) fn clear_selection(app: &App) {
    let selected = app.global::<crate::ui::InvoiceFor>();
    selected.set_name(SharedString::new());
    selected.set_contact_key(SharedString::new());
    selected.set_address(SharedString::new());
    selected.set_by_chat(false);
}

pub(super) fn for_contact(app: &App, key: &str) -> bool {
    let target = with(|f| {
        let c = f.contacts.iter().find(|c| c.key == key)?;
        let label = if f.links.contains_key(key) {
            format!("{} · {}", c.shown, if c.glaux { "GlauxMail" } else { "Nostr" })
        } else {
            c.shown.clone()
        };
        Some((label, contact_routes::address_for(f, c).unwrap_or_default().to_owned(), super::glaux::can_chat(app, c)))
    });
    let Some((label, address, chat)) = target else {
        clear_selection(app);
        return false;
    };
    let selected = app.global::<crate::ui::InvoiceFor>();
    selected.set_contact_key(key.into());
    selected.set_address(address.into());
    selected.set_by_chat(chat);
    selected.set_name(label.into());
    true
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.global::<crate::ui::InvoiceFor>().on_choose_current(move || {
        let Some(app) = weak.upgrade() else { return };
        let key = with(|f| f.chat.clone()).unwrap_or_default();
        for_contact(&app, &key);
    });
    // 0.5.3B: a contact chosen in Receive by its place in the list
    let weak = app.as_weak();
    app.global::<crate::ui::InvoiceFor>().on_choose(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(key) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).map(|c| c.key.clone()))) else { return };
        for_contact(&app, &key);
    });
    let weak = app.as_weak();
    app.global::<crate::ui::InvoiceFor>().on_issue(move |typed| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() != 4 || app.get_sheet_busy() { return; }
        let selected = app.global::<crate::ui::InvoiceFor>();
        let key = selected.get_contact_key().to_string();
        let payer = selected.get_address().to_string();
        // Never turn "Create request" into a message sent immediately if
        // chat becomes available while the amount is being entered.
        if !selected.get_name().is_empty() && selected.get_by_chat() {
            if !by_chat(&app, &key) {
                return sheet_error(&app, tr("Contact delivery is unavailable. Choose manual Slatepack or review the contact's connection.", "Доставка этому контакту недоступна. Выберите ручной Slatepack или проверьте соединение с контактом."));
            }
            match parse_amount(&typed) {
                Ok(value) => ask_in_chat(&app, key, value),
                Err(e) => sheet_error(&app, amount_error(e)),
            }
            return;
        }
        if selected.get_name().is_empty() || address(&payer).is_err()
            || !with(|f| f.contacts.iter().any(|c| c.key == key && contact_routes::address_for(f, c) == Some(payer.as_str()))) {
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
    let asker = Asker::now(app);
    spawn(app, move || client.call("paycore.request.receive", json!({"slate":envelope}), SIGN), move |app, result| {
        refresh(app);
        let open = asker.is_open(app);
        asker.release(app);
        if !open { return; }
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
    app.set_inv_recorded_op(if view.finished {
        view.existing_op.as_deref().unwrap_or_default().into()
    } else {
        SharedString::new()
    });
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
    fn reopening_a_request_follows_the_exact_outgoing_payment_in_the_current_history() -> Result<(), Box<dyn std::error::Error>> {
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(slint::platform::software_renderer::RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        wire_asks(&app);
        app.set_live(true);
        with(|f| f.testnet = Some(true));
        let request = json!({"address":address_of_key(&[7; 32], true), "amount":"100", "fee":"2",
            "request_id":"second", "paid_op":"right", "state":"confirmed"});
        let outgoing = |op: &str| OpLine { operation_id: op.into(), amount: "100".into(), ..Default::default() };
        let right = outgoing("right");
        let wrong = outgoing("wrong");
        let incoming = OpLine { incoming: true, ..right.clone() };
        let flush = || slint::platform::update_timers_and_animations();
        for page in [1, 4] {
            app.set_page(page);
            app.set_all_ops(model(vec![right.clone(), wrong.clone()]));
            flush();
            reviewed(&app, "signed".into(), &request);
            flush();
            assert!(with(|f| f.invoice.is_none()));
            assert_eq!(app.get_sheet(), 10);
            app.set_all_ops(model(vec![wrong.clone(), incoming.clone(), right.clone()]));
            app.set_sheet(21);
            flush();
            assert_eq!(app.get_page(), page);
            assert_eq!(app.get_op_detail(), 2, "opened from page {page}");
            app.set_sheet(0);
            flush();
            for hidden in [false, true] {
                reviewed(&app, "signed".into(), &request);
                flush();
                assert_eq!(app.get_sheet(), 10);
                app.set_history_stale(!hidden);
                app.invoke_cover(hidden);
                app.set_sheet(21);
                flush();
                assert_eq!(app.get_op_detail(), -1);
                app.set_sheet(0);
                app.invoke_cover(false);
                app.set_history_stale(false);
                flush();
            }
        }
        for rows in [vec![wrong], vec![incoming], vec![right.clone(), right]] {
            app.set_all_ops(model(rows));
            assert_eq!(app.invoke_invoice_detail_index("right".into()), -1);
        }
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



// A chat request opens the ordinary send form. Its ID ties replies to the
// card; the resulting transfer carries no request ID.
const ASK: &str = "grinsight:ask?v=1&";
const ANSWER: &str = "grinsight:ask-answer?v=1&";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ask {
    pub(crate) id: String,
    pub(crate) value: u64,
}

fn pairs(rest: &str) -> Option<HashMap<&str, &str>> {
    let mut map = HashMap::new();
    for pair in rest.split('&') {
        let (name, value) = pair.split_once('=')?;
        if map.insert(name, value).is_some() { return None; }
    }
    Some(map)
}

fn is_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn read_ask(text: &str) -> Option<Ask> {
    let map = pairs(text.trim().strip_prefix(ASK)?)?;
    let id = *map.get("id")?;
    let value = map.get("a")?.parse::<u64>().ok().filter(|v| *v > 0)?;
    (is_id(id) && map.len() == 2).then(|| Ask { id: id.to_owned(), value })
}

/// An answer to a request: its id and "declined" or "cancelled".
pub(crate) fn read_answer(text: &str) -> Option<(String, &'static str)> {
    let map = pairs(text.trim().strip_prefix(ANSWER)?)?;
    let id = *map.get("id")?;
    let said = match *map.get("s")? { "declined" => "declined", "cancelled" => "cancelled", _ => return None };
    (is_id(id) && map.len() == 2).then(|| (id.to_owned(), said))
}

pub(super) fn ask_link(id: &str, value: u64) -> String { format!("{ASK}id={id}&a={value}") }
fn answer_link(id: &str, said: &str) -> String { format!("{ANSWER}id={id}&s={said}") }

pub(super) fn new_id(key: &str, value: u64) -> String {
    use std::hash::BuildHasher;
    let state = std::collections::hash_map::RandomState::new();
    format!("{:016x}", state.hash_one((key, value, std::time::SystemTime::now(), std::process::id())))
}

/// The exact amount for the send window: no rounding.
pub(crate) fn exact(value: u64) -> String {
    let whole = value / 1_000_000_000;
    let part = value % 1_000_000_000;
    if part == 0 { return whole.to_string(); }
    let digits = format!("{part:09}");
    format!("{whole}.{}", digits.trim_end_matches('0'))
}

/// Whether a contact can be asked in the conversation.
pub(super) fn by_chat(app: &App, key: &str) -> bool {
    with(|f| f.contacts.iter().find(|c| c.key == key).cloned()).is_some_and(|c| super::glaux::can_chat(app, &c))
}

pub(super) fn send_line(app: &App, key: String, text: String, done: impl FnOnce(&App, Result<Value, CallError>) + Send + 'static) {
    let Some(client) = client() else { return done(app, Err(CallError::Gone)) };
    spawn(app, move || client.call("paycore.messages.send", json!({ "key": key, "text": text }), QUICK), move |app, out| {
        note_command(app, crate::sync::Kind::MessageSend, &out);
        if out.is_ok() { refresh(app); }
        done(app, out);
    });
}

/// The request goes to the contact as a message; the window closes on the
/// conversation, where the request stands as a card.
pub(super) fn ask_in_chat(app: &App, key: String, value: u64) {
    app.set_sheet_busy(true);
    let link = ask_link(&new_id(&key, value), value);
    let asker = Asker::now(app);
    send_line(app, key, link, move |app, out| {
        let open = asker.is_open(app);
        match out {
            Ok(_) => if open { close_sheet(app) },
            Err(e) => answer_error(app, open, say_chat(&e)),
        }
    });
}

/// The payer declines, or the one who asked cancels: a short answer goes
/// into the conversation and the card says so on both sides.
pub(super) fn answer(app: &App, key: String, link: &str, said: &'static str) {
    let Some(ask) = read_ask(link) else { return };
    send_line(app, key, answer_link(&ask.id, said), |app, out| {
        if let Err(e) = out { app.set_chat_error(say_chat(&e).into()); }
    });
}

/// The payer agrees: the ordinary send window opens on the contact with
/// the amount; the payment is checked and signed there as any other.
pub(super) fn pay(app: &App, key: &str, link: &str) {
    let Some(ask) = read_ask(link) else { return };
    if app.get_sheet() != 0 || app.get_sheet_busy() { return; }
    let Some(index) = with(|f| f.contacts.iter().position(|c| c.key == key)).and_then(|i| i32::try_from(i).ok()) else { return };
    app.set_page(1);
    app.invoke_contact_pay(index);
    if app.get_sheet() == 1 {
        app.set_send_amount(exact(ask.value).into());
    }
}

pub(super) fn wire_asks(app: &App) {
    let weak = app.as_weak();
    app.on_invoice_detail_index(move |op| {
        let Some(app) = weak.upgrade() else { return -1 };
        if op.is_empty() { return -1; }
        let rows = app.get_all_ops();
        let mut found = rows.iter().enumerate()
            .filter(|(_, row)| !row.incoming && row.operation_id == op);
        match (found.next(), found.next()) {
            (Some((index, _)), None) => i32::try_from(index).unwrap_or(-1),
            _ => -1,
        }
    });
    let weak = app.as_weak();
    app.global::<crate::ui::PayRequest>().on_pay(move |link| {
        let Some(app) = weak.upgrade() else { return };
        let Some(key) = with(|f| f.chat.clone()) else { return };
        pay(&app, &key, &link);
    });
    let weak = app.as_weak();
    app.global::<crate::ui::PayRequest>().on_decline(move |link| {
        let Some(app) = weak.upgrade() else { return };
        let Some(key) = with(|f| f.chat.clone()) else { return };
        answer(&app, key, &link, "declined");
    });
    let weak = app.as_weak();
    app.global::<crate::ui::PayRequest>().on_cancel(move |link| {
        let Some(app) = weak.upgrade() else { return };
        let Some(key) = with(|f| f.chat.clone()) else { return };
        answer(&app, key, &link, "cancelled");
    });
}

#[cfg(test)]
mod ask_tests {
    use super::*;

    #[test]
    fn a_request_and_its_answers_read_back_and_nothing_else_does() {
        let link = ask_link("0123456789abcdef", 100_000_000);
        assert_eq!(read_ask(&link), Some(Ask { id: "0123456789abcdef".into(), value: 100_000_000 }));
        assert_eq!(read_answer(&answer_link("0123456789abcdef", "cancelled")), Some(("0123456789abcdef".into(), "cancelled")));
        for bad in ["grinsight:ask?v=1&id=0123&a=5", "grinsight:ask?v=1&id=0123456789abcdef&a=0",
            "grinsight:ask?v=1&id=0123456789abcdef&a=5&x=1", "grinsight:ask?v=2&id=0123456789abcdef&a=5", "hello"] {
            assert_eq!(read_ask(bad), None, "{bad}");
        }
        assert_eq!(read_answer("grinsight:ask-answer?v=1&id=0123456789abcdef&s=paid"), None);
        assert_eq!(exact(100_000_000), "0.1");
        assert_eq!(exact(1_234_567_891), "1.234567891");
        assert_eq!(exact(5_000_000_000), "5");
        assert_ne!(new_id("a", 1), new_id("a", 1));
    }

    #[test]
    fn the_card_of_a_request_says_where_it_stands() {
        let ask = |id: &str| ask_link(id, 100_000_000);
        let line = |out: bool, at: u64, text: String| (out, at, text, String::new());
        let (a, b, c, d) = ("aaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbb", "cccccccccccccccc", "dddddddddddddddd");
        let lines = vec![
            line(true, 100, ask(a)), line(true, 110, ask(b)), line(false, 120, ask(c)), line(true, 130, ask(d)),
            // the payer declines b; the payer cannot cancel d, nor the asker decline c
            line(false, 140, answer_link(b, "declined")), line(false, 150, answer_link(d, "cancelled")),
            line(false, 160, answer_link(c, "declined")),
        ];
        let paid = Plaque { id: "test".into(), at: 200, confirmed: true, incoming: true, value: 100_000_000, ..Default::default() };
        let view = chat_view(&lines, &[paid], 1_000, false);
        let cards: Vec<(i32, String)> = view.iter().filter(|l| l.kind >= 4).map(|l| (l.kind, l.state.to_string())).collect();
        assert_eq!(cards, vec![(5, "Review payment".into()), (5, "declined".into()), (4, String::new()), (5, "Review payment".into())]);
        assert!(!view.iter().any(|l| l.text.contains("ask-answer")), "answers are not lines of their own");
    }

    fn request_states(lines: &[Said], payments: &[Plaque]) -> Vec<(i32, String, bool)> {
        chat_view(lines, payments, 2_000, false).into_iter()
            .filter(|line| line.kind >= 4)
            .map(|line| (line.kind, line.state.to_string(), line.warn)).collect()
    }

    #[test]
    fn two_equal_asks_cannot_claim_a_payment_by_their_order() {
        let first = (false, 1000, ask_link("aaaaaaaaaaaaaaaa", 100), String::new());
        let second = (false, 1001, ask_link("bbbbbbbbbbbbbbbb", 100), String::new());
        let payment = Plaque { at: 1010, value: 100, confirmed: true, ..Default::default() };
        for lines in [[first.clone(), second.clone()], [second, first]] {
            let states = request_states(&lines, std::slice::from_ref(&payment));
            assert_eq!(states, vec![(5, "Review payment".into(), true); 2]);
        }
    }

    #[test]
    fn conflicting_asks_and_multiple_candidates_require_review() {
        let line = |value| (false, 1_000, ask_link("aaaaaaaaaaaaaaaa", value), String::new());
        let review = [(5, "Review payment".to_string(), true)];
        assert_eq!(request_states(&[line(100), line(200)], &[]), review);
        assert_eq!(request_states(&[line(200), line(100)], &[]), review);
        let transfer = |at| Plaque { at, value: 100, confirmed: true, ..Default::default() };
        assert_eq!(request_states(&[line(100)], &[transfer(1001), transfer(1002)]), review);
        // An older transfer outside the time tolerance cannot block a fresh request.
        assert_eq!(request_states(&[line(100)], &[transfer(399)]), [(4, String::new(), false)]);
    }

    #[test]
    fn a_request_from_the_archive_is_never_offered_for_payment() {
        let id = "aaaaaaaaaaaaaaaa";
        let line = |out: bool, at: u64, state: &str| (out, at, ask_link(id, 100), state.to_owned());
        let archive = (5, "from the archive".to_string(), false);
        for out in [false, true] {
            assert_eq!(request_states(&[line(out, 1_000, "archived")], &[]), [archive.clone()]);
            // the same request sent again does not bring the button back, in either order
            for (first, second) in [("archived", ""), ("", "archived")] {
                assert_eq!(request_states(&[line(out, 1_000, first), line(out, 1_001, second)], &[]), [archive.clone()]);
            }
            // what is known of it is still said
            let answer = (!out, 1_005, answer_link(id, "declined"), "archived".to_owned());
            assert_eq!(request_states(&[line(out, 1_000, "archived"), answer], &[]), [(5, "declined".to_string(), false)]);
            // an archived request of the other side is another request
            assert_eq!(request_states(&[line(out, 1_000, ""), line(!out, 1_001, "archived")], &[]).first().map(|card| card.0), Some(4));
        }
        assert_eq!(request_states(&[line(false, 1_000, "")], &[]), [(4, String::new(), false)]);
    }

    #[test]
    fn only_chain_evidence_confirms_a_matching_transfer_and_reorg_does_not_offer_a_repeat() {
        let id = "aaaaaaaaaaaaaaaa";
        let request = (false, 1_000, ask_link(id, 100), String::new());
        let lines = [request.clone(), request]; // a repeated request has only one card
        let mut send = SendRow {
            op: "op".into(), to: Some("peer".into()), amount: 100, made: Some(91),
            ..Default::default()
        };
        let review = vec![(5, "Review payment".to_string(), true)];
        for state in ["prepared", "finalized", "unknown", "dead", "confirmed", "finalized"] {
            send.state = state.into();
            send.kernel_height = (state == "confirmed").then_some(92);
            let map = plaques(std::slice::from_ref(&send), Some(100), 10, 2_000);
            let cards = request_states(&lines, map.get("peer").map(Vec::as_slice).unwrap_or_default());
            if state == "confirmed" {
                assert_eq!(cards, [(5, "Matching transfer confirmed".to_string(), false)]);
            } else {
                assert_eq!(cards, review, "{state}");
            }
        }
        let earlier = Plaque { at: 990, confirmed: true, value: 100, ..Default::default() };
        assert_eq!(request_states(&lines, std::slice::from_ref(&earlier)), review);
        for (out, answer) in [(true, "declined"), (false, "cancelled")] {
            let mut answered = lines.to_vec();
            answered.push((out, 1_005, answer_link(id, answer), String::new()));
            assert_eq!(request_states(&answered, std::slice::from_ref(&earlier)), [(5, answer.to_owned(), false)]);
        }
    }

    #[test]
    fn a_contact_receipt_is_not_a_confirmed_payment() {
        let lines = [(true, 1_000, ask_link("bbbbbbbbbbbbbbbb", 100), String::new())];
        let receipt_status = |receipt: Receipt, incoming: &[IncomingRow], catching_up| {
            let got = [ReceivedRow { slate_id: "s".into(), value: 100, from: "peer".into(), at: 1_010, receipt }];
            let mut map = Default::default();
            received_plaques(&mut map, &got, incoming, Some(100), 10, catching_up, 2_000);
            request_states(&lines, map.get("peer").map(Vec::as_slice).unwrap_or_default())
        };
        let status = |rows: &[IncomingRow], catching_up| receipt_status(Receipt::Manual, rows, catching_up);
        let review = vec![(5, "Review payment".to_string(), true)];
        assert_eq!(status(&[], false), review);
        let mut row = IncomingRow { slate_id: "s".into(), value: 100, abandoned: true, ..Default::default() };
        assert_eq!(status(std::slice::from_ref(&row), false), [(4, "waiting for payment".to_string(), false)]);
        row.kernel_height = Some(90);
        row.status = "preliminary".into();
        assert_eq!(status(std::slice::from_ref(&row), false), review);
        row.status = "confirmed".into();
        assert_eq!(status(std::slice::from_ref(&row), true), review);
        assert_eq!(status(std::slice::from_ref(&row), false), [(5, "Matching transfer confirmed".to_string(), false)]);
        // Even an identical draft cannot certify an unrelated automatic reply.
        for receipt in [Receipt::Unknown, Receipt::Waiting, Receipt::Expired,
            Receipt::Observed { height: 99, by_search: false }]
        {
            assert_eq!(receipt_status(receipt, std::slice::from_ref(&row), false), review);
        }
        let observed = Receipt::Observed { height: 90, by_search: false };
        assert_eq!(receipt_status(observed, &[], true), review);
        assert_eq!(receipt_status(observed, &[], false), [(5, "Matching transfer confirmed".to_string(), false)]);
        row.kernel_height = None;
        row.abandoned = false;
        assert_eq!(status(&[row], false), review);
    }
}
