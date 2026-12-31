use super::*;

#[test]
fn amounts_finer_than_a_nanogrin_are_never_rounded() -> crate::checked::TestResult {
    use crate::checked::CheckedError;
    for text in ["0.1234567891", "0,1234567891"] {
        assert_eq!(parse_amount(text).checked_error()?, AmountError::TooPrecise);
    }
    Ok(())
}

#[test]
fn a_late_cancellation_does_not_clear_another_payment() {
    let mut flow = Flow {
        send: Some(SendFlow { op: "new".into(), slate_id: None }),
        release: Some("held".into()),
        ..Flow::default()
    };
    forget_cancelled(&mut flow, "old");
    assert!(flow.send.is_some() && flow.release.is_some());
    forget_cancelled(&mut flow, "new");
    assert!(flow.send.is_none() && flow.release.is_some());
}

#[test]
fn tor_retry_follows_the_payment_until_confirmation() -> Result<(), Box<dyn std::error::Error>> {
    use sheets::{set_tor_retry, TorRetry};
    use slint::Model;
    crate::keys_tests::window()?;
    let app = App::new()?;
    let row = |op: &str, made: u64| SendRow {
        op: op.into(), made: Some(made), state: "prepared".into(), amount: 1_000_000_000,
        fee: 23_000_000, ..SendRow::default()
    };
    let view = |sends| View {
        sends,
        onion_sends: vec![("a".into(), true, String::new()), ("b".into(), true, String::new())],
        history_loaded: true, history_tip: Some(20), k_conf: 10, ..View::default()
    };
    apply(&app, view(vec![row("a", 1)]));
    set_tor_retry(&app, "a", Some(TorRetry::Sending));
    apply(&app, view(vec![row("a", 1), row("b", 2)]));
    let line = |op: &str| app.get_all_ops().iter().find(|l| l.operation_id == op).ok_or("missing row");
    assert!(line("a")?.retry_pending);
    assert!(!line("b")?.retry_pending);
    set_tor_retry(&app, "a", Some(TorRetry::Refused("offline".into())));
    apply(&app, view(vec![row("b", 2), row("a", 1)]));
    assert_eq!(line("a")?.retry_note.as_str(), "offline");
    assert!(line("b")?.retry_note.is_empty());
    for resolved in [
        SendRow { held: true, ..row("a", 1) },
        SendRow { state: "finalized".into(), signed: true, ..row("a", 1) },
        SendRow { state: "cancelled".into(), ..row("a", 1) },
    ] {
        apply(&app, view(vec![resolved, row("b", 2)]));
        assert!(!line("a")?.tor_failed && line("a")?.retry_note.is_empty());
        assert!(line("b")?.tor_failed);
    }
    let confirmed = SendRow { state: "confirmed".into(), kernel_height: Some(12), ..row("a", 1) };
    apply(&app, view(vec![row("b", 2), confirmed]));
    set_tor_retry(&app, "a", Some(TorRetry::Refused("late".into())));
    assert!(app.get_all_ops().iter().all(|l| l.retry_note.is_empty() && !l.retry_pending));
    assert!(with(|f| f.tor_retries.is_empty()));
    Ok(())
}

/// "All payments" offers the Slatepack text again only where the wallet
/// can give it: a payment prepared by hand that still waits for its
/// reply. Not one sent to a contact, not a signed one, not an invoice.
#[test]
fn the_text_is_offered_again_only_where_there_is_one() -> Result<(), Box<dyn std::error::Error>> {
    use slint::Model;
    crate::keys_tests::window()?;
    let app = App::new()?;
    let row = |op: &str, state: &str, to: Option<&str>, invoice: bool, locked: bool| SendRow {
        op: op.into(), state: state.into(), amount: 1_000_000_000, fee: 23_000_000, held: false, invoice, locked, session_expired: false, to: to.map(str::to_string), kernel_height: None, signed: false,
        made: None,
        slate_id: String::new(),
        replaces: None,
        replaced_by: None,
        direct: false,
        ..SendRow::default()
    };
    let same = || View {
        sends: vec![
            row("a", "prepared", None, false, false),
            row("b", "prepared", Some("key"), false, false),
            SendRow { kernel_height: Some(5), ..row("c", "confirmed", None, false, false) },
            row("d", "prepared", None, true, false),
            row("e", "prepared", None, false, true),
            SendRow { made: Some(8), ..row("g", "cancelled", None, false, false) },
        ],
        incoming: vec![IncomingRow { value: 5, status: "confirmed".into(), slate_id: "f".into(), kernel_height: Some(9), ..IncomingRow::default() }],
        found: vec![FoundRow { value: 3, height: 7, ..FoundRow::default() }],
        history_tip: Some(20),
        k_conf: 10,
        history_loaded: true,
        ..View::default()
    };
    apply(&app, same());
    // O49: by time, whatever the kind. What is still under way stands
    // on top (e, d, b, a); then the incoming payment in block 9, the
    // cancelled one made at block 8, the money without a record in
    // block 7, the payment in block 5.
    let lines: Vec<(String, bool)> = app.get_all_ops().iter().map(|o| (o.amount.to_string(), o.show)).collect();
    let shown: Vec<bool> = lines.iter().map(|l| l.1).collect();
    // O55: the one sent to a contact (b) opens from its line as well - to be cancelled there
    assert_eq!(shown, vec![false, false, true, true, false, false, false, false]);
    assert_eq!(lines.get(4).map(|l| l.0.as_str()), Some("+0.000000005"));
    assert_eq!(lines.get(6).map(|l| l.0.as_str()), Some("+0.000000003"), "money that came with no record has its line");
    assert_eq!(app.get_all_ops().iter().nth(6).map(|o| o.sub.to_string()).as_deref(), Some("in a block · the wallet is catching up with the tip · no payment record"), "this wallet is not at the tip");
    assert_eq!(with(|f| f.op_rows.get(3).cloned()), Some(OpRef::Send("a".into())));
    assert_eq!((app.get_ops_hidden(), app.get_op_contacts().iter().count()), (0, 0));
    // O50: hidden through block 7, the two that ended by then are left
    // out of the lists and counted; what is under way and what came
    // after stay, each with the same way back to its text
    apply_with_history_cutoff(&app, same(), 7);
    let amounts: Vec<String> = app.get_all_ops().iter().map(|o| o.amount.to_string()).collect();
    assert_eq!((amounts.len(), app.get_ops_hidden()), (6, 2), "{amounts:?}");
    assert!(!amounts.contains(&"+0.000000003".to_string()));
    assert_eq!(with(|f| f.op_rows.get(3).cloned()), Some(OpRef::Send("a".into())));
    // the table: the block in digits or a dash, and the direction
    let first = app.get_all_ops().iter().next().map(|o| (o.block.to_string(), o.incoming));
    let fifth = app.get_all_ops().iter().nth(4).map(|o| (o.block.to_string(), o.incoming));
    assert_eq!((first, fifth), (Some(("—".to_string(), false)), Some(("9".to_string(), true))));
    Ok(())
}

/// O67: a starting point more than 30 000 blocks below the checked
/// chain is offered anew under "Waiting for you" - and no longer once
/// one was made in this opening. Nothing is made without the owner.
#[test]
fn an_old_starting_point_is_offered_anew() -> Result<(), Box<dyn std::error::Error>> {
    use slint::Model;
    crate::keys_tests::window()?;
    let app = App::new()?;
    let says = |words: &str| crate::sync::Facts { answered: true,
        chain: crate::sync::Part { configured: true, phase: "ready".into(), problem: words.into(), ..crate::sync::Part::default() },
        checkpoint: checkpoint::Summary::read(&json!({"origin":"release"})),
        ..crate::sync::Facts::default() };
    let offered = |app: &App| app.get_waiting().iter().filter(|w| w.who == "Starting point").map(|w| (w.what.to_string(), w.action.to_string())).collect::<Vec<_>>();
    apply(&app, View { sync: says("headers verified to 4150000 from a release starting point (4115520)"), ..View::default() });
    assert_eq!(offered(&app), [("is 34 480 blocks below the checked chain — with a new one the wallet opens faster next time".to_string(), "Make a new point".to_string())]);
    assert_eq!(with(|f| f.waits.iter().filter(|w| matches!(w, Wait::Point(34_480))).count()), 1);
    // Exactly 30,000 blocks behind must not trigger the offer.
    apply(&app, View { sync: says("headers verified to 4145520 from a release starting point (4115520)"), ..View::default() });
    assert!(offered(&app).is_empty());
    apply(&app, View { sync: says("headers verified to 4140000 from a release starting point (4115520)"), ..View::default() });
    assert!(offered(&app).is_empty());
    apply(&app, View { sync: says("headers verified to 4120000 from a release starting point (4115520)"), ..View::default() });
    assert!(offered(&app).is_empty());
    // made in this opening: not offered again, though the chain process still counts from the old one
    with(|f| f.point_made = true);
    apply(&app, View { sync: says("headers verified to 4150000 from a release starting point (4115520)"), ..View::default() });
    assert!(offered(&app).is_empty());
    Ok(())
}

/// O65: the check code is shown only as six of the wallet's own words;
/// and the address a payment names is said against the saved one.
#[test]
fn the_check_code_and_the_address_of_a_payment() {
    assert_eq!(code_line(&json!({"words": ["able", "bird", "cat", "dog", "egg", "fox"]})), "able – bird – cat – dog – egg – fox");
    for bad in [json!({"words": ["able", "bird", "cat", "dog", "egg"]}), json!({"words": ["able", "bird", "cat", "dog", "egg", "<b>"]}), json!({"words": ["able", "bird", "cat", "dog", "egg", ""]}), json!({})] {
        assert_eq!(code_line(&bad), "", "{bad}");
    }
    assert_eq!(address_note(None, false, "grin1a"), "Address declared in the payment");
    assert_eq!(address_note(Some("grin1a"), false, "grin1a"), "Address declared in the payment");
    assert_eq!(address_note(Some("grin1a"), true, "grin1a"), "The address of the payment is the one you checked with this contact");
    assert_eq!(address_note(Some("grin1a"), false, "grin1b"), "The payment names another address than the one saved for this contact");
    assert!(address_note(Some("grin1a"), true, "grin1b").starts_with("Careful: the payment names another address"));
}

