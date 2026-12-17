//! Taking a payment back, and closing a signing that was interrupted.

use super::*;

fn reviewing_return(app: &App, op: &str) -> bool {
    !app.get_history_stale() && usize::try_from(app.get_op_detail()).ok()
        .and_then(|index| app.get_all_ops().row_data(index))
        .is_some_and(|row| row.can_return && row.operation_id.as_str() == op)
}

pub(super) fn wire(app: &App) {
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
}
