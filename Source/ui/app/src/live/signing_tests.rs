use super::*;

#[test]
fn signing_wait_uses_the_wallet_reason_and_missing_evidence_waits() {
    for reason in ["connection", "catch_up", "comparison", "preliminary", "time", "recovery"] {
        let wait = SigningWait::read(&json!({"signing_wait": reason}));
        assert!(!wait.words().is_empty(), "{reason}");
    }
    assert!(!SigningWait::read(&json!({})).words().is_empty());
    assert!(SigningWait::read(&json!({"signing_wait": null})).words().is_empty());
}

#[cfg(feature = "layout-audit")]
#[test]
fn spending_buttons_wait_and_only_the_user_initiates_signing() -> Result<(), Box<dyn std::error::Error>> {
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    use std::{cell::Cell, rc::Rc};
    let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(slint::platform::software_renderer::RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    app.window().set_size(slint::PhysicalSize::new(1200, 900));
    let calls = Rc::new(Cell::new(0_u32));
    for (sheet, label) in [(3, "Sign and send"), (10, "Sign the payment")] {
        let observed = calls.clone();
        if sheet == 3 {
            app.on_sign(move || observed.set(observed.get().saturating_add(1)));
            app.on_sign_direct(|| {});
        } else {
            app.on_invoice_pay(move || observed.set(observed.get().saturating_add(1)));
            app.set_inv_reviewed(true);
        }
        let button = || {
            ElementHandle::find_by_accessible_label(&app, label)
                .find(|e| e.accessible_role() == Some(AccessibleRole::Button))
                .ok_or("signature button is missing")
        };
        app.set_sheet(sheet);
        let before = calls.get();
        let waited = SigningWait::Comparison;
        apply(&app, View { signing_wait: waited, ..View::default() });
        assert_eq!(app.get_signing_wait().as_str(), waited.words());
        assert_eq!(button()?.accessible_enabled(), Some(false));
        button()?.invoke_accessible_default_action();
        assert_eq!(calls.get(), before);
        apply(&app, View { signing_wait: SigningWait::Ready, ..View::default() });
        assert!(app.get_signing_wait().is_empty());
        assert_eq!(calls.get(), before);
        assert_eq!(button()?.accessible_enabled(), Some(true));
        button()?.invoke_accessible_default_action();
        assert_eq!(calls.get(), before.saturating_add(1));
    }
    Ok(())
}

/// A block a minute: for the seconds the wallet takes one in, the owner
/// may agree to the signature at once. It is made when the block is in.
/// If it turns out to be more than a block, or the wallet waits for
/// another reason, nothing is left pending and the window says so.
#[cfg(feature = "layout-audit")]
#[test]
fn a_signature_asked_while_a_block_comes_in_is_made_when_the_block_is_in() -> Result<(), Box<dyn std::error::Error>> {
    let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(slint::platform::software_renderer::RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let chain = |state: &str, wallet: u64, selected: u64| crate::sync::Facts {
        state: Some(state.into()), wallet_height: Some(wallet), selected_height: Some(selected),
        confirmed_time: Some(1_800_000_000), status_answered: true, ..Default::default()
    };
    let said = |app: &App, wait: SigningWait, sync: crate::sync::Facts| apply(app, View { signing_wait: wait, sync, ..View::default() });
    let pending = || with(|f| f.deferred.clone());
    app.set_sheet(3);
    with(|f| f.send = Some(SendFlow { op: "aa".into(), slate_id: None }));
    said(&app, SigningWait::Ready, chain("at_tip", 100, 100));
    assert!(!app.get_signing_soon());
    // a block comes: the wallet waits for it, the owner need not
    said(&app, SigningWait::CatchUp, chain("behind", 100, 101));
    assert!(app.get_signing_soon());
    assert!(!app.get_signing_wait().is_empty());
    sign_now(&app, false);
    assert!(matches!(pending(), Some(Deferred::Sign { direct: false, .. })));
    assert!(app.get_sheet_busy());
    // still coming in: nothing changes
    said(&app, SigningWait::CatchUp, chain("behind", 100, 101));
    assert!(matches!(pending(), Some(Deferred::Sign { direct: false, .. })));
    assert!(app.get_sheet_busy());
    // the block is in: the signature is asked of the wallet (there is none here, so nothing stays busy)
    said(&app, SigningWait::Ready, chain("at_tip", 101, 101));
    assert!(pending().is_none());
    assert!(!app.get_sheet_busy());
    // it turns out to be more than a block: nothing is left pending and the wait is said
    said(&app, SigningWait::CatchUp, chain("behind", 101, 102));
    sign_now(&app, true);
    assert!(matches!(pending(), Some(Deferred::Sign { direct: true, .. })));
    said(&app, SigningWait::CatchUp, chain("behind", 101, 110));
    assert!(!app.get_signing_soon());
    assert!(pending().is_none());
    assert!(!app.get_sheet_busy());
    assert_eq!(app.get_signing_wait().as_str(), SigningWait::CatchUp.words());
    sign_now(&app, false);
    assert!(pending().is_none(), "a long wait takes no agreement in advance");
    // another reason is never the short one, block or no block
    said(&app, SigningWait::Ready, chain("at_tip", 110, 110));
    said(&app, SigningWait::Comparison, chain("behind", 110, 111));
    assert!(!app.get_signing_soon());
    sign_now(&app, false);
    assert!(pending().is_none());
    // a window that is closed takes its agreement with it
    said(&app, SigningWait::Ready, chain("at_tip", 111, 111));
    said(&app, SigningWait::CatchUp, chain("behind", 111, 112));
    sign_now(&app, false);
    assert!(pending().is_some());
    app.set_sheet(0);
    said(&app, SigningWait::Ready, chain("at_tip", 112, 112));
    assert!(pending().is_none());
    // so far the wallet was to be asked once, for the payment agreed to at the first block
    let asked = || SIGN_ASKED.with(|asked| asked.borrow().clone());
    assert_eq!(asked(), ["aa"]);

    // The agreement is to one payment. The window is closed and opened on
    // another payment between two looks at the chain: the block comes in
    // and nothing is signed, now or at the next look.
    app.set_sheet(3);
    app.set_sheet_busy(false);
    said(&app, SigningWait::CatchUp, chain("behind", 112, 113));
    sign_now(&app, false);
    assert!(matches!(pending(), Some(Deferred::Sign { ref op, direct: false }) if op == "aa"));
    app.set_sheet(0);
    app.set_sheet_busy(false);
    with(|f| f.send = Some(SendFlow { op: "bb".into(), slate_id: None }));
    app.set_sheet(3);
    said(&app, SigningWait::Ready, chain("at_tip", 113, 113));
    assert!(pending().is_none());
    said(&app, SigningWait::Ready, chain("at_tip", 113, 113));
    assert_eq!(asked(), ["aa"], "the other payment was never agreed to");
    // the owner agrees to it: it is the one asked for, once, however often the chain is looked at
    said(&app, SigningWait::CatchUp, chain("behind", 113, 114));
    sign_now(&app, true);
    assert!(matches!(pending(), Some(Deferred::Sign { ref op, direct: true }) if op == "bb"));
    said(&app, SigningWait::Ready, chain("at_tip", 114, 114));
    said(&app, SigningWait::Ready, chain("at_tip", 114, 114));
    said(&app, SigningWait::CatchUp, chain("behind", 114, 115));
    said(&app, SigningWait::Ready, chain("at_tip", 115, 115));
    assert_eq!(asked(), ["aa", "bb"]);

    // the same for an invoice: the numbers agreed to belong to one invoice
    let invoice = |slate: &str, amount: u64| InvoiceFlow { request_id: None, existing_op: None, slate: slate.into(), amount, fee: 23 };
    app.set_sheet(10);
    app.set_sheet_busy(false);
    with(|f| { f.send = None; f.invoice = Some(invoice("one", 100)); });
    said(&app, SigningWait::CatchUp, chain("behind", 115, 116));
    pay_invoice(&app, invoice("one", 100));
    assert!(matches!(pending(), Some(Deferred::Pay(_))));
    assert!(app.get_sheet_busy());
    // another invoice in the window, or the same text with other numbers
    for other in [invoice("two", 100), invoice("one", 101)] {
        with(|f| f.invoice = Some(other));
        said(&app, SigningWait::Ready, chain("at_tip", 116, 116));
        assert!(pending().is_none());
        assert_eq!(asked(), ["aa", "bb"], "an invoice that was not agreed to is not paid");
        app.set_sheet_busy(false);
        with(|f| f.invoice = Some(invoice("one", 100)));
        said(&app, SigningWait::CatchUp, chain("behind", 116, 117));
        pay_invoice(&app, invoice("one", 100));
        assert!(pending().is_some());
    }
    said(&app, SigningWait::Ready, chain("at_tip", 117, 117));
    said(&app, SigningWait::Ready, chain("at_tip", 117, 117));
    assert_eq!(asked(), ["aa", "bb", "invoice one"]);
    // a window that is left takes its agreement with it, whatever way it is left
    said(&app, SigningWait::CatchUp, chain("behind", 117, 118));
    app.set_sheet_busy(false);
    pay_invoice(&app, invoice("one", 100));
    assert!(pending().is_some());
    close_sheet(&app);
    assert!(pending().is_none());

    // The agreement has an age. A block that takes longer than the owner
    // was told, or a phone that slept meanwhile, ends it: nothing is
    // signed, the window says so, and the owner is asked again.
    app.set_sheet(3);
    app.set_sheet_busy(false);
    with(|f| f.send = Some(SendFlow { op: "cc".into(), slate_id: None }));
    said(&app, SigningWait::Ready, chain("at_tip", 118, 118));
    said(&app, SigningWait::CatchUp, chain("behind", 118, 119));
    sign_now(&app, false);
    assert!(pending().is_some());
    let long_ago = AGREEMENT_HOLD.saturating_add(Duration::from_secs(1));
    with(|f| f.deferred_at = f.deferred_at.and_then(|given| given.wall.checked_sub(long_ago).map(|wall| Given { run: given.run, wall })));
    assert!(with(|f| f.deferred_at.is_some()));
    said(&app, SigningWait::Ready, chain("at_tip", 119, 119));
    assert!(pending().is_none());
    assert!(!app.get_sheet_busy());
    assert!(app.get_sheet_error().contains("nothing was signed"), "{}", app.get_sheet_error());
    assert_eq!(asked(), ["aa", "bb", "invoice one"], "an agreement that grew old signs nothing");
    // agreed to again at the tip, it is signed
    app.set_sheet_error("".into());
    sign_now(&app, false);
    assert_eq!(asked(), ["aa", "bb", "invoice one", "cc"]);
    Ok(())
}

/// An agreement given ahead of a block is fresh for half a minute by
/// both clocks, and never when the clock on the wall went back.
#[test]
fn an_agreement_ahead_of_a_block_grows_old() -> Result<(), Box<dyn std::error::Error>> {
    let given = Given::now();
    let later = |run: u64, wall: u64| -> Option<Given> {
        Some(Given { run: given.run.checked_add(Duration::from_secs(run))?, wall: given.wall.checked_add(Duration::from_secs(wall))? })
    };
    assert!(given.fresh(given));
    assert!(given.fresh(later(10, 10).ok_or("time")?));
    assert!(given.fresh(later(30, 30).ok_or("time")?));
    assert!(!given.fresh(later(31, 31).ok_or("time")?));
    // the device slept: the running clock stood still, the wall did not
    assert!(!given.fresh(later(2, 600).ok_or("time")?));
    // the wall was set forward or back while the wallet waited
    assert!(!given.fresh(later(31, 2).ok_or("time")?));
    let back = Given { run: given.run, wall: given.wall.checked_sub(Duration::from_secs(5)).ok_or("time")? };
    assert!(!given.fresh(back));
    Ok(())
}

/// An agreement given ahead of a block stands only for the window it was
/// given in and the payment that window showed.
#[test]
fn an_agreement_ahead_of_a_block_is_to_one_payment() {
    let send = |op: &str| SendFlow { op: op.into(), slate_id: None };
    let invoice = |slate: &str, amount: u64, fee: u64| InvoiceFlow { request_id: None, existing_op: None, slate: slate.into(), amount, fee };
    let sign = Deferred::Sign { op: "aa".into(), direct: false };
    assert!(sign.stands(3, Some(&send("aa")), None));
    assert!(!sign.stands(3, Some(&send("bb")), None));
    assert!(!sign.stands(3, None, None));
    assert!(!sign.stands(0, Some(&send("aa")), None));
    assert!(!sign.stands(10, Some(&send("aa")), Some(&invoice("aa", 1, 1))));
    let pay = Deferred::Pay(invoice("one", 100, 23));
    assert!(pay.stands(10, None, Some(&invoice("one", 100, 23))));
    assert!(!pay.stands(10, None, Some(&invoice("two", 100, 23))));
    assert!(!pay.stands(10, None, Some(&invoice("one", 101, 23))));
    assert!(!pay.stands(10, None, Some(&invoice("one", 100, 24))));
    assert!(!pay.stands(10, None, None));
    assert!(!pay.stands(3, Some(&send("one")), Some(&invoice("one", 100, 23))));
}

#[test]
fn recipient_and_chat_keep_foreign_text_notices() {
    let addr = address_of_key(&[7u8; 32], true);
    for (words, expected) in [
        ("Desk 3", ""),
        ("Desk\t3", tr("Text adjusted", "Текст изменён")),
        ("DeskЯ", tr("Look-alike letters", "Похожие буквы")),
        ("DeskЯ\t3", tr("Text adjusted · look-alike letters", "Текст изменён · похожие буквы")),
    ] {
        let mut f = Flow::default();
        f.contacts.push(ContactRec { glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(), npub: String::new(), key: String::new(), shown: foreign_text(words, 80).text,
            raw_name: words.into(), address: Some(addr.clone()), checked: false, phrase: contact_phrase::Phrase::Idle });
        let (_, note, groups) = who_of(&f, Some(&addr));
        assert_eq!(note, expected);
        assert!(!groups.is_empty());
        let line = chat_line(false, 10, words, "", 11, false);
        assert_eq!(line.state.as_str(), expected);
        assert_eq!(line.warn, !expected.is_empty());
    }
    assert_eq!(chat_line(true, 10, "Desk 3", "relay_accepted", 11, false).kind, 0);
    assert_eq!(chat_line(true, 10, "Desk 3", "relay_accepted", 11, false).state.as_str(),
               tr("Relay accepted the message", "Релей принял сообщение"));
}

#[test]
fn resumed_signing_displays_the_persisted_recipient() {
    let key = [7u8; 32];
    let addr = address_of_key(&key, true);
    let mut f = Flow::default();
    f.contacts.push(ContactRec { glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(), npub: String::new(), key: String::new(), shown: "Alice".into(),
        raw_name: "Alice".into(), address: Some(addr.clone()), checked: false, phrase: contact_phrase::Phrase::Idle });
    let flow = SendFlow { op: "fixture".into(), slate_id: None };
    let review = json!({"op": "fixture", "receiver_address": hex(&key)});
    let expected = who_of(&f, Some(&addr));
    assert_eq!(review_recipient(&f, &flow, &review, true), Some(expected.clone()));
    f.op_to.insert(flow.op.clone(), ("Old label".into(), Some(addr)));
    assert_eq!(review_recipient(&f, &flow, &review, true), Some(expected));
    assert_eq!(review_recipient(&f, &flow, &json!({"op": "other", "receiver_address": null}), true), None);
}
