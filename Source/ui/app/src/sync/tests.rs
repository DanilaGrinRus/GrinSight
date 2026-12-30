use super::*;

#[test]
fn peer_work_distinguishes_current_download_from_the_last_recovery() {
    let report = serde_json::json!({"work":"blocks","eligible":3,"recovery":"pibd","reason":"stalled"});
    assert_eq!(peer_work(&report, true), ("Получаем блоки · 3 подходящих источника".into(),
        "Ответ задержался. Сегмент PIBD получен от другого узла.".into()));
    assert_eq!(peer_work(&report, false), ("Downloading blocks · 3 eligible sources".into(),
        "Response delayed. PIBD segment received from another peer.".into()));
    let report = serde_json::json!({"work":"m5","eligible":1,"recovery":"headers","reason":"timeout"});
    assert_eq!(peer_work(&report, false).0, "Downloading transaction kernels · 1 eligible source");
    assert_eq!(peer_work(&report, true).1, "Пир не ответил вовремя. Заголовки получены от другого узла.");
    let report = serde_json::json!({"work":"idle","eligible":0,"recovery":"m5","reason":"invalid"});
    assert_eq!(peer_work(&report, true), ("Нет активных загрузок".into(),
        "Ответ не прошёл проверку. Ядра транзакций получены от другого узла.".into()));
    for missing in [serde_json::json!({}), serde_json::json!({"work":"unknown.example","recovery":"unknown.example"})] {
        assert_eq!(peer_work(&missing, false), (String::new(), String::new()));
    }
    let report = serde_json::json!({"work":"pibd","eligible":12,"recovery":"blocks","reason":"private.example"});
    assert_eq!(peer_work(&report, true).0, "Получаем сегменты PIBD · 12 подходящих источников");
    assert_eq!(peer_work(&report, false).1, "Block received from another peer.");
}

fn part(phase: &str) -> Part {
    Part { configured: true, phase: phase.into(), starts: 1, ..Part::default() }
}

#[test]
fn non_tor_payment_permission_requires_an_answered_configured_host_and_one_route() {
    let mut facts = Facts {
        answered: true, direct_chat: true, payments_without_tor: true, tor_off: true,
        transport: Part { configured: true, ..Default::default() }, ..Default::default()
    };
    assert_eq!(non_tor_payment_route(&facts), "direct");
    facts.socks_chat = true;
    assert_eq!(non_tor_payment_route(&facts), "");
    facts.direct_chat = false;
    assert_eq!(non_tor_payment_route(&facts), "socks5");
    for disabled in [
        Facts { answered: false, ..facts.clone() },
        Facts { nostr_off: true, ..facts.clone() },
        Facts { payments_without_tor: false, ..facts.clone() },
        Facts { transport: Part::default(), ..facts },
    ] {
        assert_eq!(non_tor_payment_route(&disabled), "");
    }
}

fn at_tip() -> Facts {
    Facts {
        answered: true,
        chain: part("ready"),
        transport: part("ready"),
        state: Some("at_tip".into()),
        wallet_height: Some(4_120_281),
        selected_height: Some(4_120_281),
        status_answered: true,
        confirmed_time: Some(1_795_490_000),
        k_conf: Some(10),
        search: Some(Search { state: "done".into(), next: None, pieces: 310, found: 3, gone: 1, ..Default::default() }),
        ..Facts::default()
    }
}

#[test]
fn verified_sync_requires_matching_current_wallet_and_host_reports() {
    let mut facts = at_tip();
    assert!(facts.verified_sync());
    facts.wallet_height = Some(4_120_280);
    assert!(!facts.verified_sync());
    facts.wallet_height = facts.selected_height;
    facts.status_answered = false;
    assert!(!facts.verified_sync());
    facts.status_answered = true;
    facts.answered = false;
    assert!(!facts.verified_sync());
    facts.answered = true;
    facts.confirmed_time = None;
    assert!(!facts.verified_sync());
}

#[test]
fn mandatory_pair_blocks_the_badge_until_kernels_catch_up() {
    let mut facts = at_tip();
    let mut status = serde_json::json!({"gpu_point":{"state":"current","proof_height":4100000,
        "selected_height":4120281,"m5":{"phase":"waiting","required":true,
        "height":4100000,"verified_height":4120280,"kernels":6150000}}});
    facts.checkpoint = crate::live::checkpoint::Summary::read(&status);
    assert!(!facts.verified_sync());
    status["gpu_point"]["m5"]["phase"] = serde_json::json!("ready");
    status["gpu_point"]["m5"]["verified_height"] = serde_json::json!(4120281);
    facts.checkpoint = crate::live::checkpoint::Summary::read(&status);
    // Header and kernel heights alone do not establish the global sum.
    assert!(!facts.verified_sync());
    let m5 = &mut status["gpu_point"]["m5"];
    m5["sum_height"] = serde_json::json!(4120281);
    m5["carried_excess_height"] = serde_json::json!(4120281);
    m5["sum_status"] = serde_json::json!("verified");
    m5["sum_hash"] = serde_json::json!("ab".repeat(32));
    m5["selected_hash"] = serde_json::json!("cd".repeat(32));
    facts.checkpoint = crate::live::checkpoint::Summary::read(&status);
    assert!(!facts.verified_sync());
    status["gpu_point"]["m5"]["selected_hash"] = serde_json::json!("ab".repeat(32));
    facts.checkpoint = crate::live::checkpoint::Summary::read(&status);
    assert!(facts.verified_sync());
    facts.confirmed_time = None;
    assert!(!facts.verified_sync());
}

#[test]
fn configured_nostr_does_not_prove_delivery() {
    let mut facts = at_tip();
    facts.direct_chat = true;
    facts.transport.phase = "starting".into();
    assert_eq!(facts.configured_nostr_route(), "direct");
    assert_ne!(nostr_lamp(&facts).0, 1);
    facts.socks_chat = true;
    assert_eq!(facts.configured_nostr_route(), "");
    facts.direct_chat = false;
    assert_eq!(facts.configured_nostr_route(), "socks5");
    facts.answered = false;
    assert_eq!(facts.configured_nostr_route(), "");
}

fn value(rows: &[Row], label: &str) -> Row {
    rows.iter().find(|r| r.label == label).cloned().unwrap_or(Row { label: String::new(), value: format!("no row {label}"), tone: -1 })
}

#[test]
fn genesis_details_keep_estimates_separate_from_verified_state() {
    use serde_json::json;

    let mut facts = Facts { answered: true, chain: part("ready"), ..Facts::default() };
    facts.genesis = GenesisDetails::read(&json!({"genesis_progress":{
        "stage":"checking","verified":1_900,"target":4_000,"eta_minutes":3
    }}));
    let progress = value(&rows(&facts), "Block headers");
    assert_eq!(progress.value, "Verified 1 900 of about 4 000 headers · about 3 min left");
    assert_eq!(progress.tone, 3);
    assert_eq!(value(&stages(&facts), "Block headers"), progress);
    assert_eq!(value(&stages(&facts), "Tip").tone, 0);
    assert_eq!(value(&rows(&facts), "Chosen tip").tone, 0);

    // A lower last advertised height is stale. A bare ETA has no source.
    facts.genesis = GenesisDetails::read(&json!({"genesis_progress":{
        "stage":"checking","verified":4_200,"target":4_000,"eta_minutes":3
    }}));
    assert_eq!(value(&rows(&facts), "Block headers").value, "Verified 4 200 headers");
}

#[test]
fn genesis_details_show_disk_shortfall_and_progress_without_a_paused_eta() {
    use serde_json::json;

    let mut facts = Facts { answered: true, chain: part("ready"), ..Facts::default() };
    let state = |stage| json!({"genesis_progress":{
        "stage":stage,"verified":300,"target":2_000,"eta_minutes":7
    }, "bootstrap_space":{"required":820_000_000_u64,"available":110_000_000_u64}});
    facts.genesis = GenesisDetails::read(&state("checking"));
    let disk = value(&rows(&facts), "Paused for disk space");
    assert_eq!(disk.value, "Need about 0.82 GB, 0.11 GB free");
    assert_eq!(disk.tone, 2);
    assert_eq!(value(&stages(&facts), "Paused for disk space"), disk);
    // the pause needs the owner: it is a trouble too, with the same numbers
    assert_eq!(troubles(&facts), vec![Trouble { kind: Kind::DiskSpace, detail: disk.value.clone() }]);
    assert_eq!(value(&rows(&facts), "Block headers").value, "Verified 300 of about 2 000 headers");

    facts.genesis = GenesisDetails::read(&state("migrating"));
    assert_eq!(value(&rows(&facts), "Converting saved history").value, "300 of about 2 000 headers");
    assert_eq!(value(&stages(&facts), "Block headers").tone, 0);

    facts.genesis = GenesisDetails::read(&json!({"bootstrap_space":{
        "required":829_999_999_u64,"available":829_999_998_u64
    }}));
    assert_eq!(value(&rows(&facts), "Paused for disk space").value, "Need about 0.83 GB, 0.82 GB free");
}

