//! Paying from a conversation, and an invoice made here.

use super::*;

pub(super) fn wire(app: &App) {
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
                    let mut about = tr("Pass this text to whoever pays you. Paste their answer below: the wallet checks it against this invoice and completes the payment. The money is yours when the payment is in a block.", "Передайте этот текст тому, кто платит. Его ответ вставьте ниже: кошелёк сверит его с этим счётом и завершит платёж. Деньги ваши, когда платёж попадёт в блок.").to_string();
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
}