/// O64: the text pasted for an invoice made here has to be a payer's
/// answer, and in the window of an invoice - the answer to that one.
#[test]
fn the_answer_to_an_invoice_is_checked_before_the_wallet_is_asked() {
    let id = || Some("aa".to_string());
    assert_eq!(invoice_answer(Some("I2"), id(), Some("aa")), Ok("aa".to_string()));
    assert_eq!(invoice_answer(Some("I2"), id(), None), Ok("aa".to_string()));
    assert_eq!(invoice_answer(Some("I2"), id(), Some("bb")), Err("This answers another invoice"));
    assert_eq!(invoice_answer(Some("I2"), None, None), Err("The answer does not name its invoice"));
    for stage in [Some("S1"), Some("S2"), Some("I1"), Some("unknown"), None] {
        assert_eq!(invoice_answer(stage, id(), Some("aa")), Err("This is not a payer's answer to an invoice"), "{stage:?}");
    }
}

/// O63: a list of contacts typed as two columns: keys and addresses go
/// line to line, empty key lines are passed over, an address may be
/// missing; a wrong line is named and then nothing is asked at all.
#[test]
fn a_list_of_contacts_is_read_line_to_line() {
    let address = address_of_key(&[7; 32], false);
    let address = address.as_str();
    assert_eq!(contact_address_key(address, false), Ok("07".repeat(32)));
    assert_eq!(contact_address_key(address, true), Err("An address of the other network"));
    let list = contact_list("npub1aa\n\n  npub1bb  \nnpub1cc", &format!("\nunused\n{address}\n"), false);
    assert!(list.is_ok(), "{list:?}");
    let list = list.unwrap_or_default();
    let seen: Vec<(String, bool)> = list.iter().map(|p| (text(p, "npub").unwrap_or_default(), p.get("address").is_some())).collect();
    assert_eq!(seen, [("npub1aa".to_string(), false), ("npub1bb".to_string(), true), ("npub1cc".to_string(), false)]);
    assert_eq!(contact_list("npub1aa\nkey", "", false), Err("Line 2: a message key starts with npub1".to_string()));
    assert_eq!(contact_list("npub1aa\nnpub1bb", "\ngrin1broken", false), Err("Line 2: the address is broken or of the other network".to_string()));
    assert_eq!(contact_list("npub1aa", address, true), Err("Line 1: the address is broken or of the other network".to_string()), "an address of the other network");
    assert_eq!(contact_list(" \n", address, false), Err("There is no message key in the list".to_string()));
    let many = "npub1x\n".repeat(201);
    assert_eq!(contact_list(&many, "", false), Err("At most 200 contacts at once".to_string()));
    assert_eq!(contact_list(&"npub1x\n".repeat(200), "", false).map(|l| l.len()), Ok(200));
}

/// O73: what a "?" says opens in the help window, never as small print
/// under the thing; the details are a window too, not a card that
/// unfolds below the fold; the state stands above the money.
#[test]
fn help_and_details_open_in_windows_of_their_own() {
    let files = [
        crate::APP_SLINT,
        include_str!("../../ui/flows.slint"),
        include_str!("../../ui/pages.slint"),
        include_str!("../../ui/parts.slint"),
        include_str!("../../ui/send.slint"),
        include_str!("../../ui/outputs.slint"),
        include_str!("../../ui/receive.slint"),
        include_str!("../../ui/contact-forms.slint"),
    ];
    for text in files {
        for (at, _) in text.match_indices("Ask {") {
            let rest = text.get(at..).unwrap_or_default();
            let one = rest.get(..rest.find('}').unwrap_or(rest.len())).unwrap_or_default();
            assert!(one.contains("title:") && one.contains("text:"), "an Ask without its words: {one}");
        }
        for unfolding in ["ask.open", "if root.asked", "if root.point-asked", "if root.parts-asked"] {
            assert!(!text.contains(unfolding), "an answer that unfolds in place: {unfolding}");
        }
        assert!(!text.contains("sync-details"), "the details unfold in the page");
    }
    let app = files[0];
    assert!(app.contains("if Help.open: Rectangle"));
    assert!(app.contains("root.sheet == 15: SyncSheet"));
    assert!(app.contains("root.sheet == 16: SettingsSheet"));
    // the state is the first thing in the balance card, above "Available"
    let card = app.get(app.find("component BalanceCard").unwrap_or(0)..).unwrap_or_default();
    let (state, money) = (card.find("root.verified-chip").unwrap_or(usize::MAX), card.find("@tr(\"Available\")").unwrap_or(0));
    assert!(state < money);
    // the top row: the settings and the lock, nothing else
    assert!(!app.contains("Btn { text: Settings.russian ? \"RU\" : \"EN\""));
}

#[test]
fn old_outputs_rescan_acknowledgement_keeps_the_wallet_open() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let left = std::rc::Rc::new(std::cell::Cell::new(false));
    let left_event = left.clone();
    app.on_leave(move || left_event.set(true));
    app.set_page(1);
    finish_output_rescan(&app, Some(&json!({"state":"done"})));
    assert!(!app.get_search_active());
    assert!(!app.get_search_feedback().is_empty());
    app.set_search_submitting(true);
    finish_output_rescan(&app, Some(&json!({"state":"reading", "next":0})));
    assert!(app.get_search_active());
    assert!(!app.get_search_submitting());
    assert_eq!(app.get_page(), 1);
    assert!(!left.get(), "scanning outputs cannot lock the wallet");
    Ok(())
}

/// Contact actions remain available from the full-width conversation,
/// with a separate confirmation for deletion. Verification settings
/// stay in Settings.
#[test]
fn contacts_and_their_conversation_are_laid_out_as_agreed() -> crate::checked::TestResult {
    use crate::checked::Checked;
    let app = crate::APP_SLINT.replace("\r\n", "\n");
    let pages = include_str!("../../ui/pages.slint");
    let panel = app.get(app.find("component ConversationCard").unwrap_or(0)..).unwrap_or_default();
    let panel = panel.get(..panel.find("\n}\n").unwrap_or(panel.len())).unwrap_or_default();
    for sign in ["@tr(\"Send GRIN\")", "Icons.edit; text: @tr(\"Change the contact's details\")", "Icons.trash; text: @tr(\"Delete the contact…\")"] {
        assert!(panel.contains(sign), "{sign}");
    }
    assert!(!panel.contains("Sign {"), "the five signs of O63 are gone");
    assert!(panel.contains("menu := PopupWindow") && pages.contains("menu := PopupWindow"));
    assert!(!panel.contains("root.remove("), "a contact is never deleted without the window");
    assert!(app.contains("root.remove-asking >= 0 && root.remove-asking < root.contacts.length: Rectangle"));
    assert_eq!(app.matches("ask-remove(i) => { root.remove-asking = i; }").count(), 1, "the main screen asks in the window");
    assert!(!app.contains("ask-remove(i) => { root.contact-remove"));
    assert!(app.contains("root.menu-for >= 0 && root.menu-for < root.contacts.length: Rectangle"));
    let link = app.get(app.find("component LinkCard").unwrap_or(0)..).unwrap_or_default();
    let link = link.get(..link.find("\n}\n").unwrap_or(link.len())).unwrap_or_default();
    assert!(!link.contains("make-point"), "the own point is not on the main screen");
    let sync = app.get(app.find("component SyncSheet").unwrap_or(0)..).unwrap_or_default();
    let sync = sync.get(..sync.find("\n}\n").unwrap_or(sync.len())).unwrap_or_default();
    let settings = app.split("component SettingsSheet inherits Sheet").nth(1).checked()?.split("\n}\n").next().checked()?;
    // Recovery keeps the message key and the contact book; of the
    // checkpoint tools only what earlier versions left behind is undone there
    let actions = ["remove-waypoint", "decline-transfer", "retry-transfer"];
    for action in actions {
        assert!(settings.contains(&format!("root.{action}()")));
        assert!(!sync.contains(action));
    }
    for gone in ["recheck-history", "choose-comparison", "make-point", "save-checkpoint", "restore-release", "import-checkpoint", "rescan-outputs"] {
        assert!(!settings.contains(gone), "{gone} is back in Settings");
    }
    // And "Look for a copy on Nostr"
    assert!(settings.contains("Marketplace.backup(\"look\", false)"));
    // Each action is a row that says what it does under its name
    assert!(settings.matches("LinkRow {").count() >= actions.len() + 2, "the actions, the book and the copy on Nostr");
    assert!(settings.matches("detail: @tr(").count() >= actions.len() + 2);
    Ok(())
}

/// The host starts at zero on unlock, including when delivery beats the first UI refresh.
#[test]
fn new_messages_are_counted_from_what_was_seen() {
    let mut seen = std::collections::BTreeMap::<String, ReadMark>::new();
    assert_eq!(unread(&mut seen, "a", 4), 4, "arrivals before the first refresh are unread");
    seen.entry("a".into()).or_default().acknowledge(4);
    assert_eq!(unread(&mut seen, "a", 4), 0);
    assert_eq!(unread(&mut seen, "a", 6), 2);
    seen.entry("a".into()).or_default().acknowledge(5);
    assert_eq!(unread(&mut seen, "a", 6), 1, "older list cannot acknowledge the newer message");
    seen.entry("a".into()).or_default().acknowledge(7);
    assert_eq!(unread(&mut seen, "a", 6), 0, "a summary behind the actual display is harmless");
    assert_eq!(unread(&mut seen, "a", 8), 1);
    assert_eq!(unread(&mut seen, "a", 3), 3, "a new session starts at zero");
    seen.entry("a".into()).or_default().acknowledge(3);
    assert_eq!(unread(&mut seen, "a", 5), 2);
    assert_eq!(unread(&mut seen, "b", 9), 9);
}