#[test]
fn checkpoint_origin_and_archived_damage_are_visible_without_promoting_trust() {
    let mut facts = at_tip();
    for (phrase, expected, tone) in [
        ("starting point you gave this program", "Legacy user checkpoint.", 0),
        ("release starting point after damaged GSHP1 import was archived", "Damaged imported checkpoint archived.", 2),
    ] {
        facts.chain.problem = format!("headers verified to 100 from a {phrase} (60)");
        let entry = value(&rows(&facts), "Starting point");
        assert!(entry.value.starts_with(expected), "{}", entry.value);
        assert_eq!(entry.tone, tone);
    }
}

/// O67: the distance from the starting point is read from the chain
/// process's own words, and what is said about a new point goes by it.
#[cfg(not(target_os = "android"))]
#[test]
fn an_occupied_storage_root_has_an_explicit_details_row() {
    let detail = layout_notice_row(Notice::Occupied);
    assert_eq!(detail.label, "Wallet storage");
    assert_eq!(detail.tone, 2);
    assert!(detail.value.contains("Using the previous folder."));
}

#[test]
fn maturity_details_say_how_long_to_wait_and_show_a_wallet_error() {
    let details = MaturityDetails::read(&serde_json::json!({
        "coinbase_archive_wait":{"earliest_required":3200,"remaining":19,"release":3000},
        "coinbase_maturity_failure":3301
    }));
    let rows = details.rows().collect::<Vec<_>>();
    assert!(rows.iter().any(|row| row.tone == 3 && row.value.contains("3 200") && row.value.contains("Wait 19 blocks")));
    assert!(rows.iter().any(|row| row.tone == 2 && row.value.contains("3 301") && row.value.contains("Block synchronization stopped.")));

    let details = MaturityDetails::read(&serde_json::json!({
        "coinbase_archive_wait":{"earliest_required":3200,"remaining":19},
    }));
    assert!(details.rows().any(|row| row.tone == 3 && row.value.contains("Wait 19 blocks") && !row.value.contains("Settings")));
}

/// The line about the history before the starting point.
#[test]
fn the_history_before_the_point_has_a_line_only_when_the_chain_speaks_of_it() -> crate::checked::TestResult {
    use crate::checked::Checked;
    let says = |text: &str| Facts { answered: true, chain: Part { configured: true, phase: "ready".into(), problem: text.into(), ..Part::default() }, ..Facts::default() };
    let plain = "headers verified to 4121046 from a release starting point (4115520); blocks applied to the tip, 4121046; the tip is confirmed by public nodes";
    assert_eq!(history_row(&says(plain)), None, "a build without the proof has no such line");
    let with = |words: &str| says(&format!("{plain}; history: {words}"));
    let line = |words: &str| history_row(&with(words)).map(|r| (r.value, r.tone));
    assert_eq!(line("sequentially verified from network genesis").map(|r| r.1), Some(1));
    assert_eq!(line("sequentially verified"), None);
    assert_eq!(line("sampled"), Some(("Release starting point. History up to it was checked by sampling its work.".to_string(), 1)));
    assert_eq!(line("locally saved after sequential verification from genesis"), Some(("Started from this wallet’s compact point after its own header check from genesis.".to_string(), 1)));
    assert_eq!(line("locally saved"), None);
    let short = says("headers verified to 90 from a locally saved point: headers checked from network genesis (88)");
    assert_eq!(history_row(&short).map(|r| (r.value,r.tone)), line("locally saved after sequential verification from genesis"));
    let imported = "headers verified to 4122005 from an imported starting point: GSHP1 sample verified for this checkpoint (4122000)";
    for suffix in ["", "; history: sampled", "; history: sam"] {
        let entry = history_row(&says(&format!("{imported}{suffix}"))).checked()?;
        assert_eq!(entry.tone, 1);
        assert!(entry.value.starts_with("Imported checkpoint at block ") && entry.value.contains("GSHP1"));
    }
    assert_eq!(line("sampled to the program's point"), Some(("checked by sampling its work up to the program's point; from there checked by the wallet that made your point".to_string(), 1)));
    assert_eq!(line("not proved for this point"), Some(("not checked: the proof in the program is for another starting point".to_string(), 0)));
    assert_eq!(line("the proof did not pass"), Some(("not checked: the proof in the program did not pass".to_string(), 2)));
    // cut short at the length limit, or anything else: no line, never "checked"
    for odd in ["sampl", "sampled to the prog", "the proof did", "", "sampled and more"] {
        assert_eq!(line(odd), None, "{odd}");
    }
    // the words are never a trouble, whole or cut, and the tip before them is read
    let f = with("sampled");
    assert!(chain_rest(&f).is_empty(), "{:?}", chain_rest(&f));
    assert!(chain_rest(&says(&format!("{plain}; hist"))).is_empty());
    assert!(chain_rest(&with("sampled to the prog")).is_empty());
    assert_eq!(said(&f.chain.problem).confirmed, Some(false));
    assert_eq!(rows(&f).len(), rows(&says(plain)).len().saturating_add(1));
    assert_eq!(point_gap(&f), point_gap(&says(plain)));
    // a chain process that is not working says nothing that counts
    assert_eq!(history_row(&Facts { chain: Part { phase: "down".into(), ..f.chain.clone() }, ..f }), None);
    Ok(())
}


#[cfg(feature = "layout-audit")]
#[test]
fn sampled_history_wording_uses_the_reported_count_and_bound_in_each_language() -> Result<(), Box<dyn std::error::Error>> {
    use crate::checked::Checked;
    if !crate::package01_tests::in_layout_test_process(
        "sync::tests::sampled_history_wording_uses_the_reported_count_and_bound_in_each_language",
    )? {
        return Ok(());
    }
    let ready = |sample: serde_json::Value| Facts {
        answered: true,
        chain: part("ready"),
        checkpoint: crate::live::checkpoint::Summary::read(&serde_json::json!({"sampled_history": sample})),
        ..Facts::default()
    };
    for invalid in [
        serde_json::Value::Null,
        serde_json::json!({"points": 420}),
        serde_json::json!({"points": 0, "minimum_work_basis_points": 8_095}),
        serde_json::json!({"points": 420, "minimum_work_basis_points": 10_000}),
    ] {
        assert_eq!(history_row(&ready(invalid)), None);
    }
    let sample = ready(serde_json::json!({"points": 420, "minimum_work_basis_points": 8_095}));
    let mut words = std::collections::BTreeSet::new();
    for (locale, bound) in [
        ("en", "80.95"), ("ru", "80,95"), ("de", "80,95"), ("fr", "80,95"), ("tr", "80,95"), ("es", "80,95"),
        ("ja", "80.95"), ("ko", "80.95"), ("zh", "80.95"),
    ] {
        crate::language::set(locale);
        let entry = history_row(&sample).checked()?;
        assert_eq!(entry.tone, 1);
        assert!(entry.value.contains("420") && entry.value.contains(bound), "{locale}: {}", entry.value);
        assert!(words.insert(entry.value), "{locale}: duplicate wording");
    }
    crate::language::set("en");
    let changed = ready(serde_json::json!({"points": 422, "minimum_work_basis_points": 8_103}));
    let updated = history_row(&changed).checked()?;
    assert!(updated.value.contains("422") && updated.value.contains("81.03%"));
    assert_eq!(history_row(&Facts { answered: false, ..changed }), None);
    Ok(())
}

#[test]
fn autonomous_history_details_do_not_grant_freshness_or_read_a_truncated_number() {
    let mut f = at_tip();
    f.selected_height = None;
    f.state = Some("unknown".into());
    f.chain.problem = "headers verified to 25 from a local starting point: headers checked from network genesis (10); work=12345; no block has been applied yet".into();
    let r = rows(&f);
    assert_eq!(value(&r, "Verified header work").value, "12 345");
    assert_eq!(value(&r, "Local checkpoint").value, "10");
    assert_ne!(value(&r, "Chosen tip").tone, 1);
    f.chain.problem = "headers verified to 25; work=123".into();
    assert!(!rows(&f).iter().any(|r| r.label == "Verified header work"));
}

#[test]
fn the_starting_point_is_weighed_by_its_distance() {
    let says = |words: &str| Facts { answered: true, chain: Part { configured: true, phase: "ready".into(), problem: words.into(), ..Part::default() }, ..Facts::default() };
    assert_eq!(point_gap(&says("headers verified to 4121046 from a release starting point (4115520); blocks applied to the tip, 4121046")), Some(5_526));
    assert_eq!(point_gap(&says("a transaction is not sent: Tor: no route; headers verified to 4150000 from your own starting point (4119120)")), Some(30_880));
    assert_eq!(point_gap(&says("headers verified to 10 from a release starting point (50)")), None, "a point above what is checked");
    assert_eq!(point_gap(&says("asking public nodes about the tip")), None);
    let down = Facts { chain: Part { phase: "down".into(), ..says("headers verified to 9 from a release starting point (5)").chain }, ..says("") };
    assert_eq!(point_gap(&down), None);
}

