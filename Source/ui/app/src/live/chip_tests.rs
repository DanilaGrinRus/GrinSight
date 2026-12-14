use super::*;

#[test]
fn changing_the_payment_outputs_requires_new_consent() -> Result<(), Box<dyn std::error::Error>> {
    let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
        slint::platform::software_renderer::RepaintBufferType::NewBuffer,
    );
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    wire_more(&app);
    let marked = |commit: &str| OutRow {
        commit: commit.into(), value: 1, height: 1, state: "spendable".into(), kept: true, main_account: None, key_index: None,
    };
    let first = marked("aa");
    let second = marked("bb");
    with(|f| {
        f.outputs = vec![first.clone(), second];
        f.picked.clear();
    });
    app.invoke_out_pick(0);
    app.set_spend_kept(true);
    app.invoke_out_pick(-1);
    assert!(app.get_spend_kept());
    app.invoke_out_pick(1);
    assert!(!app.get_spend_kept());
    assert!(with(|f| chosen_params(&f.outputs, &f.picked, app.get_spend_kept())).is_err());

    app.set_spend_kept(true);
    apply(&app, View { outputs: vec![first], ..View::default() });
    assert!(!app.get_spend_kept());
    assert!(with(|f| chosen_params(&f.outputs, &f.picked, app.get_spend_kept())).is_err());

    // a mark put on another chosen output meanwhile: the consent given before it does not cover it
    let plain = OutRow { kept: false, ..marked("dd") };
    with(|f| {
        f.outputs = vec![marked("cc"), plain.clone()];
        f.picked.clear();
    });
    app.invoke_out_pick(0);
    app.invoke_out_pick(1);
    app.set_spend_kept(true);
    apply(&app, View { outputs: vec![marked("cc"), plain], ..View::default() });
    assert!(app.get_spend_kept(), "nothing changed: nothing is asked again");
    apply(&app, View { outputs: vec![marked("cc"), marked("dd")], ..View::default() });
    assert!(!app.get_spend_kept());
    Ok(())
}

#[test]
fn closing_a_send_sheet_forgets_its_selected_outputs() -> Result<(), Box<dyn std::error::Error>> {
    let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
        slint::platform::software_renderer::RepaintBufferType::NewBuffer,
    );
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    wire_sheets(&app);
    wire_more(&app);
    with(|f| {
        f.outputs = vec![OutRow {
            commit: "aa".into(), value: 1, height: 1, state: "spendable".into(), kept: false, main_account: None, key_index: None,
        }];
        f.picked.clear();
    });
    app.set_sheet(1);
    app.invoke_out_pick(0);
    assert_eq!(
        with(|f| chosen_params(&f.outputs, &f.picked, app.get_spend_kept())),
        Ok(Some((vec!["aa".into()], false))),
    );
    app.invoke_sheet_closed(1);
    app.set_sheet(0);
    app.set_sheet(1);
    assert_eq!(with(|f| chosen_params(&f.outputs, &f.picked, app.get_spend_kept())), Ok(None));
    Ok(())
}

/// Money held by a payment under way is said in a line of its own, with its amount.
#[test]
fn held_money_is_said_in_a_line_of_its_own() {
    assert_eq!(held_line(0, 0, 0), "");
    assert_eq!(held_line(5_994_000_000, 0, 0), "5.994 GRIN held by a payment under way");
    assert_eq!(held_line(0, 60_000_000_000, 0), "60.00 GRIN maturing");
    assert_eq!(held_line(1_000_000_000, 2_000_000_000, 0), "1.00 GRIN held by a payment under way · 2.00 GRIN maturing");
    // O51: what the owner marked is said first
    assert_eq!(held_line(1_000_000_000, 0, 5_000_000_000), "5.00 GRIN marked “not to be spent” · 1.00 GRIN held by a payment under way");
    // O51, K195: the choice for a payment, as the wallet is asked
    let out = |commit: &str, state: &str, kept: bool| OutRow { commit: commit.into(), value: 1, height: 1, state: state.into(), kept, main_account: None, key_index: None };
    let outs = [out("aa", "spendable", false), out("bb", "spendable", true), out("cc", "reserved", false)];
    let pick = |names: &[&str]| names.iter().map(|n| (*n).to_string()).collect::<std::collections::BTreeSet<String>>();
    assert_eq!(chosen_params(&outs, &pick(&[]), true), Ok(None), "nothing chosen: the wallet chooses");
    assert_eq!(chosen_params(&outs, &pick(&["aa"]), false), Ok(Some((vec!["aa".into()], false))));
    assert_eq!(chosen_params(&outs, &pick(&["aa"]), true), Ok(Some((vec!["aa".into()], false))), "the word is said only for a marked one");
    assert!(chosen_params(&outs, &pick(&["aa", "bb"]), false).is_err(), "a marked one needs the owner's word");
    assert_eq!(chosen_params(&outs, &pick(&["aa", "bb"]), true), Ok(Some((vec!["aa".into(), "bb".into()], true))));
    assert_eq!(chosen_params(&outs, &pick(&["zz"]), false), Ok(None), "what the wallet no longer lists is not asked for");
    assert_eq!((out_state("spendable"), out_state("reserved")), ("", "held by a payment under way"));
}

