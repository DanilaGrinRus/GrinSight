//! A line of the payments: its text shown again, stopped, or sent again.

use super::*;

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_op_show(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(row) = usize::try_from(index).ok().and_then(|i| with(|f| f.op_rows.get(i).cloned())) else { return };
        let row = match row {
            // The invoice as it was issued, to pass on again; its answer is pasted below it
            OpRef::Waiting { slate, invoice: true, .. } => {
                let Some(client) = client() else { return };
                let id = slate.clone();
                let asker = Asker::now(&app);
                spawn(&app, move || client.call("paycore.invoice.text", json!({ "slate_id": slate }), QUICK), move |app, out| {
                    match out.ok().and_then(|v| text(&v, "slate")).filter(|t| !t.is_empty()) {
                        Some(_) if !asker.is_open(app) => {}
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
            OpRef::Signed { op, waiting, stopped } => {
                app.set_page(1);
                show_signed(&app, op, waiting, stopped);
            }
            OpRef::Reply(slate_id) => {
                app.set_page(1);
                // K200: the sender's text is offered next to the reply where the wallet keeps it
                let other = with(|f| f.requests.contains(&slate_id)).then(|| slate_id.clone());
                let Some(reply) = with(|f| f.replies.get(&slate_id).cloned()) else {
                    // not answered in this run of the window: the wallet keeps it
                    let Some(client) = client() else { return };
                    let asker = Asker::now(&app);
                    spawn(&app, move || client.call("paycore.receive.reply", json!({ "slate_id": slate_id }), QUICK), move |app, out| match out.ok().and_then(|v| text(&v, "slate")) {
                        Some(_) if !asker.is_open(app) => {}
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
    // A payment that is not finished is stopped from its own line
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
        let asker = Asker::now(&app);
        spawn(&app, move || client.call("paycore.receive.request", json!({ "slate_id": slate_id }), QUICK), move |app, out| match out.ok().and_then(|v| text(&v, "slate")).filter(|t| !t.is_empty()) {
            Some(_) if !asker.is_open(app) => {}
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
        let again = with(|f| f.resend_again);
        if again == Some(false) {
            with(|f| f.resend_again = Some(true));
            app.set_out_resend_note(tr("Press once more to send it. If the recipient already has this money, from this payment or from another one, they will get it twice.", "Нажмите ещё раз, чтобы отправить. Если эти деньги у получателя уже есть, от этого платежа или от другого, он получит их дважды.").into());
            return;
        }
        let direct = direct && !connection::managed();
        app.set_out_resend_note(tr("Sending…", "Отправляю…").into());
        // The same stored transaction is sent by the host's selected route.
        // A per-payment direct flag exists only for the legacy host (K192).
        let sent = op.clone();
        let params = if again.is_some() { send_again_params(&op, direct) } else { resend_params(&op, direct) };
        spawn(&app, move || client.call("paycore.send.broadcast", params, SIGN), move |app, out| {
            // the line stands under one payment: another text may be open by now
            if app.get_sheet() != 2 || !app.get_out_can_resend() || !with(|f| f.resend.as_deref() == Some(sent.as_str())) { return; }
            // The wallet does not try again by itself before the owner's word is written down.
            if let (Some(_), Err(err)) = (again, &out) { return app.set_out_resend_note(say(err).into()); }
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
}
