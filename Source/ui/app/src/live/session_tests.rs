use super::*;

#[test]
fn diagnostic_reads_distinguish_empty_lists_failed_reads_and_a_locked_wallet() {
    fn read(host: bool, history: Result<Value, CallError>, contacts: Result<Value, CallError>) -> crate::sync::Facts {
        gather_from(None, None, false, |method, _| match method {
            "host.status" if host => Ok(json!({})),
            "paycore.contacts.list" => contacts.clone(),
            "paycore.history" => history.clone(),
            _ => Err(CallError::Gone),
        }).sync
    }
    let facts = read(true, Ok(json!({"sends":[]})), Ok(json!({"contacts":[]})));
    assert_eq!((facts.history_read, facts.contacts_read), (Some(true), Some(true)));
    let facts = read(true, Err(CallError::Timeout), Ok(json!({"contacts":null})));
    assert_eq!((facts.history_read, facts.contacts_read), (Some(false), Some(false)));
    for reason in ["locked", "busy"] {
        let err = CallError::Rpc { code: -1, name: reason.into(), message: String::new() };
        let facts = read(true, Err(err.clone()), Err(err));
        assert_eq!((facts.history_read, facts.contacts_read), (None, None));
    }
    let facts = read(false, Err(CallError::Gone), Err(CallError::Timeout));
    assert_eq!((facts.history_read, facts.contacts_read), (None, None));
}

#[test]
fn diagnostic_commands_ignore_input_and_waits_and_discard_error_text() {
    use crate::sync::Kind::{MessageSend, PaymentCommand};
    let rpc = |name: &str, message: &str| -> Result<(), CallError> {
        Err(CallError::Rpc { code: -1, name: name.into(), message: message.into() })
    };
    for kind in [MessageSend, PaymentCommand] {
        for normal in ["invalid_params", "locked", "insufficient_funds", "busy", "send_quote_changed", "transport_starting"] {
            assert_eq!(command_failed(kind, &rpc(normal, "ignored")), None);
        }
        assert_eq!(command_failed(kind, &rpc("storage", "private details")), Some(true));
        assert_eq!(command_failed(kind, &Err::<(), _>(CallError::Timeout)), Some(true));
        assert_eq!(command_failed(kind, &Ok(())), Some(false));
    }
    assert_eq!(command_failed(MessageSend, &rpc("refused", "reserved contact comparison message")), None);
    assert_eq!(command_failed(MessageSend, &rpc("refused", "the transport cannot seal now")), Some(true));
}

#[test]
fn diagnostic_journal_starts_empty_after_lock() {
    with(|f| f.journal.operation(123, crate::sync::Kind::PaymentCommand, true));
    assert_eq!(with(|f| f.journal.active_count()), 1);
    end_session(None);
    assert_eq!(with(|f| f.journal.len()), 0);
}

#[test]
fn old_answer_cannot_update_a_reopened_window() {
    let shown = Arc::new(AtomicBool::new(false));
    let marker = shown.clone();
    let late = scoped_callback(move |()| marker.store(true, Ordering::SeqCst));
    end_session(None); // Leave, even when the host lock receipt is unavailable.
    let attempted = std::cell::Cell::new(false);
    let failed = enter_after_lock(true, || Err("lock unavailable"), || { attempted.set(true); Ok(()) });
    assert_eq!(failed, Err("lock unavailable"));
    assert!(!attempted.get());
    let next = enter_after_lock(true, || Ok::<_, &str>(()), || { attempted.set(true); Ok(()) });
    assert!(next.is_ok() && attempted.get());
    end_session(None); // The replacement session.
    late(());
    assert!(!shown.load(Ordering::SeqCst));
    scoped_callback(|()| shown.store(true, Ordering::SeqCst))(());
    assert!(shown.load(Ordering::SeqCst));
}