#[test]
fn external_spend_details_follow_the_same_block_across_history_polls() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_page(1);
    let poll = |spent_elsewhere| apply_view::apply_with_history_cutoff(&app, View {
        history_loaded: true,
        history_tip: Some(120),
        spent_elsewhere,
        ..Default::default()
    }, 0);
    let spend: (u64, u64, u64) = (105, 1_230_000_000, 1);
    let other = (spend.0 + 1, spend.1, spend.2);
    poll(vec![spend]);
    app.set_op_detail(0);
    poll(vec![spend]);
    assert_eq!(app.get_op_detail(), 0);
    poll(vec![spend, other]);
    assert_eq!(app.get_op_detail(), 1);
    apply_view::apply_with_history_cutoff(&app, View::default(), 0);
    assert_eq!(app.get_op_detail(), 1, "temporary history failure uses the cached row");
    poll(vec![other]);
    assert_eq!(app.get_op_detail(), -1, "same amount in another block is not this row");
    for revised in [(spend.0, spend.1 + 1, spend.2), (spend.0, spend.1, spend.2 + 1)] {
        poll(vec![spend]);
        app.set_op_detail(0);
        poll(vec![revised]);
        assert_eq!(app.get_op_detail(), -1, "the block total has changed");
    }
    Ok(())
}

#[test]
fn wallet_switch_forgets_notices_and_pending_publication() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let activity = app.global::<crate::ui::Activity>();
    activity.set_open(0);
    notices::note(&app, notices::BOOK, "private", "");
    assert_eq!(activity.get_journal().row_count(), 1);
    let market = app.global::<crate::ui::Marketplace>();
    market.set_retry_text("draft".into());
    market.set_publication_token("old".into());
    market.set_publish_kind("withdraw".into());
    market.set_publish_state("accepted".into());
    notices::publication(&app);
    assert_eq!(activity.get_board(), 1);
    let commands = app.global::<crate::ui::Commands>();
    commands.set_text("pay Alice 1".into());
    commands.set_open(true);
    commands.set_invoice_amount("1".into());
    app.set_flow_kind(2);
    app.set_all_ops(model(vec![OpLine::default()]));
    app.set_op_detail(0);
    with(|f| {
        f.switch_to = Some((0, OpenMode::Restore));
        f.point_made = true;
        f.auto_pending = true;
        f.replies.insert("s".into(), "old reply".into());
        f.issued = Some("invoice".into());
    });
    assert!(matches!(begin_lock(Some(&app)), Some((0, OpenMode::Restore))));
    assert!(with(|f| !f.point_made && !f.auto_pending && f.replies.is_empty()));
    assert!(with(|f| {
        f.send.is_none() && f.issued.is_none() && f.invoice_pending.is_none()
            && !f.contact_cards.iter().any(|card| card.can_cancel)
            && !f.waits.iter().any(|wait| matches!(wait, Wait::Sign(_) | Wait::Reply(_) | Wait::Sent(_)))
    }));
    // Even without a receipt, the next attempt is a plain lock.
    assert!(begin_lock(Some(&app)).is_none());
    assert!(!commands.get_open());
    assert!(commands.get_text().is_empty() && commands.get_invoice_amount().is_empty());
    assert_eq!(app.get_flow_kind(), 0);
    assert_eq!(app.get_op_detail(), -1);
    assert_eq!(app.get_all_ops().row_count(), 0);
    assert_eq!(activity.get_open(), -1);
    assert_eq!(activity.get_journal().row_count(), 0);
    assert_eq!((activity.get_book(), activity.get_contacts(), activity.get_board()), (0, 0, 0));
    assert!(market.get_retry_text().is_empty());
    assert!(market.get_publication_token().is_empty());
    Ok(())
}

#[test]
fn signed_invoice_notice_expires_on_its_block_timeout_or_lock() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let start = Instant::now();
    let row = |id: &str| IncomingRow { slate_id: id.into(), kernel_height: Some(7), ..Default::default() };
    show_signed_notice(&app, "first".into(), start);
    let next = start + Duration::from_secs(1);
    show_signed_notice(&app, "next".into(), next);
    expire_signed_notice(&app, start + SIGNED_NOTICE_TIME, &[row("first")]);
    assert!(!app.get_signed_notice().is_empty());
    app.set_wait_note("A separate payment error".into());
    apply(&app, View { incoming: vec![row("next")], history_loaded: true, ..Default::default() });
    assert!(app.get_signed_notice().is_empty());
    assert_eq!(app.get_wait_note(), "A separate payment error");
    show_signed_notice(&app, "offline".into(), next);
    expire_signed_notice(&app, next + SIGNED_NOTICE_TIME, &[]);
    assert!(app.get_signed_notice().is_empty());
    show_signed_notice(&app, "closing".into(), next);
    end_session(Some(&app));
    assert!(app.get_signed_notice().is_empty());
    Ok(())
}

#[test]
fn incoming_history_tracks_late_inclusion_reorg_and_reconnect() {
    let mut row = IncomingRow { abandoned: true, status: "preliminary".into(),
        kernel_height: Some(100), ..IncomingRow::default() };
    let late = incoming_words(&row, Some(101), 3, false);
    assert!(late.0.contains("2"), "{late:?}");
    assert_eq!(late.1, 2);
    row.abandoned = false;
    row.status = "confirmed".into();
    assert_eq!(incoming_words(&row, Some(110), 3, false).1, 1);
    assert_eq!(incoming_words(&row, Some(110), 3, true).1, 0);
    row.abandoned = true;
    row.kernel_height = None;
    assert_eq!(incoming_words(&row, Some(99), 3, false).0, tr("abandoned", "брошен"));
}

#[test]
fn incoming_badges_survive_hidden_chats_and_missing_refreshes() -> Result<(), Box<dyn std::error::Error>> {
    use slint::Model;
    crate::keys_tests::window()?;
    let app = App::new()?;
    wire_chat_reader(&app);
    notices::wire(&app);
    let activity = app.global::<crate::ui::Activity>();
    let viewport = app.global::<crate::ui::ChatRead>();
    let reported_visible = || viewport.invoke_displayed("Alice".into(), viewport.get_watermark());
    app.set_page(4);
    app.set_sheet(14);
    let contact = |key: &str| ContactRec {
        key: key.into(), npub: String::new(), shown: key.into(), raw_name: key.into(),
        glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(), address: None, checked: false,
        phrase: contact_phrase::Phrase::Unavailable,
    };
    let view = |summaries| View {
        contacts_known: true,
        contacts: ["Alice", "Bob", "Chris"].into_iter().map(contact).collect(),
        summaries, chat: Some(("Alice".into(), Vec::new())), ..View::default()
    };
    let summary = |key: &str, count, last_at, received| ConversationSummary {
        preview: None,
        key: key.into(), count, last_at, received: Some(received), revision: None,
    };
    with(|f| f.chat = Some("Alice".into()));
    apply(&app, view(Some(vec![summary("Alice", 100, 1, 0)])));
    assert_eq!(app.get_unread_contacts(), 0);
    apply(&app, view(Some(vec![summary("Alice", 100, 2, 2), summary("Bob", 1, 3, 0), summary("Chris", 1, 4, 0)])));
    assert_eq!(app.get_contacts().iter().map(|c| c.unread).collect::<Vec<_>>(), [2, 0, 0]);
    apply(&app, view(None));
    assert_eq!(app.get_unread_contacts(), 2);
    apply(&app, View::default());
    assert_eq!(app.get_contacts().iter().map(|c| c.unread).collect::<Vec<_>>(), [2, 0, 0],
        "a failed address-book read keeps all three contacts and the unread badge");
    app.set_sheet(0);
    apply(&app, view(None));
    assert_eq!(app.get_unread_contacts(), 2, "a hidden window cannot clear the badge");
    app.show()?;
    apply(&app, view(None));
    assert_eq!(app.get_unread_contacts(), 2, "a visible window alone cannot clear the badge");
    app.global::<crate::ui::Settings>().set_choose_language(true);
    let mut covered = view(None);
    covered.chat = Some(("Alice".into(), vec![(false, 1, "first".into(), String::new())]));
    covered.chat_received = Some(1);
    apply(&app, covered);
    reported_visible();
    assert_eq!(app.get_unread_contacts(), 2, "an overlay covers the loaded conversation");
    app.global::<crate::ui::Settings>().set_choose_language(false);
    let mut displayed = view(None);
    displayed.chat = Some(("Alice".into(), vec![(false, 1, "first".into(), String::new())]));
    displayed.chat_received = Some(1);
    apply(&app, displayed);
    #[cfg(target_os = "android")]
    {
        reported_visible();
        assert_eq!(app.get_unread_contacts(), 2, "Android retains the badge until the Activity is ready");
        crate::mobile_visibility::focus_test_surface();
    }
    reported_visible();
    assert_eq!(app.get_unread_contacts(), 1, "the second incoming message was not in that snapshot");
    assert_eq!(activity.get_contacts(), 1, "the journal still covers the second message");
    let mut displayed = view(None);
    displayed.chat = Some(("Alice".into(), vec![(false, 1, "first".into(), String::new()), (false, 2, "second".into(), String::new())]));
    displayed.chat_received = Some(2);
    apply(&app, displayed);
    reported_visible();
    assert_eq!(app.get_unread_contacts(), 0, "reading the conversation cleared its badge");
    assert_eq!(activity.get_contacts(), 0, "no need to open the journal");
    // No intervening refresh after reading. Both new notices must appear.
    apply(&app, view(Some(vec![summary("Alice", 101, 5, 3), summary("Bob", 2, 6, 1)])));
    assert_eq!(activity.get_contacts(), 2);
    let mut next = view(None);
    next.chat_received = Some(3);
    next.chat = Some(("Alice".into(), vec![(false, 5, "third".into(), String::new())]));
    apply(&app, next);
    reported_visible();
    assert_eq!(activity.get_contacts(), 1, "Bob remains unread");
    assert_eq!(app.get_unread_contacts(), 1);
    activity.invoke_seen(1);
    assert_eq!(activity.get_contacts(), 0);
    assert_eq!(activity.get_journal().row_count(), 3, "reading preserves the journal");
    assert_eq!(app.get_unread_contacts(), 1, "opening the journal does not read Bob's chat");
    apply(&app, view(Some(vec![summary("Alice", 1, 7, 4), summary("Bob", 3, 8, 2)])));
    for i in 3..=103 {
        apply(&app, view(Some(vec![summary("Alice", 1, 7, 4), summary("Bob", i, 8, i)])));
    }
    notices::displayed(&app, "Bob", 103, 0);
    assert_eq!(activity.get_contacts(), 1, "a full journal cannot read Alice's notice");
    book::cleared_conversation(&app, "Alice");
    assert_eq!(activity.get_contacts(), 0);
    apply(&app, view(Some(vec![summary("Alice", 1, 9, 1)])));
    assert_eq!(activity.get_contacts(), 1, "first arrival immediately after clearing");
    assert_eq!(app.get_unread_contacts(), 1);
    app.hide()?;
    Ok(())
}

