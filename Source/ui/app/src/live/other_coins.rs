//! Loads public receive addresses on demand. Private keys are returned only
//! in the password flow and are discarded when that view has been left.

use super::{client, json, spawn, App, CallError, ComponentHandle, Value, QUICK, SLOW};
use crate::ui::{OtherCoins, OtherCoinsError, Settings};
use slint::{SharedString, Timer};
use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;
use zeroize::Zeroizing;

thread_local! {
    static VIEW: RefCell<Arc<()>> = RefCell::new(Arc::new(()));
}

fn active(app: &App) -> bool {
    app.get_live()
        && app.get_sheet() == 24
        && matches!(app.get_page(), 1 | 4 | 5)
        && app.global::<Settings>().get_other_coins_enabled()
}

fn view() -> Arc<()> {
    VIEW.with(|view| Arc::clone(&view.borrow()))
}

fn current(app: &App, request_view: &Arc<()>) -> bool {
    active(app) && VIEW.with(|view| Arc::ptr_eq(&view.borrow(), request_view))
}

fn hide_key(app: &App) {
    VIEW.with(|view| *view.borrow_mut() = Arc::new(()));
    let ui = app.global::<OtherCoins>();
    ui.set_private_key(SharedString::new());
    ui.set_key_network(SharedString::new());
    ui.set_exporting(false);
    ui.set_export_error(OtherCoinsError::None);
}

fn show_key(app: &App, key: &str) {
    app.global::<OtherCoins>().set_private_key(key.into());
    let weak = app.as_weak();
    let displayed_view = view();
    Timer::single_shot(Duration::from_secs(60), move || {
        if let Some(app) = weak.upgrade() {
            if current(&app, &displayed_view) {
                hide_key(&app);
            }
        }
    });
}

pub(super) fn clear(app: &App) {
    hide_key(app);
    let ui = app.global::<OtherCoins>();
    ui.set_tron(SharedString::new());
    ui.set_solana(SharedString::new());
    ui.set_loading(false);
    ui.set_load_error(OtherCoinsError::None);
}

fn is_base58(value: &str) -> bool {
    value.bytes().all(|byte| {
        matches!(byte, b'1'..=b'9' | b'A'..=b'H' | b'J'..=b'N' | b'P'..=b'Z' | b'a'..=b'k' | b'm'..=b'z')
    })
}

fn addresses(response: &Value) -> Option<(&str, &str)> {
    let tron = response.get("tron")?.as_str()?;
    let solana = response.get("solana")?.as_str()?;
    (tron.len() == 34
        && tron.starts_with('T')
        && is_base58(tron)
        && (32..=44).contains(&solana.len())
        && is_base58(solana))
    .then_some((tron, solana))
}

fn loaded_addresses(response: &Result<Value, CallError>) -> Result<(&str, &str), OtherCoinsError> {
    match response {
        Ok(response) => addresses(response).ok_or(OtherCoinsError::Unavailable),
        Err(CallError::Rpc { name, .. }) if name == "other_coins_unavailable" => {
            Err(OtherCoinsError::Requires24Words)
        }
        Err(_) => Err(OtherCoinsError::Unavailable),
    }
}

fn load(app: &App) {
    if !active(app) || app.global::<OtherCoins>().get_loading() {
        return;
    }
    clear(app);
    let ui = app.global::<OtherCoins>();
    let Some(client) = client() else {
        ui.set_load_error(OtherCoinsError::Unavailable);
        return;
    };
    ui.set_loading(true);
    let request_view = view();
    spawn(
        app,
        move || client.call("other_coins.addresses", json!({}), QUICK),
        move |app, response| {
            if !current(app, &request_view) {
                return;
            }
            let ui = app.global::<OtherCoins>();
            ui.set_loading(false);
            match loaded_addresses(&response) {
                Ok((tron, solana)) => {
                    ui.set_tron(tron.into());
                    ui.set_solana(solana.into());
                }
                Err(error) => ui.set_load_error(error),
            }
        },
    );
}