/// O66: a chain process that cannot start because another one holds
/// its files is its own trouble, with its own words, and the restart
/// is offered for it; another reason the chain process is down is not.
#[test]
fn held_chain_files_are_a_trouble_of_their_own() {
    let part = |phase: &str, error: &str| Part { configured: true, phase: phase.into(), error: error.into(), ..Part::default() };
    let held = Facts { answered: true, chain: part("down", "the chain process stopped: another chain process has the header file open"), ..Facts::default() };
    assert_eq!(troubles(&held), vec![Trouble { kind: Kind::ChainHeld, detail: String::new() }]);
    let other = Facts { answered: true, chain: part("down", "no disk space"), ..Facts::default() };
    assert_eq!(troubles(&other), vec![Trouble { kind: Kind::ChainDown, detail: "no disk space".into() }]);
    let mut failing = other.clone();
    failing.chain.failures = 2;
    assert_eq!(troubles(&failing).first().map(|t| t.kind), Some(Kind::ChainDown), "two failures are still a restart");
    failing.chain.failures = 3;
    assert_eq!(troubles(&failing), vec![Trouble { kind: Kind::ChainFailing, detail: "no disk space".into() }]);
    // a process let go for silence is named apart from one that stopped by itself
    let mut silent = Facts { answered: true, chain: part("down", "the chain process did not answer in time"), ..Facts::default() };
    assert_eq!(troubles(&silent), vec![Trouble { kind: Kind::ChainSilent, detail: String::new() }]);
    assert!(!restart_offered(Kind::ChainSilent) && words(Kind::ChainSilent).0 != words(Kind::ChainDown).0);
    silent.chain.failures = 3;
    assert_eq!(troubles(&silent).first().map(|t| t.kind), Some(Kind::ChainFailing), "repeated, it is a process that does not start");
    // the chain process itself stays up and says it as its state: the same trouble
    let up = Facts { answered: true, chain: Part { configured: true, phase: "ready".into(), problem: "another chain process has the header file open".into(), ..Part::default() }, ..Facts::default() };
    assert_eq!(troubles(&up), vec![Trouble { kind: Kind::ChainHeld, detail: String::new() }]);
    // a chain process that is not set up is another trouble, whatever stale words there are
    let unset = Facts { answered: true, chain: Part { problem: "another chain process has the header file open".into(), ..Part::default() }, ..Facts::default() };
    assert_eq!(troubles(&unset), vec![Trouble { kind: Kind::NoChain, detail: String::new() }]);
    assert!(words(Kind::ChainHeld).1.contains("Restart the wallet"));
    assert!(restart_offered(Kind::ChainFailing) && words(Kind::ChainFailing).1.contains("Restart the wallet"));
    let offered: Vec<bool> = [Kind::NoAnswer, Kind::ChainHeld, Kind::ChainDown, Kind::NoChain, Kind::NotSent, Kind::DeliveryDown, Kind::DeliveryProblem, Kind::AddressTor, Kind::TorSend].into_iter().map(restart_offered).collect();
    assert_eq!(offered, [true, true, false, false, false, false, false, false, false]);
}

/// O60: the doubt about Tor is said when an earlier transaction waits
/// for it or a Tor of the wallet is down - and never with Tor switched
/// off, or when nothing speaks against it.
#[test]
fn a_doubt_about_tor_is_said_before_signing() {
    let part = |phase: &str| Part { configured: true, phase: phase.into(), ..Part::default() };
    let well = Facts { answered: true, chain: part("ready"), transport: part("ready"), onion: part("listening"), ..Facts::default() };
    assert_eq!(tor_doubt(&well), None);
    let waiting = Facts { chain: Part { problem: format!("{NOT_SENT}Tor did not start; headers verified to 5"), ..part("ready") }, ..well.clone() };
    assert_eq!(tor_doubt(&waiting), Some("An earlier payment could not be sent through Tor and is still waiting"));
    let down = Facts { transport: part("down"), ..well.clone() };
    // a delivery process that only restarts keeps its old name; from three failures in a row it is named
    let named = |failures| troubles(&Facts { transport: Part { failures, ..part("down") }, ..well.clone() }).iter().map(|t| t.kind).collect::<Vec<_>>();
    assert_eq!((named(2), named(3)), (vec![Kind::DeliveryDown], vec![Kind::DeliveryFailing]));
    assert!(!restart_offered(Kind::DeliveryFailing) && words(Kind::DeliveryFailing).1.contains("Slatepack"));
    // relays that do not answer while others do are a notice, not a hindrance, and only of a working process
    let partly = Facts { transport_notice: "1 of 2 relays: relay.example: the relay did not answer in time".into(), ..well.clone() };
    assert_eq!(troubles(&partly), vec![Trouble { kind: Kind::RelaysPartly, detail: partly.transport_notice.clone() }]);
    assert_eq!(tor_doubt(&partly), None);
    let hindered = Facts { transport: Part { problem: "the relay did not answer in time".into(), ..part("ready") }, ..partly.clone() };
    assert_eq!(troubles(&hindered).iter().map(|t| t.kind).collect::<Vec<_>>(), vec![Kind::DeliveryProblem]);
    assert!(troubles(&Facts { transport: part("down"), ..partly.clone() }).iter().all(|t| t.kind != Kind::RelaysPartly));
    let failed = Facts { onion: part("failed"), ..well.clone() };
    assert_eq!((tor_doubt(&down), tor_doubt(&failed)), (Some("Tor is not working on this device now"), Some("Tor is not working on this device now")));
    // a part that is not set up says nothing of Tor
    let unset = Facts { transport: Part { phase: "down".into(), ..Part::default() }, ..well.clone() };
    assert_eq!(tor_doubt(&unset), None);
    assert_eq!(tor_doubt(&Facts { direct_chat: true, ..down.clone() }), None);
    assert_eq!(tor_doubt(&Facts { socks_chat: true, ..down.clone() }), None);
    for off in [waiting, down, failed] {
        assert_eq!(tor_doubt(&Facts { tor_off: true, ..off }), None);
    }
}

#[test]
fn details_lead_with_elapsed_time_steps_and_one_recovery_row() {
    let mut f = at_tip();
    f.sync_steps = Some(Steps {
        marks: [Some(500), Some(800), Some(950), Some(1_200), Some(1_300), None],
        now_ms: Some(84_000),
    });
    f.sync_phases = Some("The wallet is not ready yet".into());
    let mut search = Search { state: "reading".into(), next: Some(0), ..Search::default() };
    f.search = Some(search.clone());
    let (pending, length) = detail_rows(&f);
    assert_eq!(length, 8);
    let labels = pending.iter().map(|r| r.label.as_str()).collect::<Vec<_>>();
    assert!(labels.starts_with(&[
        "Until verified", "Connected to a Grin node", "Headers verified",
        "Network state collected", "Blocks up to the tip", "Chain tip verified",
        "Wallet at the tip", "Search for old money", "Network check",
    ]));
    assert!(!labels.contains(&"First sync milestones"));
    assert_eq!(value(&pending, "Until verified").value, "going on for 1 min 24 s");
    assert_eq!(value(&pending, "Search for old money").value, "waiting for the chain");
    assert_eq!(value(&stages(&f), "Search for old money").value, "waiting for the chain");

    search.pieces = 310;
    for (cursor, expected) in [(None, "part — of 310 · found 0"), (Some(120), "part 120 of 310 · found 0")] {
        search.next = cursor;
        f.search = Some(search.clone());
        let shown = rows(&f);
        assert_eq!(shown.iter().filter(|r| r.label == "Search for old money").count(), 1);
        assert_eq!(value(&shown, "Search for old money").value, expected);
        assert_eq!(value(&stages(&f), "Search for old money").value, expected);
    }

    let (done, length) = detail_rows(&Facts {
        sync_steps: Some(Steps { marks: [Some(92_000); 6], now_ms: Some(99_000) }),
        sync_phases: Some("Wallet ready in 92.0 s".into()),
        ..at_tip()
    });
    assert_eq!(length, 2);
    let labels = done.iter().map(|r| r.label.as_str()).collect::<Vec<_>>();
    assert!(labels.starts_with(&["First sync milestones", "Search for old money", "Network check"]));
    assert_eq!(labels.iter().filter(|&&name| name == "Search for old money").count(), 1);
    assert!(!labels.contains(&"Until verified"));
    assert_eq!(value(&done, "Search for old money").value, "finished · found 3 · spent 1");
}

