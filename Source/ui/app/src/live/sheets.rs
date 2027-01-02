//! The signing, incoming and invoice sheets and their buttons; sending and signing a payment.

use super::*;

pub(super) enum TorRetry {
    Sending,
    Refused(String),
}

pub(super) fn show_tor_retry(line: &mut OpLine, state: Option<&TorRetry>) {
    line.retry_pending = matches!(state, Some(TorRetry::Sending));
    line.retry_note = match state {
        Some(TorRetry::Refused(reason)) => reason.as_str().into(),
        _ => SharedString::new(),
    };
}

// Resolve the row again by id: a refresh may reorder, hide or confirm a payment
// before the host answers. Never attach a late refusal to the new row at index.
pub(super) fn set_tor_retry(app: &App, op: &str, state: Option<TorRetry>) {
    let rows = app.get_all_ops();
    let found = rows.iter().enumerate().find(|(_, line)| line.tor_failed && line.operation_id == op);
    let Some((index, mut line)) = found else {
        with(|f| f.tor_retries.remove(op));
        return;
    };
    show_tor_retry(&mut line, state.as_ref());
    with(|f| match state {
        Some(value) => f.tor_retries.insert(op.to_string(), value),
        None => f.tor_retries.remove(op),
    });
    rows.set_row_data(index, line);
}

pub(super) fn sheet_error(app: &App, message: impl Into<SharedString>) {
    app.set_sheet_busy(false);
    app.set_sheet_error(message.into());
}

/// The opening of a sheet that asked the wallet for something. A sheet can
/// be closed while the wallet works, and an answer may touch only the sheet
/// that asked for it. For sheets that show one payment its id tells the same.
pub(super) struct Asker {
    sheet: i32,
    turn: u64,
}

impl Asker {
    pub(super) fn now(app: &App) -> Self {
        Self { sheet: app.get_sheet(), turn: with(|f| f.sheet_turn) }
    }

    /// Whether the same opening of that sheet still stands.
    pub(super) fn is_open(&self, app: &App) -> bool {
        app.get_sheet() == self.sheet && with(|f| f.sheet_turn) == self.turn
    }

    /// Takes off the busy mark this question put on. Closing a sheet takes it
    /// off already, so after that a mark belongs to another question.
    pub(super) fn release(&self, app: &App) {
        if with(|f| f.sheet_turn) == self.turn { app.set_sheet_busy(false); }
    }
}

/// A refusal is said in the sheet that asked (`open`), or, once it is gone,
/// in the line above the payments: never in the sheet of something else.
pub(super) fn answer_error(app: &App, open: bool, message: impl Into<SharedString>) {
    if open { sheet_error(app, message); } else { app.set_wait_note(message.into()); }
}

/// Names a payment's recipient by О8: a contact only for the very address
/// stored for it.
pub(super) fn who_of(f: &Flow, to_address: Option<&str>) -> (String, String, Vec<SharedString>) {
    match to_address.map(address) {
        Some(Ok(a)) => {
            let contacts: Vec<(&str, &str)> = f.contacts.iter().filter_map(|c| c.address.as_deref().map(|ad| (c.raw_name.as_str(), ad))).collect();
            let groups = a.groups.iter().cloned().map(SharedString::from).collect();
            match recipient(&a, contacts) {
                Recipient::Contact(name) => {
                    let notice = text_notice(&name);
                    (name.text, notice.into(), groups)
                }
                Recipient::Unknown => (tr("Not an address of your contacts", "Адрес не из ваших контактов").into(), tr("Check the address with the recipient another way.", "Сверьте адрес с получателем по другому каналу.").into(), groups),
            }
        }
        Some(Err(_)) => (tr("Broken address", "Адрес с ошибкой").into(), tr("It cannot be paid to.", "Платить на него нельзя.").into(), Vec::new()),
        None => (tr("A recipient without an address", "Получатель без адреса").into(), tr("The payment will have no payment proof.", "У платежа не будет доказательства оплаты.").into(), Vec::new()),
    }
}

pub(super) fn review_recipient(f: &Flow, flow: &SendFlow, review: &Value, testnet: bool) -> Option<(String, String, Vec<SharedString>)> {
    if review.get("op")?.as_str()? != flow.op { return None; }
    let addr = match review.get("receiver_address")? {
        Value::Null => None,
        Value::String(key) => Some(address_of_key(&hex32(key)?, testnet)),
        _ => return None,
    };
    Some(who_of(f, addr.as_deref()))
}

/// Opens the signing window with the wallet's own numbers after keeping
/// the reply in the journal. An already held reply is claimed for manual signing.
pub(super) fn open_sign(app: &App, flow: SendFlow, reply: Option<String>) {
    let Some(client) = client() else { return };
    let asker = Asker::now(app);
    app.set_wait_note(SharedString::new());
    app.set_sheet_busy(true);
    let op = flow.op.clone();
    spawn(
        app,
        move || {
            let held = if let Some(reply) = reply {
                json!({"op": op, "slate": reply})
            } else {
                json!({"op": op})
            };
            client.call("paycore.send.hold_reply", held, SIGN)?;
            let review = client.call("paycore.send.review", json!({"op": op}), QUICK)?;
            let status = client.call("host.status", json!({}), QUICK)?;
            let wait = client.call("paycore.wallet.chain_status", json!({}), QUICK)
                .as_ref().map(SigningWait::read).unwrap_or_default();
            Ok((review, status, wait))
        },
        move |app, result| {
            // Asked from the main screen or the details of a payment there is
            // no sheet of its own to say it in.
            let refuse = |why: String| {
                let sheet = app.get_sheet();
                let open = asker.is_open(app) && !matches!(sheet, 0 | 21);
                asker.release(app);
                if sheet == 21 { app.global::<crate::ui::OpCancel>().set_error(why.as_str().into()); }
                answer_error(app, open, why);
            };
            let (review, status, wait) = match result {
                Ok(values) => values,
                Err(e) => return refuse(say(&e)),
            };
            let invalid = || refuse(tr("Cannot verify the details of this payment", "Не удалось проверить данные этого платежа").into());
            let testnet = match status.get("network").and_then(Value::as_str) {
                Some("test") => true,
                Some("main") => false,
                _ => return invalid(),
            };
            let number = |key| review.get(key).and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
            let (Some(sent), Some(fee)) = (number("amount"), number("fee")) else { return invalid() };
            let Some(total) = sent.checked_add(fee) else { return invalid() };
            let details = with(|f| review_recipient(f, &flow, &review, testnet));
            let Some((who, note, groups)) = details else { return invalid() };
            // the owner has opened something else meanwhile: it is not covered
            if !asker.is_open(app) && app.get_sheet() != 0 { return asker.release(app); }
            with(|f| {
                app.set_sign_amount(amount(sent).into());
                app.set_sign_fee(amount(fee).into());
                app.set_sign_total(amount(total).into());
                app.set_sign_who(who.into());
                app.set_sign_who_note(note.into());
                app.set_sign_who_groups(model(groups));
                app.set_sign_can_cancel(review.get("can_cancel").and_then(Value::as_bool) == Some(true));
                f.send = Some(flow);
            });
            app.set_signing_wait(wait.words().into());
            app.set_sheet_busy(false);
            app.set_sheet_error(SharedString::new());
            app.set_sheet(3);
        },
    );
}

