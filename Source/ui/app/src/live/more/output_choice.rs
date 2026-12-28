//! The outputs: kept, chosen and collected.

use super::*;

pub(super) fn wire(app: &App) {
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
                Ok(_) => app.set_collect_done(tr("You confirmed. The outputs are held until the payment is in a block; it has its line in the payments.", "Вы подтвердили. Выходы заняты, пока платёж не попадёт в блок; у него своя строка в платежах.").into()),
                Err(CallError::Rpc { name, .. }) if name == "collect_cancelled" => sheet_error(app, tr(
                    "The collection was cancelled before you confirmed it. The outputs are available again.",
                    "Сбор отменён до подтверждения. Выходы снова доступны.")),
                Err(err) => sheet_error(app, format!("{} {}", say(&err), tr(
                    "Check payment history and reserved outputs before trying again.",
                    "Перед повтором проверьте историю платежей и резерв."))),
            }
            refresh(app);
        });
    });
    let for_return = app.as_weak();
    app.global::<crate::ui::StandardKeys>().on_return_to_them(move || {
        let Some(app) = for_return.upgrade() else { return };
        if app.get_sheet() != 13 || app.get_collect_busy() {
            return;
        }
        let Some(client) = client() else { return };
        app.set_sheet_error(SharedString::new());
        app.set_collect_done(SharedString::new());
        app.set_collect_busy(true);
        spawn(&app, move || client.call("paycore.outputs.standard_return", json!({ "other_wallet_closed": true }), SIGN), move |app, out| {
            app.set_collect_busy(false);
            match out {
                Ok(_) => app.set_collect_done(tr("The wallet gives out the standard keys again. You can move your coins to them now.", "Кошелёк снова выдаёт стандартные ключи. Теперь на них можно перевести монеты.").into()),
                Err(CallError::Rpc { message, .. }) if message.contains("payments are still under way") => sheet_error(app, tr("Some payments are not finished. Finish or cancel them, then try again.", "Есть незавершённые платежи. Завершите или отмените их и повторите.")),
                Err(err) => sheet_error(app, say(&err)),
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
}
