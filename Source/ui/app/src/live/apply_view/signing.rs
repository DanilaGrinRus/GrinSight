//! What the wallet waits for before it signs, and the payment agreed to meanwhile.

use super::*;

/// Whether a block is on its way in; a signature put off until then is made or given up here.
pub(super) fn step(app: &App, view: &View) -> bool {
    let (coming, soon) = with(|f| {
        let now = crate::clock::now();
        let coming = new_block(&mut f.tip_seen, &view.sync, now);
        f.block_coming = calm_block(coming, view.signing_wait, settling(&f.tip_seen, &view.sync, now));
        (f.block_coming, signing_soon(&f.tip_seen, &view.sync, now))
    });
    app.set_signing_wait(view.signing_wait.words().into());
    // the wallet waits for the block; the owner need not
    app.set_signing_soon(coming && soon && view.signing_wait != SigningWait::Ready);
    if let Some(deferred) = with(|f| f.deferred.clone()) {
        let sheet = app.get_sheet();
        if !with(|f| deferred.stands(sheet, f.send.as_ref(), f.invoice.as_ref())) {
            // another window, or the same window about another payment: nothing was agreed for it
            drop_deferred();
        } else if !with(|f| f.deferred_at.is_some_and(|given| given.fresh(Given::now()))) {
            // the same payment in the same window, but longer ago than the owner was told it would take
            drop_deferred();
            sheet_error(app, tr("The block took longer than expected, so nothing was confirmed. Confirm again.", "Блок шёл дольше обычного, поэтому платёж не подтверждён. Подтвердите ещё раз."));
        } else if view.signing_wait == SigningWait::Ready {
            // taken before the wallet is asked, so a second look at the chain finds nothing to do again
            drop_deferred();
            app.set_sheet_busy(false);
            match deferred {
                Deferred::Sign { op, direct } => {
                    // the payment agreed to, by its own identity
                    if let Some(flow) = with(|f| f.send.clone()).filter(|shown| shown.op == op) {
                        sign_payment(app, flow, direct);
                    }
                }
                Deferred::Pay(flow) => pay_invoice(app, flow),
            }
        } else if !app.get_signing_soon() {
            // it is more than a block, or another reason: the window says what the wallet waits for
            drop_deferred();
            app.set_sheet_busy(false);
        }
    }
    if view.signing_wait == SigningWait::Ready && app.get_sheet() == 10 && !app.get_sheet_busy() {
        if let Some(invoice) = with(|f| f.invoice_pending.clone()) {
            open_invoice(app, invoice);
        }
    }
    if app.get_sheet() == 3 {
        let signing = with(|f| f.send.as_ref().map(|flow| flow.op.clone()));
        if let Some(row) = view.sends.iter().find(|row| Some(&row.op) == signing.as_ref()) {
            app.set_sign_can_cancel(row.state == "prepared" && !row.locked && !row.session_expired);
        }
    }
    coming
}