/// O65: what is said of the address a payment names, against the address
/// saved for the contact it came from: another address is said aloud -
/// and louder when the saved one was compared by the check code.
pub(super) fn another_address(saved: Option<&str>, declared: &str) -> bool { saved.is_some_and(|saved| saved != declared) }

pub(super) fn address_note(saved: Option<&str>, checked: bool, declared: &str) -> &'static str {
    match saved {
        Some(saved) if saved != declared && checked => tr("Careful: the payment names another address than the one you checked with this contact", "Осторожно: в платеже другой адрес, не тот, что вы сверяли с этим контактом"),
        Some(saved) if saved != declared => tr("The payment names another address than the one saved for this contact", "В платеже другой адрес, не тот, что сохранён у этого контакта"),
        Some(_) if checked => tr("The address of the payment is the one you checked with this contact", "Адрес в платеже — тот, что вы сверяли с этим контактом"),
        _ => tr("Address declared in the payment", "Адрес, указанный в платеже"),
    }
}

// The S1 proof address is declared by the sender. Only the authenticated
// delivery envelope identifies a local contact before the receiver answers.
pub(super) fn incoming_sender(f: &Flow, id: Option<&str>, sender: Option<[u8; 32]>) -> (String, String, Vec<SharedString>) {
    let known = id.and_then(|id| f.incoming.iter().find(|i| i.id == id)).and_then(|i| f.contacts.iter().find(|c| c.key == i.from));
    let contact = known.map(|c| c.shown.clone());
    let from = contact.unwrap_or_else(|| tr("Sender unverified", "Отправитель не подтверждён").into());
    match sender {
        Some(key) => {
            let Some(declared) = view_address(Some(key), f.testnet) else {
                return (from, tr("Address unavailable until network is known", "Адрес недоступен, пока сеть не определена").into(), Vec::new());
            };
            let groups = address(&declared).ok().into_iter().flat_map(|a| a.groups).map(SharedString::from).collect();
            (from, address_note(known.and_then(|c| c.address.as_deref()), known.is_some_and(|c| c.checked), &declared).into(), groups)
        }
        None => (from, tr("The sender named no address.", "Отправитель не указал адрес.").into(), Vec::new()),
    }
}

/// Reads an incoming payment and opens the window that asks about it.
pub(super) fn open_incoming(app: &App, mut flow: ReceiveFlow) {
    let Some(client) = client() else { return };
    let slate = flow.slate.clone();
    app.set_sheet_busy(true);
    let asker = Asker::now(app);
    spawn(
        app,
        move || client.call("paycore.slate.read", json!({ "slate": slate }), QUICK),
        move |app, read| {
            // Asked from the main screen there is no sheet to say it in.
            let refuse = |why: String| {
                let open = asker.is_open(app) && app.get_sheet() != 0;
                asker.release(app);
                answer_error(app, open, why);
            };
            let read = match read {
                Ok(r) => r,
                Err(e) => return refuse(say(&e)),
            };
            let stage = read.get("stage").and_then(Value::as_str);
            // The owner has closed the question or opened something else. The
            // answer to an invoice needs no window: it is finished all the same.
            if stage != Some("I2") && !asker.is_open(app) { return asker.release(app); }
            match stage {
                Some("S1") => {}
                // an invoice is paid by its text; one that came as a message
                // has no place to send the reply back to
                Some("I1") if flow.id.is_none() => return open_invoice(app, flow.slate),
                Some("I1") => return refuse(tr("This is an invoice. It is paid by its text: “Receive”, then paste the text.", "Это счёт на оплату. Он оплачивается по тексту: «Получить», затем вставьте текст.").into()),
                Some("S2") if flow.id.is_none() => {
                    let id = text(&read, "slate_id").filter(|id| !id.is_empty());
                    let op = with(|f| f.history_cache.as_ref()?.sends.iter().find(|row|
                        id.as_deref() == Some(row.slate_id.as_str()) && !row.invoice && !row.locked &&
                        !row.session_expired && matches!(row.state.as_str(), "prepared" | "awaiting_chain"))
                        .map(|row| row.op.clone()));
                    if let Some(op) = op { return open_sign(app, SendFlow { op, slate_id: id }, Some(flow.slate)); }
                    return refuse(tr("This is a recipient's reply. It goes into the send window.", "Это ответ получателя. Его вставляют в окне отправки.").into());
                }
                // O64: the payer's answer to an invoice this wallet made
                Some("I2") => return finish_invoice(app, asker, None, flow.slate),
                _ => return refuse(tr("This is not a payment that can be accepted", "Это не платёж, который можно принять").into()),
            }
            let Some(value) = read.get("amount").and_then(Value::as_str).and_then(|a| a.parse::<u64>().ok()) else {
                return refuse(tr("The payment names no amount", "В платеже не указана сумма").into());
            };
            if flow.id.as_deref().and_then(tor_ask).is_some() {
                let Some(slate_id) = text(&read, "slate_id") else {
                    return refuse(tr("This is not a payment that can be accepted", "Это не платёж, который можно принять").into());
                };
                flow.tor_slate_id = Some(slate_id);
            }
            let sender = text(&read, "sender_address").as_deref().and_then(hex32);
            let warned = with(|f| {
                let saved = flow.id.as_deref().and_then(|id| f.incoming.iter().find(|i| i.id == id)).and_then(|i| f.contacts.iter().find(|c| c.key == i.from)).and_then(|c| c.address.clone());
                let warned = view_address(sender, f.testnet).is_some_and(|declared| another_address(saved.as_deref(), &declared));
                let (from, note, groups) = incoming_sender(f, flow.id.as_deref(), sender);
                app.set_in_amount(amount(value).into());
                app.set_in_from(from.into());
                app.set_in_from_note(note.into());
                app.set_in_from_groups(model(groups));
                f.receive = Some(flow);
                warned
            });
            app.set_sheet_busy(false);
            app.set_sheet_error(SharedString::new());
            app.set_sheet(5);
            // the amount and the sender stood beside the button that was pressed;
            // another address than the saved one did not, and it is read first
            let at_once = with(|f| f.accept_at_once.take().is_some_and(|id| f.receive.as_ref().and_then(|r| r.id.as_ref()) == Some(&id)));
            if at_once && !warned { app.invoke_incoming_accept(); }
        },
    );
}

/// The amount of a payment that waits, once it has been read from its text.
pub(super) fn waiting_amount(id: &str) -> Option<u64> { with(|f| f.incoming_amounts.get(id).copied().flatten()) }