/// The sign "show the text again" stands only at a line that has a text to show.
#[test]
fn the_sign_to_show_a_text_stands_only_where_there_is_one() {
    assert!(OpRef::Send("op".into()).shows());
    assert!(OpRef::Reply("slate".into()).shows());
    assert!(!OpRef::None.shows());
}

/// The pending amount has a larger type size than a regular status chip.
#[test]
fn the_incoming_amount_uses_the_larger_chip_size() {
    let app = crate::APP_SLINT;
    assert!(app.contains("Chip { text: Money.display(root.incoming); text-size: 15px; }"));
    assert!(include_str!("../../ui/parts.slint").contains("in property <length> text-size: 13px;"));
}

/// The phone's keyboard is asked not to suggest or learn what is typed
/// into the fields for wallet words: the three words checked after
/// creation (plain input without suggestions) and the 24 words of a restore.
/// 0.5.3: deleting a wallet asks for no words, only that they are kept.
#[test]
fn fields_for_wallet_words_ask_the_keyboard_not_to_learn_them() {
    let flows = include_str!("../../ui/flows.slint");
    let quiet = "{ capitalization: CapitalizationMode.none, auto-correct: false, auto-complete: false }";
    assert!(flows.contains("in property <bool> plain: false;"));
    assert!(flows.contains(&format!("input-method-hints: root.plain || root.secret\n                    ? {quiet}")));
    assert!(flows.contains(&format!("input-method-hints: {quiet};")), "the box for the 24 words");
    let asked: Vec<&str> = flows.lines().filter(|line| line.contains("@tr(\"Word No. \")") && line.contains("Field {")).collect();
    assert_eq!(asked.len(), 3);
    assert!(asked.iter().all(|line| line.contains("plain: true") && line.contains("&& !Device.phone:")), "{asked:?}");
    let pages = include_str!("../../ui/pages.slint");
    assert!(!pages.contains("@tr(\"Word number \")"), "no word is typed to delete a wallet");
    assert!(pages.contains("WalletCheckBox { text: @tr(\"My 24 words are written down and I can find them\"); checked <=> root.words-kept; }"));
    assert!(pages.contains("enabled: root.words-kept && root.del-pw != \"\";"));
    // a phone's keyboard shows its suggestions whatever it is asked: there
    // the words are typed on the wallet's own keys and no field is focused
    let own: Vec<&str> = flows.lines().filter(|line| line.contains("@tr(\"Word No. \")") && line.contains("WordSlot {")).collect();
    assert_eq!(own.len(), 3);
    assert!(own.iter().all(|line| line.contains("&& Device.phone:")), "{own:?}");
    assert!(flows.contains("in-out property <bool> own-keys: Device.phone;"));
    assert!(flows.contains("if !root.own-keys && Device.phone: TextBox {"));
    // 0.5.1G: a computer has 24 numbered cells, each asking the same
    assert!(flows.contains("if !root.own-keys && !Device.phone: restore-grid := WordGrid {"));
    let cell = &flows[flows.find("component WordCell").unwrap_or(0)..flows.find("export component WordGrid").unwrap_or(0)];
    assert!(cell.contains(&format!("input-method-hints: {quiet};")), "the numbered cells for the words");
    let pad = include_str!("../../ui/word-pad.slint");
    assert!(!pad.contains("TextInput"), "a field of the system would bring the phone's keyboard up");
}

