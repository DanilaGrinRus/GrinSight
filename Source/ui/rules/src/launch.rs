//! How the wallet process is started: what the owner's choices change in its
//! arguments. Nothing here is secret.

/// The wallet process's arguments as the owner's choices make them, from
/// the arguments the program has for everything switched on. Nostr off:
/// no message program. Tor off: the wallet process is told so with the
/// chain program's flag, and starts nothing that needs Tor until the
/// switch is turned (K193) - so the programs stay named. Without a chain
/// program there is no such flag, and what needs Tor is not named at
/// all. The consent to the direct way is passed as it is.
pub fn chosen_args(base: &[String], direct: bool, tor_off: bool, nostr_off: bool) -> Vec<String> {
    let mut out = Vec::with_capacity(base.len().saturating_add(2));
    let unflagged = tor_off && !base.iter().any(|a| a == "--chain");
    let mut it = base.iter();
    while let Some(arg) = it.next() {
        let dropped = match arg.as_str() {
            "--transport" | "--relay" => unflagged,
            "--onion" => unflagged,
            "--chain-direct-post" | "--chain-no-tor" | "--nostr-off" => {
                // said anew below, never twice
                continue;
            }
            _ => false,
        };
        if dropped {
            // the value goes with its name
            let _ = it.next();
        } else {
            out.push(arg.clone());
        }
    }
    if out.iter().any(|a| a == "--chain") {
        if tor_off {
            out.push("--chain-no-tor".into());
        }
        if direct {
            out.push("--chain-direct-post".into());
        }
    }
    if nostr_off && out.iter().any(|a| a == "--transport") {
        out.push("--nostr-off".into());
    }
    out
}

/// The theme a saved word stands for: one of the four, also by the words that
/// earlier versions wrote.
pub fn tint(word: &str) -> Option<&'static str> {
    match word {
        "forest" | "emerald" | "cyan" | "ice" => Some("forest"),
        "honey" | "vivid" | "mono" => Some("honey"),
        "aurora" => Some("aurora"),
        "day" => Some("day"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_changes_only_its_own_flag() {
        let list = |words: &[&str]| words.iter().map(|w| (*w).to_string()).collect::<Vec<_>>();
        let all = list(&["--profile", "p", "--chain", "c", "--transport", "m", "--relay", "r"]);
        assert_eq!(chosen_args(&all, false, false, false), all);
        assert!(chosen_args(&all, false, true, false).contains(&"--chain-no-tor".to_string()));
        assert!(chosen_args(&all, true, false, false).contains(&"--chain-direct-post".to_string()));
        assert!(chosen_args(&all, false, false, true).contains(&"--nostr-off".to_string()));
        // said once, however often it is asked
        let twice = chosen_args(&chosen_args(&all, true, true, true), true, true, true);
        assert_eq!(twice, chosen_args(&all, true, true, true));
        assert_eq!(chosen_args(&list(&["--profile", "p", "--transport", "m", "--relay", "r"]), false, true, false), list(&["--profile", "p"]));
    }
}