#[test]
fn contact_confirmations_and_invoice_target_do_not_cross_refresh_or_lock() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let view = |key: &str| View {
        contacts_known: true,
        contacts: vec![ContactRec {
            key: key.into(), npub: String::new(), shown: "Same name".into(), raw_name: "Same name".into(),
            glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(), address: None,
            checked: false, phrase: contact_phrase::Phrase::Unavailable,
        }],
        ..View::default()
    };
    apply(&app, view("first"));
    app.set_menu_for(0);
    app.set_remove_asking(0);
    app.set_clear_asking(0);
    app.set_clear_notify(true);
    apply(&app, View::default());
    apply(&app, view("first"));
    assert_eq!((app.get_menu_for(), app.get_remove_asking(), app.get_clear_asking()), (0, 0, 0));
    apply(&app, view("second"));
    assert_eq!((app.get_menu_for(), app.get_remove_asking(), app.get_clear_asking()), (-1, -1, -1));
    assert!(!app.get_clear_notify());

    payment_request::wire(&app);
    let selected = app.global::<crate::ui::InvoiceFor>();
    app.set_sheet(4);
    app.set_identity_made(true);
    assert!(payment_request::for_contact(&app, "second"));
    assert!(selected.get_by_chat());
    app.set_identity_made(false);
    selected.invoke_issue("1".into());
    assert!(!app.get_sheet_error().is_empty() && !app.get_sheet_busy());
    assert!(!payment_request::for_contact(&app, "removed"));
    assert!(selected.get_contact_key().is_empty() && selected.get_name().is_empty());
    assert!(payment_request::for_contact(&app, "second"));
    assert!(!selected.get_by_chat());
    app.set_identity_made(true);
    selected.invoke_issue("1".into());
    assert_eq!(app.get_sheet_error(), tr("Add a wallet address to this contact or choose Slatepack.", "Добавьте контакту адрес кошелька или выберите Slatepack."));
    assert!(payment_request::for_contact(&app, "second"));
    selected.invoke_issue("1".into());
    assert!(!app.get_sheet_busy(), "no host must not leave the request spinning");
    app.set_clear_asking(0);
    app.set_chat_name("second".into());
    app.set_address_full("previous".into());
    app.set_verified_good(true);
    end_session(Some(&app));
    assert_eq!(app.get_clear_asking(), -1);
    assert!(app.get_chat_name().is_empty() && app.get_address_full().is_empty());
    assert!(selected.get_contact_key().is_empty() && selected.get_name().is_empty());
    assert!(!app.get_verified_good() && !app.get_identity_made());
    Ok(())
}

/// The owner saw the zero vanish and the words change with every block.
#[test]
fn a_new_block_leaves_the_money_and_the_words_as_they_were() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_page(1);
    let view = |state: Option<&str>, wallet: u64, selected: u64, balance| {
        let mut v = View { signing_wait: SigningWait::Ready, balance, ..View::default() };
        v.sync.answered = true;
        v.sync.status_answered = state.is_some();
        v.sync.chain.configured = true;
        v.sync.chain.phase = "ready".into();
        v.sync.state = state.map(Into::into);
        v.sync.wallet_height = state.map(|_| wallet);
        v.sync.selected_height = state.map(|_| selected);
        v.sync.confirmed_time = state.map(|_| 1);
        v
    };
    let zero = Some((0, 0, 0, false));
    let money = app.global::<crate::ui::Money>();
    let lamps = app.global::<crate::ui::Lamps>();
    let settled = || app.get_verified_good() || app.get_verified_calm();
    // before the first finished check a zero is not said
    apply(&app, view(Some("behind"), 19, 20, zero));
    assert!(!money.get_known() && !settled() && money.get_looking());
    assert_eq!(app.get_balance().as_str(), amount(0), "a zero with a search beside it, not a dash");
    let found = || app.global::<crate::ui::Scene>().get_found_turn();
    // a round in which nobody answered is not the end of the search
    apply(&app, View { signing_wait: SigningWait::Ready, ..View::default() });
    assert!(money.get_looking() && found() == 0);
    apply(&app, view(Some("at_tip"), 20, 20, zero));
    assert!(money.get_known() && app.get_verified_good());
    assert_eq!(found(), 1, "now it is found out");
    let said = app.get_balance();
    assert!(!money.get_looking());
    let blocks = || app.global::<crate::ui::Scene>().get_block_turn();
    assert_eq!(blocks(), 0, "the first check is not a new block");
    for (what, next) in [
        ("a block behind", view(Some("behind"), 20, 21, zero)),
        ("no answer", view(None, 0, 0, None)),
        ("the money not read", view(Some("behind"), 20, 21, None)),
        ("nobody answered", View { signing_wait: SigningWait::Ready, ..View::default() }),
        ("busy with the block", view(Some("unknown"), 21, 0, None)),
    ] {
        apply(&app, next);
        assert!(money.get_known() && !money.get_looking() && settled() && lamps.get_chain_verified(), "{what}");
        assert_eq!(app.get_balance(), said, "{what}");
        assert!(!app.get_verified_good(), "{what}: nothing is certified ahead of the check");
        assert_eq!(blocks(), 0, "{what}: the block has not found its place yet");
    }
    apply(&app, view(Some("at_tip"), 21, 21, zero));
    assert_eq!(blocks(), 1);
    apply(&app, view(Some("at_tip"), 21, 21, zero));
    assert_eq!(blocks(), 1, "one block falls once");
    assert!(app.get_verified_good() && app.get_balance() == said);
    // far behind is said at once in the header; the amount stays where it was
    apply(&app, view(Some("behind"), 21, 40, zero));
    assert!(!settled() && !lamps.get_chain_verified());
    assert!(money.get_known() && !money.get_looking() && app.get_balance() == said);
    // money found earlier outlives every answer that is not a checked one
    apply(&app, view(Some("at_tip"), 40, 40, Some((5_000_000_000, 0, 0, false))));
    let said = app.get_balance();
    for next in [view(Some("behind"), 40, 90, zero), view(None, 0, 0, None), view(Some("unknown"), 40, 0, None), View::default()] {
        apply(&app, next);
        assert!(money.get_known() && app.get_balance() == said);
    }
    apply(&app, view(Some("at_tip"), 90, 90, zero));
    assert_eq!(app.get_balance().as_str(), amount(0), "a checked zero is said");
    Ok(())
}

#[test]
fn a_search_begun_anew_keeps_the_totals_and_shows_its_progress() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let money = app.global::<crate::ui::Money>();
    money.set_concealed(true);
    apply(&app, View { balance: Some((1, 2, 3, false)), ..View::default() });
    assert!(money.get_known() && money.get_has_reserved());
    apply(&app, View { balance: Some((0, 0, 0, true)), ..View::default() });
    assert!(money.get_searching() && money.get_looking() && money.get_known(), "a search begun anew does not take the money away");
    assert!(money.get_has_reserved());
    apply(&app, View::default());
    assert!(!money.get_searching() && money.get_concealed());
    Ok(())
}

#[test]
fn glaux_inserted_before_an_open_nostr_chat_does_not_redirect_payment() -> Result<(), Box<dyn std::error::Error>> {
    use slint::Model;
    crate::keys_tests::window()?;
    let app = App::new()?;
    more::wire_more(&app);
    app.set_page(1);
    let nostr = ContactRec {
        key: "nostr-key".into(), npub: "npub1contact".into(), shown: "DB".into(), raw_name: "DB".into(),
        glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(),
        address: Some(crate::SAMPLE_ADDRESS.into()), checked: true, phrase: contact_phrase::Phrase::Idle,
    };
    let mail = ContactRec {
        key: "glaux-key".into(), npub: String::new(), glaux: true,
        glaux_route: glaux::Route::I2p, checked: false, ..nostr.clone()
    };
    let show = |contacts| apply(&app, View {
        contacts_known: true, contacts, npub: Some("npub1owner".into()), ..View::default()
    });
    show(vec![nostr.clone()]);
    app.invoke_open_chat(0);
    show(vec![mail.clone(), nostr.clone()]);
    assert_eq!(app.get_chat_key(), "nostr-key");
    assert_eq!(app.get_chat_index(), 1);
    assert!(app.get_chat_can_write());
    let row = app.get_contacts().row_data(1).ok_or("missing Nostr row")?;
    assert!(row.checked && row.last.starts_with("Nostr"));
    let row = app.get_contacts().row_data(0).ok_or("missing GlauxMail row")?;
    assert!(!row.checked && row.last.starts_with("GlauxMail"));
    assert_eq!(row.phrase, contact_phrase::Phrase::NotApplicable as i32);
    app.invoke_chat_pay();
    assert_eq!(app.get_send_to(), 1);
    assert_eq!(app.get_glaux_contacts().row_data(1), Some(false));
    app.set_sheet(0);
    app.invoke_open_chat(0);
    show(vec![nostr, mail]);
    assert_eq!(app.get_chat_key(), "glaux-key");
    assert_eq!(app.get_chat_index(), 1);
    assert!(!app.get_chat_can_write(), "a stopped GlauxMail listener cannot use Nostr as a fallback");
    app.invoke_open_chat(0);
    assert!(app.get_chat_can_write());
    assert_eq!(app.get_chat_key(), "nostr-key");
    Ok(())
}

