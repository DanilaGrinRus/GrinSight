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
