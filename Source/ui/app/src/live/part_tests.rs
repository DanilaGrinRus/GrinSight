/// O42, K189, K193: what is switched off is not started. Nostr off
/// takes the message program out. Tor off is said with the chain
/// program's flag and the programs that need Tor stay named - the
/// wallet process holds them back until the switch is turned; without
/// a chain program there is no flag, and they are taken out. The
/// consent to the direct way is passed as it stands; nothing is said
/// twice, and nothing about the chain without a chain program.
#[test]
fn what_is_switched_off_is_not_started() {
    let v = |words: &[&str]| -> Vec<String> { words.iter().map(|w| (*w).to_string()).collect() };
    let all = v(&["--profile", "p", "--chain", "c", "--onion", "o", "--transport", "m", "--relay", "wss://r"]);
    assert_eq!(crate::chosen_args(&all, false, false, false), all);
    assert_eq!(crate::chosen_args(&all, true, false, false), v(&["--profile", "p", "--chain", "c", "--onion", "o", "--transport", "m", "--relay", "wss://r", "--chain-direct-post"]));
    assert_eq!(crate::chosen_args(&all, false, false, true), v(&["--profile", "p", "--chain", "c", "--onion", "o", "--transport", "m", "--relay", "wss://r", "--nostr-off"]));
    assert_eq!(crate::chosen_args(&all, false, true, false), v(&["--profile", "p", "--chain", "c", "--onion", "o", "--transport", "m", "--relay", "wss://r", "--chain-no-tor"]));
    assert_eq!(crate::chosen_args(&all, true, true, true), v(&["--profile", "p", "--chain", "c", "--onion", "o", "--transport", "m", "--relay", "wss://r", "--chain-no-tor", "--chain-direct-post", "--nostr-off"]));
    // from arguments that already carry the flags: once, and only what is chosen now
    let flagged = v(&["--profile", "p", "--chain", "c", "--chain-no-tor", "--chain-direct-post", "--onion", "o"]);
    assert_eq!(crate::chosen_args(&flagged, false, false, false), v(&["--profile", "p", "--chain", "c", "--onion", "o"]));
    assert_eq!(crate::chosen_args(&flagged, true, true, false), v(&["--profile", "p", "--chain", "c", "--onion", "o", "--chain-no-tor", "--chain-direct-post"]));
    // no chain program: nothing is said about it
    let bare = v(&["--profile", "p", "--transport", "m", "--relay", "wss://r"]);
    assert_eq!(crate::chosen_args(&bare, true, true, false), v(&["--profile", "p"]));
    // a name at the very end, without its value, is dropped alone
    assert_eq!(crate::chosen_args(&v(&["--profile", "p", "--onion"]), false, true, false), v(&["--profile", "p"]));
}
