use super::*;

pub(super) fn clear(app: &App) {
    app.set_previous_chain(SharedString::new());
    app.set_previous_chain_result(SharedString::new());
    app.set_previous_chain_can_delete(false);
    app.set_previous_chain_can_export(false);
    app.set_previous_chain_busy(false);
}

fn show(app: &App, value: &Value) -> Option<()> {
    let copies = value.get("copies")?.as_u64()?;
    let bytes = value.get("bytes")?.as_u64()?;
    let can_export = value.get("can_export")?.as_bool()?;
    let size = if bytes != 0 && bytes < 1_000_000 {
        "<0.001".into()
    } else {
        let gib = bytes.checked_div(1_000_000_000)?;
        let mib = bytes.checked_div(1_000_000)?.checked_rem(1000)?;
        format!("{gib}.{mib:03}")
    };
    app.set_previous_chain(
        fill(
            tr(
                "Previous chain data · Copies: {} · {} GB",
                "Прежние данные цепи · Копий: {} · {} ГБ",
            ),
            &[&copies.to_string(), &size],
        )
        .into(),
    );
    app.set_previous_chain_can_delete(copies > 0);
    app.set_previous_chain_can_export(can_export);
    Some(())
}

fn request(app: &App, deleting: bool) {
    if app.get_sheet() != 15 || app.get_previous_chain_busy() {
        return;
    }
    if deleting && (!app.get_previous_chain_can_delete() || app.get_checkpoint_file_action() != 0) {
        return;
    }
    clear(app);
    if !deleting {
        checkpoint::clear_export_result(app);
    }
    let Some(host) = client() else {
        return;
    };
    app.set_previous_chain_busy(true);
    let (method, params) = if deleting {
        ("host.delete_previous_chain", json!({"confirmed":true}))
    } else {
        ("host.previous_chain", json!({}))
    };
    spawn(
        app,
        move || host.call(method, params, SLOW),
        move |app, reply| {
            app.set_previous_chain_busy(false);
            if let Some(()) = reply.as_ref().ok().and_then(|value| show(app, value)) {
                if deleting {
                    app.set_previous_chain_result(
                        tr(
                            "Previous chain data deleted.",
                            "Прежние данные цепи удалены.",
                        )
                        .into(),
                    );
                }
            } else {
                let words = if deleting {
                    tr("Could not finish deleting previous chain data. Reopen Details to check it.",
                    "Не удалось завершить удаление прежних данных цепи. Откройте «Подробнее» снова.")
                } else {
                    tr(
                        "Could not read previous chain data.",
                        "Не удалось прочитать прежние данные цепи.",
                    )
                };
                app.set_previous_chain_result(words.into());
            }
        },
    );
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_load_previous_chain(move || {
        if let Some(app) = weak.upgrade() {
            request(&app, false);
        }
    });
    let weak = app.as_weak();
    app.on_delete_previous_chain(move || {
        if let Some(app) = weak.upgrade() {
            request(&app, true);
        }
    });
}