/// A block a minute: for a few seconds after each the wallet is a block
/// behind. Soon after it stood at the tip that is a calm state of its
/// own, not "catching up"; far behind, long behind, or never at the tip
/// in this opening, it is what it was.
#[test]
fn a_new_block_is_not_catching_up() {
    let facts = |state: &str, wallet: Option<u64>, selected: Option<u64>| crate::sync::Facts {
        state: Some(state.into()), wallet_height: wallet, selected_height: selected,
        confirmed_time: Some(1_800_000_000), status_answered: true, ..Default::default()
    };
    let start = Instant::now();
    let after = |seconds: u64| start + Duration::from_secs(seconds);
    // never at the tip yet: the first catching up is said as it is
    let mut seen = BlockWatch::default();
    assert!(!new_block(&mut seen, &facts("behind", Some(99), Some(100)), start));
    assert!(!new_block(&mut seen, &facts("unknown", None, None), start));
    // at the tip, then a block comes: busy with it, then a block behind
    assert!(!new_block(&mut seen, &facts("at_tip", Some(100), Some(100)), start));
    assert!(new_block(&mut seen, &facts("unknown", Some(100), None), after(5)));
    assert!(new_block(&mut seen, &facts("behind", Some(100), Some(101)), after(6)));
    assert!(new_block(&mut seen, &facts("behind", Some(100), Some(102)), after(7)));
    assert!(new_block(&mut seen, &facts("behind", Some(100), Some(103)), after(8)), "two blocks close together");
    // no answer in a round says nothing and forgets nothing
    assert!(!new_block(&mut seen, &crate::sync::Facts::default(), after(9)));
    assert!(new_block(&mut seen, &facts("behind", Some(100), Some(101)), after(10)));
    // 0.5.3: a few seconds after the tip a higher block is not yet vouched for
    let mut timeless = facts("behind", Some(100), Some(101));
    timeless.confirmed_time = None;
    assert!(settling(&seen, &timeless, after(11)) && !settling(&seen, &timeless, after(20)));
    assert!(!settling(&seen, &facts("behind", Some(100), Some(100)), after(11)), "no higher block, nothing settles");
    assert!(new_block(&mut seen, &facts("behind", Some(101), Some(101)), after(11)), "the new block, not yet vouched for");
    assert!(new_block(&mut seen, &timeless, after(11)), "the time of the new block not given yet");
    assert!(!new_block(&mut seen, &facts("behind", Some(100), None), after(11)), "no tip and no new block: the agreement is lost");
    assert!(!new_block(&mut seen, &facts("behind", Some(100), Some(100)), after(11)), "the same block it stood on");
    assert!(!new_block(&mut seen, &facts("behind", Some(100), Some(104)), after(11)), "far behind is far behind at once");
    // later, what verification rests on is lost: that is not a new block, at once
    assert!(!new_block(&mut seen, &facts("behind", Some(100), None), after(20)), "the agreement on a tip is lost");
    assert!(!new_block(&mut seen, &facts("behind", Some(100), Some(100)), after(20)), "the same block and still not at the tip");
    assert!(!new_block(&mut seen, &timeless, after(20)), "the time is lost");
    // more than a few blocks, or longer than the hold, is catching up
    assert!(!new_block(&mut seen, &facts("behind", Some(100), Some(104)), after(21)));
    assert!(!new_block(&mut seen, &facts("unknown", Some(100), None), after(32)), "silent for longer than a busy answer is held");
    assert!(!new_block(&mut seen, &facts("behind", Some(100), Some(101)), after(121)));
    assert!(!new_block(&mut seen, &facts("unknown", Some(100), None), after(121)));
    // the tip again starts the count again
    assert!(!new_block(&mut seen, &facts("at_tip", Some(101), Some(101)), after(130)));
    assert!(new_block(&mut seen, &facts("behind", Some(101), Some(102)), after(240)));

    let (chip, good, line) = chain_chip(Some(("behind", Some(100), Some(101))), true, false, true);
    assert_eq!((chip, good), ("NEW BLOCK", true));
    assert!(line.contains("a new block is being added"), "{line}");
    assert_eq!(chain_chip(Some(("unknown", Some(100), None)), true, false, true).0, "NEW BLOCK");
    // the tip is the tip; a search for old money still closes sending and says so
    assert_eq!(chain_chip(Some(("at_tip", Some(101), Some(101))), true, false, true).0, "VERIFIED");
    assert_eq!(chain_chip(Some(("behind", Some(100), Some(101))), true, true, true).0, "CATCHING UP");
    assert_eq!(chain_chip(Some(("unknown", None, None)), false, false, true).0, "NO CHAIN");
    // a reason of the wallet's own to keep the pen down is said at once: no calm mark stands over it
    for wait in [SigningWait::Comparison, SigningWait::Preliminary, SigningWait::Time, SigningWait::Recovery] {
        assert!(!calm_block(true, wait, false));
    }
    for wait in [SigningWait::Ready, SigningWait::CatchUp, SigningWait::Connection] {
        assert!(calm_block(true, wait, false) && !calm_block(false, wait, false));
    }
    // 0.5.3: right after the tip, a preliminary answer or a time not given yet is the same block
    for wait in [SigningWait::Preliminary, SigningWait::Time] {
        assert!(calm_block(true, wait, true) && !calm_block(false, wait, true));
    }
    for wait in [SigningWait::Comparison, SigningWait::Recovery] {
        assert!(!calm_block(true, wait, true));
    }
}

