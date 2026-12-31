use crate::checked::{Checked, TestResult};
use super::*;
use slint::Model;

const HEIGHT: u64 = 4_122_001;
const CONFIRMED_TIME: u64 = 1_800_000_000;
const CONFIRMATIONS: u64 = 19;
const BALANCE: u64 = 1_000_000_000;
const POSITIVE_REPORT: &str = "the tip is confirmed by public nodes";
const NEGATIVE_REPORT: &str = "the time is not confirmed: too few public nodes answered";

#[derive(Clone, Copy, Debug)]
enum Wallet {
    Confirmed,
    QuorumLost,
    TimeLost,
    BothLost,
    NoReply,
}

fn refresh(app: &App, history: &str, host_report: &str, wallet: Wallet) {
    let report = format!("headers verified to {HEIGHT} from {history}; blocks applied to the tip, {HEIGHT}; {host_report}");
    let mut wallet_reads = 0u32;
    let mut split_method = None;
    let view = gather_from(None, Some(false), false, |method, _| {
        Ok(match method {
            "host.status" => {
                json!({"network":"main","chain":{"configured":true,"phase":"ready","problem":report}})
            }
            "paycore.wallet.chain_status" => {
                wallet_reads = wallet_reads.saturating_add(1);
                let (selected, timestamp) = match wallet {
                    Wallet::Confirmed => (true, Some(CONFIRMED_TIME)),
                    Wallet::QuorumLost => (false, Some(CONFIRMED_TIME)),
                    // An incomplete reply still naming a tip must fail closed.
                    Wallet::TimeLost => (true, None),
                    Wallet::BothLost => (false, None),
                    Wallet::NoReply => return Err(CallError::Timeout),
                };
                json!({
                    "state": if selected {"at_tip"} else {"behind"},
                    "tip_height":HEIGHT, "selected_height":selected.then_some(HEIGHT),
                    "confirmed_time":timestamp, "k_conf":CONFIRMATIONS,
                    "balance":{"spendable":BALANCE.to_string(),"reserved":"0","immature":"0","incomplete":false}
                })
            }
            "paycore.chain.status" | "paycore.balance" => {
                split_method = Some(method.to_owned());
                return Err(CallError::Gone);
            }
            "paycore.search.status" => json!({"state":"done"}),
            _ => Value::Null,
        })
    });
    assert_eq!(
        wallet_reads, 1,
        "each refresh must read one wallet snapshot"
    );
    assert_eq!(split_method, None, "wallet refresh must use a single call");
    apply(app, view);
}

fn assert_window(app: &App, wallet: Wallet) -> TestResult {
    let verified = matches!(wallet, Wallet::Confirmed);
    let clock_confirmed = matches!(wallet, Wallet::Confirmed | Wallet::QuorumLost);
    let no_reply = matches!(wallet, Wallet::NoReply);
    let stage = |label: &str| {
        app.get_sync_stages()
            .iter()
            .find(|s| s.label == label)
            .checked()
    };
    let detail = |label: &str| {
        app.get_sync_rows()
            .iter()
            .find(|r| r.label == label)
            .checked()
    };

    assert_eq!(app.get_verified_good(), verified, "{wallet:?}: banner");
    assert_eq!(app.get_sync_readiness() == tr("Ready to use", "Готово к работе"), verified);
    if !verified {
        assert!(app.get_sync_readiness().starts_with(app.get_verified_chip().as_str()));
    }
    assert_eq!(
        app.get_verified().contains(&fill(tr("Block {} verified", "Блок {} проверен"), &[&HEIGHT.to_string()])),
        verified,
        "the readiness message must disappear as soon as verification is lost"
    );
    assert_eq!(
        app.get_verified_chip() == tr("VERIFIED", "ПРОВЕРЕНО"),
        verified
    );
    if no_reply {
        assert_eq!(app.get_balance().as_str(), amount(BALANCE), "the money last known stays");
    } else {
        assert_eq!(app.get_balance().as_str(), amount(BALANCE));
        assert!(detail(tr("Confirmation", "Подтверждение"))?
            .value
            .contains("19"));
    }
    let blocks = stage(tr("Blocks", "Блоки"))?;
    // The groups of digits are joined by spaces that do not break
    assert!(blocks.value.contains("4\u{a0}122\u{a0}001"), "{}", blocks.value);
    assert_eq!(
        blocks.tone, 1,
        "local block progress survives a lost quorum"
    );
    let tip = stage(tr("Tip", "Вершина"))?;
    assert_eq!(tip.tone == 1, verified, "{wallet:?}: tip: {}", tip.value);
    assert_eq!(
        tip.value == tr("verified against the network", "сверена с сетью"),
        verified,
        "{wallet:?}: tip text must follow the wallet snapshot, even with a stale host report"
    );
    let chosen = detail(tr("Chosen tip", "Выбранная вершина"))?;
    assert_eq!(
        chosen.tone == 1,
        verified,
        "{wallet:?}: chosen tip: {}",
        chosen.value
    );
    if verified {
        assert!(chosen.value.contains("4\u{a0}122\u{a0}001"), "{}", chosen.value);
    }
    let wallet_detail = detail(tr("Wallet", "Кошелёк"))?;
    assert_eq!(
        wallet_detail.tone == 1,
        verified,
        "{wallet:?}: wallet: {}",
        wallet_detail.value
    );
    let time = detail(tr("Time", "Время"))?;
    assert_eq!(
        time.tone == 1,
        clock_confirmed,
        "{wallet:?}: time: {}",
        time.value
    );
    if clock_confirmed {
        assert!(time.value.contains("08:00 UTC"));
    }
    let words = app.get_sync_words();
    if verified {
        assert!(!words.iter().any(|line| line.as_str() == NEGATIVE_REPORT));
    } else {
        assert!(!words.iter().any(|line| line.as_str() == POSITIVE_REPORT));
    }
    println!(
        "{wallet:?}: {} | {} | {} | {}",
        app.get_verified_chip(),
        blocks.value,
        tip.value,
        time.value
    );
    Ok(())
}

