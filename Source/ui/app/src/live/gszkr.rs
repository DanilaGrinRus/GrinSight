//! Session-only controls. Chain verification, routing and the listener belong
//! to the worker. A read never resubmits an address or enables a transfer.
use super::*;
use crate::ui::{Device, Gszkr};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(super) struct Session {
    active: Option<Arc<AtomicBool>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(flag) = self.active.take() {
            flag.store(false, Ordering::Release);
        }
    }
}

fn endpoint(raw: &str) -> bool {
    let Ok(addr) = raw.parse::<SocketAddr>() else {
        return false;
    };
    let ip = addr.ip().to_canonical();
    addr.port() >= 1024
        && !raw.contains('%')
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !matches!(ip, IpAddr::V4(v) if v.is_broadcast())
}

fn configure(mode: i32, listen: &str, tor: bool, share: bool) -> Result<Value, &'static str> {
    let addr = listen.trim();
    match mode {
        0 => Ok(json!({"action":"gszkr","mode":"local","sources":[]})),
        2 if share && !tor && endpoint(addr) => {
            Ok(json!({"action":"gszkr","mode":"share","sources":[],"listen":addr}))
        }
        _ => Err(tr(
            "Select a specific local IP and a port from 1024 to 65535.",
            "Укажите конкретный IP этого устройства и порт от 1024 до 65535.",
        )),
    }
}

/// What became of a point, for the import by hand, the tab and the details.
/// Only known codes have words; nothing of a worker's own text is shown.
pub(super) fn point_words(code: &str, height: Option<u64>) -> (String, i32) {
    let at = |line: &str| fill(line, &[&height.map(number).unwrap_or_else(|| "—".into())]);
    match code {
        "in_force" | "taken" => (at(tr("Point in use: block {}", "Действует точка на блоке {}")), 1),
        "waiting_headers" => (at(tr(
            "The point at block {} is saved. The wallet starts to use it when its own headers reach that block.",
            "Точка на блоке {} сохранена. Кошелёк начнёт ей пользоваться, когда сам дойдёт до этого блока.")), 0),
        "below_start" => (at(tr(
            "Loading earlier headers to compare them with the point at block {}.",
            "Загружаем более ранние заголовки, чтобы сверить точку на блоке {}.")), 0),
        "ahead_of_clock" => (tr(
            "The block of this point is dated later than the clock of this device. Check the time.",
            "Время блока этой точки позже, чем на часах устройства. Проверьте время.").into(), 2),
        "other_branch" | "point_other_branch" => (tr(
            "This point belongs to another chain.", "Эта точка от другой цепи.").into(), 2),
        "missing" => (tr(
            "This wallet has no point of the chain yet. Choose a point file.",
            "У кошелька ещё нет точки цепи. Выберите файл точки.").into(), 2),
        "point_retired" => (tr(
            "This point was made for an earlier version and is no longer accepted.",
            "Эта точка сделана для прежней версии и больше не принимается.").into(), 2),
        "point_unbalanced" => (tr(
            "This point does not prove the amount of coins. Choose the base.gszkr that does.",
            "В этой точке не доказан объём монет. Нужен base.gszkr, где он доказан.").into(), 2),
        "point_described" => (tr(
            "The source described another point than it sent.",
            "Источник описал не ту точку, которую прислал.").into(), 2),
        "point_not_better" | "nothing_new" => (tr(
            "The point in use is not older.", "Действующая точка не старее.").into(), 0),
        "held" => (tr(
            "The point of the source is here already.",
            "Точка источника уже получена.").into(), 0),
        "error" => (tr(
            "The points of this wallet cannot be read. Check access to the files.",
            "Точки этого кошелька не читаются. Проверьте доступ к файлам.").into(), 2),
        // Testnet has no points
        "absent" => (String::new(), 0),
        "point_storage" => (tr(
            "Could not save the point. Check free space.",
            "Не удалось сохранить точку. Проверьте свободное место.").into(), 2),
        "point_unreadable" | "point_path" => (tr(
            "Could not read the file.", "Не удалось прочитать файл.").into(), 2),
        "asking" | "checking" => (tr("Asking the source…", "Спрашиваем источник…").into(), 0),
        "home_over_tor" => (tr(
            "This address is on your home network and cannot be reached over Tor. Name an address on the internet.",
            "Это адрес домашней сети, через Tor он недоступен. Укажите адрес в интернете.").into(), 2),
        "broken" => (tr(
            "The source does not answer. The wallet will ask again.",
            "Источник не отвечает. Кошелёк спросит снова.").into(), 2),
        _ => (tr("The point did not pass the check.", "Точка не прошла проверку.").into(), 2),
    }
}

