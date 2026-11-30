//! Recheck the active profile's existing access permissions.

use super::{client, spawn, QUICK};
use crate::ui::{App, StorageAccessRow};
use crate::{model, tr};
use serde_json::{json, Value};
use slint::ComponentHandle;

fn caption(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "profile" => tr("Profile folder", "Папка кошелька"),
        "vault" => tr("Encrypted wallet file", "Файл кошелька"),
        "guard_root" => tr("Protection folder", "Папка защиты"),
        "journal" => tr("Journal folder", "Журнал"),
        "guard" => tr("Wallet protection", "Защита кошелька"),
        _ => return None,
    })
}

fn finding(item: &Value) -> Option<StorageAccessRow> {
    let label = caption(item.get("kind")?.as_str()?)?;
    let status = match item.get("status")?.as_str()? {
        "shared" => tr("Shared access", "Общий доступ"),
        "unknown" => tr("Access not checked", "Доступ не проверен"),
        "missing" => tr("Path not found", "Путь не найден"),
        _ => return None,
    };
    Some(StorageAccessRow {
        caption: format!("{label} · {status}").into(),
        path: item
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into(),
    })
}

fn apply(app: &App, report: &Value) -> Option<()> {
    let shared = report.get("shared")?.as_bool()?;
    let complete = report.get("complete")?.as_bool()?;
    let locked = report.get("locked")?.as_bool()?;
    let findings = report.get("findings")?.as_array()?;
    let rows: Vec<_> = findings.iter().map(finding).collect::<Option<_>>()?;
    let result = if shared && cfg!(windows) {
        tr(
            "For the listed paths, use Properties → Security to limit access, then check again.",
            "Ограничьте доступ к указанным путям в «Свойства → Безопасность» и проверьте снова.",
        )
    } else if shared {
        tr(
            "Limit access to the listed paths, then check again.",
            "Ограничьте доступ к указанным путям и проверьте снова.",
        )
    } else if complete {
        tr("No shared access found.", "Общий доступ не найден.")
    } else if locked && rows.is_empty() {
        tr(
            "Sign in to check the journal and protection files.",
            "Войдите для проверки журнала и защиты.",
        )
    } else if findings
        .iter()
        .any(|row| row.get("status").and_then(Value::as_str) == Some("missing"))
    {
        tr(
            "If you moved the wallet, reopen it from the new location or use Find profiles at sign-in.",
            "Если кошелёк перенесён, откройте его из новой папки или используйте «Поиск профилей» на экране входа.",
        )
    } else {
        tr("Could not check access.", "Не удалось проверить доступ.")
    };
    if shared || complete {
        app.set_storage_shared(shared);
    }
    app.set_storage_check_rows(model(rows));
    app.set_storage_check_result(result.into());
    Some(())
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_check_storage(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_busy() || app.get_storage_checking() || !matches!(app.get_page(), 0 | 1) {
            return;
        }
        let Some(client) = client() else { return };
        app.set_storage_checking(true);
        app.set_storage_check_open(true);
        app.set_storage_check_rows(model(Vec::<StorageAccessRow>::new()));
        app.set_storage_check_result(tr("Checking access…", "Проверяем доступ…").into());
        spawn(
            &app,
            move || client.call("host.profile.check_storage", json!({}), QUICK),
            |app, result| {
                app.set_storage_checking(false);
                if result.ok().and_then(|reply| apply(app, &reply)).is_none() {
                    app.set_storage_check_result(
                        tr("Could not check access.", "Не удалось проверить доступ.").into(),
                    );
                }
            },
        );
    });
}