/// Reads the amounts of what came since the last look, one time each.
pub(super) fn read_amounts(app: &App) {
    let Some(client) = client() else { return };
    let new: Vec<(String, String)> = with(|f| {
        let known: Vec<String> = f.incoming.iter().map(|i| i.id.clone()).collect();
        f.incoming_amounts.retain(|id, _| known.contains(id));
        let new: Vec<_> = f.incoming.iter().filter(|i| !f.incoming_amounts.contains_key(&i.id)).map(|i| (i.id.clone(), i.slate.clone())).collect();
        for (id, _) in &new { f.incoming_amounts.insert(id.clone(), None); }
        new
    });
    if new.is_empty() { return; }
    spawn(app, move || new.into_iter().map(|(id, slate)| {
        let read = client.call("paycore.slate.read", json!({ "slate": slate }), QUICK).ok();
        let value = read.filter(|r| r.get("stage").and_then(Value::as_str) == Some("S1"))
            .and_then(|r| r.get("amount")?.as_str()?.parse::<u64>().ok());
        (id, value)
    }).collect::<Vec<_>>(), |app, read| {
        with(|f| for (id, value) in read {
            if let Some(slot) = f.incoming_amounts.get_mut(&id) { *slot = value; }
        });
        refresh(app);
    });
}

enum InvoiceRead {
    Request(Value),
    New(InvoiceNumbers),
    Saved(Value),
    Malformed,
}

// The core has matched the complete I1. A missing saved I2 must never
// turn this read into an instruction to pay.
fn read_slate_invoice(review: &Value, saved: impl FnOnce(&str) -> Result<Value, CallError>) -> Result<InvoiceRead, CallError> {
    let Some(numbers) = invoice_numbers(review) else { return Ok(InvoiceRead::Malformed) };
    match numbers.paid_op.as_deref() {
        Some(op) => saved(op).map(InvoiceRead::Saved),
        None => Ok(InvoiceRead::New(numbers)),
    }
}

#[test]
fn paid_slate_invoice_only_reads_its_recorded_reply() {
    let op = "00112233445566778899aabbccddeeff";
    let numbers = |paid_op: Value| json!({"amount":"100", "fee":"2", "ttl_cutoff_height":0, "paid_op":paid_op});
    let review = numbers(json!(op));
    let saved = read_slate_invoice(&review, |id| {
        assert_eq!(id, op);
        Ok(json!({"slate":"saved"}))
    });
    assert!(matches!(saved, Ok(InvoiceRead::Saved(v)) if v.get("slate").and_then(Value::as_str) == Some("saved")));
    assert!(matches!(read_slate_invoice(&review, |_| Err(CallError::Gone)), Err(CallError::Gone)));
    assert!(matches!(read_slate_invoice(&numbers(json!("")), |_| Err(CallError::Gone)), Ok(InvoiceRead::Malformed)));
    assert!(matches!(read_slate_invoice(&numbers(Value::Null), |_| Err(CallError::Gone)), Ok(InvoiceRead::New(_))));
}

/// Asks the wallet what paying the invoice takes and opens the window that
/// shows it. The numbers are the wallet's own, not read from the text here.
pub(super) fn open_invoice(app: &App, slate: String) {
    let Some(client) = client() else { return };
    app.set_sheet_busy(true);
    with(|f| f.invoice_pending = Some(slate.clone()));
    let asked = slate.clone();
    let request = payment_request::is_request(&asked);
    app.set_inv_address(SharedString::new());
    app.set_inv_recorded_op(SharedString::new());
    app.set_inv_resume(false);
    app.set_inv_request(request);
    spawn(
        app,
        move || {
            let review = if request {
                client.call("paycore.request.review", json!({ "request": asked }), QUICK).map(InvoiceRead::Request)
            } else {
                client.call("paycore.invoice.review", json!({ "slate": asked }), QUICK)
                    .and_then(|v| read_slate_invoice(&v, |op| client.call("paycore.send.result", json!({ "op": op }), QUICK)))
            };
            let wait = client.call("paycore.wallet.chain_status", json!({}), QUICK)
                .as_ref().map(SigningWait::read).unwrap_or_default();
            (review, wait)
        },
        move |app, (review, wait)| {
            if !with(|f| f.invoice_pending.as_deref() == Some(slate.as_str())) { return; }
            app.set_signing_wait(wait.words().into());
            let review = match review {
                Ok(r) => {
                    with(|f| f.invoice_pending = None);
                    r
                }
                Err(e) if wait != SigningWait::Ready && invoice_numbers_unavailable(&e) => {
                    with(|f| f.invoice = None);
                    app.set_inv_reviewed(false);
                    app.set_inv_until(SharedString::new());
                    app.set_sheet_error(SharedString::new());
                    app.set_sheet_busy(false);
                    app.set_sheet(10);
                    return;
                }
                Err(e) => {
                    with(|f| f.invoice_pending = None);
                    return sheet_error(app, if request { payment_request::error(&e) } else { say_invoice(&e) });
                }
            };
            let shown = match review {
                InvoiceRead::Request(v) => return payment_request::reviewed(app, slate, &v),
                InvoiceRead::Saved(v) => return show_invoice_reply(app, &v, true),
                InvoiceRead::Malformed => return sheet_error(app, tr("Cannot verify the invoice's details", "Не удалось проверить данные счёта")),
                InvoiceRead::New(numbers) => numbers,
            };
            let flow = InvoiceFlow { request_id: None, existing_op: None, slate, amount: shown.amount, fee: shown.fee };
            app.set_inv_amount(amount(shown.amount).into());
            app.set_inv_fee(amount(shown.fee).into());
            app.set_inv_total(amount(shown.total).into());
            app.set_inv_reviewed(true);
            app.set_inv_until(match shown.cutoff {
                0 => SharedString::new(),
                height => fill(tr("The invoice can be paid before block {}.", "Счёт можно оплатить до блока {}."), &[&height.to_string()]).into(),
            });
            with(|f| {
                f.receive = None;
                f.invoice = Some(flow);
            });
            app.set_sheet_busy(false);
            app.set_sheet_error(SharedString::new());
            app.set_sheet(10);
        },
    );
}

pub(super) fn invoice_numbers_unavailable(error: &CallError) -> bool {
    signing_wait_error(error) || matches!(error, CallError::Rpc { name, message, .. }
        if name == "insufficient_funds" ||
            (name == "refused" && message == "chain state unknown") ||
            (name == "bad_slate" && message == "time-to-live cannot be checked"))
}

/// What the wallet said about an invoice, or nothing if any of it is
/// missing or does not add up: the window shows all of it or none.
pub(super) use fly_ui_rules::send::InvoiceNumbers;

pub(super) fn invoice_numbers(review: &Value) -> Option<InvoiceNumbers> {
    InvoiceNumbers::read(review)
}

