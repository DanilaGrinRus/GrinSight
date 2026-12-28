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

/// Whether this path stands in the lists on the screen. Another one opens nothing.
#[cfg(not(target_os = "android"))]
fn listed(app: &App, asked: &str) -> bool {
    use slint::Model;
    !asked.is_empty() && (app.get_files_path() == asked || app.get_guard_path() == asked
        || app.get_storage_check_rows().iter().any(|row| row.path == asked))
}

/// The folder to show for a path: the folder itself or the one a file is in.
#[cfg(not(target_os = "android"))]
fn place(asked: &str) -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(asked).canonicalize().ok()?;
    if path.is_dir() { Some(path) } else { path.parent().map(std::path::Path::to_path_buf) }
}

#[cfg(not(target_os = "android"))]
fn wire_places(app: &App) {
    let settings = app.global::<crate::ui::Settings>();
    settings.set_can_open_places(true);
    let weak = app.as_weak();
    settings.on_open_place(move |asked| {
        let Some(app) = weak.upgrade() else { return };
        let say = |app: &App, opened: bool| app.global::<crate::ui::Settings>().set_place_error(
            if opened { "" } else { tr("Could not open the folder.", "Не удалось открыть папку.") }.into());
        if !listed(&app, asked.as_str()) { return say(&app, false); }
        // a folder on a drive that does not answer must not hold the window
        let asked = asked.to_string();
        spawn(&app, move || place(&asked).is_some_and(super::checkpoint::open_folder), move |app, opened| say(app, opened));
    });
}

pub(super) fn wire(app: &App) {
    #[cfg(not(target_os = "android"))]
    wire_places(app);
    let weak = app.as_weak();
    app.on_check_storage(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_busy() || app.get_storage_checking() || !matches!(app.get_page(), 0 | 1 | 4 | 5) {
            return;
        }
        let Some(client) = client() else { return };
        app.set_storage_checking(true);
        app.global::<crate::ui::Settings>().set_place_error("".into());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_place_of_the_lists_is_opened() -> Result<(), Box<dyn std::error::Error>> {
        crate::package01_tests::own_process!("live::storage_access::tests::only_a_place_of_the_lists_is_opened");
        crate::keys_tests::window()?;
        let app = App::new()?;
        let dir = tempfile::tempdir()?;
        let inside = dir.path().join("wallet");
        std::fs::create_dir(&inside)?;
        let file = inside.join("vault");
        std::fs::write(&file, b"x")?;
        let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
        assert!(!listed(&app, &text(&inside)), "no list on the screen");
        app.set_files_path(text(&inside).into());
        app.set_storage_check_rows(model(vec![
            StorageAccessRow { path: text(&file).into(), caption: "file".into() },
            StorageAccessRow { path: text(&dir.path().join("gone")).into(), caption: "gone".into() },
        ]));
        let whole = inside.canonicalize()?;
        assert!(listed(&app, &text(&inside)) && listed(&app, &text(&file)));
        assert_eq!(place(&text(&inside)), Some(whole.clone()));
        assert_eq!(place(&text(&file)), Some(whole), "a file is shown in its folder");
        for odd in [text(dir.path()), String::new(), "calc.exe".into()] { assert!(!listed(&app, &odd), "{odd}"); }
        assert_eq!(place(&text(&dir.path().join("gone"))), None);
        Ok(())
    }
}