fn private_key(
    response: Result<Value, CallError>,
    network: &str,
) -> Result<Zeroizing<String>, OtherCoinsError> {
    let mut response = response.map_err(|error| match error {
        CallError::Rpc { name, .. } if name == "wrong_password" => OtherCoinsError::WrongPassword,
        _ => OtherCoinsError::Unavailable,
    })?;
    let Some(Value::String(key)) = response.get_mut("private_key").map(Value::take) else {
        return Err(OtherCoinsError::Unavailable);
    };
    let key = Zeroizing::new(key);
    let valid = match network {
        "tron" => key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "solana" => (64..=88).contains(&key.len()) && is_base58(&key),
        _ => false,
    };
    if valid {
        Ok(key)
    } else {
        Err(OtherCoinsError::Unavailable)
    }
}

fn export(app: &App, network: SharedString, password: SharedString) {
    let ui = app.global::<OtherCoins>();
    if !active(app)
        || ui.get_exporting()
        || !matches!(network.as_str(), "tron" | "solana")
        || network != ui.get_key_network()
        || password.is_empty()
        || !ui.get_private_key().is_empty()
    {
        return;
    }
    let Some(client) = client() else {
        ui.set_export_error(OtherCoinsError::Unavailable);
        return;
    };
    let password = Zeroizing::new(password.to_string());
    ui.set_export_error(OtherCoinsError::None);
    ui.set_exporting(true);
    let request_view = view();
    spawn(
        app,
        move || {
            let response = client.call_secret(
                "other_coins.export",
                json!({ "network": network.as_str() }),
                "password",
                &password,
                SLOW,
            );
            private_key(response, network.as_str())
        },
        move |app, result| {
            if !current(app, &request_view) {
                return;
            }
            let ui = app.global::<OtherCoins>();
            ui.set_exporting(false);
            match result {
                Ok(key) => show_key(app, &key),
                Err(error) => ui.set_export_error(error),
            }
        },
    );
}