fn phase(code: &str) -> (&'static str, bool) {
    match code {
        "idle" => (tr("No active transfer", "Обмен не идёт"), false),
        "sharing" => (tr("Sharing is on", "Раздача включена"), false),
        "sharing_waits" => (tr("The point is given out when the wallet is at the tip of the network.", "Точка раздаётся, когда кошелёк стоит на вершине сети."), false),
        "lan_live" => (tr("Sharing verified checkpoints locally", "Раздаём проверенные точки по локальной сети"), false),
        "lan_expired" => (tr("Local sharing stopped", "Раздача по локальной сети остановлена"), false),
        "lan_failed" => (tr("No private IPv4 address or free local port. Check your network.", "Нет частного IPv4 или свободного порта. Проверьте сеть."), true),
        "network" => (tr("Transfer interrupted. Check the connection.", "Обмен прервался. Проверьте соединение."), true),
        "configuration" => (tr("Check the route, addresses and ports.", "Проверьте маршрут, адреса и порты."), true),
        "point_source" => (tr("Enter an IP address or a site name, and a port from 1024 to 65535.", "Укажите IP-адрес или имя сайта и порт от 1024 до 65535."), true),
        "storage" => (tr("Could not save the setting. Check free space.", "Не удалось сохранить настройку. Проверьте свободное место."), true),
        _ => (tr("Status unavailable", "Статус недоступен"), true),
    }
}

fn report_mode(data: &Value) -> Option<i32> {
    data.get("main")?.as_bool()?;
    data.get("tor")?.as_bool()?;
    data.get("serving")?.as_bool()?;
    data.get("phase")?.as_str()?;
    match data.get("mode")?.as_str()? {
        "local" => Some(0),
        "share" => Some(2),
        "lan" => Some(3),
        _ => None,
    }
}

fn number(n: u64) -> String {
    crate::sync::spaced(n)
}

pub(super) fn render(app: &App, data: &Value, mode: i32) {
    let ui = app.global::<Gszkr>();
    let flag = |k: &str| data.get(k).and_then(Value::as_bool) == Some(true);
    let count = |k: &str| data.get(k).and_then(Value::as_u64);
    let code = |k: &str| data.get(k).and_then(Value::as_str).unwrap_or_default();
    let height = |k| count(k).map(number).unwrap_or_else(|| "—".to_string());
    let tor = flag("tor");
    let mobile =
        cfg!(any(target_os = "android", target_os = "ios")) || app.global::<Device>().get_phone();
    ui.set_available(true);
    ui.set_tor(tor);
    ui.set_main(flag("main"));
    ui.set_can_lan(!tor && flag("main") && flag("can_lan"));
    // The address stays while the wallet catches up with a block: the page
    // has to go on naming it, or sharing ends.
    let lan = code("lan_address").parse::<SocketAddr>().ok()
        .filter(|a| mode == 3 && !tor && matches!(a.ip(), IpAddr::V4(ip) if ip.is_private()) && a.port() >= 1024);
    if let Some(address) = lan {
        ui.set_lan_address(address.to_string().into());
    } else if mode != 3 || tor {
        ui.set_lan_address("".into());
    }
    ui.set_can_share(!tor && !mobile && flag("can_share"));
    ui.set_mode(mode);
    ui.set_serving(flag("serving"));
    let (state, warning) = phase(code("phase"));
    ui.set_warning(warning);
    ui.set_phase(state.into());
    let waits = data.pointer("/point/state").and_then(Value::as_str).unwrap_or_default();
    let (point, tone) = if count("height").is_some() {
        point_words("in_force", count("height"))
    } else {
        point_words(match waits {
            "catching_up" => "waiting_headers",
            "awaiting_overlap" => "below_start",
            other => other,
        }, data.pointer("/point/waiting_height").and_then(Value::as_u64))
    };
    ui.set_point(point.into());
    ui.set_point_tone(tone);
    ui.set_can_receive(flag("main") && flag("can_receive"));
    // a worker of an earlier version, or a program that names nobody, says nothing
    let listed = data.get("receive_listed").and_then(Value::as_bool);
    ui.set_listed(listed.is_some());
    ui.set_listed_on(listed == Some(true));
    ui.set_receive_from(code("receive_from").into());
    let receiving = !code("receive_from").is_empty();
    let (news, tone) = if receiving { point_words(code("receive_phase"), if matches!(code("receive_phase"), "waiting_headers" | "below_start") {
        data.pointer("/point/waiting_height").and_then(Value::as_u64)
    } else {
        count("height")
    }) } else { (String::new(), 0) };
    ui.set_receive_note(news.into());
    ui.set_receive_tone(tone);
    ui.set_archive(height("archive").into());
    ui.set_tip(height("tip").into());
    let hash = code("hash");
    ui.set_hash(
        if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            hash
        } else {
            ""
        }
        .into(),
    );
    let bytes = tr("B", "Б");
    ui.set_traffic(
        format!(
            "↓ {} {bytes}    ↑ {} {bytes}",
            height("received"),
            height("sent")
        )
        .into(),
    );
}