/// What the wallet is asked when an invoice is paid: the text read, and
/// both numbers the window showed as the most the user agreed to.
pub(super) fn invoice_pay_params(flow: &InvoiceFlow) -> Value {
    let key = if flow.request_id.is_some() { "request" } else { "slate" };
    let mut params = serde_json::Map::new();
    params.insert(key.into(), json!(flow.slate));
    params.insert("max_amount".into(), json!(flow.amount.to_string()));
    params.insert("max_fee".into(), json!(flow.fee.to_string()));
    if let Some(op) = &flow.existing_op { params.insert("existing_op".into(), json!(op)); }
    Value::Object(params)
}

pub(super) fn invoice_reply_title(again: bool) -> &'static str {
    if again {
        tr("Saved reply — send it to the invoice issuer", "Ответ сохранён — передайте его тому, кто выставил счёт")
    } else {
        tr("Reply ready — send it to the invoice issuer", "Ответ готов — передайте его тому, кто выставил счёт")
    }
}

/// Only reached after the payer agrees to the displayed numbers.
pub(super) fn pay_invoice(app: &App, flow: InvoiceFlow) {
    if app.get_sheet() != 10 || app.get_sheet_busy() { return; }
    if flow.existing_op.is_none() && !app.get_signing_wait().is_empty() {
        // a new block is coming in: the agreement is taken now and kept until the block is in
        // only the wait the window called short: any other reason keeps the button closed
        if app.get_signing_soon() {
            defer(Deferred::Pay(flow));
            app.set_sheet_busy(true);
            app.set_sheet_error(SharedString::new());
        }
        return;
    }
    #[cfg(test)]
    SIGN_ASKED.with(|asked| asked.borrow_mut().push(format!("invoice {}", flow.slate)));
    let Some(client) = client() else { return };
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
    spawn(
        app,
        {
            let params = invoice_pay_params(&flow);
            let method = if flow.request_id.is_some() { "paycore.request.pay" } else { "paycore.invoice.pay" };
            move || client.call(method, params, SIGN)
        },
        move |app, paid| {
            let open = app.get_sheet() == 10 && with(|f| f.invoice.as_ref() == Some(&flow));
            refresh(app);
            match paid {
                Ok(paid) if flow.request_id.is_some() => payment_request::paid(app, &flow, &paid),
                Ok(paid) if open => show_invoice_reply(app, &paid, false),
                Ok(_) => app.set_wait_note(tr("You agreed to an invoice, and its issuer still needs your reply. Paste the same invoice in “Receive” again: the wallet gives the reply and pays nothing twice.", "Вы согласились оплатить счёт, и тому, кто его выставил, ещё нужен ваш ответ. Вставьте тот же счёт в «Получить» ещё раз: кошелёк выдаст ответ и дважды не заплатит.").into()),
                Err(e) if signing_wait_error(&e) => if open { wait_for_signing_chain(app) },
                Err(e) if flow.request_id.is_some() => answer_error(app, open, payment_request::error(&e)),
                Err(e) => answer_error(app, open, say_invoice(&e)),
            }
        },
    );
}

fn show_invoice_reply(app: &App, paid: &Value, again: bool) {
    let Some(reply) = text(paid, "slate").filter(|reply| !reply.is_empty()) else {
        return sheet_error(app, tr("The wallet gave no reply to pass on. Read the invoice again", "Кошелёк не выдал ответ для передачи. Прочитайте счёт ещё раз"));
    };
    with(|f| f.invoice = None);
    let note = tr("Send this text to whoever issued the invoice. They complete the payment and send it to the network; until then the money stays reserved. If the text is lost, read the same invoice again: the wallet gives this reply again and pays nothing twice.", "Отправьте этот текст тому, кто выставил счёт. Он завершит платёж и отправит его в сеть; до тех пор деньги остаются в резерве. Если текст потерян, прочитайте тот же счёт ещё раз: кошелёк выдаст этот ответ снова и дважды не заплатит.");
    show_out(app, invoice_reply_title(again), note, &reply, false);
}

pub(super) fn close_sheet(app: &App) {
    // what a closed window was about does not linger for the next one (O64)
    with(|f| {
        f.issued = None;
        f.invoice_pending = None;
        f.deferred = None;
        f.deferred_at = None;
    });
    deals::send_closed();
    card_ui::reset(app);
    app.set_sheet_busy(false);
    app.set_sheet_error(SharedString::new());
    app.set_sheet(0);
}

/// Shows a Slatepack text to pass on.
/// K200: next to a reply that is shown, offers the sender's text of the same payment.
pub(super) fn offer_request(app: &App, slate_id: Option<String>) {
    app.set_out_can_request(slate_id.is_some());
    with(|f| f.request_of = slate_id);
}

pub(super) fn show_out(app: &App, title: &str, note: &str, out: &str, wants_reply: bool) {
    // a text shown anew is not the invoice shown before (O64); the one
    // who shows an invoice says so after this
    with(|f| f.issued = None);
    app.global::<crate::ui::Scene>().set_plane(false);
    app.set_out_title(title.into());
    app.set_out_note(note.into());
    app.set_out_text(out.into());
    app.set_out_wants_reply(wants_reply);
    app.set_out_needs_session(wants_reply);
    app.set_out_copied(false);
    app.set_out_can_tor(false);
    app.set_out_can_resend(false);
    app.set_out_can_direct(false);
    app.set_out_can_request(false);
    app.set_out_resend_note(SharedString::new());
    app.set_out_waiting(false);
    with(|f| f.tor_wait = None);
    app.set_sheet_busy(false);
    app.set_sheet_error(SharedString::new());
    app.set_sheet(2);
}

/// The address a payment names is the one on file for the chosen contact; a
/// contact without one is paid by a text that names none.
fn reviewed_address(on_file: Option<&str>, named: &str) -> bool {
    on_file.unwrap_or_default() == named
}

#[cfg(test)]
#[test]
fn a_contact_without_an_address_can_be_given_a_text() {
    assert!(reviewed_address(None, "") && reviewed_address(Some("grin1a"), "grin1a"));
    for (on_file, named) in [(Some("grin1a"), ""), (Some("grin1a"), "grin1b"), (None, "grin1a")] {
        assert!(!reviewed_address(on_file, named));
    }
}

pub(super) fn contact_send_params(amount: u64, contact: &str, auto_finalize: bool) -> Value {
    if auto_finalize {
        json!({ "amount": amount.to_string(), "deliver_to": contact, "auto_finalize": true })
    } else {
        json!({ "amount": amount.to_string(), "deliver_to": contact })
    }
}

pub(super) fn payment_address_key(saved: Option<&str>, testnet: bool) -> Result<Option<[u8; 32]>, &'static str> {
    let Some(saved) = saved else { return Ok(None) };
    address(saved).ok().filter(|a| a.testnet == testnet).and_then(|a| key_of_address(&a))
        .map(Some).ok_or_else(|| tr("Check the contact's Grin address and network before sending.",
                                    "Проверьте адрес Grin и сеть контакта перед отправкой."))
}

