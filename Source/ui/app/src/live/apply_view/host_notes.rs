//! The notifications the host sent since the last `View`.

use super::*;

/// Takes what the transport brought since the last refresh.
pub(crate) fn take_notes(app: &App, notes: &Mutex<VecDeque<HostNote>>) {
    let taken: Vec<HostNote> = match notes.lock() {
        Ok(mut q) => q.drain(..).collect(),
        Err(_) => return,
    };
    with(|f| {
        for note in taken {
            let Some(params) = note.data.get("params") else { continue };
            let event = field(params, "event");
            match params.get("source").and_then(Value::as_str) {
                Some("board") => {
                    if note.in_opening && note.data.get("method").and_then(Value::as_str) == Some("paycore.event") {
                        marketplace::reply_arrived(app, event);
                    }
                    continue;
                }
                Some("events") => {}
                _ => continue,
            }
            if event.get("kind").and_then(Value::as_str) == Some("dropped")
                && event.get("reason").and_then(Value::as_str) == Some("reply does not match what was sent")
            {
                if let Some(payment) = event.get("op").and_then(Value::as_str)
                    .and_then(|op| f.contact_payments.get_mut(op))
                {
                    payment.rejected = true;
                }
            }
            if note.in_opening && app.get_nostr_on() && matches!(app.get_page(), 1 | 4 | 5) {
                f.phrase_checks.event(event, note.received);
            }
            update_approvals(&mut f.incoming, event, chat::unix_now());
            if event.get("kind").and_then(Value::as_str) == Some("reply_window_expired") {
                app.global::<crate::ui::Glaux>().set_reply_window_expired(true);
            }
        }
    });
}

/// A request that came for one wallet and was not taken from the queue
/// before the lock is not a request to the wallet opened after it.
#[test]
fn a_request_to_one_wallet_is_not_shown_in_the_next() -> crate::checked::TestResult {
    use crate::checked::Checked;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window))).checked()?;
    let app = App::new().checked()?;
    let notes = Notes::default();
    let arrive = |id: &str| notes.lock().map(|mut queue| queue.push_back(HostNote::from(json!({
        "method": "paycore.event",
        "params": {"source": "events", "event": {"kind": "needs_approval", "id": id, "slate": "S1", "from": "peer"}},
    })))).is_ok();
    let shown = || with(|f| f.incoming.iter().map(|request| request.id.clone()).collect::<Vec<_>>());
    assert!(arrive("first"));
    end_session(None);
    wallet_open::forget_notes(&notes);
    take_notes(&app, &notes);
    assert!(shown().is_empty());
    // what comes for the wallet that is open now is shown
    assert!(arrive("second"));
    take_notes(&app, &notes);
    assert_eq!(shown(), ["second"]);
    // the switch itself forgets them, before the next wallet is unlocked
    let source = include_str!("../wallet_open.rs");
    let switch = source.split("pub(super) fn open_wallet_with(").nth(1).checked()?;
    let forget = switch.find("forget_notes(&queued);").checked()?;
    assert!(switch.find("install_host(host);").checked()? < forget);
    assert!(forget < switch.find("app.invoke_enter(").checked()?);
    Ok(())
}