#[test]
fn the_path_is_shown_with_its_numbers() {
    let rows = rows(&at_tip());
    assert_eq!(value(&rows, "Network check").value, "working");
    assert_eq!(value(&rows, "Chosen tip").value, "block 4 120 281");
    assert_eq!(value(&rows, "Wallet").value, "at the tip, block 4 120 281");
    assert_eq!(value(&rows, "Search for old money").value, "finished · found 3 · spent 1");
    assert!(value(&rows, "Time").value.starts_with("network time verified, "), "{:?}", value(&rows, "Time"));
    assert_eq!(value(&rows, "Confirmation").value, "after 10 blocks");
    assert_eq!(value(&rows, "Message delivery").value, "working");
    assert!(rows.iter().all(|r| r.tone != 2), "{rows:?}");
}

/// Catching up and searching say how much is left; nothing is rounded away.
#[test]
fn catching_up_says_how_much_is_left() {
    let mut f = at_tip();
    f.state = Some("behind".into());
    f.wallet_height = Some(4_120_000);
    f.search = Some(Search { state: "reading".into(), next: Some(120), pieces: 310, found: 2, gone: 0, ..Default::default() });
    let rows = rows(&f);
    assert_eq!(value(&rows, "Wallet").value, "block 4 120 000 of 4 120 281 · 281 left");
    assert_eq!(value(&rows, "Search for old money").value, "part 120 of 310 · found 2");
    assert_eq!(f.search.as_ref().and_then(Search::fraction), Some(120. / 310.));
    let unknown = Search { state: "reading".into(), pieces: 310, ..Search::default() };
    assert_eq!(unknown.fraction(), None);
    assert_eq!(Search { next: Some(311), ..unknown }.fraction(), None);
}

/// What the wallet did not say is a dash or a plain "not yet", never a number.
#[test]
fn what_is_not_known_is_not_a_number() {
    let f = Facts { answered: true, chain: part("starting"), state: Some("unknown".into()), status_answered: true, ..Facts::default() };
    let rows = rows(&f);
    assert_eq!(value(&rows, "Chosen tip").value, "not chosen yet: headers are being checked");
    assert_eq!(value(&rows, "Wallet").value, "block — · waiting for the chain");
    assert_eq!(value(&rows, "Time").value, "not confirmed yet");
    assert_eq!(value(&rows, "Time").tone, 2);
    assert_eq!(value(&rows, "Search for old money").value, "—");
    assert!(rows.iter().all(|r| r.label != "Confirmation"));
    let silent = super::rows(&Facts::default());
    assert_eq!(silent.len(), 1);
    assert_eq!(value(&silent, "Wallet").tone, 2);
}

/// Each trouble is named from what the wallet process reports.
#[test]
fn troubles_come_from_what_the_processes_report() {
    assert!(troubles(&at_tip()).is_empty());
    assert_eq!(troubles(&Facts::default()), vec![Trouble { kind: Kind::NoAnswer, detail: String::new() }]);
    let mut f = at_tip();
    f.chain.configured = false;
    assert_eq!(troubles(&f).first().map(|t| t.kind), Some(Kind::NoChain));
    let mut f = at_tip();
    f.chain.phase = "down".into();
    f.chain.error = "exit 1".into();
    f.transport.problem = "relay refused".into();
    assert_eq!(
        troubles(&f),
        vec![Trouble { kind: Kind::ChainDown, detail: "exit 1".into() }, Trouble { kind: Kind::DeliveryProblem, detail: "relay refused".into() }]
    );
    // a wallet without delivery set up is not a trouble: payments go by hand
    let mut f = at_tip();
    f.transport = Part::default();
    assert!(troubles(&f).is_empty());
    // what a working chain process says about itself is not a trouble
    let mut f = at_tip();
    f.chain.problem = "headers verified to 10; blocks applied to the tip, 10".into();
    assert!(troubles(&f).is_empty());
    f.auto_receive_error = "could not write the wallet journal".into();
    assert_eq!(troubles(&f), vec![Trouble { kind: Kind::AutoReceiveSetup, detail: f.auto_receive_error }]);
}

/// Audit item 7: above the branch budget the owner sees a warning.
#[test]
fn too_many_key_branches_are_a_trouble() {
    let mut f = at_tip();
    f.transport = Part::default();
    assert!(troubles(&f).is_empty());
    f.branch_budget_exceeded = true;
    assert_eq!(troubles(&f), vec![Trouble { kind: Kind::BranchBudget, detail: String::new() }]);
    let (what, help) = words(Kind::BranchBudget);
    assert!(what.contains("branches") && help.contains("100"));
    // The same words in another wallet
    f.branch_budget_exceeded = false;
    f.keys_used_elsewhere = true;
    assert_eq!(troubles(&f), vec![Trouble { kind: Kind::KeysElsewhere, detail: String::new() }]);
    assert!(words(Kind::KeysElsewhere).1.contains("same words"));
    f.keys_used_elsewhere = false;
    f.coin_returned = true;
    assert_eq!(troubles(&f), vec![Trouble { kind: Kind::CoinReturned, detail: String::new() }]);
}

/// The line of services in the error report holds fixed words and counts:
/// what a process or another wallet wrote cannot get into it.
#[test]
fn the_services_line_of_the_report_takes_no_foreign_words() {
    let mut f = Facts {
        answered: true,
        chain: Part { configured: true, phase: "ready".into(), starts: 2, failures: 1, error: "C:\\Users\\someone\\wallet".into(), problem: "peer 203.0.113.7 said hello".into() },
        transport: Part { configured: true, phase: "wss://relay.example".into(), starts: 5, failures: 3, error: "npub1secret".into(), problem: "relay.example refused".into() },
        onion: Part { configured: true, phase: "listening".into(), problem: "abcdefabcdefabcd.onion".into(), ..Part::default() },
        ..Facts::default()
    };
    f.transport_notice = "1 of 2 relays: relay.example".into();
    let line = services_line(&f);
    assert_eq!(line, "chain ready, starts 2, failures 1; delivery other, starts 5, failures 3; Tor listening");
    f.tor_off = true;
    f.transport.configured = false;
    assert_eq!(services_line(&f), "chain ready, starts 2, failures 1; delivery not set up; Tor off");
    let mut journal = Journal::default();
    journal.note_observed(1, &[], &f);
    assert_eq!(journal.services, services_line(&f));
    // silence of the host keeps the last known line
    journal.note_observed(2, &[], &Facts::default());
    assert_eq!(journal.services, services_line(&f));
}

/// Every trouble has a name and a line of help, in both languages.
#[test]
fn every_trouble_has_help() {
    for kind in [Kind::NoAnswer, Kind::NoChain, Kind::ChainDown, Kind::NotSent, Kind::DeliveryDown, Kind::DeliveryProblem, Kind::AutoReceiveSetup, Kind::BranchBudget, Kind::KeysElsewhere, Kind::CoinReturned] {
        let (what, help) = words(kind);
        assert!(!what.is_empty() && help.len() > 20 && help.ends_with('.'), "{kind:?}");
    }
}

/// A trouble is written down once when it begins, kept when it is gone,
/// and written again if it comes back; the list does not grow without end.
#[test]
fn archive_retries_report_the_attempt_and_the_local_stop() {
    let retry = said("collecting the state at 20: 0 of 4 pieces; restarting archive collection (attempt 2 of 3)");
    assert_eq!(retry.collecting, Some((0, 4)));
    assert_eq!(retry.rest, vec![fill(tr(
        "The archive did not assemble. Collecting it again (attempt {} of {}).",
        "Не удалось собрать состояние архива. Собираем заново (попытка {} из {}).",
    ), &["2", "3"])]);
    let stopped = said("a piece of the state passes the node's own check and this program cannot read it: a fault of this program");
    assert_eq!(stopped.rest, vec![tr(
        "Archive collection stopped because the wallet could not assemble the state.",
        "Не удалось собрать состояние архива. Сбор остановлен из-за ошибки кошелька.",
    ).to_string()]);
}

/// A service that fails again and again is one trouble until it works,
/// also while the next attempt is under way.
#[test]
fn a_failing_service_stays_named_while_it_is_started_again() {
    for chain in [false, true] {
        let facts = |phase: &str, failures, error: &str| {
            let part = Part { configured: true, phase: phase.into(), failures, error: error.into(), ..Part::default() };
            let well = Part { configured: true, phase: "ready".into(), ..Part::default() };
            let (chain_part, transport) = if chain { (part, well) } else { (well, part) };
            Facts { answered: true, chain: chain_part, transport, ..Facts::default() }
        };
        let kind = if chain { Kind::ChainFailing } else { Kind::DeliveryFailing };
        let mut journal = Journal::default();
        let mut note = |at, facts: &Facts| {
            journal.note_observed(at, &troubles(facts), facts);
            (journal.active_count(), journal.headline(), journal.len())
        };
        assert_eq!(note(1, &facts("starting", 2, "")).0, 0, "two failures are still a restart");
        assert_eq!(note(2, &facts("down", 3, "no answer")), (1, Some(kind), 1));
        assert_eq!(note(3, &facts("starting", 3, "")), (1, Some(kind), 1));
        assert_eq!(note(4, &facts("down", 4, "no answer")), (1, Some(kind), 1));
        assert_eq!(note(5, &facts("ready", 4, "")), (0, None, 1));
    }
}

