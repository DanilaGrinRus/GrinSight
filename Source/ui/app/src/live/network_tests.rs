use super::*;
#[test]
fn a_session_keeps_its_network_and_loses_it_on_leave() {
    // a missing status answer keeps what this session learned; leaving forgets it
    with(|f| f.testnet = Some(true));
    let read = chat_work(|_, network| network);
    assert_eq!(std::thread::spawn(read).join().ok().flatten(), Some(true));
    with(|f| f.testnet = None);
    let read = chat_work(|_, network| network);
    assert_eq!(std::thread::spawn(read).join().ok().flatten(), None);
}

#[test]
fn a_public_key_without_a_recognised_network_has_no_receiving_address() {
    let key = [9u8; 32];
    assert!(view_address(Some(key), network_value(None)).is_none());
    assert!(view_address(Some(key), network_value(Some("future"))).is_none());
    for (network, testnet) in [("main", false), ("test", true)] {
        assert_eq!(view_address(Some(key), network_value(Some(network))), Some(address_of_key(&key, testnet)));
    }
}