#[test]
fn fresh_and_returning_profiles_show_local_blocks_separately_from_quorum_and_time(
) -> Result<(), Box<dyn std::error::Error>> {
    const CHILD: &str = "GRINSIGHT_UI_FRESHNESS_TEST_LOCALE";
    // Language and the Slint platform belong to the process. Isolate both
    // locales from other window tests running in the same suite.
    let Ok(locale) = std::env::var(CHILD) else {
        let test = "live::freshness_tests::fresh_and_returning_profiles_show_local_blocks_separately_from_quorum_and_time";
        for locale in ["en", "ru"] {
            let run = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", test, "--nocapture"])
                .env(CHILD, locale)
                .output()?;
            let log = String::from_utf8_lossy(&run.stdout);
            assert!(
                run.status.success() && log.contains("1 passed"),
                "{log}\n{}",
                String::from_utf8_lossy(&run.stderr)
            );
            print!("{log}");
        }
        return Ok(());
    };
    assert!(locale == "ru" || locale == "en");
    crate::keys_tests::window()?;
    let release = "a release starting point (4115520)";
    let returning = "a locally saved point: headers checked from network genesis (4122000)";
    for history in [release, returning] {
        let app = App::new()?;
        crate::set_language(&app, &locale);
        println!("{locale}, {history}");
        if history == returning {
            refresh(&app, history, POSITIVE_REPORT, Wallet::Confirmed);
            assert_window(&app, Wallet::Confirmed)?;
        }
        for lost in [
            Wallet::QuorumLost,
            Wallet::TimeLost,
            Wallet::BothLost,
            Wallet::NoReply,
        ] {
            // one missed answer right after a check keeps the screen; here the check is long ago
            if matches!(lost, Wallet::NoReply) { with(|f| f.checked_at = None); }
            refresh(&app, history, POSITIVE_REPORT, lost);
            assert_window(&app, lost)?;
            if history == returning {
                assert!(!app.global::<crate::ui::Gauge>().get_timing(),
                    "a temporary loss of readiness must not restart the initial progress panel");
            }
            refresh(&app, history, NEGATIVE_REPORT, Wallet::Confirmed);
            assert_window(&app, Wallet::Confirmed)?;
        }
        refresh(&app, history, "public nodes did not confirm the tip (1 answered, 3 needed, 1 named it)", Wallet::QuorumLost);
        let tip = app.get_sync_stages().iter().find(|s| s.label == tr("Tip", "Вершина")).checked()?;
        assert!(tip.value.starts_with(tr("public nodes did not confirm the tip", "публичные узлы не подтвердили вершину")));
        assert!(tip.value.contains('3'));
        // The wallet's last positive snapshot may outlive the chain process.
        // Test a short transition as well as a complete loss of host status.
        for phase in ["starting", "down", ""] {
            refresh_balance_fixture(&app, true);
            assert!(app.get_verified_good());
            let view = gather_from(None, Some(false), false, |method, _| {
                Ok(match method {
                    "host.status" if phase.is_empty() => return Err(CallError::Timeout),
                    "host.status" => json!({"chain":{"configured":true,"phase":phase}}),
                    "paycore.wallet.chain_status" => json!({
                        "state":"at_tip","tip_height":10,"selected_height":10,
                        "confirmed_time":CONFIRMED_TIME,
                        "balance":{"spendable":"0","reserved":"0","immature":"0","incomplete":false}
                    }),
                    _ => Value::Null,
                })
            });
            apply(&app, view);
            assert!(!app.get_verified_good(), "phase={phase}");
            assert_ne!(app.get_sync_readiness(), tr("Ready to use", "Готово к работе"));
            assert_eq!(app.get_balance().as_str(), amount(123_000_000_000), "a zero nobody checked does not take the money away");
        }
        // Selection alone cannot mark the wallet ready when the balance reply is missing.
        refresh_balance_fixture(&app, false);
        assert_eq!(app.get_balance().as_str(), amount(123_000_000_000));
        assert!(!app.get_verified_good());
        assert_ne!(app.get_verified_chip(), tr("VERIFIED", "ПРОВЕРЕНО"));
    }
    Ok(())
}