#[test]
fn the_journal_keeps_what_happened() {
    let down = Trouble { kind: Kind::ChainFailing, detail: "exit 1".into() };
    let mut journal = Journal::default();
    journal.note(10, std::slice::from_ref(&down));
    journal.note(20, std::slice::from_ref(&down));
    assert_eq!(journal.len(), 1);
    assert_eq!(journal.active_count(), 1);
    journal.note(30, &[]);
    assert_eq!(journal.newest().map(|e| (e.at, e.open)).collect::<Vec<_>>(), vec![(10, false)]);
    assert_eq!(journal.active_count(), 0);
    journal.note(40, std::slice::from_ref(&down));
    assert_eq!(journal.newest().map(|e| (e.at, e.open)).collect::<Vec<_>>(), vec![(40, true), (10, false)]);
    assert_eq!(journal.active_count(), 1);
    for i in 0..100u64 {
        journal.note(100u64.saturating_add(i.saturating_mul(2)), &[]);
        journal.note(101u64.saturating_add(i.saturating_mul(2)), std::slice::from_ref(&down));
    }
    assert_eq!(journal.len(), KEPT);
    assert_eq!(journal.newest().count(), SHOWN);
    assert_eq!(journal.active_count(), 1);
}

#[test]
fn the_active_count_includes_troubles_beyond_the_history_limit() {
    let mut journal = Journal::default();
    let current: Vec<_> = (0..KEPT.saturating_add(1))
        .map(|number| Trouble { kind: Kind::TorSend, detail: number.to_string() })
        .collect();
    journal.note(10, &current);
    assert_eq!(journal.len(), KEPT);
    assert_eq!(journal.active_count(), current.len());
}

#[test]
fn report_groups_changed_details_and_tracks_real_episodes() {
    let mut journal = Journal::default();
    let notice = |kind, detail: &str| Trouble { kind, detail: detail.into() };
    for at in 1..100 {
        journal.note(at, &[notice(Kind::TorSend, &format!("private-{at}")), notice(Kind::TorSend, "wallet-address")]);
    }
    assert_eq!(journal.report(), vec![&ReportEntry {
        kind: Kind::TorSend, first_at: 1, last_at: 1, episodes: 1, resolved_at: None, instances: 2,
    }]);
    journal.note(100, &[]);
    journal.note(101, &[]);
    assert_eq!(journal.report().first().and_then(|r| r.resolved_at), Some(100));
    journal.note(110, &[notice(Kind::TorSend, "other private text"), notice(Kind::ChainDown, "")]);
    journal.note(120, &[notice(Kind::TorSend, "other private text")]);
    let rows = journal.report();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.first().copied(), Some(&ReportEntry {
        kind: Kind::TorSend, first_at: 1, last_at: 110, episodes: 2, resolved_at: None, instances: 1,
    }));
    assert_eq!(rows.get(1).and_then(|r| r.resolved_at), Some(120));
    assert!(!format!("{rows:?}").contains("private"));
}

/// Every trouble that is still there, told to the owner already or not: those
/// the wallet mends by itself are not in the header for a while.
fn still_open(journal: &Journal) -> usize {
    journal.report().iter().filter(|row| row.kind.needs_owner()).map(|row| row.instances).sum()
}

#[test]
fn report_does_not_mark_unobserved_services_as_recovered() {
    let mut journal = Journal::default();
    let mut f = at_tip();
    f.onion = part("failed");
    f.wallet_info_answered = true;
    f.auto_receive_error = "local write failed".into();
    f.history_read = Some(false);
    f.contacts_read = Some(false);
    journal.note_observed(10, &troubles(&f), &f);
    let unavailable = Facts::default();
    journal.note_observed(11, &troubles(&unavailable), &unavailable);
    assert_eq!(still_open(&journal), 5); // four old conditions and the host itself
    f.onion.phase.clear();
    f.auto_receive_error.clear();
    f.wallet_info_answered = false;
    f.history_read = None;
    f.contacts_read = Some(true);
    journal.note_observed(12, &troubles(&f), &f);
    assert_eq!(still_open(&journal), 3);
    assert!(journal.report().iter().filter(|r| r.resolved_at.is_none()).all(|r|
        matches!(r.kind, Kind::AddressTor | Kind::HistoryRead | Kind::AutoReceiveSetup)));
    f.onion.phase = "up".into();
    f.wallet_info_answered = true;
    f.history_read = Some(true);
    journal.note_observed(13, &troubles(&f), &f);
    assert_eq!(still_open(&journal), 0);
    assert_eq!(journal.report().iter().filter(|r| r.resolved_at == Some(13)).count(), 3);
}

#[test]
fn anchor_and_archive_io_failures_survive_partial_status_until_storage_recovers() {
    let mut journal = Journal::default();
    let mut facts = at_tip();
    for (t, value, active) in [
        (1, serde_json::json!({"archive_storage_error":true,"gpu_point":{"state":"error","error_kind":"storage"}}), 2),
        (2, serde_json::json!({"gpu_point":{"state":"replaying"}}), 2),
        (3, serde_json::json!({"archive_storage_error":false,"gpu_point":{"state":"current"}}), 1),
        (4, serde_json::json!({"gpu_point":{"state":"current","error_kind":null}}), 0),
    ] {
        facts.checkpoint = crate::live::checkpoint::Summary::read(&value);
        journal.note_observed(t, &troubles(&facts), &facts);
        assert_eq!(still_open(&journal), active);
    }
    assert_eq!(journal.report().len(), 2);
}

#[test]
fn report_command_failure_survives_refresh_until_a_matching_command_succeeds() {
    let mut journal = Journal::default();
    journal.operation(1, Kind::PaymentCommand, false);
    assert!(journal.report().is_empty());
    journal.operation(2, Kind::MessageSend, true);
    journal.note_observed(3, &[], &at_tip());
    journal.operation(4, Kind::PaymentCommand, false);
    journal.operation(5, Kind::MessageSend, true);
    assert_eq!(journal.active_count(), 1);
    assert_eq!(journal.report().first().map(|r| r.episodes), Some(1));
    journal.operation(6, Kind::MessageSend, false);
    assert_eq!(journal.report().first().and_then(|r| r.resolved_at), Some(6));
    journal.operation(7, Kind::MessageSend, true);
    assert_eq!(journal.report().first().map(|r| r.episodes), Some(2));
    assert_eq!(journal.report().first().map(|r| r.last_at), Some(7));
}

#[test]
fn report_keeps_an_unresolved_command_and_full_count_when_short_cards_overflow() {
    let mut journal = Journal::default();
    journal.operation(1, Kind::PaymentCommand, true);
    let mut f = at_tip();
    f.onion = part("up");
    f.onion_failed = (0..KEPT + 3).map(|i| format!("reason {i}")).collect();
    journal.note_observed(2, &troubles(&f), &f);
    assert_eq!(journal.active_count(), KEPT + 4);
    assert_eq!(journal.len(), KEPT);
    assert!(journal.recent().any(|e| e.trouble.kind == Kind::PaymentCommand && e.open));
    let unavailable = Facts::default();
    journal.note_observed(3, &troubles(&unavailable), &unavailable);
    // the silence is young: it is written down and not announced yet
    assert_eq!((still_open(&journal), journal.active_count()), (KEPT + 5, KEPT + 4));
    f.onion_failed.clear();
    journal.note_observed(4, &troubles(&f), &f);
    assert_eq!(journal.active_count(), 1);
    assert_eq!(journal.featured().map(|e| e.trouble.kind), Some(Kind::PaymentCommand));
    journal.operation(5, Kind::PaymentCommand, false);
    assert_eq!(journal.active_count(), 0);
    assert!(journal.report().iter().all(|r| r.resolved_at.is_some()));
}

#[test]
fn report_excludes_deliberately_disabled_connections_and_normal_sync_progress() {
    let mut journal = Journal::default();
    let mut f = at_tip();
    f.nostr_off = true;
    f.tor_off = true;
    f.transport = part("down");
    f.onion = part("failed");
    f.chain.problem = "headers verified to 365".into();
    let mut current = troubles(&f);
    current.push(Trouble { kind: Kind::OfflineConnection, detail: String::new() });
    journal.note_observed(1, &current, &f);
    assert_eq!(journal.active_count(), 0); // the owner's choice is not a problem
    assert_eq!(journal.headline(), Some(Kind::OfflineConnection)); // but the header names it
    assert!(journal.newest().any(|e| e.open)); // and its shortcut is still available
    assert!(journal.report().is_empty());
}

