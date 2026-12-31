//! Display only. A relay report never changes a row, payment phase or balance.
use super::*;
use crate::ui::Settings;

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_refresh_observation(move || {
        let Some(app) = weak.upgrade() else { return };
        let kernel = app.get_observation_kernel().to_string();
        if kernel.len() != 66 || !kernel.bytes().all(|b| b.is_ascii_hexdigit()) {
            return;
        }
        let turn = app.get_observation_turn();
        let Some(host) = with(|f| {
            if f.observation_pending {
                return None;
            }
            let host = f.client.clone()?;
            f.observation_pending = true;
            Some(host)
        }) else {
            return;
        };
        let params = json!({"request":{"action":"tx_observation","kernel":kernel}});
        // spawn also checks the unlocked session. The turn distinguishes a
        // reopened card for the same payment from the previous one.
        spawn(
            &app,
            move || host.call("paycore.chain.checkpoint_control", params, QUICK),
            move |app, out| {
                with(|f| f.observation_pending = false);
                if app.get_observation_turn() == turn
                    && app.get_observation_kernel().as_str() == kernel
                {
                    show(app, &out.unwrap_or(Value::Null));
                }
            },
        );
    });
}

pub(super) fn show(app: &App, data: &Value) {
    let (message, hint) =
        words(data, app.global::<Settings>().get_language() == "ru").unwrap_or_default();
    app.set_observation_message(message.into());
    app.set_observation_hint(hint.into());
}

fn words(data: &Value, ru: bool) -> Option<(String, String)> {
    // the other languages of the window take the words from their catalogues (audit 26 A2)
    let tr = |en: &'static str, russian: &'static str| {
        if ru {
            russian.to_string()
        } else {
            crate::tr(en, russian).to_string()
        }
    };
    let phase = data.get("phase")?.as_str()?;
    let count = data.get("count")?.as_u64().filter(|&n| n <= 16)?;
    let saturated = data.get("saturated")?.as_bool()?;
    if saturated && count != 16 {
        return None;
    }
    let mut message = match phase {
        "reorg" => {
            return Some((
                tr(
                    "Block left the selected chain. Checking again",
                    "Блок больше не в выбранной цепи. Проверяем снова",
                ),
                String::new(),
            ))
        }
        // Wait for the wallet's own verified history to supply the height.
        "block" => {
            return Some((
                tr("Checking the block", "Проверяем блок"),
                String::new(),
            ))
        }
        "unavailable" => {
            return Some((
                String::new(),
                tr("No new observations.", "Новых наблюдений нет."),
            ))
        }
        "ended" => tr(
            "Observation ended. Waiting for a block",
            "Наблюдение завершено. Ждём включения в блок",
        ),
        "observing" if count == 0 => tr(
            "Sent to the network. Waiting for a block",
            "Передано в сеть. Ждём включения в блок",
        ),
        "observing" => String::new(),
        _ => return None,
    };
    if count == 0 {
        return Some((
            message,
            tr(
                "A lack of observations does not mean the payment was rejected.",
                "Отсутствие наблюдений не означает отказ.",
            ),
        ));
    }
    let plus = if saturated { "+" } else { "" };
    let peers = match (ru, count) {
        (true, 1) => "Транзакцию прислал 1 пир".to_string(),
        (true, 2..=4) => format!("Транзакцию прислали {count} пира"),
        (true, _) => format!("Транзакцию прислали {count}{plus} пиров"),
        (false, 1) => tr("Transaction received from 1 peer", "Транзакцию прислал 1 пир"),
        (false, _) => crate::fill(&tr("Transaction received from {} peers", "Транзакцию прислали {} пиров"), &[&format!("{count}{plus}")]),
    };
    if !message.is_empty() {
        message.push('\n');
    }
    message.push_str(&peers);
    let mut hint = String::new();
    if let (Some(first), Some(last)) = (
        data.get("first_minute").and_then(Value::as_u64),
        data.get("last_minute").and_then(Value::as_u64),
    ) {
        let time = |n: u64| format!("{:02}:{:02}", n / 60 % 24, n % 60);
        hint = format!(
            "{} {} · {} {} UTC\n",
            tr("First", "Впервые"),
            time(first),
            tr("Last new peer", "Последний новый пир"),
            time(last)
        );
    }
    hint.push_str(&tr(
        "The wallet received a copy of the transaction from these peers. This does not confirm the payment. A lack of observations does not mean the payment was rejected.",
        "Кошелёк получил копию транзакции от этих пиров. Это не подтверждение платежа. Отсутствие наблюдений не означает отказ.",
    ));
    Some((message, hint))
}