#[test]
fn a_changed_proof_address_invalidates_the_contact_payment() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let view = |address: &str| View {
        contacts_known: true,
        contacts: vec![ContactRec {
            key: "Alice".into(), npub: String::new(), shown: "Alice".into(), raw_name: "Alice".into(),
            glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(), address: Some(address.into()), checked: false,
            phrase: contact_phrase::Phrase::Unavailable,
        }],
        ..View::default()
    };
    apply(&app, view("first"));
    app.set_sheet(1);
    app.set_send_to(0);
    app.set_send_amount("2".into());
    app.set_send_quote_ready(true);
    apply(&app, View::default());
    apply(&app, view("first"));
    assert_eq!(app.get_send_to(), 0);
    assert_eq!(app.get_send_amount(), "2");
    apply(&app, view("other"));
    assert_eq!(app.get_send_to(), -1);
    assert!(!app.get_send_quote_ready() && app.get_send_amount().is_empty());
    assert!(!app.get_sheet_error().is_empty());
    Ok(())
}

#[test]
fn embedded_chat_shows_confirmed_payment_on_the_same_refresh() -> Result<(), Box<dyn std::error::Error>> {
    use slint::Model;

    crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_page(4);
    let key = "Alice";
    with(|f| f.chat = Some(key.into()));
    for _ in 0..2 {
        apply(&app, View {
            contacts_known: true,
            contacts: vec![ContactRec {
                key: key.into(), npub: String::new(), shown: key.into(), raw_name: key.into(),
                glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(), address: None, checked: false,
                phrase: contact_phrase::Phrase::Unavailable,
            }],
            chat: Some((key.into(), Vec::new())),
            history_loaded: true,
            history_tip: Some(1000),
            sends: vec![SendRow {
                to: Some(key.into()), state: "confirmed".into(), amount: 500_000_000,
                kernel_height: Some(990), ..Default::default()
            }],
            received: vec![ReceivedRow {
                slate_id: "incoming".into(), from: key.into(), value: 250_000_000, at: 1, receipt: Receipt::Manual,
            }],
            incoming: vec![IncomingRow {
                slate_id: "incoming".into(), kernel_height: Some(995), ..Default::default()
            }],
            ..Default::default()
        });
        let lines = app.get_chat_lines();
        let mut payments = lines.iter().filter(|line| line.kind == 1);
        // Received at t=1, before the send, even though it confirmed later.
        assert!(payments.next().is_some_and(|line| !line.mine && !line.warn && line.text.contains("0.25")));
        assert!(payments.next().is_some_and(|line| line.mine && !line.warn && line.text.contains("0.5")));
        assert!(payments.next().is_none(), "refreshing again must not duplicate either payment");
    }
    Ok(())
}

#[test]
fn auto_reply_without_a_block_does_not_claim_money_received() {
    let value = 1_250_000_000;
    let received = [ReceivedRow {
        slate_id: "auto".into(), from: "alice".into(), value, at: 100, receipt: Receipt::Waiting,
    }];
    let mut all = Default::default();
    received_plaques(&mut all, &received, &[], Some(1000), 10, false, 130);
    let sent_as_received = fill(tr("You received {} GRIN", "Вы получили {} GRIN"), &[&amount(value)]);
    let rows = all.get("alice").map(Vec::as_slice).unwrap_or_default();
    assert_eq!(rows.len(), 1);
    let plaque = rows.first().cloned().unwrap_or_default();
    assert_ne!(plaque.text, sent_as_received, "an automatic reply is not proof of receipt");
    assert!(plaque.incoming && plaque.warn && !plaque.confirmed);
    assert_eq!(plaque.state, tr("Reply sent. Money not received yet.", "Ответ отправлен. Деньги ещё не поступили."));
}

#[test]
fn auto_reply_needs_current_output_evidence_and_keeps_its_time_across_reorg() {
    let payment = |receipt, tip| {
        let row = ReceivedRow { from: "alice".into(), slate_id: "s".into(), value: 250_000_000, at: 88, receipt };
        let mut rows = Default::default();
        received_plaques(&mut rows, &[row], &[], tip, 10, false, 200);
        rows.get("alice").and_then(|list| list.first()).cloned().unwrap_or_default()
    };
    let found = Receipt::read(&json!({"slate_id":"s","auto":true,"auto_state":"observed","output_height":91,"by_search":false}));
    let confirmed = payment(found, Some(100));
    assert!(confirmed.confirmed && !confirmed.warn);
    assert_eq!(confirmed.text, fill(tr("You received {} GRIN", "Вы получили {} GRIN"), &[&amount(250_000_000)]));
    assert_eq!(confirmed.at, 88);
    for (receipt, tip) in [
        (found, None), (found, Some(90)), (found, Some(99)), (Receipt::Waiting, Some(100)),
        (Receipt::Expired, Some(100)), (Receipt::read(&json!({"slate_id":"s","auto":true})), Some(100)),
        (Receipt::read(&json!({"slate_id":"s","auto":true,"auto_state":"observed"})), Some(100)),
    ] {
        let pending = payment(receipt, tip);
        assert_eq!(pending.at, confirmed.at);
        assert!(pending.warn && !pending.confirmed);
        assert_ne!(pending.text, confirmed.text);
    }
    let restored = payment(Receipt::Observed { height: 91, by_search: true, settled: false, checked: true }, Some(100));
    assert!(restored.confirmed && !restored.warn);
    assert_ne!(restored.state, confirmed.state, "a recovery height is an upper bound");
    let mut cache = None;
    let mut view = View { history_loaded: true, history_at_tip: Some(true), history_tip: Some(100),
        received: vec![ReceivedRow { receipt: found, ..Default::default() }], ..Default::default() };
    view.sync.state = Some("at_tip".into());
    view.sync.selected_height = Some(100);
    HistoryCache::update(&mut cache, &mut view);
    assert_eq!(view.received.first().map(|r| r.receipt), Some(found));
    let mut stale = View::default();
    HistoryCache::update(&mut cache, &mut stale);
    assert_eq!(stale.received.first().map(|r| r.receipt), Some(found), "one reading that failed says nothing against it");
}

/// A block on its way in, or a chain to catch up with: what had come stays, and nothing new is said to have come.
#[test]
fn an_automatic_receipt_keeps_its_words_while_a_block_is_checked() {
    let said = |state: &str, height: u64, settled: bool, catching_up: bool| {
        let receipt = Receipt::read(&json!({"slate_id":"s", "auto":true, (state):"observed", "output_height":height, "by_search":false, "settled":settled}));
        let row = ReceivedRow { from: "alice".into(), slate_id: "s".into(), value: 250_000_000, at: 88, receipt };
        let mut rows = Default::default();
        received_plaques(&mut rows, &[row], &[], Some(100), 10, catching_up, 200);
        rows.get("alice").and_then(|list| list.first()).cloned().unwrap_or_default()
    };
    let at_tip = said("auto_state", 91, true, false);
    assert!(at_tip.confirmed);
    for catching_up in [false, true] {
        assert_eq!(said("auto_last", 91, true, catching_up), at_tip);
        assert!(!said("auto_last", 91, false, catching_up).confirmed, "deep enough, but nobody has checked it yet");
    }
    let waiting = |name: &str| Receipt::read(&json!({"slate_id":"s", "auto":true, (name):"waiting"}));
    assert_eq!(waiting("auto_last"), waiting("auto_state"));
}