#[test]
fn only_what_needs_the_owner_is_counted_and_named() {
    let trouble = |kind| Trouble { kind, detail: String::new() };
    let mut journal = Journal::default();
    let mended = [Kind::RelayProbeFallback, Kind::RelaysPartly, Kind::ChainDown, Kind::ChainSilent,
        Kind::DeliveryDown, Kind::BranchBudget].map(trouble);
    journal.note(1, &mended);
    assert_eq!((journal.active_count(), journal.headline()), (0, None));
    assert_eq!(journal.len(), mended.len()); // the log keeps them
    // the same process that failed several times in a row does need the owner
    journal.note(2, &[trouble(Kind::NoPeers), trouble(Kind::ChainFailing), trouble(Kind::RelaysPartly)]);
    assert_eq!((journal.active_count(), journal.headline()), (2, Some(Kind::ChainFailing)));
    journal.note(3, &[]);
    assert_eq!((journal.active_count(), journal.headline()), (0, None));
}

/// The chain process's account of itself is shown statement by
/// statement, and only while the process works.
#[test]
fn the_chain_process_is_quoted_statement_by_statement() {
    let mut f = at_tip();
    f.chain.problem = "headers verified to 4120367 from a release starting point (4115520); collecting the state at 4119000: 12 of 310 pieces; no block has been applied yet; ".into();
    assert_eq!(
        chain_words(&f),
        vec!["headers verified to 4120367 from a release starting point (4115520)", "collecting the state at 4119000: 12 of 310 pieces", "no block has been applied yet"]
    );
    f.chain.phase = "down".into();
    assert!(chain_words(&f).is_empty());
    assert!(chain_words(&Facts::default()).is_empty());
}

/// The state of both Tors is said in so many words, and a transaction
/// that could not be sent is a trouble with the chain process's reason.
#[test]
fn what_came_to_the_address_is_shown_only_while_it_listens() {
    let mut f = at_tip();
    f.onion = Part { configured: true, phase: "listening".into(), ..Part::default() };
    assert_eq!(address_words(&f), None);
    f.onion.problem = "came to the address: 1 handed to the wallet".into();
    assert_eq!(address_words(&f).as_deref(), Some("came to the address: 1 handed to the wallet"));
    // the address still reads as working: the count is no trouble
    assert!(address_line(&f).1);
    f.onion.problem = "something else".into();
    assert_eq!(address_words(&f), None);
    f.onion.phase = "up".into();
    f.onion.problem = "came to the address: 1 handed to the wallet".into();
    assert_eq!(address_words(&f), None);
}

/// The count of what came to the address is said in Russian part by
/// part, with the same numbers; of a foreign request only its method
/// from a short list is told (0.5.3).
#[test]
fn what_came_to_the_address_is_said_in_russian_with_the_same_numbers() {
    assert_eq!(
        address_words_ru("came to the address: 2 handed to the wallet, 1 left without the wallet's answer, 9 not a wallet's request, the last of them: a GET request, 5 silent, 1 malformed, 3 too large, 4 cut short, 7 to another port (last: 443)"),
        "пришло на адрес: 2 передано кошельку, 1 осталось без ответа кошелька, 9 не запрос кошелька, последний из них: запрос GET, 5 молча, 1 с неверной формой, 3 слишком большие, 4 оборваны, 7 на другой порт (последний: 443)"
    );
    // what is not the process's count is not touched
    assert_eq!(address_words_ru("something else"), "something else");
    assert_eq!(address_words_ru("came to the address: x silent, 2 unknown"), "пришло на адрес: x silent, 2 unknown");
}

#[test]
fn direct_chat_is_distinct_from_transaction_delivery_and_requires_nostr() {
    let f = Facts { direct_chat: true, tor_off: true, ..at_tip() };
    let (messages, payments) = tor_lines(&f, false);
    assert!(messages.1 && messages.0.contains("IP"));
    assert_eq!(payments, tor_lines(&Facts {direct_chat: false, ..f.clone()}, false).1);
    assert_eq!(tor_tones(&f).0, 1);
    let disabled = Facts {nostr_off: true, ..f};
    assert!(!tor_lines(&disabled, false).0.1);
    assert_eq!(tor_tones(&disabled).0, 0);
}

#[test]
fn the_state_of_tor_is_explicit() {
    let (messages, transactions) = tor_lines(&at_tip(), false);
    assert_eq!(messages, ("Chat service ready. Messages use Tor.".to_string(), true));
    assert_eq!(transactions, "Tor for transactions: connects when you send; never directly");
    assert!(tor_lines(&at_tip(), true).1.contains("you allowed it"));
    let mut f = at_tip();
    f.transport.phase = "starting".into();
    assert_eq!(tor_lines(&f, false).0, ("Tor for messages: connecting…".to_string(), false));
    // without a message key the transport is not started: that is said, and "Problems" is not pointed at
    f.transport.phase = "none".into();
    assert_eq!(tor_lines(&f, false).0, ("Tor for messages: not started — create a message key under My contact card".to_string(), false));
    f.transport.phase = "down".into();
    assert!(!tor_lines(&f, false).0 .1);
    f.transport = Part::default();
    assert_eq!(tor_lines(&f, false).0 .0, "Tor for messages: not set up — payments go by hand");
    let mut f = at_tip();
    f.chain.problem = "a transaction is not sent: Tor: no route; tried again, never from this computer's address without your agreement; headers verified to 10 from a release starting point (5)".into();
    assert_eq!(tor_lines(&f, false).1, "Tor for transactions: the last sending failed, trying again — see Problems");
    assert_eq!(
        troubles(&f),
        vec![Trouble { kind: Kind::NotSent, detail: "Tor: no route; tried again, never from this computer's address without your agreement".into() }]
    );
    let (messages, transactions) = tor_lines(&Facts::default(), false);
    assert!(!messages.1);
    assert_eq!(transactions, "Tor for transactions: the network check is missing");
}

/// О22: the Tor for the wallet's address says where it stands, and a
/// payment that did not get through is a trouble with its reason.
#[test]
fn the_tor_for_the_address_is_explicit() {
    let mut f = at_tip();
    assert_eq!(address_line(&f), ("Tor for your address: not set up — payments to an address go by hand".to_string(), false));
    f.onion.configured = true;
    f.onion.phase = "starting".into();
    assert_eq!(address_line(&f), ("Tor for your address: connecting…".to_string(), false));
    f.onion.phase = "up".into();
    assert!(address_line(&f).0.contains("being announced"));
    f.onion.problem = "the address is being announced in Tor".into();
    assert!(address_line(&f).0.contains("being announced"));
    f.onion.problem = "the address cannot be reached through Tor now".into();
    assert!(address_line(&f).0.contains("not reachable yet"));
    f.onion.phase = "listening".into();
    f.onion.problem.clear();
    assert!(address_line(&f).1);
    assert!(troubles(&f).is_empty());
    f.onion.phase = "failed".into();
    f.onion.problem = "Tor did not come up".into();
    assert_eq!(address_line(&f), ("Tor for your address: not working — see Problems".to_string(), false));
    assert_eq!(troubles(&f), vec![Trouble { kind: Kind::AddressTor, detail: "Tor did not come up".into() }]);
    f.onion.phase = "listening".into();
    f.onion_failed = vec!["Tor did not reach the wallet at this address".into(), "Tor did not reach the wallet at this address".into()];
    // the same reason twice is one line
    assert_eq!(troubles(&f), vec![Trouble { kind: Kind::TorSend, detail: "Tor did not reach the wallet at this address".into() }]);
    assert!(words(Kind::TorSend).1.contains("reserved"));
    assert!(!address_line(&Facts::default()).1);
}

#[test]
fn numbers_are_spaced_by_threes() {
    assert_eq!(spaced(0), "0");
    assert_eq!(spaced(999), "999");
    assert_eq!(spaced(1000), "1 000");
    assert_eq!(spaced(4_120_281), "4 120 281");
}

fn stage(f: &Facts, label: &str) -> (String, i32) {
    stages(f).into_iter().find(|r| r.label == label).map_or(("no stage".to_string(), -1), |r| (r.value, r.tone))
}

fn chain_says(text: &str) -> Facts {
    Facts {
        answered: true,
        chain: Part { configured: true, phase: "ready".into(), problem: text.into(), ..Part::default() },
        ..Facts::default()
    }
}