fn unavailable(app: &App) {
    let ui = app.global::<Gszkr>();
    ui.set_available(false);
    ui.set_error(
        tr(
            "Checkpoint service unavailable. Ordinary sync can continue.",
            "Служба точек недоступна. Обычная синхронизация может продолжаться.",
        )
        .into(),
    );
}

fn request(app: &App, query: Value) {
    if app.get_page() != 1
        || app.get_private_screen()
        || !app.global::<crate::ui::ConnectionCheck>().get_center_open()
    {
        return;
    }
    let ui = app.global::<Gszkr>();
    let change = ["mode", "receive_from", "receive_listed"].iter().any(|key| query.get(key).is_some());
    let stop = query.get("mode").and_then(Value::as_str) == Some("local");
    if ui.get_stopping() || (ui.get_changing() && !stop) {
        return;
    }
    let Some(host) = client() else {
        return unavailable(app);
    };
    let token = Arc::new(AtomicBool::new(true));
    if !with(|f| {
        let session = &mut f.gszkr;
        if !change && session.active.is_some() {
            return false;
        }
        // An explicit action supersedes a read. Stop supersedes either and
        // does not wait for the next polling tick.
        if let Some(old) = session.active.replace(token.clone()) {
            old.store(false, Ordering::Release);
        }
        true
    }) {
        return;
    }
    if change {
        ui.set_changing(true);
        ui.set_stopping(stop);
        ui.set_error("".into());
    }
    let params = json!({"request":query});
    let live = token.clone();
    spawn(
        app,
        move || {
            if !live.load(Ordering::Acquire) {
                return None;
            }
            host.call("paycore.chain.checkpoint_control", params, QUICK)
                .ok()
        },
        move |app, reply| {
            if !token.load(Ordering::Acquire) {
                return;
            }
            with(|f| f.gszkr.active = None);
            let ui = app.global::<Gszkr>();
            ui.set_changing(false);
            ui.set_stopping(false);
            let Some((data, mode)) = reply.as_ref().and_then(|v| report_mode(v).map(|m| (v, m)))
            else {
                // Keep a previously known listener's stop control accessible.
                unavailable(app);
                if stop {
                    ui.set_error(
                        tr(
                            "Could not confirm that transfers stopped. Try again.",
                            "Не удалось подтвердить остановку обмена. Повторите попытку.",
                        )
                        .into(),
                    );
                }
                return;
            };
            let switched = ui.get_tor() != (data["tor"] == true) || ui.get_mode() != mode;
            if !ui.get_available() || change || switched {
                ui.set_error("".into());
            }
            let accepted = query.get("mode").is_some()
                && query.get("mode") == data.get("mode")
                && !matches!(data["phase"].as_str(), Some("configuration" | "busy"));
            if switched || accepted {
                ui.set_reset(ui.get_reset().wrapping_add(1));
            }
            render(app, data, mode);
        },
    );
}

pub(super) fn clear(app: &App) {
    let ui = app.global::<Gszkr>();
    ui.set_reset(ui.get_reset().wrapping_add(1));
    ui.set_mode(0);
    ui.set_changing(false);
    ui.set_stopping(false);
    ui.set_serving(false);
    ui.set_available(false);
    ui.set_can_share(false);
    ui.set_can_lan(false);
    ui.set_lan_address("".into());
    ui.set_error("".into());
    ui.set_hash("".into());
    ui.set_point("".into());
    ui.set_receive_note("".into());
}