#[test]
fn only_unsigned_outgoing_rows_offer_cancellation() {
    let pending = SendRow { op: "payment".into(), state: "prepared".into(), ..Default::default() };
    assert!(outgoing_action(&pending).cancels());
    let signed = SendRow { state: "finalized".into(), signed: true, ..pending.clone() };
    assert!(outgoing_action(&signed).shows());
    for row in [
        signed.clone(),
        SendRow { state: "confirmed".into(), ..signed.clone() },
        SendRow { invoice: true, signed: false, ..signed.clone() },
        SendRow { replaced_by: Some("previous return".into()), ..signed },
        SendRow { signed: true, ..pending.clone() },
        SendRow { locked: true, ..pending.clone() },
        SendRow { session_expired: true, ..pending },
    ] {
        assert!(!outgoing_action(&row).cancels());
    }
    assert!(!OpRef::Reply("s".into()).cancels());
}

#[test]
fn an_expired_invoice_is_not_shown_as_received_until_the_chain_confirms_it() {
    // a key already used on the chain, and a recheck still to come
    let reused = IncomingRow { key_reused: true, abandoned: true, ..Default::default() };
    assert_eq!(incoming_words(&reused, Some(15), 3, false), (tr("cancelled: its key is already used by another copy of this wallet. Issue it again.", "отменён: его ключ уже использован другой копией этого кошелька. Выставьте заново.").to_string(), 2));
    let later = IncomingRow { rechecking: true, status: "waiting".into(), ..Default::default() };
    let said = incoming_words(&later, Some(15), 3, false).0;
    assert!(said.contains("earlier coins") || said.contains("прежние монеты"), "{said}");
    let mut row = IncomingRow { session_expired: true, ..Default::default() };
    let (waiting, status) = incoming_words(&row, Some(15), 3, false);
    assert!(waiting.contains("Check the payment"));
    assert_eq!(status, 2);
    row.status = "confirmed".into();
    row.kernel_height = Some(12);
    let (paid, status) = incoming_words(&row, Some(15), 3, false);
    assert!(paid.contains("received"));
    assert_eq!(status, 1);
    assert!(!OpRef::Reply("regular-s1".into()).cancels());
}