pub(super) fn wire(app: &App) {
    let ui = app.global::<OtherCoins>();
    let weak = app.as_weak();
    ui.on_load(move || {
        if let Some(app) = weak.upgrade() {
            load(&app);
        }
    });
    let weak = app.as_weak();
    ui.on_export_key(move |network, password| {
        if let Some(app) = weak.upgrade() {
            export(&app, network, password);
        }
    });
    let weak = app.as_weak();
    ui.on_hide_key(move || {
        if let Some(app) = weak.upgrade() {
            hide_key(&app);
        }
    });
    let weak = app.as_weak();
    ui.on_clear(move || {
        if let Some(app) = weak.upgrade() {
            clear(&app);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shorter_profiles_and_bad_key_responses_are_inert() {
        let tron = "TEfhiqsW1SdN44DeHrAWVmbyr8ZbvChrtS";
        let solana = "3Cy3YNTFywCmxoxt8n7UH6hg6dLo5uACowX3CFceaSnx";
        assert_eq!(
            addresses(&json!({ "tron": tron, "solana": solana })),
            Some((tron, solana))
        );
        assert_eq!(
            loaded_addresses(&Err(CallError::Rpc {
                code: -32_000,
                name: "other_coins_unavailable".into(),
                message: String::new(),
            })),
            Err(OtherCoinsError::Requires24Words)
        );
        assert!(addresses(&json!({ "tron": "bad", "solana": "bad" })).is_none());
        assert!(matches!(
            private_key(Ok(json!({ "private_key": "bad" })), "solana"),
            Err(OtherCoinsError::Unavailable)
        ));
        assert!(matches!(
            private_key(
                Err(CallError::Rpc {
                    code: -32_000,
                    name: "wrong_password".into(),
                    message: String::new(),
                }),
                "tron"
            ),
            Err(OtherCoinsError::WrongPassword)
        ));
    }

    #[cfg(feature = "layout-audit")]
    #[test]
    fn receive_view_starts_disabled_and_leaving_drops_the_key(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use crate::checked::TestFailure;
        use i_slint_backend_testing::{AccessibleRole, ElementHandle};
        use slint::PhysicalSize;

        crate::package01_tests::own_process!("live::other_coins::tests::receive_view_starts_disabled_and_leaving_drops_the_key");
        let window = crate::keys_tests::window()?;
        let app = App::new()?;
        let prefs = tempfile::tempdir()?;
        let path = prefs.path().join("ui.txt");
        std::fs::write(&path, "lang=en\n")?;
        crate::wire_settings(&app, Some(path.clone()));
        let settings = app.global::<Settings>();
        wire(&app);
        app.set_live(true);
        app.set_page(1);
        app.show()?;
        window.set_size(PhysicalSize::new(360, 2000));
        app.set_sheet(16);
        slint::platform::update_timers_and_animations();
        let button = |label: &str| {
            ElementHandle::find_by_accessible_label(&app, label)
                .filter(|item| {
                    matches!(
                        item.accessible_role(),
                        Some(AccessibleRole::Button | AccessibleRole::RadioButton)
                    )
                })
                .last()
                .ok_or_else(|| TestFailure::new(format_args!("missing control {label:?}")))
        };
        button("Payments")?.invoke_accessible_default_action();
        slint::platform::update_timers_and_animations();
        // a rare setting: behind «More settings» in the simple view
        assert!(ElementHandle::find_by_accessible_label(&app, "Show addresses for other networks").next().is_none());
        button("More settings")?.invoke_accessible_default_action();
        slint::platform::update_timers_and_animations();
        crate::keys_tests::draw(&window);
        slint::platform::update_timers_and_animations();
        assert!(button("Fewer settings").is_ok(), "{:?}", ElementHandle::find_by_element_type_name(&app, "Text")
            .filter_map(|text| text.accessible_label()).collect::<Vec<_>>());
        assert!(!settings.get_other_coins_enabled());
        assert!(button("Receive other coins").is_err());
        // The choices of Settings are rows with a switch
        ElementHandle::find_by_accessible_label(&app, "Show addresses for other networks")
            .find(|item| item.accessible_role() == Some(AccessibleRole::Checkbox))
            .ok_or_else(|| TestFailure::new(format_args!("missing switch {:?}", "Show addresses for other networks")))?
            .invoke_accessible_default_action();
        assert!(settings.get_other_coins_enabled());
        assert!(std::fs::read_to_string(path)?
            .lines()
            .any(|line| line == "other-coins=on"));
        button("Receive other coins")?.invoke_accessible_default_action();
        slint::platform::update_timers_and_animations();
        assert!(active(&app));

        let ui = app.global::<OtherCoins>();
        assert_eq!(ui.get_load_error(), OtherCoinsError::Unavailable);
        ui.set_key_network("tron".into());
        ui.invoke_export_key("solana".into(), "example".into());
        assert!(!ui.get_exporting());
        assert_eq!(ui.get_export_error(), OtherCoinsError::None);
        let pending = view();
        ui.set_private_key("test-only visible key".into());
        ui.invoke_hide_key();
        assert!(!current(&app, &pending));
        assert!(ui.get_private_key().is_empty());
        assert!(ui.get_key_network().is_empty());

        ui.set_key_network("solana".into());
        show_key(&app, &"t".repeat(88));
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(61));
        assert!(ui.get_private_key().is_empty());

        ui.set_tron("stale public address".into());
        ui.set_key_network("tron".into());
        ui.set_private_key("test-only visible key".into());
        app.set_page(0);
        slint::platform::update_timers_and_animations();
        assert!(!active(&app));
        assert!(ui.get_private_key().is_empty());
        assert!(ui.get_tron().is_empty());
        app.hide()?;
        Ok(())
    }
}
