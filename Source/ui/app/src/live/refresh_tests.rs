use super::*;

#[test]
fn wallet_action_supersedes_an_inflight_read_without_an_overlapping_read() {
    let mut refresh = RefreshState::default();
    assert!(refresh.begin(false));
    assert!(!refresh.begin(true));
    assert!(!refresh.begin(false));
    assert!(!refresh.begin(true));
    assert!(!refresh.finish(), "discard the pre-action wallet observation");
    assert!(refresh.begin(true));
    assert!(!refresh.begin(false));
    assert!(refresh.finish(), "a timer tick must not discard a current observation");
    assert!(refresh.begin(false));
}

#[test]
fn periodic_read_keeps_the_chat_open_in_the_window() {
    with(|f| f.chat = Some("test-contact".into()));
    let read = chat_work(|selected, _| selected);
    with(|f| f.chat = None);
    let selected = std::thread::spawn(read).join().ok().flatten();
    assert_eq!(selected.as_deref(), Some("test-contact"));
}