/// A busy chain layer makes the wallet answer "unknown" between two
/// "behind" answers. The mark keeps saying "catching up" for a short
/// while, with the numbers last known; it never keeps "at the tip", and
/// a silence longer than the hold is shown as it is.
#[test]
fn a_busy_chain_layer_does_not_make_the_mark_flicker() {
    let facts = |state: &str, wallet: Option<u64>, selected: Option<u64>| crate::sync::Facts {
        state: Some(state.into()), wallet_height: wallet, selected_height: selected,
        confirmed_time: selected.map(|_| 1_800_000_000), status_answered: true, ..Default::default()
    };
    let start = Instant::now();
    let mut last = None;
    let mut behind = facts("behind", Some(4_118_023), Some(4_120_705));
    steady_chain(&mut last, &mut behind, start);
    assert_eq!(behind.state.as_deref(), Some("behind"));

    // the layer is busy: the wallet knows only its own block
    let mut busy = facts("unknown", Some(4_118_090), None);
    steady_chain(&mut last, &mut busy, start + Duration::from_secs(3));
    assert_eq!((busy.state.as_deref(), busy.wallet_height, busy.selected_height), (Some("behind"), Some(4_118_090), Some(4_120_705)));
    assert_eq!(busy.confirmed_time, Some(1_800_000_000));
    let chain = busy.state.as_deref().map(|state| (state, busy.wallet_height, busy.selected_height));
    assert_eq!(chain_chip(chain, true, false, false).0, "CATCHING UP");

    // a round without any answer changes nothing
    let mut silent = crate::sync::Facts::default();
    steady_chain(&mut last, &mut silent, start + Duration::from_secs(6));
    assert_eq!(silent.state, None);
    assert!(last.is_some());

    // longer than the hold: said as it is, and forgotten
    let mut long = facts("unknown", Some(4_118_090), None);
    steady_chain(&mut last, &mut long, start + CHAIN_HOLD + Duration::from_secs(1));
    assert_eq!((long.state.as_deref(), long.selected_height), (Some("unknown"), None));
    assert_eq!(last, None);

    // "at the tip" is never remembered
    let mut tip = facts("at_tip", Some(4_120_705), Some(4_120_705));
    steady_chain(&mut last, &mut tip, start);
    let mut after = facts("unknown", Some(4_120_705), None);
    steady_chain(&mut last, &mut after, start + Duration::from_secs(3));
    assert_eq!(after.state.as_deref(), Some("unknown"));
    assert_eq!(chain_chip(Some(("unknown", after.wallet_height, None)), true, false, false).0, "CHECKING");
}

/// "VERIFIED" is not said while the wallet cannot yet send: neither
/// behind the tip nor while its old outputs are still looked for. Each
/// state says where the wallet is and what opens sending.
#[test]
fn the_mark_under_the_buttons_says_verified_only_when_the_wallet_can_send() {
    let (chip, good, line) = chain_chip(Some(("at_tip", Some(4_120_636), Some(4_120_636))), true, false, false);
    assert_eq!((chip, good), ("VERIFIED", true));
    assert!(line.contains("4120636") && line.contains("confirmed by public nodes"));
    let (chip, good, line) = chain_chip(Some(("at_tip", Some(4_120_636), Some(4_120_636))), true, true, false);
    assert_eq!((chip, good), ("SEARCHING", false));
    assert!(line.contains("4120636") && line.contains("looking for earlier money"));
    let (chip, good, line) = chain_chip(Some(("behind", Some(4_120_636), None)), true, true, false);
    assert_eq!((chip, good), ("CATCHING UP", false));
    assert!(line.contains("block 4120636") && line.contains("waiting for the tip") && !line.contains("—"));
    let (chip, good, line) = chain_chip(Some(("behind", Some(4_118_023), Some(4_120_705))), true, false, false);
    assert_eq!((chip, good), ("CATCHING UP", false));
    assert!(line.contains("4118023 of 4120705") && line.contains("2682 to go"));
    assert_eq!(chain_chip(Some(("other", None, None)), false, false, false).0, "NO CHAIN");
    assert_eq!(chain_chip(Some(("other", None, None)), true, false, false).0, "CHECKING");
    assert_eq!(chain_chip(None, true, false, false).0, "NO DATA");
    for case in [chain_chip(Some(("other", None, None)), true, true, false), chain_chip(None, true, false, false), chain_chip(Some(("behind", None, None)), true, false, false)] {
        assert!(!case.1);
    }
}