/// Every stage of following the network is shown with where it stands,
/// from the first word of the chain process to the tip: a stage nobody
/// spoke of is not begun, one with numbers still to go is under way,
/// and done is said only when the process said so.
#[test]
fn the_stages_of_following_the_network_are_each_shown_as_they_stand() {
    let labels = |f: &Facts| stages(f).into_iter().map(|r| r.label).collect::<Vec<_>>();
    // the process is starting: it is the stage, and nothing after it has begun
    let mut f = chain_says("");
    f.chain.phase = "starting".into();
    assert_eq!(labels(&f), ["Network check", "Block headers", "Network state", "Blocks", "Tip", "Wallet"]);
    assert_eq!(stage(&f, "Network check").1, 3);
    for later in ["Block headers", "Network state", "Blocks", "Tip", "Wallet"] {
        assert_eq!(stage(&f, later).1, 0, "{later}");
    }
    // the stored headers are being checked again
    let f = chain_says("verifying the stored headers");
    assert_eq!(stage(&f, "Block headers"), ("checking the stored ones".into(), 3));
    assert_eq!(stage(&f, "Network state").1, 0);
    let waiting = chain_says("no node is connected yet (waiting for Tor)");
    assert_eq!(stage(&waiting, "Nodes"), ("Tor · connecting".into(), 3));
    let unavailable = chain_says("no node is connected (Tor route unavailable)");
    assert_eq!(stage(&unavailable, "Nodes").1, 2);
    let taken = chain_says("no node is connected (14 known; nodes close the connection)");
    assert!(stage(&taken, "Nodes").0.contains("another wallet"));
    assert_eq!(stage(&taken, "Nodes").1, 2);
    // headers under way, no node yet
    let f = chain_says("headers verified to 4115520 from a release starting point: public nodes of two operators named it when it was made (4115520); no block has been applied yet; not at the tip yet; no node is connected yet (15 known)");
    assert_eq!(labels(&f), ["Nodes", "Block headers", "Network state", "Blocks", "Tip", "Wallet"]);
    assert_eq!(stage(&f, "Nodes"), ("no node is connected yet".into(), 3));
    assert_eq!(stage(&f, "Block headers"), ("verified to 4 115 520".into(), 1));
    assert_eq!(stage(&f, "Blocks"), ("not applied yet".into(), 0));
    assert_eq!(stage(&f, "Tip"), ("not at the tip yet".into(), 3));
    let f = chain_says("headers verified to 4117568 from a release starting point (4115520); no block has been applied yet; not at the tip yet; nodes are at about 4121085");
    assert_eq!(stage(&f, "Block headers"), ("4 117 568 of about 4 121 085".into(), 3));
    // the state is being collected
    let f = chain_says("headers verified to 4121045 from a release starting point (4115520); collecting the state at 4117680: 219 of 308 pieces; no block has been applied yet; asking public nodes about the tip");
    assert_eq!(stage(&f, "Block headers"), ("verified to 4 121 045".into(), 1));
    assert_eq!(stage(&f, "Network state"), ("part 219 of 308".into(), 3));
    assert_eq!(stage(&f, "Tip"), ("asking public nodes about the tip".into(), 3));
    let f = chain_says("headers verified to 4121045 from a release starting point (4115520); the state at 4117680 is collected and checked; no block has been applied yet");
    assert_eq!(stage(&f, "Network state"), ("collected and checked".into(), 1));
    assert_eq!(stage(&f, "Tip").1, 0);
    // blocks under way: the state they stand on goes without saying
    let mut f = chain_says("headers verified to 4121046 from a release starting point (4115520); blocks applied to 4118401; the tip is confirmed by public nodes");
    f.state = Some("behind".into());
    f.wallet_height = Some(4_118_000);
    assert_eq!(stage(&f, "Network state"), ("collected and checked".into(), 1));
    assert_eq!(stage(&f, "Blocks"), ("4 118 401 of 4 121 046 · 2 645 left".into(), 3));
    assert_eq!(stage(&f, "Tip"), ("—".into(), 0), "progress text alone cannot establish the selected tip");
    assert_eq!(stage(&f, "Wallet"), ("block 4 118 000".into(), 3));
    // everything done
    let mut f = chain_says("headers verified to 4121046 from a release starting point (4115520); blocks applied to the tip, 4121046; the tip is confirmed by public nodes");
    f.state = Some("at_tip".into());
    f.wallet_height = Some(4_121_046);
    f.selected_height = Some(4_121_046);
    f.confirmed_time = Some(1_800_000_000);
    assert!(stages(&f).iter().all(|r| r.tone == 1), "{:?}", stages(&f));
    assert_eq!(stage(&f, "Blocks"), ("to the tip, 4 121 046".into(), 1));
    assert_eq!(stage(&f, "Wallet"), ("at the tip, block 4 121 046".into(), 1));
    assert!(chain_rest(&f).is_empty());
    // the wallet behind a chosen tip
    f.state = Some("behind".into());
    f.wallet_height = Some(4_120_000);
    assert_eq!(stage(&f, "Wallet"), ("block 4 120 000 of 4 121 046 · 1 046 left".into(), 3));
}

/// What needs attention is marked so, in words of its own; what the
/// process says that is not a stage is kept whole and apart; and what
/// is not understood is never turned into "done".
#[test]
fn trouble_is_marked_and_what_is_not_a_stage_is_kept_as_said() {
    let f = chain_says("headers verified to 4121046 from a release starting point (4115520); blocks applied to the tip, 4121046; the time is not confirmed: too few public nodes answered; no node is connected (15 known; last attempt: no connection)");
    assert_eq!(stage(&f, "Tip"), ("the time is not confirmed: too few public nodes answered".into(), 2));
    assert_eq!(stage(&f, "Nodes"), ("no node is connected".into(), 2));
    let mut f = chain_says("headers verified to 5 from a point (1); blocks applied to the tip, 5; the tip is confirmed by public nodes, with a caveat: a claim of more work went unsettled not long ago");
    f.selected_height = Some(5);
    f.confirmed_time = Some(1_800_000_000);
    assert_eq!(stage(&f, "Tip").1, 2);
    let f = chain_says("headers verified to 5 from a point (1); blocks applied to 3; public node node.example names more work than is verified here");
    assert_eq!(stage(&f, "Tip"), ("public node node.example names more work than is verified here".into(), 2));
    let f = chain_says("headers verified to 5 from a point (1); blocks applied to 3; this computer's clock is far from the time of public nodes: check the clock");
    assert_eq!(stage(&f, "Tip").1, 2);
    // a wrong clock is the owner's to set right: named as a trouble
    assert_eq!(troubles(&f), vec![Trouble { kind: Kind::ClockFar, detail: String::new() }]);
    assert!(troubles(&Facts { chain: Part { phase: "down".into(), ..f.chain.clone() }, ..f.clone() }).iter().all(|t| t.kind != Kind::ClockFar));
    // not a stage: kept as it was said, and no stage is made of it
    let mut f = chain_says("the transaction was not sent: no node took it; headers verified to 5 from a point (1); blocks applied to the tip, 5; the tip is confirmed by public nodes; signs: one, two");
    f.selected_height = Some(5);
    f.confirmed_time = Some(1_800_000_000);
    assert_eq!(chain_rest(&f), ["the transaction was not sent: no node took it", "signs: one, two"]);
    assert!(stages(&f).iter().filter(|r| r.label != "Wallet").all(|r| r.tone == 1));
    assert_eq!(stage(&f, "Wallet"), ("waiting for the chain".into(), 0));
    // words nobody knows: no stage claims anything
    let f = chain_says("headers verified to many; collecting the state at 7: some of 9 pieces; blocks applied to somewhere; something new");
    for label in ["Block headers", "Network state", "Blocks", "Tip"] {
        assert_eq!(stage(&f, label), ("—".into(), 0), "{label}");
    }
    assert_eq!(chain_rest(&f), ["headers verified to many", "collecting the state at 7: some of 9 pieces", "blocks applied to somewhere", "something new"]);
    // a process that failed says one thing; it is not a stage
    let f = chain_says("the header file is damaged");
    assert_eq!(chain_rest(&f), ["the header file is damaged"]);
    assert_eq!(stage(&f, "Block headers").1, 0);
    // no chain process at all: no stages; no answer: only that
    assert!(stages(&Facts { answered: true, ..Facts::default() }).is_empty());
    assert_eq!(stages(&Facts::default()).len(), 1);
}

