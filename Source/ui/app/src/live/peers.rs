//! The chain owner supplies one consistent snapshot. Sorting stays local.
use super::*;
use crate::ui::{PeerRow, PeerTools};

fn sorted(rows: &[Value], sort: i32) -> Vec<PeerRow> {
    // Columns 0..5 use their natural direction. A repeated click reverses
    // it, still leaving peers without a measured response at the bottom.
    let key = match sort % 6 {
        1 => "down",
        2 => "up",
        3 => "delay",
        4 => "height",
        5 => "age",
        _ => "address",
    };
    let mut values: Vec<_> = rows.iter().collect();
    if key == "address" {
        values.sort_by_cached_key(|v| {
            let addr = v["address"].as_str().unwrap_or_default();
            (
                addr.strip_prefix('#').and_then(|s| s.parse::<usize>().ok()),
                addr.parse::<std::net::SocketAddr>().ok(),
                addr.to_owned(),
            )
        });
        if sort >= 6 {
            values.reverse();
        }
    } else {
        values.sort_by_key(|v| {
            let n = v[key].as_u64().filter(|&n| key != "height" || n > 0);
            (
                n.is_none(),
                n.map(|n| if sort >= 6 { n } else { u64::MAX - n }),
            )
        });
    }
    let total = |k: &str| rows.iter().map(|v| nano(&v[k]) as f64).sum::<f64>() / 1024.;
    let total_down = SharedString::from(format!("{:.1}", total("down")));
    let total_up = SharedString::from(format!("{:.1}", total("up")));
    let can_replace = rows
        .iter()
        .any(|v| v["onion"] != true && matches!(v["state"].as_str(), Some("delay" | "rate")));
    values
        .into_iter()
        .map(|v| {
            let rate = |k: &str| format!("{:.1}", nano(&v[k]) as f64 / 1024.0);
            let age = nano(&v["age"]);
            PeerRow {
                address: v["address"].as_str().unwrap_or_default().into(),
                total_down: total_down.clone(),
                total_up: total_up.clone(),
                can_replace,
                volume: format!(
                    "{}{}  ·  ↓ {}   ↑ {} KiB / {} s",
                    if v["onion"] == true {
                        "Tor · .onion"
                    } else if v["tor"] == true {
                        "Tor · IP"
                    } else {
                        "IP"
                    },
                    if v["pibd"] == true { " · PIBD" } else { "" },
                    rate("received"),
                    rate("sent"),
                    nano(&v["window"])
                )
                .into(),
                down: rate("down").into(),
                up: rate("up").into(),
                delay: v["delay"]
                    .as_u64()
                    .map(|ms| format!("{ms} ms"))
                    .unwrap_or_else(|| "—".into())
                    .into(),
                height_label: v["height"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "—".into())
                    .into(),
                age: format!("{:02}:{:02}:{:02}", age / 3600, age / 60 % 60, age % 60).into(),
                role: v["role"].as_str().unwrap_or_default().into(),
                state: v["state"].as_str().unwrap_or_default().into(),
            }
        })
        .collect()
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_peer_refresh(move |replace, reveal| {
        if let Some(app) = weak.upgrade() {
            refresh(&app, replace, reveal, None);
        }
    });
    let weak = app.as_weak();
    app.global::<PeerTools>().on_apply(move |input| {
        if let Some(app) = weak.upgrade() {
            if !input.is_empty() && input.trim().is_empty() {
                return;
            }
            refresh(&app, false, true, Some(input));
        }
    });
}