#[test]
fn payment_address_must_not_silently_lose_the_proof() {
    assert_eq!(payment_address_key(None, true), Ok(None));
    for bad in ["", " ", "grin1broken"] {
        assert!(payment_address_key(Some(bad), true).is_err());
    }
}

pub(super) enum SendSubmission {
    Recovered(String),
    Prepared(String, String, Option<String>, Option<Result<(), String>>),
}

pub(super) struct SendAttempt {
    pub(super) id: Arc<()>,
    pub(super) form_visible: bool,
}

pub(super) fn take_send_attempt(slot: &mut Option<SendAttempt>, attempt: &Arc<()>) -> bool {
    if slot.as_ref().is_some_and(|found| Arc::ptr_eq(&found.id, attempt)) {
        return slot.take().is_some_and(|found| found.form_visible);
    }
    false
}

/// What the window says once a payment went to an address over Tor.
#[allow(non_snake_case)]
pub(super) fn TOR_SENT_NOTE() -> &'static str {
    tr("The payment went over Tor to the wallet at this address. When it answers — at once if it takes payments by itself, otherwise when its owner says yes — the payment appears under “Waiting for you”, where you confirm it. If Tor does not reach it, you will see why under Problems; this same text can then be passed by hand.", "Платёж ушёл через Tor кошельку по этому адресу. Когда он ответит — сразу, если принимает платежи сам, иначе когда его владелец согласится, — платёж появится в «Ждут вас», там вы его подтвердите. Если Tor не дойдёт, причина будет в «Неполадках»; этот же текст тогда можно передать вручную.")
}