/// O75: a payment to the contact stands among the messages by its time,
/// each day has its line, and only payments to that contact are shown.
#[test]
fn payments_and_days_stand_among_the_messages() {
    let day = 86_400u64;
    let now = 10 * day + 3_600;
    let lines: Vec<Said> = vec![(false, 9 * day + 100, "hi".into(), String::new()), (true, 10 * day + 60, "sent".into(), "relay_accepted".into()), (false, now - 60, "got it".into(), String::new())];
    let send = |to: Option<&str>, state: &str, kernel: Option<u64>| SendRow { to: to.map(str::to_string), state: state.into(), amount: 500_000_000, kernel_height: kernel, ..SendRow::default() };
    let all = plaques(&[send(Some("k"), "confirmed", Some(990)), send(Some("k"), "cancelled", None), send(None, "confirmed", Some(995)), send(Some("j"), "prepared", None)], Some(1000), 10, now);
    let pays = all.get("k").cloned().unwrap_or_default();
    assert_eq!(pays.len(), 1, "a cancelled one and one to nobody are not shown");
    assert_eq!(pays.first().map(|p| p.at), Some(now - 10 * 60), "ten blocks back, a minute a block");
    assert!(pays.first().is_some_and(|p| p.state.contains("990") && !p.warn), "a deep payment names its block");
    assert!(all.get("j").is_some_and(|p| p.first().is_some_and(|p| p.at == now && p.warn)), "under way: now, and not yet in a block");
    let view = chat_view(&lines, &pays, now, false);
    let kinds: Vec<i32> = view.iter().map(|l| l.kind).collect();
    assert_eq!(kinds, [2, 0, 2, 0, 1, 0], "the payment stands between the messages by its time");
    assert_eq!(view.first().map(|l| l.text.to_string()), Some(day_words(9 * day, now)));
    assert_eq!(view.get(2).map(|l| l.text.as_str() == tr("Today", "Сегодня")), Some(true));
    assert_eq!(day_words(9 * day + 5, now), tr("Yesterday", "Вчера"));
    assert_eq!(day_words(2 * day, now), "03.01.1970");
    // A message says its date and time, the year only for another year
    let shown = chat_time(1_796_535_000, 1_796_540_000);
    assert!(shown.len() == 11 && shown.as_bytes().get(2) == Some(&b'.') && shown.as_bytes().get(8) == Some(&b':'), "{shown}");
    assert_eq!(chat_time(2 * day, 1_796_540_000).len(), 16);

    // What the contact sent stands in the same conversation, on the contact's side
    let got = |slate: &str, from: &str, at: u64, auto: bool| ReceivedRow { slate_id: slate.into(), from: from.into(), value: 1_250_000_000, at,
        receipt: if auto { Receipt::Unknown } else { Receipt::Manual } };
    let kept = |slate: &str, kernel: Option<u64>, abandoned: bool| IncomingRow { slate_id: slate.into(), value: 1_250_000_000, kernel_height: kernel, abandoned, ..IncomingRow::default() };
    let mut all = plaques(&[send(Some("k"), "confirmed", Some(990))], Some(1000), 10, now);
    received_plaques(&mut all,
        &[got("in-block", "k", now - 5_000, false), got("auto", "k", now - 30, true), got("let-go", "k", now - 20, false), got("other", "j", now - 10, false), got("nobody", "", now, false)],
        &[kept("in-block", Some(995), false), kept("let-go", None, true), kept("other", None, false)], Some(1000), 10, false, now);
    let pays = all.get("k").cloned().unwrap_or_default();
    assert_eq!(pays.iter().map(|p| p.incoming).collect::<Vec<_>>(), [false, true, true], "the one let go is not shown");
    let in_block = pays.get(1).cloned().unwrap_or_default();
    assert_eq!((in_block.at, in_block.warn), (now - 5_000, false), "confirmation preserves the time we answered");
    assert!(in_block.text.contains("1.25"), "{}", in_block.text);
    let auto = pays.get(2).cloned().unwrap_or_default();
    assert_eq!((auto.at, auto.warn, auto.state.as_str()), (now - 30, true, tr("Reply sent. Receipt could not be verified.", "Ответ отправлен. Поступление проверить не удалось.")));
    assert!(all.get("j").is_some_and(|p| p.first().is_some_and(|p| p.incoming && p.warn)), "answered, not in a block yet");
    assert!(!all.contains_key(""));
    let view = chat_view(&lines, &pays, now, false);
    let sides: Vec<(i32, bool)> = view.iter().filter(|l| l.kind == 1).map(|l| (l.kind, l.mine)).collect();
    assert_eq!(sides, [(1, false), (1, true), (1, false)], "sent is mine, received is theirs");
}

#[test]
fn payment_status_changes_do_not_reorder_the_open_conversation() {
    let now = 1_800_000_000;
    let sent = |op: &str| SendRow {
        op: op.into(), to: Some("contact".into()), state: "prepared".into(),
        made: Some(100), amount: 500_000_000, ..Default::default()
    };
    let received = [ReceivedRow {
        slate_id: "a".into(), from: "contact".into(), value: 500_000_000, at: now - 15, receipt: Receipt::Manual,
    }];
    let lines: Vec<Said> = vec![
        (false, now - 10, "before".into(), String::new()),
        (true, now + 10, "after".into(), String::new()),
    ];
    let mut old = plaques(&[sent("a"), sent("b")], Some(100), 10, now);
    received_plaques(&mut old, &received, &[], Some(100), 10, false, now);
    keep_chat_positions(&mut old, &Default::default());
    let mut confirmed = sent("a");
    confirmed.kernel_height = Some(101);
    confirmed.state = "confirmed".into();
    let mut next = plaques(&[sent("b"), confirmed], Some(104), 10, now + 30);
    let incoming = [IncomingRow { slate_id: "a".into(), kernel_height: Some(103), ..Default::default() }];
    received_plaques(&mut next, &received, &incoming, Some(104), 10, false, now + 30);
    keep_chat_positions(&mut next, &old);
    let previous = old.get("contact").cloned().unwrap_or_default();
    let current = next.get("contact").cloned().unwrap_or_default();
    assert_eq!(current.iter().map(|p| (p.id.as_str(), p.at, p.warn)).collect::<Vec<_>>(),
        [("a", now - 15, false), ("a", now, false), ("b", now, true)]);
    let order = |payments: &[Plaque], clock| chat_view(&lines, payments, clock, false).into_iter()
        .map(|l| (l.kind, l.mine, l.text, l.when)).collect::<Vec<_>>();
    assert_eq!(order(&previous, now), order(&current, now + 30));
    let mut rollback = plaques(&[sent("a"), sent("b")], None, 10, now + 90);
    received_plaques(&mut rollback, &received, &[], None, 10, true, now + 90);
    keep_chat_positions(&mut rollback, &next);
    assert_eq!(rollback, old);
}

/// Completed and pending replacements from older wallets remain readable in history.
#[test]
fn a_payment_taken_back_says_so() -> Result<(), Box<dyn std::error::Error>> {
    use slint::Model;
    crate::keys_tests::window()?;
    let app = App::new()?;
    let row = |op: &str, state: &str| SendRow { op: op.into(), state: state.into(), amount: 2_000_000_000, fee: 23_000_000, signed: true, slate_id: format!("s-{op}"), ..SendRow::default() };
    let plain = SendRow { direct: true, ..row("p", "finalized") };
    let going = SendRow { replaced_by: Some("b".into()), ..row("a", "finalized") };
    let taking = SendRow { replaces: Some("a".into()), ..row("b", "finalized") };
    let all = [plain.clone(), going.clone(), taking.clone()];
    assert_eq!(back_words(&plain, &all), None);
    assert_eq!(back_words(&going, &all), Some("being taken back — one of the two will be in a block"));
    assert_eq!(back_words(&taking, &all), None);
    let unresolved = [SendRow { state: "contested".into(), ..going.clone() },
                      SendRow { state: "contested".into(), ..taking.clone() }];
    assert_eq!((back_words(&unresolved[0], &unresolved), back_words(&unresolved[1], &unresolved)), (None, None));
    // the taking back is in a block
    let won = [SendRow { state: "contested".into(), replaced_by: None, ..going.clone() }, SendRow { state: "confirmed".into(), ..taking.clone() }];
    assert_eq!((back_words(&won[0], &won), back_words(&won[1], &won)), (Some("taken back — the money is yours again"), None));
    // the first payment is
    let lost = [SendRow { state: "confirmed".into(), replaced_by: None, ..going.clone() }, SendRow { state: "dead".into(), ..taking.clone() }];
    assert_eq!((back_words(&lost[0], &lost), back_words(&lost[1], &lost)), (None, Some("did not work: the payment reached a block first")));
    // a contested payment nothing replaced keeps the usual words
    assert_eq!(back_words(&row("c", "contested"), &[row("c", "contested")]), None);

    let incoming = vec![IncomingRow { value: 1, status: "waiting".into(), slate_id: "s-b".into(), ..IncomingRow::default() }];
    let to_contact = SendRow { signed: false, to: Some("key".into()), ..row("u", "prepared") };
    apply(&app, View { sends: vec![plain, going, taking, to_contact], incoming, history_tip: Some(20), k_conf: 10, ..View::default() });
    let rows = with(|f| f.op_rows.clone());
    assert!(rows.iter().filter(|r| matches!(r, OpRef::Signed { .. })).all(|r| !r.cancels()));
    assert!(rows.contains(&OpRef::Send("u".into())));
    assert_eq!(with(|f| f.direct_ops.iter().cloned().collect::<Vec<_>>()), ["p"]);
    let names: Vec<String> = app.get_all_ops().iter().map(|o| o.who.to_string()).collect();
    assert!(names.contains(&"To yourself: taking a payment back".to_string()), "{names:?}");
    assert_eq!(names.len(), 4, "its arrival has no line of its own");
    // O60: the doubt about Tor reaches the window to sign, with the ways out
    let down = crate::sync::Facts { answered: true, transport: crate::sync::Part { configured: true, phase: "down".into(), ..crate::sync::Part::default() }, ..crate::sync::Facts::default() };
    apply(&app, View { sync: down.clone(), ..View::default() });
    assert!(app.get_sign_tor_doubt().starts_with("Tor is not working on this device now. A payment confirmed now may wait"), "{}", app.get_sign_tor_doubt());
    assert!(!app.get_sign_bridges_offered(), "there is no probe helper on this test setup");
    apply(&app, View { sync: crate::sync::Facts { tor_off: true, ..down.clone() }, ..View::default() });
    assert_eq!(app.get_sign_tor_doubt(), "");
    crate::set_direct(true);
    apply(&app, View { sync: down, ..View::default() });
    crate::set_direct(false);
    assert_eq!(app.get_sign_tor_doubt(), "", "agreed for everything: nothing to ask");
    assert_eq!((resend_params("ab", true), resend_params("ab", false)), (json!({"op": "ab", "direct": true}), json!({"op": "ab"})));
    // K198: the kept agreement is said only where it matters
    assert!(direct_note(true, true, false).starts_with("You agreed"));
    assert_eq!((direct_note(true, false, false), direct_note(false, true, false), direct_note(true, true, true)), ("", "", ""));
    Ok(())
}