fn refresh(app: &App, replace: bool, reveal: bool, onions: Option<SharedString>) {
    if app.get_page() != 1 || app.get_peer_busy() || app.get_private_screen() {
        return;
    }
    let Some(host) = client() else {
        return;
    };
    let mut request = json!({"action":"peers","replace":replace,"reveal":reveal,
            "min_kib":app.get_peer_min_rate(),"max_ms":app.get_peer_max_delay()});
    let editing = onions.is_some();
    if let Some(input) = onions {
        request["onions"] = json!(input.as_str());
        app.global::<PeerTools>().set_error("".into());
    }
    app.set_peer_busy(true);
    spawn(
        app,
        move || {
            host.call(
                "paycore.chain.checkpoint_control",
                json!({"request":request}),
                QUICK,
            )
        },
        move |app, out| {
            app.set_peer_busy(false);
            if app.get_page() != 1 {
                return;
            }
            let tools = app.global::<PeerTools>();
            let Ok(data) = out else {
                if editing {
                    tools.set_error(
                        tr(
                            "Check the Tor route and v3 addresses.",
                            "Проверьте маршрут Tor и адреса v3.",
                        )
                        .into(),
                    );
                    return;
                }
                tools.set_route("".into());
                tools.set_phase("".into());
                tools.set_work("".into());
                tools.set_survey("".into());
                tools.set_recovery("".into());
                tools.set_summary("".into());
                app.set_peer_rows(model(vec![]));
                app.set_peer_status(
                    tr(
                        "Peer information is unavailable.",
                        "Данные об узлах недоступны.",
                    )
                    .into(),
                );
                return;
            };
            let ru = app.global::<crate::ui::Settings>().get_language() == "ru";
            let (work, recovery) = crate::sync::peer_work(&data, ru);
            tools.set_work(work.into());
            tools.set_survey(survey_text(&data["peer_discovery"]["survey"], ru).into());
            tools.set_recovery(recovery.into());
            tools.set_route(
                match data["tor"].as_bool() {
                    Some(true) => "Tor",
                    Some(false) => "IP",
                    None => "",
                }
                .into(),
            );
            if data["stem"].is_u64() && data["fluff"].is_u64() {
                tools.set_phase(
                    format!(
                        "Dandelion++  ·  {}  ·  Stem {}  ·  Fluff {}",
                        tr("local stages", "локальные этапы"),
                        nano(&data["stem"]),
                        nano(&data["fluff"])
                    )
                    .into(),
                );
            } else {
                tools.set_phase("".into());
            }
            let rejected = nano(&data["onion_rejected"]);
            let mut summary = format!(
                ".onion  {}/{}",
                nano(&data["onion_live"]),
                nano(&data["onions"])
            );
            if rejected > 0 {
                summary.push_str(&format!("  ·  ⚠ {rejected}"));
            }
            tools.set_summary(summary.into());
            let rows = data["rows"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            app.set_peer_rows(model(sorted(rows, app.get_peer_sort_key())));
            let requested = nano(&data["requested"]);
            let pending = nano(&data["pending"]);
            let done = nano(&data["done"]);
            let status = if pending > 0 {
                format!(
                    "{} {pending}",
                    tr("Looking for replacements ·", "Ищем замену ·")
                )
            } else if requested > 0 {
                format!(
                    "{} {done}/{requested}",
                    tr("Peers replaced ·", "Заменено узлов ·")
                )
            } else if replace {
                tr(
                    "No persistently slow peers.",
                    "Устойчиво медленных узлов нет.",
                )
                .to_owned()
            } else {
                String::new()
            };
            app.set_peer_status(status.into());
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_order_respects_direction_masking_and_unmeasured_values() {
        let rows = [
            json!({"address":"#10", "down":1024, "delay":85}),
            json!({"address":"#2", "down":512, "delay":112, "state":"delay"}),
            json!({"address":"#3", "delay":null}),
        ];
        for (key, expected) in [(0, "#2"), (6, "#10"), (1, "#10"), (3, "#2"), (9, "#10")] {
            let view = sorted(&rows, key);
            assert_eq!(view[0].address.as_str(), expected);
            assert_eq!(view[0].total_down.as_str(), "1.5");
            assert!(view[0].can_replace);
            if key % 6 == 3 {
                assert_eq!(view[2].delay.as_str(), "—");
            }
        }
        assert!(!sorted(&rows[..1], 0)[0].can_replace);
    }
}

// Closed status vocabulary. Do not expose peer addresses or link text
// supplied by a worker. Neither API silence nor a lone peer is a conflict.
fn survey_text(s: &Value, ru: bool) -> String {
    let say = |en, russian| if ru { russian } else { en };
    let phase = match s["phase"].as_str() {
        Some("waiting") => say("Waiting for local verification", "Ждём локальной проверки"),
        Some("idle") => say("Waiting for more peers", "Ищем дополнительных пиров"),
        Some("checking") => say("Checking headers", "Сверяем заголовки"),
        Some("ahead") => say("Peer reports a newer tip", "Пир сообщил о продвижении цепи"),
        Some("conflict") => say("Headers differ", "Заголовки расходятся"),
        Some("insufficient") => say("Too few networks", "Мало разных сетей"),
        Some("matched") => say("Headers match", "Заголовки совпали"),
        Some("expired") => say("Result expired", "Данные устарели"),
        _ => return String::new(),
    };
    let mut result = format!("P2P · {phase}");
    if let Some(h) = s["checked"].as_u64() {
        result.push_str(&format!(" · #{h}"));
    }
    if let (Some(peers), Some(groups)) = (s["peers"].as_u64(), s["groups"].as_u64()) {
        if groups <= peers && peers > 0 && peers <= 128 {
            result.push_str(&if ru {
                format!(" · пиров {peers}, сетей {groups}")
            } else {
                format!(" · {peers} peers, {groups} networks")
            });
        }
    }
    match s["api_selected"].as_bool() {
        Some(true) if s["api_exact"] == true =>
            result.push_str(say(" · API confirmed this tip", " · API подтвердили вершину")),
        Some(true) => result.push_str(say(" · API confirmed an ancestor", " · API подтвердили предыдущий участок цепи")),
        Some(false) => result.push_str(say(" · API unconfirmed", " · без подтверждения API")),
        None => {}
    }
    let counts = ["both", "peers_only", "policy_only", "neither"]
        .map(|key| s[key].as_u64().filter(|n| *n <= u32::MAX as u64));
    if let [Some(both), Some(peers), Some(policy), Some(neither)] = counts {
        if both + peers + policy + neither > 0 {
            result.push_str(&if ru {
                format!("\nЗа сеанс · оба {both} · только P2P {peers} · только штатная проверка {policy} · ни один {neither}")
            } else {
                format!("\nSession · both {both} · P2P only {peers} · standard check only {policy} · neither {neither}")
            });
        }
    }
    result
}

#[test]
fn peer_survey_text_distinguishes_missing_api_from_disagreement() {
    let mut sample = serde_json::json!({"phase":"matched","checked":87,"peers":4,"groups":3,
        "api_selected":false,"address":"sensitive","both":2,"peers_only":1,"policy_only":0,"neither":1});
    let shown = survey_text(&sample, true);
    assert!(shown.contains("#87") && shown.contains("сетей 3") && shown.contains("без подтверждения API"));
    assert!(shown.contains("только P2P 1"));
    assert!(!shown.contains("sensitive") && !shown.contains("готов"));
    sample["api_selected"] = serde_json::json!(true);
    sample["api_exact"] = serde_json::json!(false);
    assert!(survey_text(&sample, true).contains("предыдущий участок"));
    sample["api_exact"] = serde_json::json!(true);
    assert!(survey_text(&sample, false).contains("this tip"));
    sample["phase"] = serde_json::json!("conflict");
    assert!(survey_text(&sample, false).contains("differ"));
    sample["phase"] = serde_json::json!("sensitive");
    assert!(survey_text(&sample, true).is_empty());
    assert!(survey_text(&Value::Null, false).is_empty());
}