pub(super) fn wire_sheets(app: &App) {
    let weak = app.as_weak();
    app.on_send_form_left(move || with(|f| {
        if let Some(attempt) = &mut f.send_attempt { attempt.form_visible = false; }
        f.retry = None;
        if let Some(app) = weak.upgrade() { app.set_send_contact_retry(false); }
    }));
    contact_payment::attach(app);
    send_fee::attach(app);
    // the text sheet of a payment to an address: send it over Tor (again)
    let weak = app.as_weak();
    app.on_out_tor(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() != 2 || app.get_sheet_busy() || !app.get_out_can_tor() { return; }
        let Some(flow) = with(|f| f.send.clone()) else { return sheet_error(&app, tr("No payment to send", "Нет платежа для отправки")) };
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        let op = flow.op.clone();
        spawn(
            &app,
            move || client.call("paycore.onion.send", json!({ "op": flow.op }), QUICK),
            move |app, out| {
                // another payment's text may be open by now: its title and state are its own
                if app.get_sheet() != 2 || !app.get_out_can_tor() || !with(|f| f.send.as_ref().is_some_and(|shown| shown.op == op)) {
                    return refresh(app);
                }
                app.set_sheet_busy(false);
                match out {
                    Ok(_) => {
                        app.set_out_title(tr("Payment sent over Tor", "Платёж отправлен через Tor").into());
                        app.set_out_note(TOR_SENT_NOTE().into());
                        app.set_out_waiting(true);
                        with(|f| f.tor_wait = Some(op));
                        // a look begun before this still tells of the refusal before
                        refresh(app);
                    }
                    Err(e) => sheet_error(app, say_tor(&e)),
                }
            },
        );
    });

    // The steps of a payment say "your signature is needed": the button
    // under them opens the same review as «Waiting for you». Nothing is signed here.
    let weak = app.as_weak();
    app.on_op_sign(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(line) = usize::try_from(index).ok().and_then(|i| app.get_all_ops().row_data(i)) else { return };
        let Some(op) = with(|f| op_to_sign(&line, &f.waits, &f.contact_cards)) else { return };
        app.set_sheet_error(SharedString::new());
        app.set_wait_note(SharedString::new());
        open_sign(&app, SendFlow { op, slate_id: None }, None);
    });

    // A payment Tor did not take, sent over Tor again from its line
    let weak = app.as_weak();
    app.on_op_tor_retry(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(line) = usize::try_from(index).ok().and_then(|i| app.get_all_ops().row_data(i)) else { return };
        if !line.tor_failed || line.operation_id.is_empty() { return; }
        let op = line.operation_id.to_string();
        if with(|f| matches!(f.tor_retries.get(&op), Some(TorRetry::Sending))) { return; }
        let Some(client) = client() else {
            return set_tor_retry(&app, &op, Some(TorRetry::Refused(say_tor(&CallError::Gone))));
        };
        set_tor_retry(&app, &op, Some(TorRetry::Sending));
        let pending = op.clone();
        spawn(
            &app,
            move || client.call("paycore.onion.send", json!({ "op": op }), QUICK),
            move |app, out| {
                set_tor_retry(app, &pending, out.err().map(|e| TorRetry::Refused(say_tor(&e))));
                refresh(app);
            },
        );
    });

    // send: how much and to whom
    let weak = app.as_weak();
    app.on_send_prepare(move |typed, to, typed_address, auto_finalize| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() != 1 || app.get_sheet_busy() || with(|f| f.send_attempt.is_some()) { return; }
        let value = match parse_amount(&typed) {
            Ok(v) => v,
            Err(e) => return sheet_error(&app, amount_error(e)),
        };
        let Some(client) = client() else { return };
        let (params, named) = match with(|f| {
            let testnet = f.testnet.ok_or(tr("Wallet network unavailable", "Сеть кошелька недоступна"))?;
            if let Ok(index) = usize::try_from(to) {
                let c = f.contacts.get(index).ok_or(tr("No such contact", "Нет такого контакта"))?;
                if c.glaux && !app.global::<crate::ui::Settings>().get_mail_payments() {
                    return Err(tr("Payments are switched off in GlauxMail.", "Платежи через GlauxMail выключены."));
                }
                if !glaux::can_send(&app, c) {
                    return Err(tr("Contact delivery is unavailable. Choose manual Slatepack or review the contact's connection.", "Доставка этому контакту недоступна. Выберите ручной Slatepack или проверьте соединение с контактом."));
                }
                // Its proof would name the address that was left: the payment could not be finished.
                if contact_routes::left_address(f, c) {
                    return Err(tr("This person moved to another identity and left this address. Pay the new contact, or put the new address into this one.", "Этот человек переехал и оставил этот адрес. Платите новому контакту или впишите новый адрес в этот."));
                }
                let mut params = contact_send_params(value, &c.key, auto_finalize);
                let saved = contact_routes::address_for(f, c);
                if let Some(key) = payment_address_key(saved, testnet)? {
                    if let Some(fields) = params.as_object_mut() {
                        fields.insert("proof_to".into(), json!(hex(&key)));
                    }
                }
                return Ok((params, Some((c.shown.clone(), saved.map(str::to_owned)))));
            }
            let typed_address = typed_address.trim();
            if app.get_send_to() >= 0 {
                // The old words may be in other hands: nothing goes to that address.
                if f.contacts.get(app.get_send_to() as usize).is_some_and(|c| contact_routes::left_address(f, c)) {
                    return Err(tr("This person moved to another identity and left this address. Pay the new contact, or put the new address into this one.", "Этот человек переехал и оставил этот адрес. Платите новому контакту или впишите новый адрес в этот."));
                }
                let reviewed = f.contacts.get(app.get_send_to() as usize).and_then(|c| contact_routes::address_for(f, c));
                if !reviewed_address(reviewed, typed_address) {
                    return Err(tr("Reopen the contact and check both addresses.", "Откройте контакт заново и сверьте оба адреса."));
                }
            }
            if typed_address.is_empty() {
                if to == TO_ADDRESS {
                    return Err(tr("Type the recipient's grin1… address", "Впишите адрес получателя grin1…"));
                }
                // a text made for a contact without an address still names them in the payments
                let named = usize::try_from(app.get_send_to()).ok().and_then(|i| f.contacts.get(i)).map(|c| (c.shown.clone(), None));
                return Ok((json!({ "amount": value.to_string() }), named));
            }
            if to == TO_ADDRESS && (app.global::<crate::ui::Settings>().get_by_hand() || !app.get_tor_on() || !f.onion) {
                return Err(tr("Delivery to a grin1 address requires Tor. Choose a delivery method again.", "Для доставки на адрес grin1 нужен Tor. Заново выберите способ доставки."));
            }
            let a = address(typed_address).map_err(|_| tr("Broken address: check all of it", "Адрес с ошибкой: проверьте его целиком"))?;
            if a.testnet != testnet {
                return Err(if testnet { tr("This is a Mainnet address, the wallet is on Testnet", "Это адрес Mainnet, а кошелёк в Testnet") } else { tr("This is a Testnet address, the wallet is on Mainnet", "Это адрес Testnet, а кошелёк в Mainnet") });
            }
            let key = key_of_address(&a).ok_or(tr("This is not a Grin wallet address", "Это не адрес кошелька Grin"))?;
            if contact_routes::only_a_left_address(f, &a.full) {
                return Err(tr("This person moved to another identity and left this address. Pay the new contact, or put the new address into this one.", "Этот человек переехал и оставил этот адрес. Платите новому контакту или впишите новый адрес в этот."));
            }
            let who = who_of(f, Some(&a.full)).0;
            Ok((json!({ "amount": value.to_string(), "proof_to": hex(&key) }), Some((who, Some(a.full)))))
        }) {
            Ok(x) => x,
            Err(message) => return sheet_error(&app, message),
        };
        // O51 and O86: hold the core to the displayed numbers for exactly
        // the inputs and fee choices the owner approved.
        let mut params = params;
        if !send_fee::approve(&app, value, &mut params) {
            return;
        }
        let whom = with(|f| usize::try_from(to).ok().or_else(|| usize::try_from(app.get_send_to()).ok()).and_then(|i| f.contacts.get(i)).map(|c| c.key.clone()));
        // The fee may have come out of the sum: what is sent, not what was typed, pays a deal.
        let real = text(&params, "expected_amount").and_then(|sum| sum.parse().ok()).unwrap_or(value);
        if real != value && deals::pays_now(value, whom.as_deref()) {
            return sheet_error(&app, fill(tr("The fee is taken from the sum: the seller would get {} GRIN, less than the deal says. Turn that off or add funds.",
                "Комиссия вычитается из суммы: продавец получит {} GRIN, меньше, чем в сделке. Отключите это или пополните кошелёк."), &[&amount(real)]));
        }
        let delivered = params.get("deliver_to").is_some();
        let auto_contact = delivered && auto_finalize;
        let retry = with(|f| f.retry.clone());
        if retry.as_ref().is_some_and(|retry| text(&params, "deliver_to").as_deref() != Some(&retry.key)) {
            return sheet_error(&app, tr("Choose the original contact to send this payment again.", "Чтобы отправить платёж заново, выберите того же получателя."));
        }
        let delivery_label = if usize::try_from(to).ok().is_some_and(|i| with(|f| f.contacts.get(i).is_some_and(|c| c.glaux))) { "GlauxMail" } else { "Nostr" };
        // "Over Tor — to a grin1 address" was chosen in the send window
        let to_address = !delivered && to == TO_ADDRESS && params.get("proof_to").is_some() && with(|f| f.onion);
        let attempt = Arc::new(());
        with(|f| f.send_attempt = Some(SendAttempt { id: attempt.clone(), form_visible: true }));
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        let ack_client = client.clone();
        let for_deal = deals::sending(value, whom.as_deref());
        spawn(
            &app,
            move || {
                let receipt = match client.call("paycore.send.intent", json!({}), QUICK) {
                    Ok(value) => value,
                    Err(err) => return (false, Err(err)),
                };
                if let Some(op) = text(&receipt, "pending") {
                    return (false, Ok(SendSubmission::Recovered(op)));
                }
                let Some(intent) = text(&receipt, "intent_id") else { return (false, Err(CallError::Gone)) };
                let Some(object) = params.as_object_mut() else { return (false, Err(CallError::Gone)) };
                object.insert("intent_id".into(), json!(intent));
                let cancelled = if let Some(retry) = retry {
                    if let Err(err) = client.call("paycore.send.cancel", cancel_params(&retry.op, false), QUICK) {
                        return (false, Err(err));
                    }
                    true
                } else {
                    false
                };
                let prepared = match client.call("paycore.send.prepare", params, SIGN) {
                    Ok(prepared) => prepared,
                    Err(err) => return (cancelled, Err(err)),
                };
                let Some(op) = text(&prepared, "op").filter(|op| op == &intent) else {
                    return (cancelled, Err(CallError::Gone));
                };
                if prepared.get("replayed").and_then(Value::as_bool) == Some(true) {
                    return (cancelled, Ok(SendSubmission::Recovered(op)));
                }
                let Some(slate) = text(&prepared, "slate") else { return (cancelled, Err(CallError::Gone)) };
                #[cfg(target_os = "android")]
                if auto_contact {
                    payment_notice::track(&client, &op);
                }
                let id = if auto_contact {
                    None
                } else {
                    client.call("paycore.slate.read", json!({ "slate": slate }), QUICK).ok().and_then(|r| text(&r, "slate_id"))
                };
                // the payment is prepared whatever Tor says; what Tor says
                // decides only how its text travels
                let posted = to_address.then(|| client.call("paycore.onion.send", json!({ "op": op }), QUICK).map(|_| ()).map_err(|e| say_tor(&e)));
                (cancelled, Ok(SendSubmission::Prepared(op, slate, id, posted)))
            },
            move |app, (cancelled, out)| {
                note_command(app, crate::sync::Kind::PaymentCommand, &out);
                let current = with(|f| take_send_attempt(&mut f.send_attempt, &attempt)) && app.get_sheet() == 1;
                match &out {
                    Ok(SendSubmission::Prepared(op, ..)) => deals::prepared(for_deal, op),
                    // Whom the recovered payment goes to is not told: the
                    // deal offers it for linking, and Pay asks first.
                    Err(_) if current => deals::not_sent(for_deal),
                    _ => {}
                }
                if cancelled && current {
                    with(|f| f.retry = None);
                    app.set_send_contact_retry(false);
                }
                if !current {
                    if let Ok(SendSubmission::Prepared(op, _, _, _)) = out {
                        with(|f| {
                            if auto_contact { f.contact_payments.insert(op.clone(), contact_payment::Attempt::new()); }
                            if let Some(recipient) = named { f.op_to.insert(op, recipient); }
                        });
                        refresh(app);
                    } else if cancelled {
                        refresh(app);
                    }
                    return;
                }
                match out {
                    Ok(SendSubmission::Recovered(op)) => {
                        close_sheet(app);
                        app.set_page(1);
                        app.set_wait_note(fill(tr(
                            "Payment {} was already prepared. Check All operations before starting another one.",
                            "Платёж {} уже подготовлен. Проверьте «Все операции» перед новой отправкой.",
                        ), &[&op]).into());
                        refresh(app);
                        spawn(app, move || ack_client.call("paycore.send.ack", json!({"op":op}), QUICK), |_, _| {});
                    }
                    Err(e) if !cancelled && !contact_payment::prepare_definitely_refused(&e) => {
                        close_sheet(app);
                        app.set_page(1);
                        app.set_wait_note(tr(
                            "The payment result is unknown. Check All operations before sending again.",
                            "Исход платежа неизвестен. Проверьте «Все операции» перед повторной отправкой.",
                        ).into());
                        refresh(app);
                    }
                    Err(e) if cancelled && !contact_payment::prepare_definitely_refused(&e) => {
                        close_sheet(app);
                        app.set_page(1);
                        app.set_wait_note(tr(
                            "The previous payment was cancelled. The wallet could not confirm whether it prepared the new payment. Check All operations before sending again.",
                            "Старый платёж отменён. Кошелёк не смог проверить, создался ли новый. Откройте «Все операции» перед повторной отправкой.",
                        ).into());
                        refresh(app);
                    }
                    Err(e) => {
                        let starting = matches!(&e, CallError::Rpc { name, .. } if name == "transport_starting");
                        if starting {
                            app.set_contact_transport_starting(true);
                        }
                        let why = say(&e);
                        let line = if cancelled {
                            fill(tr("The previous payment was cancelled. The new one could not be prepared: {}",
                                    "Старый платёж отменён. Не удалось подготовить новый: {}"), &[&why])
                        } else if starting {
                            String::new()
                        } else {
                            why
                        };
                        sheet_error(app, line);
                        send_fee::update(app, true);
                        if cancelled || starting { refresh(app); }
                    }
                    Ok(SendSubmission::Prepared(op, slate, id, posted)) => {
                        let receipt = op.clone();
                        spawn(app, move || ack_client.call("paycore.send.ack", json!({"op":receipt}), QUICK), |_, _| {});
                        clear_output_choice(app);
                        let who = named.as_ref().map(|(w, _)| w.clone());
                        with(|f| {
                            f.op_to.insert(op.clone(), named.unwrap_or_else(|| (tr("Payment", "Отправка").into(), None)));
                            if auto_contact {
                                f.contact_payments.insert(op.clone(), contact_payment::Attempt::new());
                            } else if !delivered {
                                f.send = Some(SendFlow { op: op.clone(), slate_id: id });
                            }
                        });
                        refresh(app);
                        if auto_contact {
                            close_sheet(app);
                            app.set_page(1);
                            let scene = app.global::<crate::ui::Scene>();
                            scene.set_plane_turn(scene.get_plane_turn().wrapping_add(1));
                        } else if delivered {
                            let who = who.unwrap_or_default();
                            let note = tr("Queued for {} via {}. Confirm the payment under Waiting for you once they reply.", "В очереди на доставку контакту {} через {}. Когда придёт ответ, подтвердите платёж в разделе «Ждут вас».");
                            show_out(app, tr("Payment prepared", "Платёж подготовлен"), &fill(note, &[&who, delivery_label]), &slate, false);
                            app.set_out_needs_session(true);
                            app.global::<crate::ui::Scene>().set_plane(true);
                        } else if let Some(posted) = posted {
                            match posted {
                                Ok(()) => {
                                    show_out(app, tr("Payment sent over Tor", "Платёж отправлен через Tor"), TOR_SENT_NOTE(), &slate, true);
                                    app.set_out_waiting(true);
                                    app.global::<crate::ui::Scene>().set_plane(true);
                                    with(|f| f.tor_wait = Some(op.clone()));
                                }
                                Err(why) => {
                                    show_out(app, tr("Payment prepared — Tor did not take it", "Платёж подготовлен — Tor его не принял"), tr("The payment is prepared and the money reserved. Send it over Tor again with the button below, or pass this text to the recipient by hand and paste their reply.", "Платёж подготовлен, деньги в резерве. Отправьте его через Tor ещё раз кнопкой ниже или передайте этот текст получателю вручную и вставьте его ответ."), &slate, true);
                                    app.set_sheet_error(why.into());
                                }
                            }
                            app.set_out_can_tor(true);
                        } else {
                            show_out(app, tr("Pass on to the recipient", "Передайте получателю"), tr("The text is copied. Send it to the recipient any way you like. They paste it into their wallet and send a reply — paste the reply below. The money is reserved until the payment is in a block or cancelled.", "Текст скопирован. Отправьте его получателю любым способом. Он вставит его в свой кошелёк и пришлёт ответ, вставьте ответ ниже. Деньги зарезервированы, пока платёж не попадёт в блок или вы его не отмените."), &slate, true);
                            app.set_out_copied(true);
                        }
                    }
                }
            },
        );
    });

    // the recipient's answer to a manual payment
    let weak = app.as_weak();
    app.on_out_reply(move |reply| {
        let Some(app) = weak.upgrade() else { return };
        // O64: the answer to an invoice made here
        if let Some(id) = with(|f| f.issued.clone()) {
            return finish_invoice(&app, Asker::now(&app), Some(id), crate::recognise::pack(&reply).to_string());
        }
        let Some(flow) = with(|f| f.send.clone()) else { return sheet_error(&app, tr("No payment this replies to", "Нет платежа, на который это ответ")) };
        let Some(client) = client() else { return };
        let reply = crate::recognise::pack(&reply).to_string();
        if reply.is_empty() {
            return sheet_error(&app, tr("Paste the recipient's reply", "Вставьте ответ получателя"));
        }
        app.set_sheet_busy(true);
        let asker = Asker::now(&app);
        let text_back = reply.clone();
        spawn(
            &app,
            move || client.call("paycore.slate.read", json!({ "slate": text_back }), QUICK),
            move |app, read| {
                let read = match read {
                    Ok(r) => r,
                    Err(e) => {
                        let open = asker.is_open(app);
                        asker.release(app);
                        return answer_error(app, open, say(&e));
                    }
                };
                if !asker.is_open(app) { return asker.release(app); }
                if read.get("stage").and_then(Value::as_str) != Some("S2") {
                    return sheet_error(app, tr("This is not the recipient's reply to a payment", "Это не ответ получателя на платёж"));
                }
                if flow.slate_id.is_some() && text(&read, "slate_id") != flow.slate_id {
                    return sheet_error(app, tr("This replies to another payment", "Это ответ на другой платёж"));
                }
                open_sign(app, flow, Some(reply));
            },
        );
    });

    // sign and hand to the chain
    let weak = app.as_weak();
    app.on_sign(move || {
        let Some(app) = weak.upgrade() else { return };
        sign_now(&app, false);
    });
    // O60: signed with the owner's agreement that this one payment goes
    // directly if Tor fails to send it (K192, kept with the payment - K198)
    let weak = app.as_weak();
    app.on_sign_direct(move || {
        let Some(app) = weak.upgrade() else { return };
        if connection::direct() == Some(false) {
            connection::review_wallet_route_from_payment(&app);
            return;
        }
        sign_now(&app, true);
    });
    let weak = app.as_weak();
    app.on_sign_tor_off(move || {
        let Some(app) = weak.upgrade() else { return };
        // the same switch as on the main screen; the window to sign stays
        app.invoke_switch_tor(false);
    });
    let weak = app.as_weak();
    app.on_sign_try_bridges(move || {
        let Some(app) = weak.upgrade() else { return };
        connection::begin(&app);
    });
    install_rest(app);
}