/// K196: a payment the wallet made to itself - collecting outputs - is
/// one line: what left is the fee, and its arrival has no line of its
/// own. Another payment under another number is not touched, and what
/// the owner is asked says how many, into what, and for what fee.
#[test]
fn a_payment_to_itself_is_one_line() -> Result<(), Box<dyn std::error::Error>> {
    use slint::Model;
    crate::keys_tests::window()?;
    let app = App::new()?;
    let send = |op: &str, slate: &str| SendRow { op: op.into(), state: "confirmed".into(), amount: 7_987_000_000, fee: 13_000_000, kernel_height: Some(50), slate_id: slate.into(), ..SendRow::default() };
    // blocks well above anything another test hides the history through (O50): that setting is one for the program
    let came = |slate: &str, value: u64| IncomingRow { value, status: "confirmed".into(), slate_id: slate.into(), kernel_height: Some(50), ..IncomingRow::default() };
    let sends = vec![send("a", "s1"), send("b", "s2"), send("c", "")];
    // K200: the sender's text is offered for the payment whose text the wallet keeps - not for one given up
    let incoming = vec![came("s1", 7_987_000_000), IncomingRow { request_kept: true, ..came("s9", 4) }, came("", 6), IncomingRow { request_kept: true, abandoned: true, ..came("s8", 2) }];
    assert_eq!(to_self(&sends, &incoming).into_iter().collect::<Vec<_>>(), ["s1"]);
    apply(&app, View { sends, incoming, history_tip: Some(70), k_conf: 10, ..View::default() });
    let mut lines: Vec<(String, String)> = app.get_all_ops().iter().map(|o| (o.who.to_string(), o.amount.to_string())).collect();
    lines.sort();
    assert_eq!(
        lines,
        [
            ("Incoming".to_string(), "+0.000000002".to_string()),
            ("Incoming".to_string(), "+0.000000004".to_string()),
            ("Incoming".to_string(), "+0.000000006".to_string()),
            ("Payment".to_string(), "−8.00".to_string()),
            ("Payment".to_string(), "−8.00".to_string()),
            ("To yourself: outputs collected".to_string(), "−0.013".to_string()),
        ]
    );
    assert_eq!(with(|f| f.requests.iter().cloned().collect::<Vec<_>>()), ["s9"]);
    let asked = collect_words(3, 7_987_000_000, 13_000_000);
    assert!(asked.starts_with("Collect 3 outputs into one of 7.987 GRIN? The fee is 0.013 GRIN."), "{asked}");
    Ok(())
}

/// A sum shown while the search for old outputs is still running says so:
/// it may grow, and nobody should take it for the whole balance.
#[test]
fn a_balance_under_search_says_it_is_not_final() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    apply(&app, View { balance: Some((6_217_000_000, 0, 0, true)), ..View::default() });
    assert_eq!(app.get_balance(), "6.217");
    assert!(app.get_balance_note().contains("the search for your money is still running"), "{}", app.get_balance_note());
    apply(&app, View { balance: Some((6_218_000_000, 0, 0, false)), ..View::default() });
    assert_eq!(app.get_balance(), "6.218");
    assert!(!app.get_balance_note().contains("search"), "{}", app.get_balance_note());
    Ok(())
}

/// The paying window shows the wallet's answer about an invoice whole
/// or not at all: an amount, a fee, their sum, the cutoff, and whether
/// it is paid already. A missing or misshapen part, an amount of zero
/// or a sum that does not fit leave nothing to show.
#[test]
fn an_invoice_is_shown_whole_or_not_at_all() {
    let whole = json!({ "slate_id": "aa", "amount": "2000000000", "fee": "23500000", "ttl_cutoff_height": 0, "paid_op": null });
    assert_eq!(invoice_numbers(&whole), Some(InvoiceNumbers { amount: 2_000_000_000, fee: 23_500_000, total: 2_023_500_000, cutoff: 0, paid_op: None }));
    let with_field = |key: &str, value: Value| {
        let mut changed = whole.clone();
        if let Some(fields) = changed.as_object_mut() {
            fields.insert(key.to_string(), value);
        }
        changed
    };
    let mut paid = with_field("paid_op", json!("00112233445566778899aabbccddeeff"));
    if let Some(fields) = paid.as_object_mut() {
        fields.insert("ttl_cutoff_height".to_string(), json!(1234));
    }
    assert_eq!(invoice_numbers(&paid).map(|n| (n.paid_op, n.cutoff)), Some((Some("00112233445566778899aabbccddeeff".into()), 1234)));
    for (key, bad) in [
        ("amount", json!(null)),
        ("amount", json!("0")),
        ("amount", json!(2_000_000_000u64)),
        ("amount", json!("2.0")),
        ("fee", json!(null)),
        ("fee", json!("-1")),
        ("fee", json!(u64::MAX.to_string())),
        ("ttl_cutoff_height", json!(null)),
        ("ttl_cutoff_height", json!("12")),
        ("paid_op", json!(true)),
        ("paid_op", json!("")),
        ("paid_op", json!("abc")),
        ("paid_op", json!("00112233445566778899aabbccddeefz")),
    ] {
        assert_eq!(invoice_numbers(&with_field(key, bad.clone())), None, "{key} = {bad}");
    }
    for key in ["amount", "fee", "ttl_cutoff_height", "paid_op"] {
        let mut missing = whole.clone();
        missing.as_object_mut().map(|fields| fields.remove(key));
        assert_eq!(invoice_numbers(&missing), None, "without {key}");
    }
}

/// Paying holds the wallet to both numbers the window showed: the
/// amount and the fee, as the most the user agreed to.
#[test]
fn paying_an_invoice_names_the_amount_and_the_fee_shown() {
    let flow = InvoiceFlow { request_id: None, existing_op: None, slate: "BEGINSLATEPACK. x. ENDSLATEPACK.".into(), amount: 1_500_000_000, fee: 23_500_000 };
    assert_eq!(
        invoice_pay_params(&flow),
        json!({ "slate": "BEGINSLATEPACK. x. ENDSLATEPACK.", "max_amount": "1500000000", "max_fee": "23500000" })
    );
}

/// A paid invoice is not said to be "going to the network": this
/// wallet does not send it. Every other state reads as for a payment.
#[test]
fn a_paid_invoice_is_not_said_to_be_on_its_way() {
    assert_eq!(invoice_reply_title(false), tr("Reply ready — send it to the invoice issuer", "Ответ готов — передайте его тому, кто выставил счёт"));
    assert_eq!(invoice_reply_title(true), tr("Saved reply — send it to the invoice issuer", "Ответ сохранён — передайте его тому, кто выставил счёт"));
    assert_ne!(send_state("finalized", true, false).0, send_state("finalized", false, false).0);
    for state in ["prepared", "cancelled", "unknown", "confirmed", "contested", "dead", "?"] {
        assert_eq!(send_state(state, true, false), send_state(state, false, false), "{state}");
    }
}

/// Every payment that holds money without a signature has a line in
/// «Ждут вас» with a way out of it, whoever prepared it and whenever:
/// a held reply is signed or cancelled; a payment sent to a contact can
/// be cancelled before the contact answers; one passed on by hand can
/// be continued or cancelled without this window having prepared it; a
/// payment locked after a restore has its own line and is never
/// offered for a signature. What is signed, cancelled or released has
/// none.
#[test]
fn nothing_prepared_is_left_without_a_way_out() {
    let row = |state: &str, held: bool, locked: bool, to: Option<&str>| SendRow {
        op: "aa".into(),
        state: state.into(),
        amount: 1,
        fee: 1,
        held,
        invoice: false,
        locked,
        session_expired: false,
        to: to.map(str::to_string),
        kernel_height: None,
        signed: false,
        made: None,
        slate_id: String::new(),
        replaces: None,
        replaced_by: None,
        direct: false,
        ..SendRow::default()
    };
    let kind = |row: &SendRow| match wait_of(row) {
        None => "none",
        Some(Wait::Sign(_)) => "sign",
        Some(Wait::Reply(_)) => "reply",
        Some(Wait::Sent(_)) => "sent",
        Some(Wait::Locked { .. }) => "locked",
        Some(Wait::Incoming(_)) => "incoming",
        Some(Wait::Unsent(_)) => "unsent",
        Some(Wait::Card { .. }) => "card",
        Some(Wait::Ask(_)) => "ask",
        Some(Wait::Doubt { .. }) => "doubt",
        Some(Wait::Point(_)) => "point",
        Some(Wait::KernelHistory { .. }) => "kernel history",
    };
    assert_eq!(kind(&row("prepared", false, false, None)), "reply");
    assert_eq!(kind(&row("prepared", false, false, Some("bb"))), "sent");
    assert_eq!(kind(&row("prepared", true, false, Some("bb"))), "sign");
    assert_eq!(kind(&row("prepared", true, false, None)), "sign");
    for (held, to) in [(false, None), (true, None), (false, Some("bb")), (true, Some("bb"))] {
        assert_eq!(kind(&row("prepared", held, true, to)), "locked", "{held} {to:?}");
    }
    for state in ["cancelled", "released", "unknown", "finalized", "confirmed", "dead", ""] {
        assert_eq!(kind(&row(state, true, true, Some("bb"))), "none", "{state}");
    }
    // unsigned, and its input is spent by another copy: it can only be given up
    assert_eq!(kind(&row("contested", false, true, None)), "locked");
    assert_eq!(kind(&SendRow { signed: true, ..row("contested", false, true, None) }), "none");
}