pub(super) fn wire(app: &App) {
    let ui = app.global::<Gszkr>();
    let weak = app.as_weak();
    ui.on_refresh(move || {
        if let Some(app) = weak.upgrade() {
            request(&app, json!({"action":"gszkr"}));
        }
    });
    let weak = app.as_weak();
    ui.on_keep_lan(move || {
        let Some(app) = weak.upgrade() else { return };
        let ui = app.global::<Gszkr>();
        if ui.get_mode() == 3 && ui.get_serving() && !ui.get_tor() && !ui.get_lan_address().is_empty() {
            request(&app, json!({"action":"gszkr","keep_lan":ui.get_lan_address().as_str()}));
        } else {
            request(&app, json!({"action":"gszkr"}));
        }
    });
    let weak = app.as_weak();
    ui.on_receive(move |from| {
        let Some(app) = weak.upgrade() else { return };
        let ui = app.global::<Gszkr>();
        let from = from.trim();
        if !ui.get_available() || !ui.get_main() || !(from.is_empty() || ui.get_can_receive()) {
            return;
        }
        if !from.is_empty() && !fly_ui_rules::point::source(from) {
            return ui.set_error(phase("point_source").0.into());
        }
        request(&app, json!({"action":"gszkr","receive_from":from}));
    });
    let weak = app.as_weak();
    ui.on_receive_listed(move |on| {
        let Some(app) = weak.upgrade() else { return };
        let ui = app.global::<Gszkr>();
        if ui.get_available() && ui.get_main() && ui.get_listed() {
            request(&app, json!({"action":"gszkr","receive_listed":on}));
        }
    });
    let weak = app.as_weak();
    ui.on_configure(move |mode, listen| {
        let Some(app) = weak.upgrade() else { return };
        let ui = app.global::<Gszkr>();
        if mode != 0 && (!ui.get_available() || !ui.get_main()) {
            return;
        }
        if mode == 3 {
            if ui.get_can_lan() && !ui.get_tor() && ui.get_mode() == 0 && listen.is_empty() {
                request(&app, json!({"action":"gszkr","mode":"lan"}));
            }
            return;
        }
        match configure(mode, &listen, ui.get_tor(), ui.get_can_share()) {
            Ok(query) => request(&app, query),
            Err(message) => ui.set_error(message.into()),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_of_a_point_has_words_and_a_strange_one_shows_none_of_its_own() {
        for code in ["in_force", "waiting_headers", "below_start", "ahead_of_clock", "other_branch", "missing", "point_retired",
            "point_unbalanced", "point_described", "point_not_better", "point_storage", "point_unreadable", "asking", "broken", "home_over_tor", "held", "error"] {
            assert_ne!(point_words(code, Some(1)).0, point_words("private.example", None).0, "{code}");
        }
        assert!(point_words("in_force", Some(4169700)).0.contains("4 169 700"));
        assert!(!point_words("private.example", None).0.contains("private"));
        assert!(point_words("absent", None).0.is_empty(), "nothing is wrong on Testnet");
        assert_eq!(point_words("point_refused", None).1, 2);
    }

    #[test]
    fn gszkr_only_an_explicit_share_may_open_a_specific_port() {
        let listener = "127.0.0.1:30444";
        assert_eq!(
            configure(0, "bad", true, false),
            Ok(json!({"action":"gszkr","mode":"local","sources":[]}))
        );
        for tor in [true, false] {
            assert!(configure(1, listener, tor, true).is_err());
        }
        assert_eq!(
            configure(2, listener, false, true),
            Ok(json!({"action":"gszkr","mode":"share","sources":[],"listen":listener}))
        );
        assert!(configure(2, listener, true, true).is_err());
        assert!(configure(2, listener, false, false).is_err());
        for addr in [
            "dns:points.example:19451",
            "invalid.onion:3333",
            "",
            "0.0.0.0:2345",
            "[::]:2345",
            "192.168.0.2:80",
            "example.com:2345",
            "[::ffff:0.0.0.0]:2345",
            "224.0.0.1:2345",
            "127.0.0.1:65536",
        ] {
            assert!(configure(2, addr, false, true).is_err(), "{addr}");
        }
    }

    #[test]
    fn gszkr_requires_an_actual_status_and_never_displays_arbitrary_worker_text() {
        assert_eq!(report_mode(&json!({"mode":"share"})), None);
        assert_eq!(
            report_mode(
                &json!({"mode":"local","tor":true,"main":true,"phase":"idle","serving":false})
            ),
            Some(0)
        );
        assert_eq!(report_mode(&Value::Null), None);
        for code in [
            "lan_failed", "network", "configuration", "point_source", "storage", "private.example",
        ] {
            assert!(phase(code).1);
        }
        assert!(!phase("private.example").0.contains("private.example"));
    }
}