/// A Tor that is coming up is marked as coming up, not as broken; one
/// that is not in use is marked so; only real trouble asks for attention.
#[test]
fn a_tor_that_is_starting_is_not_marked_like_one_that_is_broken() {
    let part = |phase: &str, problem: &str| Part { configured: true, phase: phase.into(), problem: problem.into(), ..Part::default() };
    let with = |transport: Part, onion: Part| Facts { answered: true, chain: part("ready", ""), transport, onion, ..Facts::default() };
    assert_eq!(tor_tones(&Facts::default()), (2, 2, 2));
    assert_eq!(tor_tones(&Facts { answered: true, ..Facts::default() }), (0, 0, 0));
    assert_eq!(tor_tones(&with(part("starting", ""), part("starting", ""))), (3, 1, 3));
    assert_eq!(tor_tones(&with(part("ready", ""), part("up", "your address is being announced"))), (1, 1, 3));
    assert_eq!(tor_tones(&with(part("ready", ""), part("listening", ""))), (1, 1, 1));
    assert_eq!(tor_tones(&with(part("ready", "relays refuse"), part("down", "no Tor"))), (2, 1, 2));
    assert_eq!(tor_tones(&with(part("down", "x"), part("none", ""))), (2, 1, 3));
    assert_eq!(tor_tones(&with(part("none", ""), part("listening", ""))), (0, 1, 1));
}

/// O42: what the owner switched off is said as switched off - not as
/// broken, not as "not set up" - and Tor off says outright that the
/// node sees the address; the marks follow.
#[test]
fn what_the_owner_switched_off_is_said_so() {
    let on = Facts { answered: true, chain: Part { configured: true, phase: "ready".into(), ..Part::default() }, transport: Part { configured: true, phase: "ready".into(), ..Part::default() }, onion: Part { configured: true, phase: "listening".into(), ..Part::default() }, ..Facts::default() };
    assert_eq!(tor_tones(&on), (1, 1, 1));
    // the programs are not started: the wallet process says "not configured"
    let bare = Facts { transport: Part::default(), onion: Part::default(), ..on.clone() };
    let no_tor = Facts { tor_off: true, ..bare.clone() };
    let ((messages, _), transactions) = tor_lines(&no_tor, false);
    assert!(messages.contains("do not work without Tor"), "{messages}");
    assert!(transactions.contains("switched off") && transactions.contains("the node sees your address"), "{transactions}");
    assert!(address_line(&no_tor).0.contains("does not work without Tor"));
    assert_eq!(tor_tones(&no_tor), (0, 2, 0));
    // the consent to the direct way does not soften it
    assert_eq!(tor_lines(&no_tor, true).1, transactions);
    let no_nostr = Facts { nostr_off: true, transport: Part::default(), ..on.clone() };
    let ((messages, _), transactions) = tor_lines(&no_nostr, false);
    assert!(messages.contains("Nostr") && messages.contains("switched off"), "{messages}");
    assert!(transactions.contains("never directly"), "{transactions}");
    assert_eq!(tor_tones(&no_nostr), (0, 1, 1));
    // both off: Nostr is said as switched off, not as waiting for Tor
    let both = Facts { nostr_off: true, ..no_tor };
    assert!(tor_lines(&both, false).0 .0.contains("switched off"));
}

/// A payment a node refused or this program held back is said by the chain
/// in other words than a failure of Tor: the Tor lamp stays as it is, the
/// direct way is not offered, and the reason is still shown.
#[test]
fn a_payment_kept_by_another_cause_is_not_a_failure_of_tor() {
    let mut f = at_tip();
    f.chain.problem = "a transaction waits: the node would not take it; tried again; headers verified to 10 from a release starting point (5)".into();
    assert_eq!(not_sent(&f), None);
    assert_eq!(tor_doubt(&f), None);
    assert!(!troubles(&f).iter().any(|t| t.kind == Kind::NotSent));
    // it is the chain's own state, shown whole in the synchronisation block
    assert!(chain_words(&f).iter().any(|line| line.contains("the node would not take it")), "{:?}", chain_words(&f));
}

#[test]
fn phase_details_distinguish_an_observed_zero_from_an_unreached_milestone() {
    let value = serde_json::json!({"peer":{"elapsed_ms":51,"p2p_payload_bytes":0,"peers":2},"wallet":null});
    let summary = phase_summary(&value);
    assert!(summary.as_deref().is_some_and(|s| s.contains("not ready") && s.contains("first peer 0.1 s")
        && s.contains("headers —") && s.contains("peers 2") && !s.contains("data")), "{summary:?}");
    let ready = phase_summary(&serde_json::json!({"peer":{"elapsed_ms":11825,"p2p_payload_bytes":0,"peers":1},
        "wallet":{"elapsed_ms":15350,"p2p_payload_bytes":3_500_000,"peers":4}}));
    assert!(ready.as_deref().is_some_and(|s| s.starts_with("Wallet ready in 15.4 s") && s.contains("first peer 11.8 s")
        && s.contains("data 3.3 MB") && s.contains("peers 4")), "{ready:?}");
    let facts = Facts { answered: true, sync_phases: summary.clone(), ..Facts::default() };
    assert!(rows(&facts).iter().any(|r| Some(&r.value) == summary.as_ref() && r.tone == 0));
    assert!(phase_summary(&serde_json::json!({"wallet":null})).is_none());
}

#[test]
fn the_way_to_verified_is_a_list_with_running_times_until_the_wallet_is_at_the_tip() {
    let mark = |ms: u64| serde_json::json!({"elapsed_ms": ms, "p2p_payload_bytes": 0, "peers": 2});
    let value = serde_json::json!({"peer": mark(17_600), "headers": mark(17_600), "state": null, "blocks": null,
        "quorum": mark(20_300), "wallet": null, "now_ms": 84_000});
    let mut f = Facts {
        answered: true,
        sync_phases: phase_summary(&value),
        sync_steps: phase_steps(&value),
        chain: Part { configured: true, phase: "ready".into(),
            problem: "headers verified to 4143723 from a built-in starting point (4115520); collecting the state at 4140720: 288 of 308 pieces; no node is connected (65 known; last at 10:39)".into(),
            ..Part::default() },
        ..Facts::default()
    };
    let shown = rows(&f);
    let value_of = |label: &str| shown.iter().find(|r| r.label == label).map(|r| r.value.clone());
    assert_eq!(value_of("Until verified").as_deref(), Some("going on for 1 min 24 s"));
    assert_eq!(value_of("Connected to a Grin node").as_deref(), Some("✓ in 17.6 s"));
    // the state is worked on: its time runs from the last step reached before it
    assert_eq!(value_of("Network state collected").as_deref(), Some("in progress 1 min 06 s · 288 of 308 pieces"));
    assert_eq!(value_of("Blocks up to the tip").as_deref(), Some("not yet"));
    assert_eq!(value_of("Chain tip verified").as_deref(), Some("✓ in 20.3 s"));
    assert!(value_of("First sync milestones").is_none());
    // a statement with "; " inside its brackets is one line
    assert!(chain_words(&f).iter().any(|line| line == "no node is connected (65 known; last at 10:39)"));
    assert_eq!(statements("a; b (c; d); e"), vec!["a", "b (c; d)", "e"]);
    assert_eq!(statements("; узел (a (b; c); d); ; 3;4; "), ["узел (a (b; c); d)", "3;4"]);
    // at the tip: the run in one line again
    let done = serde_json::json!({"peer": mark(17_600), "headers": mark(17_600), "state": mark(70_000), "blocks": mark(90_000),
        "quorum": mark(20_300), "wallet": mark(95_000), "now_ms": 96_000});
    f.sync_steps = phase_steps(&done);
    f.sync_phases = phase_summary(&done);
    let shown = rows(&f);
    assert!(shown.iter().any(|r| r.label == "First sync milestones"));
    assert!(!shown.iter().any(|r| r.label == "Until verified"));
}

#[test]
fn partial_timing_data_preserves_zero_and_missing_stages() {
    let value = serde_json::json!({
        "peer": {"elapsed_ms": 0}, "state": {"elapsed_ms": 890},
        "headers": {"elapsed_ms": "missing"}, "now_ms": 1500
    });
    let steps = phase_steps(&value);
    assert_eq!(steps, Some(Steps {
        marks: [Some(0), None, Some(890), None, None, None],
        now_ms: Some(1500),
    }));
    // The one-line report requires both peer count and byte count.
    assert_eq!(phase_summary(&value), None);
}

#[test]
fn the_details_name_what_an_owner_reads_and_never_fold_a_warning() {
    let mut f = at_tip();
    let (rows, timeline) = detail_rows(&f);
    let (main, rest) = split_rows(&rows, timeline);
    assert_eq!(main.len() + rest.len() + timeline, rows.len()); // nothing is lost or said twice
    assert!(main.iter().any(|row| row.label == tr("Wallet", "Кошелёк")));
    assert!(rest.iter().any(|row| row.label == tr("Chosen tip", "Выбранная вершина")));
    assert!(rest.iter().all(|row| row.tone != 2));
    f.confirmed_time = None;
    let (rows, timeline) = detail_rows(&f);
    assert!(split_rows(&rows, timeline).0.iter().any(|row| row.label == tr("Time", "Время") && row.tone == 2));
}