pub(super) fn block_progress(
    row: &SendRow,
    tip: Option<u64>,
    target: u64,
    catching_up: bool,
    ru: bool,
) -> String {
    if (catching_up && !row.settled) || row.state != "confirmed" {
        return String::new();
    }
    let Some(height) = row.exact_kernel_height() else {
        return String::new();
    };
    let Some(have) = confirmations(Some(height), tip) else {
        return String::new();
    };
    let number = |n| {
        let spaced = crate::sync::spaced(n);
        if ru {
            spaced
        } else {
            spaced.replace(' ', ",")
        }
    };
    let progress = if target > 1 && have <= target {
        if ru {
            format!("{} из {} подтверждений", number(have), number(target))
        } else {
            crate::fill(crate::tr("{} of {} confirmations", "{} из {} подтверждений"), &[&number(have), &number(target)])
        }
    } else if ru {
        let noun = match (have % 100, have % 10) {
            (11..=14, _) => "подтверждений",
            (_, 1) => "подтверждение",
            (_, 2..=4) => "подтверждения",
            _ => "подтверждений",
        };
        format!("{} {noun}", number(have))
    } else {
        crate::fill(
            if have == 1 {
                crate::tr("{} confirmation", "{} подтверждение")
            } else {
                crate::tr("{} confirmations", "{} подтверждений")
            },
            &[&number(have)],
        )
    };
    format!(
        "{} {} · {progress}",
        if ru { "В блоке" } else { crate::tr("In block", "В блоке") },
        number(height)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tx_observation_words_and_utc_minutes() {
        let card = |phase: &str, n: u32, ru: bool| {
            words(
                &json!({
                    "phase":phase, "count":n, "saturated":n == 16,
                    "first_minute":1439, "last_minute":1441
                }),
                ru,
            )
            .unwrap_or_default()
        };
        assert_eq!(
            card("observing", 0, true).0,
            "Передано в сеть. Ждём включения в блок"
        );
        assert_eq!(
            card("observing", 0, false).0,
            "Sent to the network. Waiting for a block"
        );
        for (n, ru, en) in [
            (
                1,
                "Транзакцию прислал 1 пир",
                "Transaction received from 1 peer",
            ),
            (
                3,
                "Транзакцию прислали 3 пира",
                "Transaction received from 3 peers",
            ),
            (
                5,
                "Транзакцию прислали 5 пиров",
                "Transaction received from 5 peers",
            ),
            (
                16,
                "Транзакцию прислали 16+ пиров",
                "Transaction received from 16+ peers",
            ),
        ] {
            assert_eq!(card("observing", n, true).0, ru);
            assert_eq!(card("observing", n, false).0, en);
        }
        assert!(card("observing", 3, true)
            .1
            .contains("Это не подтверждение платежа"));
        assert!(card("observing", 3, false)
            .1
            .contains("First 23:59 · Last new peer 00:01 UTC"));
        assert_eq!(
            card("ended", 0, true).0,
            "Наблюдение завершено. Ждём включения в блок"
        );
        assert!(card("ended", 3, false)
            .0
            .ends_with("Transaction received from 3 peers"));
        assert_eq!(
            card("reorg", 3, true).0,
            "Блок больше не в выбранной цепи. Проверяем снова"
        );
        assert_eq!(
            card("reorg", 3, false).0,
            "Block left the selected chain. Checking again"
        );
        assert_eq!(card("unavailable", 0, true).1, "Новых наблюдений нет.");
        assert!(words(&Value::Null, true).is_none());
        assert!(card("observing", 17, false).0.is_empty());
    }

    #[test]
    fn tx_observation_only_exact_wallet_evidence_supplies_confirmations() {
        let mut row = SendRow {
            state: "confirmed".into(),
            kernel_height: Some(4_150_123),
            ..Default::default()
        };
        let shown = |tip, ru| block_progress(&row, Some(tip), 10, false, ru);
        assert_eq!(
            shown(4_150_123, true),
            "В блоке 4 150 123 · 1 из 10 подтверждений"
        );
        assert_eq!(
            shown(4_150_123, false),
            "In block 4,150,123 · 1 of 10 confirmations"
        );
        assert!(shown(4_150_122, false).is_empty());
        assert!(shown(4_150_133, true).ends_with("11 подтверждений"));
        assert!(shown(4_150_143, true).ends_with("21 подтверждение"));
        assert!(shown(4_150_144, true).ends_with("22 подтверждения"));
        assert!(block_progress(&row, Some(4_150_123), 1, false, false).ends_with("1 confirmation"));
        assert!(block_progress(&row, Some(4_150_123), 10, true, true).is_empty());
        row.kernel_height_bound = true;
        assert!(block_progress(&row, Some(4_150_123), 10, false, true).is_empty());
    }
}
