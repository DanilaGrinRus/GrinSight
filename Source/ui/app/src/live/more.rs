//! The callbacks of everything else in the main window (`wire_more`).

use super::*;

fn reviewing_return(app: &App, op: &str) -> bool {
    !app.get_history_stale() && usize::try_from(app.get_op_detail()).ok()
        .and_then(|index| app.get_all_ops().row_data(index))
        .is_some_and(|row| row.can_return && row.operation_id.as_str() == op)
}

pub(super) fn wire_more(app: &App) {
    let weak = app.as_weak();
    app.on_return_payment(move |id, confirm| {
        let Some(app) = weak.upgrade() else { return };
        let Some(client) = client() else { return };
        if app.get_return_busy() || !reviewing_return(&app, &id) { return; }
        let previous = with(|f| f.invoice_return.take());
        app.global::<crate::ui::OpCancel>().set_error(SharedString::new());
        let params = if confirm {
            let Some(plan) = previous.filter(|quote| {
                quote.get("replaces").and_then(Value::as_str) == Some(id.as_str())
                    && !app.get_return_amount().is_empty()
            }) else { return };
            json!({"op": id.as_str(), "quote": plan})
        } else {
            json!({"op": id.as_str(), "plan": true})
        };
        app.set_return_busy(true);
        let op = id.to_string();
        spawn(&app, move || client.call("paycore.invoice.return", params, if confirm { SIGN } else { QUICK }), move |app, out| {
            app.set_return_busy(false);
            if reviewing_return(app, &op) {
                app.set_return_amount(SharedString::new());
                match out {
                    Ok(_) if confirm => app.set_op_detail(-1),
                    Ok(plan) => {
                        let inputs = plan.get("commitments").and_then(Value::as_array)
                            .and_then(|a| a.iter().map(|v| v.as_str().map(String::from)).collect::<Option<Vec<_>>>());
                        if let Some(preview) = inputs.and_then(|items| CollectPreview::read(&plan, Some(items)))
                            .filter(|p| p.quote.get("replaces").and_then(Value::as_str) == Some(op.as_str()))
                        {
                            app.set_return_amount(amount(preview.amount).into());
                            app.set_return_fee(amount(preview.fee).into());
                            with(|f| f.invoice_return = Some(preview.quote));
                        } else {
                            app.global::<crate::ui::OpCancel>().set_error(tr("The wallet did not return a collection plan.", "Кошелёк не вернул расчёт сбора выходов.").into());
                        }
                    }
                    Err(err) => app.global::<crate::ui::OpCancel>().set_error(say(&err).into()),
                }
            }
            refresh(app);
        });
    });
    let weak = app.as_weak();
    app.on_close_signing(move |key, incoming| {
        let Some(app) = weak.upgrade() else { return };
        let Some(client) = client() else { return };
        let Some(line) = usize::try_from(app.get_op_detail()).ok().and_then(|i| app.get_all_ops().row_data(i)) else { return };
        if !line.can_close_signing || app.get_history_stale() || app.get_return_busy() || line.incoming != incoming {
            return;
        }
        let (method, params) = if incoming && line.slate_id == key {
            ("paycore.invoice.close_interrupted", json!({"slate_id": key.as_str()}))
        } else if !incoming && line.operation_id == key {
            ("paycore.send.close_interrupted", json!({"op": key.as_str()}))
        } else {
            return;
        };
        app.set_return_busy(true);
        let id = key.to_string();
        spawn(&app, move || client.call(method, params, QUICK), move |app, out| {
            app.set_return_busy(false);
            let same = usize::try_from(app.get_op_detail()).ok().and_then(|i| app.get_all_ops().row_data(i))
                .is_some_and(|line| line.incoming == incoming &&
                    if incoming { line.slate_id.as_str() == id } else { line.operation_id.as_str() == id });
            if same {
                match out {
                    Ok(_) => app.set_op_detail(-1),
                    Err(e) => app.global::<crate::ui::OpCancel>().set_error(say(&e).into()),
                }
            }
            refresh(app);
        });
    });
    wire_chat_reader(app);
    wire_files(app);
    wire_qr(app);
    let weak = app.as_weak();
    app.on_open_chat(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(c) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).cloned())) else { return };
        // O63: on a wide window the conversation stays on the main screen
        address_book::forget_return();
        let inline = app.get_chat_inline() && app.get_page() == 1;
        let ready = glaux::can_chat(&app, &c);
        let note = name_note(&c, ready);
        app.global::<crate::ui::ChatRead>().set_watermark(SharedString::new());
        app.set_chat_key(c.key.clone().into());
        with(|f| f.chat = Some(c.key));
        app.set_chat_index(index);
        app.set_chat_name(c.shown.into());
        app.set_chat_note(note.into());
        app.set_chat_error(SharedString::new());
        app.set_chat_lines(model(Vec::new()));
        app.set_chat_can_write(ready);
        if inline {
            // A chat opened from the separate address book replaces the
            // inline board before the duplicate window can disappear.
            let market = app.global::<crate::ui::Marketplace>();
            if !market.get_apart_open() { market.set_tab(0); }
        } else {
            app.set_page(4);
        }
        apart::close_duplicate(&app.get_chat_key());
        refresh(&app);
    });
    let weak = app.as_weak();
    app.on_chat_closed(move || {
        with(|f| f.chat = None);
        if let Some(app) = weak.upgrade() {
            app.global::<crate::ui::ChatRead>().set_watermark(SharedString::new());
            app.set_chat_key(SharedString::new());
            app.set_chat_index(-1);
        }
    });
    // 0.5.3: the address book in a window of its own; where none can be made, the list in the main window
    let weak = app.as_weak();
    app.on_address_book(move || {
        let Some(app) = weak.upgrade() else { return };
        if !address_book::open(&app) {
            app.set_sheet_error(SharedString::new());
            app.set_sheet(14);
        }
    });
    // O70: a conversation in a window of its own
    let weak = app.as_weak();
    app.on_chat_apart(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let note = match apart::open(&app, index) {
            apart::Opened::New | apart::Opened::Already => "",
            apart::Opened::Full => tr(
                "Three conversations are open in windows already. Close one to open another.",
                "В отдельных окнах уже открыты три переписки. Закройте одну, чтобы открыть другую.",
            ),
            apart::Opened::No => {
                // no window can be made here: the page of the main window instead
                app.invoke_open_chat(index);
                app.set_page(4);
                ""
            }
        };
        app.set_apart_note(note.into());
    });
    let weak = app.as_weak();
    app.on_chat_send(move |words| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_chat_busy() { return; }
        let Some(key) = with(|f| f.chat.clone()) else { return };
        if !with(|f| f.contacts.iter().find(|c| c.key == key).is_some_and(|c| glaux::can_chat(&app, c))) {
            return;
        }
        let words = words.to_string();
        if words.trim().is_empty() {
            return;
        }
        if words.len() > 2000 {
            app.set_chat_error(tr("A message is at most 2000 bytes", "Сообщение — не больше 2000 байт").into());
            return;
        }
        let Some(client) = client() else { return };
        app.set_chat_busy(true);
        app.set_chat_error(SharedString::new());
        let asked = chat::Asked::new(&key, &words);
        spawn(
            &app,
            move || { let out = asked.send(&client); (asked, out) },
            move |app, (asked, out)| {
                asked.answered(&out);
                note_command(app, crate::sync::Kind::MessageSend, &out);
                if with(|f| f.chat.as_deref() == Some(key.as_str())) {
                    match &out {
                        Ok(_) => app.set_chat_sent(!app.get_chat_sent()),
                        Err(e) => app.set_chat_error(say_chat(e).into()),
                    }
                }
                app.set_chat_busy(false);
                if out.is_ok() {
                    refresh(app);
                }
            },
        );
    });
    let weak = app.as_weak();
    app.on_op_show(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(row) = usize::try_from(index).ok().and_then(|i| with(|f| f.op_rows.get(i).cloned())) else { return };
        let row = match row {
            // 0.5.2B: the invoice as it was issued, to pass on again; its answer is pasted below it
            OpRef::Waiting { slate, invoice: true, .. } => {
                let Some(client) = client() else { return };
                let id = slate.clone();
                spawn(&app, move || client.call("paycore.invoice.text", json!({ "slate_id": slate }), QUICK), move |app, out| {
                    match out.ok().and_then(|v| text(&v, "slate")).filter(|t| !t.is_empty()) {
                        Some(text) => {
                            app.set_page(1);
                            show_out(app, tr("Invoice to pass on", "Счёт для передачи"), tr("The invoice as you issued it. Pass it to whoever pays you and paste their answer below; or cancel it in the payments while it is not paid.", "Счёт таким, каким вы его выставили. Передайте его тому, кто платит, и вставьте его ответ ниже; или отмените счёт в операциях, пока он не оплачен."), &text, true);
                            with(|f| { f.send = None; f.issued = Some(id); });
                        }
                        None => app.set_wait_note(tr("The wallet did not give the invoice's text", "Кошелёк не выдал текст счёта").into()),
                    }
                });
                return;
            }
            OpRef::Waiting { slate, reply: true, .. } => OpRef::Reply(slate),
            other => other,
        };
        match row {
            OpRef::Send(op) => {
                // the reply is pasted and the payment signed on the main screen
                app.set_page(1);
                reopen_by_hand(&app, op);
            }
            OpRef::Signed { op, waiting } => {
                app.set_page(1);
                show_signed(&app, op, waiting);
            }
            OpRef::Reply(slate_id) => {
                app.set_page(1);
                // K200: the sender's text is offered next to the reply where the wallet keeps it
                let other = with(|f| f.requests.contains(&slate_id)).then(|| slate_id.clone());
                let Some(reply) = with(|f| f.replies.get(&slate_id).cloned()) else {
                    // not answered in this run of the window: the wallet keeps it
                    let Some(client) = client() else { return };
                    spawn(&app, move || client.call("paycore.receive.reply", json!({ "slate_id": slate_id }), QUICK), |app, out| match out.ok().and_then(|v| text(&v, "slate")) {
                        Some(reply) => {
                            show_out(app, tr("Reply to the sender", "Ответ отправителю"), tr("The reply you made to this payment, if the sender lost it.", "Ваш ответ на этот платёж — если отправитель его потерял."), &reply, false);
                            offer_request(app, other);
                        }
                        None => app.set_wait_note(tr("The wallet did not give the payment's text", "Кошелёк не выдал текст платежа").into()),
                    });
                    return;
                };
                show_out(&app, tr("Reply to the sender", "Ответ отправителю"), tr("The reply you made to this payment, if the sender lost it.", "Ваш ответ на этот платёж, если отправитель его потерял."), &reply, false);
                offer_request(&app, other);
            }
            OpRef::Waiting { .. } | OpRef::None => {}
        }
    });
    // 0.4.9C: a payment that is not finished is stopped from its own line
    let weak = app.as_weak();
    app.global::<crate::ui::OpCancel>().on_run(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(row) = usize::try_from(index).ok().and_then(|i| with(|f| f.op_rows.get(i).cloned())) else { return };
        match row {
            OpRef::Send(op) => cancel_op(&app, op, false, true),
            OpRef::Waiting { slate, .. } => give_up_incoming(&app, slate),
            _ => {}
        }
    });
    let weak = app.as_weak();
    app.on_out_tor_off(move || {
        let Some(app) = weak.upgrade() else { return };
        // the same switch as on the main screen: the wallet locks, starts
        // without Tor, and the payment goes directly once it is open again
        app.set_sheet(0);
        app.invoke_switch_tor(false);
    });
    // K200: the sender's text of the payment whose reply is shown
    let weak = app.as_weak();
    app.on_out_request(move || {
        let Some(app) = weak.upgrade() else { return };
        let (Some(slate_id), Some(client)) = (with(|f| f.request_of.take()), client()) else { return };
        spawn(&app, move || client.call("paycore.receive.request", json!({ "slate_id": slate_id }), QUICK), |app, out| match out.ok().and_then(|v| text(&v, "slate")).filter(|t| !t.is_empty()) {
            Some(came) => show_out(app, tr("The payment as it came", "Платёж, как он пришёл"), tr("The sender's text of this payment, as your wallet got it. It is kept with the payment.", "Текст отправителя по этому платежу — таким его получил ваш кошелёк. Он хранится вместе с платежом."), &came, false),
            None => app.set_out_resend_note(tr("The wallet did not give the payment's text", "Кошелёк не выдал текст платежа").into()),
        });
    });
    let weak = app.as_weak();
    app.on_out_resend(move |direct| {
        let Some(app) = weak.upgrade() else { return };
        if !app.get_out_can_resend() { return; }
        if connection::pending() {
            connection::begin(&app);
            return;
        }
        let (Some(op), Some(client)) = (with(|f| f.resend.clone()), client()) else { return };
        let direct = direct && !connection::managed();
        app.set_out_resend_note(tr("Sending…", "Отправляю…").into());
        // The same stored transaction is sent by the host's selected route.
        // A per-payment direct flag exists only for the legacy host (K192).
        spawn(&app, move || client.call("paycore.send.broadcast", resend_params(&op, direct), SIGN), move |app, out| {
            let said = match out.as_ref().ok().and_then(|v| v.get("outcome")).and_then(Value::as_str) {
                Some("accepted") => tr("The network took it. It will show as in a block once it is.", "Сеть приняла. Когда попадёт в блок, это будет видно в операциях."),
                Some("rejected") => tr("The network refused it. Look at the payment's state in the payments.", "Сеть отказала. Посмотрите состояние платежа в операциях."),
                Some(_) if direct => tr("Handed over with your agreement to send it directly. If Tor does not send it, it goes straight to the network.", "Передан с вашим согласием на прямую отправку. Если Tor его не отправит, он уйдёт в сеть напрямую."),
                Some(_) => tr("Handed over; the answer is not known yet. The wallet keeps trying.", "Передан; ответ пока неизвестен. Кошелёк продолжает попытки."),
                None => tr("Could not be sent now. The wallet keeps trying.", "Сейчас отправить не удалось. Кошелёк продолжает попытки."),
            };
            app.set_out_resend_note(said.into());
        });
    });
    let weak = app.as_weak();
    let for_hide = app.as_weak();
    let for_keep = app.as_weak();
    app.on_out_keep(move |index, on| {
        let Some(app) = for_keep.upgrade() else { return };
        let Some(commit) = with(|f| usize::try_from(index).ok().and_then(|i| f.outputs.get(i)).map(|o| o.commit.clone())) else { return };
        let Some(client) = client() else { return };
        if app.get_collect_busy() {
            return;
        }
        app.set_sheet_error(SharedString::new());
        let kept = commit.clone();
        spawn(&app, move || client.call("paycore.outputs.keep", json!({ "commit": commit, "on": on }), QUICK), move |app, out| match out {
            Ok(_) => {
                if on && app.get_sheet() == 13 {
                    with(|f| { f.picked.remove(&kept); });
                    show_outputs(app);
                }
                refresh(app);
            }
            Err(err) => app.set_sheet_error(say(&err).into()),
        });
    });
    let for_gather = app.as_weak();
    app.on_set_gather(move |on| {
        let Some(app) = for_gather.upgrade() else { return };
        crate::set_gather(on);
        app.set_gather(on);
        app.global::<crate::ui::Settings>().invoke_save();
        // the wallet is told at the next reading of the history
        refresh(&app);
    });
    let for_ask = app.as_weak();
    app.on_collect_ask(move || {
        if let Some(app) = for_ask.upgrade() {
            ask_collect(&app, false);
        }
    });
    let for_selected = app.as_weak();
    app.on_collect_picked_ask(move || {
        if let Some(app) = for_selected.upgrade() {
            // 0.5.2B-ref: nothing selected - every output seen only in GrinSight
            // that the wallet may spend by its own choice
            let filled = with(|f| {
                if !f.picked.is_empty() {
                    return false;
                }
                let hidden: Vec<String> = f
                    .outputs
                    .iter()
                    .filter(|o| o.main_account == Some(false) && o.state == "spendable" && !o.kept)
                    .map(|o| o.commit.clone())
                    .collect();
                f.picked.extend(hidden);
                !f.picked.is_empty()
            });
            if filled {
                show_outputs(&app);
            }
            ask_collect(&app, true);
        }
    });
    let for_collect = app.as_weak();
    app.on_collect_do(move || {
        let Some(app) = for_collect.upgrade() else { return };
        if app.get_sheet() != 13 || app.get_collect_busy() {
            return;
        }
        let Some(client) = client() else { return };
        let Some(preview) = with(|f| f.collect_preview.take()) else { return };
        app.set_collect_plan(SharedString::new());
        app.set_sheet_error(SharedString::new());
        let changed = tr("The selected outputs have changed. Review them again.", "Выбранные выходы изменились. Проверьте их ещё раз.");
        if preview.inputs.is_some() && with(|f| reviewed_collect_inputs(f)) != preview.inputs {
            return sheet_error(&app, changed);
        }
        app.set_collect_busy(true);
        spawn(&app, move || client.call("paycore.outputs.collect", preview.execution(), SIGN), move |app, out| {
            app.set_collect_busy(false);
            match out {
                Ok(_) => app.set_collect_done(tr("Signed. The outputs are held until the payment is in a block; it has its line in the payments.", "Подписано. Выходы заняты, пока платёж не попадёт в блок; у него своя строка в платежах.").into()),
                Err(CallError::Rpc { name, .. }) if name == "collect_cancelled" => sheet_error(app, tr(
                    "The collection was cancelled before signing. The outputs are available again.",
                    "Сбор отменён до подписи. Выходы снова доступны.")),
                Err(err) => sheet_error(app, format!("{} {}", say(&err), tr(
                    "Check payment history and reserved outputs before trying again.",
                    "Перед повтором проверьте историю платежей и резерв."))),
            }
            refresh(app);
        });
    });
    let for_uncollect = app.as_weak();
    app.on_collect_cancel(move || {
        let Some(app) = for_uncollect.upgrade() else { return };
        with(|f| f.collect_preview = None);
        app.set_collect_plan(SharedString::new());
    });
    let for_pick = app.as_weak();
    app.on_out_pick(move |index| {
        let Some(app) = for_pick.upgrade() else { return };
        let changed = with(|f| {
            let Some(out) = usize::try_from(index).ok().and_then(|i| f.outputs.get(i)).filter(|o| o.state == "spendable") else { return false };
            if !f.picked.remove(&out.commit) {
                f.picked.insert(out.commit.clone());
            }
            true
        });
        if changed {
            app.set_spend_kept(false);
        }
        show_outputs(&app);
    });
    let for_unpick = app.as_weak();
    app.on_outs_unpick(move || {
        let Some(app) = for_unpick.upgrade() else { return };
        clear_output_choice(&app);
    });
    app.on_hide_history(move || {
        let Some(app) = for_hide.upgrade() else { return };
        // everything that has ended by the block the wallet stands at now
        let Some(tip) = with(|f| f.history_tip) else { return };
        crate::set_history_hidden(tip);
        app.global::<crate::ui::Settings>().invoke_save();
        refresh(&app);
    });
    let for_show = app.as_weak();
    app.on_show_history(move || {
        let Some(app) = for_show.upgrade() else { return };
        crate::set_history_hidden(0);
        app.global::<crate::ui::Settings>().invoke_save();
        refresh(&app);
    });
    app.on_set_confirmations(move |count| {
        let Some(app) = weak.upgrade() else { return };
        let count = u64::try_from(count).unwrap_or(1).clamp(1, 1000);
        crate::set_confirmations(count);
        app.set_confirmations(i32::try_from(count).unwrap_or(1));
        app.global::<crate::ui::Settings>().invoke_save();
        refresh(&app);
    });
    let weak = app.as_weak();
    app.on_chat_pay(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() == 1 || app.get_sheet_busy() { return; }
        let index = with(|f| f.chat.as_ref().and_then(|k| f.contacts.iter().position(|c| &c.key == k)));
        let recipient = index.and_then(|i| i32::try_from(i).ok()).map_or(-1, |i| recipient_for(&app, i));
        app.set_send_to(recipient);
        app.set_sheet_error(SharedString::new());
        app.set_sheet(1);
    });
    // O64: asking for GRIN - an invoice made here; and changing a contact
    let weak = app.as_weak();
    app.on_invoice_make(move |typed| {
        let Some(app) = weak.upgrade() else { return };
        let value = match parse_amount(&typed) {
            Ok(v) => v,
            Err(e) => return sheet_error(&app, amount_error(e)),
        };
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        spawn(&app, move || client.call("paycore.invoice.issue", json!({ "amount": value.to_string() }), QUICK), |app, out| {
            app.set_sheet_busy(false);
            let made = out.as_ref().ok().and_then(|v| Some((text(v, "slate_id")?, text(v, "slate").filter(|t| !t.is_empty())?)));
            let rechecked = out.as_ref().ok().and_then(|v| v.get("rechecked")).and_then(Value::as_bool) == Some(true);
            match (made, out) {
                (Some((id, slate)), _) => {
                    refresh(app);
                    let payer = app.global::<crate::ui::InvoiceFor>().get_name();
                    let title = if payer.is_empty() { tr("Invoice to pass on", "Счёт для передачи").to_string() } else { fill(tr("Invoice: {}", "Счёт: {}"), &[payer.as_str()]) };
                    let mut about = tr("Pass this text to whoever pays you. Paste their answer below: the wallet checks it against this invoice and signs its part. The money is yours when the payment is in a block.", "Передайте этот текст тому, кто платит. Его ответ вставьте ниже: кошелёк сверит его с этим счётом и подпишет свою часть. Деньги ваши, когда платёж попадёт в блок.").to_string();
                    if rechecked {
                        about.push(' ');
                        about.push_str(tr("The wallet is still looking for its earlier coins after a restore. This invoice will be checked again; if its key turns out to be in use already, the invoice is cancelled and you are told in Notifications.", "Кошелёк ещё ищет прежние монеты после восстановления. Этот счёт будет перепроверен; если его ключ окажется уже занят, счёт отменится, а в «Уведомлениях» появится сообщение."));
                    }
                    show_out(app, &title, &about, &slate, true);
                    with(|f| {
                        f.send = None;
                        f.issued = Some(id);
                    });
                }
                (None, Err(e)) => sheet_error(app, say(&e)),
                (None, Ok(_)) => sheet_error(app, tr("The wallet did not give the invoice's text", "Кошелёк не выдал текст счёта")),
            }
        });
    });
    let weak = app.as_weak();
    // 0.5.0: comparing the check code opens the contact's window on the check itself: the six words are asked
    // for at once, the wallets' own comparison runs beside them, and what is missing is said there
    app.on_contact_compare(move |index| {
        let Some(app) = weak.upgrade() else { return };
        if !matches!(app.get_page(), 1 | 4 | 5) || app.get_sheet_busy() || app.get_busy() {
            return;
        }
        let glaux = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).map(|c| c.glaux)));
        app.invoke_contact_edit(index);
        if glaux != Some(false) || app.get_sheet() != 6 {
            return;
        }
        app.set_contact_comparing(true);
        contact_phrase::start(&app, index);
        app.invoke_contact_code_ask();
    });
    let weak = app.as_weak();
    app.on_dismiss_peer_check_hint(move |index| {
        if let Some(app) = weak.upgrade() { contact_phrase::dismiss_hint(&app, index); }
    });
    let weak = app.as_weak();
    app.on_contact_edit(move |index| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() { return; }
        let Some(c) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).cloned())) else { return };
        if c.glaux {
            glaux::open(&app, Some(&c));
            return;
        }
        card_ui::reset(&app);
        with(|f| {
            f.edit_key = Some(c.key.clone());
            contact_phrase::show_editor(&app, Some(&c), &f.phrase_checks);
        });
        app.set_contact_editing(true);
        app.set_contact_comparing(false);
        // the name as it is shown: what was hidden in it does not come back
        app.set_contact_edit_name(c.shown.into());
        let saved_address = SharedString::from(c.address.unwrap_or_default());
        app.set_contact_edit_address(saved_address.clone());
        app.set_contact_stored_address(saved_address);
        app.set_contact_stored_key(c.npub.into());
        app.set_contact_checked(c.checked);
        app.set_contact_code(SharedString::new());
        app.set_sheet_error(SharedString::new());
        app.set_sheet(6);
    });
    // O65: the code and the owner's mark belong to the saved contact details.
    let weak = app.as_weak();
    app.on_contact_code_ask(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() || app.get_sheet() != 6 {
            return;
        }
        let Some(key) = contact_for_check(&app) else {
            let details = if !app.get_contact_stored_key().is_empty() && app.get_contact_stored_address().is_empty() {
                refused("the contact has no address to check")
            } else {
                tr("Save the contact’s Nostr key and Grin address first.", "Сначала сохраните ключ Nostr и адрес Grin контакта.")
            };
            return sheet_error(&app, details);
        };
        let Some(client) = client() else { return };
        app.set_sheet_error(SharedString::new());
        app.set_sheet_busy(true);
        let request_key = key.clone();
        spawn(&app, move || client.call("paycore.contacts.code", json!({ "key": request_key }), QUICK), move |app, out| {
            app.set_sheet_busy(false);
            if contact_for_check(app).as_deref() != Some(key.as_str()) {
                return;
            }
            match out {
                Ok(v) => app.set_contact_code(code_line(&v).into()),
                Err(e) => sheet_error(app, say(&e)),
            }
        });
    });
    let weak = app.as_weak();
    app.on_contact_mismatch(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() || app.get_contact_code().is_empty() {
            return;
        }
        let Some(key) = contact_for_check(&app) else { return };
        let address = app.get_contact_stored_address().to_string();
        with(|f| f.contact_mismatches.insert(key, address));
        refresh(&app);
    });
    let weak = app.as_weak();
    app.on_contact_check(move |on| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() || app.get_sheet() != 6 {
            return;
        }
        let (Some(key), Some(client)) = (with(|f| f.edit_key.clone()), client()) else { return };
        // 0.5.2: after the automatic check matched (phase 2) the owner may
        // confirm without showing the six words; otherwise they are compared
        let matched = app.get_contact_edit_phrase() == 2;
        if on && (contact_for_check(&app).is_none() || (app.get_contact_code().is_empty() && !matched)) {
            return;
        }
        app.set_sheet_error(SharedString::new());
        app.set_sheet_busy(true);
        let request_key = key.clone();
        spawn(&app, move || client.call("paycore.contacts.check", json!({ "key": request_key, "on": on }), QUICK), move |app, out| {
            app.set_sheet_busy(false);
            if app.get_sheet() != 6 || !with(|f| f.edit_key.as_deref() == Some(key.as_str())) {
                return;
            }
            match out {
                Ok(_) => {
                    app.set_contact_checked(on);
                    contact_phrase::owner_mark(app, &key, on);
                    if on {
                        with(|f| f.contact_mismatches.remove(&key));
                    }
                    refresh(app);
                }
                Err(e) => sheet_error(app, say(&e)),
            }
        });
    });
    // O63: the signs next to a contact on the main screen, and the list of all
    let weak = app.as_weak();
    app.on_contact_pay(move |index| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() == 1 || app.get_sheet_busy() { return; }
        let known = usize::try_from(index).ok().is_some_and(|i| with(|f| f.contacts.get(i).is_some()));
        app.set_send_to(if known { recipient_for(&app, index) } else { -1 });
        app.set_sheet_error(SharedString::new());
        app.set_sheet(1);
    });
    let weak = app.as_weak();
    app.on_contact_remove(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(key) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).map(|c| c.key.clone()))) else { return };
        remove_contacts(&app, vec![key]);
    });
    let weak = app.as_weak();
    app.on_contacts_remove_all(move || {
        let Some(app) = weak.upgrade() else { return };
        remove_contacts(&app, with(|f| f.contacts.iter().map(|c| c.key.clone()).collect()));
    });
    let weak = app.as_weak();
    app.on_contacts_add_list(move |keys, addresses| {
        let Some(app) = weak.upgrade() else { return };
        let Some(testnet) = with(|f| f.testnet) else { return sheet_error(&app, tr("Wallet network unavailable", "Сеть кошелька недоступна")) };
        let taken = with(|f| f.contacts.len());
        let list = match contact_list(&keys, &addresses, testnet) {
            Ok(list) => list,
            Err(why) => return sheet_error(&app, why),
        };
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        let name_format = tr("Contact {}", "Контакт {}");
        spawn(
            &app,
            move || {
                // one after another; the first the wallet refuses stops the rest
                let mut added = 0usize;
                for (index, mut params) in list.into_iter().enumerate() {
                    let number = taken.saturating_add(added).saturating_add(1);
                    if let Some(fields) = params.as_object_mut() {
                        fields.insert("name".into(), json!(fill(name_format, &[&number.to_string()])));
                    }
                    let result = client.call("paycore.contacts.add", params, QUICK).map_err(|e| (index, added, e))?;
                    if result.get("added") == Some(&Value::Bool(true)) {
                        added = added.saturating_add(1);
                    }
                }
                Ok::<_, (usize, usize, CallError)>(added)
            },
            move |app, out| {
                app.set_sheet_busy(false);
                match out {
                    Ok(added) => app.set_contacts_note(fill(tr("Added: {}", "Добавлено: {}"), &[&added.to_string()]).into()),
                    Err((index, added, e)) => sheet_error(app, fill(tr("Contact {} of the list: {} Added before it: {}", "Контакт {} из списка: {} Добавлено до него: {}"), &[&index.saturating_add(1).to_string(), &say(&e), &added.to_string()])),
                }
                refresh(app);
            },
        );
    });
    book::wire(app);
    let weak = app.as_weak();
    app.on_make_identity(move || {
        let Some(app) = weak.upgrade() else { return };
        let Some(client) = client() else { return };
        // 0.5.3: a key asked for in the first-start window without the
        // contact asks nothing more
        let onboarding = app.global::<crate::ui::Onboarding>();
        let quiet = onboarding.get_key_quiet();
        onboarding.set_key_quiet(false);
        spawn(&app, move || client.call("paycore.identity.create", json!({}), QUICK), move |app, out| {
            refresh(app);
            // 0.5.2: with a key to be written to, a question whether to publish
            // the contact; the board opens only if the owner says yes
            if out.is_ok() && !quiet { app.global::<crate::ui::Marketplace>().set_people_offer(true); }
        });
    });
    let weak = app.as_weak();
    app.on_set_auto(move |on| {
        let Some(app) = weak.upgrade() else { return };
        if !app.get_auto_known() || with(|f| f.auto_pending) { return; }
        let Some(client) = client() else { return };
        // the switch shows what was asked and keeps its place; a second press waits
        with(|f| f.auto_pending = true);
        app.set_auto_on(on);
        app.set_auto_receive(tr("saving…", "сохраняю…").into());
        spawn(&app, move || client.call("paycore.receive.set_auto", json!({ "on": on }), QUICK), |app, out| {
            with(|f| f.auto_pending = false);
            refresh(app);
            if let Err(e) = out {
                app.set_auto_receive(say(&e).into());
            }
        });
    });
    password_change::wire(app);
    // Deleting the wallet (0.5.3): the password, and the owner's word that
    // the 24 words are written down - the window lets the button be pressed
    // only once that is marked; the host asks for the password either way.
    let weak = app.as_weak();
    app.on_delete_wallet(move |password| {
        let Some(app) = weak.upgrade() else { return };
        let mut password = password.to_string();
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        spawn(
            &app,
            move || {
                let done = client.call_secret("host.profile.delete", json!({ "words_kept": true }), "password", &password, SLOW);
                password.zeroize();
                done
            },
            |app, out| {
                app.set_sheet_busy(false);
                match out {
                    Ok(_) => {
                        let current = app.global::<crate::ui::Wallets>().get_current();
                        app.invoke_leave();
                        app.set_has_profile(false);
                        if let (Some(first), Ok(number)) = (crate::wallets::first(), u32::try_from(current)) {
                            if crate::wallets::names(&first).contains_key(&number) {
                                let _ = crate::wallets::rename(&first, number, "");
                            }
                        }
                        wallet_open::show_wallets(app);
                    }
                    Err(e) => app.set_sheet_error(say(&e).into()),
                }
            },
        );
    });
    let weak = app.as_weak();
    app.on_show_words(move |password| {
        let Some(app) = weak.upgrade() else { return };
        let mut password = password.to_string();
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        spawn(
            &app,
            move || {
                let got = client.call_secret("host.profile.mnemonic", json!({}), "password", &password, SLOW);
                password.zeroize();
                got.map(|mut answer| match answer.get_mut("mnemonic").map(Value::take) {
                    Some(Value::String(words)) => Zeroizing::new(words),
                    _ => Zeroizing::new(String::new()),
                })
            },
            |app, out| {
                app.set_sheet_busy(false);
                match out {
                    Ok(words) if !words.is_empty() => {
                        app.set_words(model(words.split_whitespace().map(SharedString::from).collect()));
                        // O74: one line of the words, single-spaced, for "Copy the words"
                        app.set_words_line(words.split_whitespace().collect::<Vec<_>>().join(" ").into());
                        app.set_sheet(8);
                    }
                    Ok(_) => app.set_sheet_error(tr("The wallet sent no words", "Кошелёк не прислал слова").into()),
                    Err(e) => app.set_sheet_error(say(&e).into()),
                }
            },
        );
    });
    // 0.5.0: the message key for the password, shown like the words (sheet 25)
    let weak = app.as_weak();
    app.on_show_key(move |password| {
        let Some(app) = weak.upgrade() else { return };
        let mut password = password.to_string();
        let Some(client) = client() else { return };
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        spawn(
            &app,
            move || {
                let got = client.call_secret("host.identity.export", json!({}), "password", &password, SLOW);
                password.zeroize();
                got.map(|mut answer| match answer.get_mut("nsec").map(Value::take) {
                    Some(Value::String(nsec)) => Zeroizing::new(nsec),
                    _ => Zeroizing::new(String::new()),
                })
            },
            |app, out| {
                app.set_sheet_busy(false);
                match out {
                    Ok(nsec) if nsec.starts_with("nsec1") => {
                        app.set_words(model(Vec::new()));
                        app.set_words_line(nsec.as_str().into());
                        app.set_sheet(25);
                    }
                    Ok(_) => app.set_sheet_error(tr("The wallet sent no key", "Кошелёк не прислал ключ").into()),
                    Err(e) => app.set_sheet_error(key_words(&e).into()),
                }
            },
        );
    });
    // 0.5.0: a message key brought from another wallet takes the place of this one's
    let weak = app.as_weak();
    app.on_import_key(move |password, nsec| {
        let Some(app) = weak.upgrade() else { return };
        let mut password = password.to_string();
        let mut nsec = nsec.to_string();
        let Some(client) = client() else { return };
        let previous = app.get_phrase().to_string();
        app.set_sheet_busy(true);
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        spawn(
            &app,
            move || {
                let done = client.call_secrets("host.identity.import", json!({}), &[("password", &password), ("nsec", &nsec)], SLOW);
                password.zeroize();
                nsec.zeroize();
                done
            },
            move |app, out| {
                app.set_sheet_busy(false);
                match out {
                    // An authenticated retry succeeds without replacing the key.
                    // Only the host decides whether the secret matches.
                    Ok(result) if previous.starts_with("npub1")
                        && result.get("npub").and_then(Value::as_str) == Some(previous.as_str()) => {
                        app.set_security_note(tr(
                            "This wallet already uses this key",
                            "Этот кошелёк уже пользуется этим ключом",
                        ).into());
                        refresh(app);
                    }
                    Ok(_) => {
                        app.set_security_note(tr(
                            "The key is in this wallet. Compare the check code with each contact again, and do not keep using the key in the other wallet.",
                            "Ключ теперь в этом кошельке. Сверьте код проверки с каждым контактом заново и не пользуйтесь этим ключом в другом кошельке.",
                        ).into());
                        refresh(app);
                    }
                    Err(e) => app.set_sheet_error(key_words(&e).into()),
                }
            },
        );
    });
    let weak = app.as_weak();
    app.on_words_closed(move || {
        if let Some(app) = weak.upgrade() {
            // O74: what was copied from the sheet leaves the clipboard with it
            app.invoke_clear_copied_words();
            app.set_words(model(Vec::new()));
            app.set_words_line(SharedString::new());
        }
    });
}

// ----- the options of the login screen