/// A payment from before a restore is neither "waiting for a reply"
/// nor "cancelled" on the screen, before the reserve is released or
/// after; and letting it go says so to the wallet, which an ordinary
/// cancel never does.
#[test]
fn a_payment_from_before_a_restore_is_called_what_it_is() {
    let waiting = send_state("prepared", false, false).0;
    let cancelled = send_state("cancelled", false, false).0;
    let locked = send_state("prepared", false, true).0;
    let released = send_state("released", false, false).0;
    assert!(locked != waiting && locked != cancelled && released != cancelled && released != locked);
    assert_eq!(send_state("released", false, true).0, released);
    assert_eq!(cancel_params("aa", false), json!({ "op": "aa" }));
    assert_eq!(cancel_params("aa", true), json!({ "op": "aa", "release_locked": true }));
}

#[test]
fn interrupted_signing_is_distinct_from_an_unknown_outcome_after_restart() {
    let mut send = SendRow { op: "first".into(), state: "unknown".into(), ..SendRow::default() };
    let unknown = outgoing_words(&send);
    send.can_close_signing = true;
    assert!(send.closeable_interruption());
    assert_eq!(outgoing_words(&send).0, interrupted_signing());
    assert_ne!(outgoing_words(&send), unknown);
    send.locked = true;
    assert!(!send.closeable_interruption());
    assert_eq!(outgoing_words(&send), unknown);
    send.locked = false;
    send.state = "confirmed".into();
    send.kernel_height = Some(10);
    assert!(!send.closeable_interruption());
    assert_eq!(outgoing_words(&send).1, 0);

    let mut invoice = IncomingRow { invoice: true, signature_unknown: true, ..Default::default() };
    let original = incoming_words(&invoice, Some(12), 2, false);
    invoice.can_close_signing = true;
    assert_ne!(incoming_words(&invoice, Some(12), 2, false), original);
    invoice.kernel_height = Some(10);
    assert_ne!(incoming_words(&invoice, Some(12), 2, false).0, interrupted_signing());
}

#[test]
fn history_reads_the_input_reserve_without_guessing_from_the_amount() {
    let history = json!({"sends":[
        {"op":"a","amount":"1","fee":"2","reserved":"7000000000"},
        {"op":"b","amount":"1","fee":"2"},
        {"op":"c","reserved":"-1"},
        {"op":"d","reserved":"18446744073709551616"},
        {"op":"e","reserved":"0"}
    ]});
    let view = gather_from(None, None, false, |method, _| Ok(if method == "paycore.history" { history.clone() } else { Value::Null }));
    assert_eq!(view.sends.iter().map(|s| s.reserved).collect::<Vec<_>>(),
        [Some(7_000_000_000), None, None, None, Some(0)]);
}

#[test]
fn ended_signing_sessions_are_distinct_from_uncertain_and_saved_results() -> crate::checked::TestResult {
    use crate::checked::{Checked, TestFailure};
    let history = json!({
        "sends": [
            {"op":"a","state":"prepared","locked":true,"session_expired":true,"reply_held":true},
            {"op":"b","state":"unknown"},
            {"op":"c","state":"finalized","signed":true}
        ],
        "incoming": [
            {"slate_id":"i","session_expired":true},
            {"slate_id":"j","signature_unknown":true},
            {"slate_id":"k","status":"confirmed","kernel_height":10}
        ]
    });
    let view = gather_from(None, None, false, |method, _| Ok(if method == "paycore.history" { history.clone() } else { Value::Null }));
    let [held, uncertain, saved] = view.sends.as_slice() else {
        return Err(TestFailure::new("expected three outgoing rows"));
    };
    assert!(matches!(wait_of(held), Some(Wait::Locked { session_expired: true, .. })));
    assert!(wait_of(uncertain).is_none());
    assert!(wait_of(saved).is_none());
    assert_ne!(outgoing_words(held), outgoing_words(uncertain));
    assert_ne!(outgoing_words(uncertain), outgoing_words(saved));
    let words = |i| -> crate::checked::TestResult<_> {
        Ok(incoming_words(view.incoming.get(i).checked()?, Some(12), 2, false))
    };
    assert_ne!(words(0)?, words(1)?);
    assert_ne!(words(1)?, words(2)?);
    Ok(())
}

#[test]
fn balance_and_verified_status_belong_to_one_wallet_state() {
    // During the refresh an ordinary sync completes. Before it the
    // balance was seven and the wallet behind, afterwards zero and at tip.
    let mut synchronized = false;
    let view = gather_from(None, None, false, |method, _params| {
        let spendable = if synchronized { "0" } else { "7" };
        let balance = json!({"spendable":spendable,"reserved":"0","immature":"0","incomplete":false});
        let status = json!({"state":if synchronized {"at_tip"} else {"behind"},
                            "tip_height":if synchronized {11} else {10},"selected_height":11,
                            "confirmed_time":1800000000,"balance":balance});
        let reply = match method {
            "paycore.balance" => balance,
            "paycore.wallet.chain_status" => status,
            _ => return Ok(Value::Null),
        };
        synchronized = true;
        Ok(reply)
    });
    let seen = view.balance.zip(view.sync.state).map(|(b, state)| (b.0, state));
    assert!(matches!(seen, Some((7, ref s)) if s == "behind")
         || matches!(seen, Some((0, ref s)) if s == "at_tip"), "{seen:?}");
}

#[test]
fn only_an_unusable_opening_snapshot_skips_the_rest_of_the_read() {
    for opening in [true, false] {
        let mut asked = Vec::new();
        let view = gather_from(None, None, opening, |method, _| {
            asked.push(method.to_owned());
            Ok(Value::Null)
        });
        assert!(view.balance.is_none());
        assert!(asked.iter().any(|method| method == "paycore.wallet.chain_status"));
        for method in ["paycore.history", "paycore.search.status"] {
            assert_eq!(asked.iter().any(|name| name == method), !opening, "{asked:?}");
        }
    }
}

/// The wallet's own record of the balance is read before the
/// question the chain process answers itself, and the first read of an
/// opening does not ask that question at all. A chain process busy
/// applying its kept blocks does not hold the window back.
#[test]
fn an_opening_reads_the_balance_without_asking_the_chain_process() {
    let read = |opening: bool| {
        let mut asked = Vec::new();
        let view = gather_from(None, None, opening, |method, _params| {
            asked.push(method.to_string());
            match method {
                "paycore.wallet.chain_status" => Ok(json!({"state":"unknown",
                    "balance":{"spendable":"7","reserved":"0","immature":"0","incomplete":false}})),
                // the chain process does not answer
                "paycore.chain.checkpoint_control" => Err(CallError::Gone),
                "paycore.messages.summary" => Ok(json!({"conversations": [
                    {"key":"a","count":3,"last_at":20,"received_in_session":1},
                    {"key":"b","count":1,"last_at":10,"received_in_session":0}
                ]})),
                _ => Ok(Value::Null),
            }
        });
        assert_eq!(view.summaries.as_ref().map(Vec::len), Some(2));
        assert_eq!(view.groups.is_none(), opening);
        assert_eq!(asked.iter().filter(|m| m.as_str() == "paycore.messages.list").count(),
            if opening { 0 } else { 2 });
        (view.balance.map(|balance| balance.0), view.sync.state, asked)
    };
    let (balance, state, asked) = read(true);
    assert_eq!((balance, state.as_deref()), (Some(7), Some("unknown")));
    assert!(!asked.iter().any(|method| method == "paycore.chain.checkpoint_control"), "{asked:?}");
    assert!(!asked.iter().any(|method| method == "paycore.outputs.list"));
    for method in ["paycore.history", "paycore.contacts.list", "paycore.search.status"] {
        assert!(asked.iter().any(|m| m == method), "{asked:?}");
    }
    let (balance, _, asked) = read(false);
    assert_eq!(balance, Some(7));
    let at = |name: &str| asked.iter().position(|method| method == name);
    assert!(at("paycore.wallet.chain_status").is_some()
        && at("paycore.wallet.chain_status") < at("paycore.chain.checkpoint_control"), "{asked:?}");
}

/// The lines of payments do not blink with each block. A received
/// payment stays "received · in block N" while a block is on its way in
/// (one block behind just after the tip, as the instrument panel calls
/// calm) and through a round whose history could not be read; only a
/// wallet that is really behind says it is catching up.
#[test]
fn payment_lines_do_not_blink_with_a_new_block() -> Result<(), Box<dyn std::error::Error>> {
    use slint::Model;
    crate::keys_tests::window()?;
    let app = App::new()?;
    let view = |state: &str, wallet: u64, at_tip: bool, loaded: bool| {
        let mut v = View {
            found: vec![FoundRow { value: 3, height: 7, ..FoundRow::default() }],
            history_tip: Some(20),
            history_at_tip: Some(at_tip),
            history_loaded: loaded,
            k_conf: 10,
            signing_wait: SigningWait::Ready,
            ..View::default()
        };
        v.sync.state = Some(state.into());
        v.sync.wallet_height = Some(wallet);
        v.sync.selected_height = Some(20);
        v.sync.confirmed_time = Some(1);
        v
    };
    let line = |app: &App| app.get_all_ops().row_data(0).map(|o| o.sub.to_string()).unwrap_or_default();
    let received = "received · in block 7";
    apply(&app, view("at_tip", 20, true, true));
    assert_eq!(line(&app), received);
    // a new block: one behind, just after the tip
    apply(&app, view("behind", 19, false, true));
    assert_eq!(line(&app), received, "a block on its way in is not catching up");
    // a round whose history could not be read keeps what the line said
    apply(&app, view("behind", 19, false, false));
    assert_eq!(line(&app), received, "an unread round does not repaint the lines");
    apply(&app, view("at_tip", 20, true, true));
    assert_eq!(line(&app), received);
    // far behind: that is catching up, and it is said
    apply(&app, view("behind", 10, false, true));
    assert!(line(&app).contains("catching up with the tip"), "{}", line(&app));
    Ok(())
}