#[test]
pub(super) fn a_retired_send_form_cannot_receive_a_prepared_payment() {
    let current = Arc::new(());
    let other = Arc::new(());
    let mut slot = Some(SendAttempt { id: current.clone(), form_visible: false });
    assert!(!take_send_attempt(&mut slot, &other));
    assert!(slot.is_some());
    assert!(!take_send_attempt(&mut slot, &current));
    assert!(slot.is_none());
    slot = Some(SendAttempt { id: current.clone(), form_visible: true });
    assert!(take_send_attempt(&mut slot, &current));
    assert!(!take_send_attempt(&mut slot, &current));
}

/// Signs the payment that waits in the window and hands it to the network.
/// `direct`: with the owner's agreement to the direct way for this one.
pub(super) fn sign_now(app: &App, direct: bool) {
    if app.get_sheet() != 3 || app.get_sheet_busy() { return; }
    let Some(flow) = with(|f| f.send.clone()) else { return };
    if !app.get_signing_wait().is_empty() {
        // a new block is coming in: the signature is asked for now and made when the block is in
        // only the wait the window called short: any other reason keeps the button closed
        if app.get_signing_soon() {
            // for this payment and no other
            defer(Deferred::Sign { op: flow.op, direct });
            app.set_sheet_busy(true);
            app.set_sheet_error(SharedString::new());
        }
        return;
    }
    sign_payment(app, flow, direct);
}

/// Signs `flow`, the payment the owner agreed to, and hands it to the
/// network. The payment comes from the caller: what the window holds by the
/// time the wallet answers is not asked again.
pub(super) fn sign_payment(app: &App, flow: SendFlow, direct: bool) {
    if app.get_sheet() != 3 || app.get_sheet_busy() { return; }
    #[cfg(test)]
    SIGN_ASKED.with(|asked| asked.borrow_mut().push(flow.op.clone()));
    let Some(client) = client() else { return };
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
    let signed = flow.op.clone();
    spawn(
        app,
        move || {
            client.call("paycore.send.finalize_held", json!({ "op": flow.op }), SIGN)?;
            // a failed hand-over is retried by the wallet itself
            let _ = client.call("paycore.send.broadcast", resend_params(&flow.op, direct), SIGN);
            Ok::<_, CallError>(())
        },
        move |app, out| {
            let same = with(|f| f.send.as_ref().is_some_and(|shown| shown.op == signed));
            // the window may be closed by now, or show another payment
            let open = same && app.get_sheet() == 3;
            match out {
                Ok(()) => {
                    // the window's payment is forgotten only if it is the one that was signed
                    if same { with(|f| f.send = None); }
                    if open { close_sheet(app); }
                    refresh(app);
                }
                Err(e) if signing_wait_error(&e) => if open { wait_for_signing_chain(app) } else { refresh(app) },
                Err(e) => {
                    if open {
                        app.set_sign_can_cancel(!matches!(&e, CallError::Rpc { name, message, .. } if name == "unknown_outcome" || (name == "refused" && message == "signing session ended; start a new exchange")));
                    } else {
                        refresh(app);
                    }
                    answer_error(app, open, say(&e));
                }
            }
        },
    );
}

/// The payment whose review before signing may be opened from its steps:
/// the steps say the move is the owner's, and the wallet itself lists the
/// payment among those that wait for the signature: in "Waiting for you", or
/// on the card of a payment to a contact. A line alone decides nothing.
fn op_to_sign(line: &crate::ui::OpLine, waits: &[Wait], cards: &[crate::ui::ContactPayment]) -> Option<String> {
    if !line.has_steps || line.step_3.state != payment_steps::YOURS || line.operation_id.is_empty() {
        return None;
    }
    let op = line.operation_id.as_str();
    (waits.iter().any(|wait| matches!(wait, Wait::Sign(waiting) if waiting == op))
        || cards.iter().any(|card| card.sign && card.op == op)).then(|| op.to_string())
}

#[cfg(test)]
mod sign_from_steps_tests {
    use super::*;

    #[test]
    fn the_review_opens_only_for_a_payment_the_wallet_lists_for_signing() {
        let step = |state| crate::ui::PaymentStep { text: "x".into(), state };
        let line = crate::ui::OpLine { has_steps: true, step_3: step(payment_steps::YOURS), operation_id: "a".into(), ..Default::default() };
        let waits = [Wait::Sent("b".into()), Wait::Sign("a".into())];
        assert_eq!(op_to_sign(&line, &waits, &[]).as_deref(), Some("a"));
        let card = |op: &str, sign| crate::ui::ContactPayment { op: op.into(), sign, ..Default::default() };
        assert_eq!(op_to_sign(&line, &[], &[card("b", true), card("a", true)]).as_deref(), Some("a"), "shown as a card instead");
        assert!(op_to_sign(&line, &[], &[card("a", false), card("b", true)]).is_none());
        assert!(op_to_sign(&line, &[Wait::Sign("b".into()), Wait::Sent("a".into())], &[]).is_none(), "the wallet does not wait for this signature");
        assert!(op_to_sign(&line, &[], &[]).is_none());
        for other in [
            crate::ui::OpLine { has_steps: false, ..line.clone() },
            crate::ui::OpLine { step_3: step(payment_steps::WAITING), ..line.clone() },
            crate::ui::OpLine { step_3: step(payment_steps::DONE), ..line.clone() },
            crate::ui::OpLine { operation_id: "".into(), ..line.clone() },
        ] {
            assert!(op_to_sign(&other, &waits, &[card("a", true)]).is_none());
        }
    }
}
