use super::{nostr_lamp, tor_lamp, Facts, Part};

fn part(phase: &str) -> Part {
    Part { configured: true, phase: phase.into(), ..Part::default() }
}

fn facts(onion: &str, transport: &str) -> Facts {
    Facts { answered: true, onion: part(onion), transport: part(transport), chain: part("ready"), ..Facts::default() }
}

#[test]
fn the_tor_lamp_needs_a_proof_to_say_working() {
    assert_eq!(tor_lamp(&facts("listening", "starting")).0, 1);
    assert_eq!(tor_lamp(&facts("starting", "ready")).0, 1);
    // Mailbox readiness already required Tor bootstrap on this route.
    let mut hindered = facts("starting", "ready");
    hindered.transport.problem = "relay: no answer".into();
    assert_eq!(tor_lamp(&hindered), tor_lamp(&facts("starting", "ready")));
    assert_ne!(tor_lamp(&hindered).2, tor_lamp(&facts("listening", "ready")).2);
    assert_eq!(nostr_lamp(&hindered).0, 2);
    assert_eq!(tor_lamp(&facts("failed", "starting")).0, 2);
    assert_eq!(tor_lamp(&facts("up", "down")).0, 2);
    assert_eq!(tor_lamp(&facts("up", "starting")).0, 1);
    assert_eq!(tor_lamp(&facts("none", "none")).0, 0);
    // a message service reached directly says nothing about Tor
    let mut direct = facts("none", "ready");
    direct.direct_chat = true;
    assert_eq!(tor_lamp(&direct).0, 0);
    direct.direct_chat = false;
    direct.socks_chat = true;
    assert_eq!(tor_lamp(&direct).0, 0);
    // a transaction Tor could not send
    let mut unsent = facts("up", "starting");
    unsent.chain.problem = format!("{}tx 1", super::NOT_SENT);
    assert_eq!(tor_lamp(&unsent).0, 2);
    let mut off = facts("listening", "ready");
    off.tor_off = true;
    assert_eq!(tor_lamp(&off).0, 0);
    assert_eq!(tor_lamp(&Facts::default()).0, 2, "no answer from the wallet");
}

#[test]
fn every_lamp_says_what_to_do() {
    let mut cases = vec![facts("listening", "ready"), facts("failed", "down"), facts("up", "starting"), facts("none", "none"), Facts::default()];
    let mut off = facts("listening", "ready");
    off.tor_off = true;
    off.nostr_off = true;
    cases.push(off);
    let mut needs_tor = facts("none", "down");
    needs_tor.tor_off = true;
    cases.push(needs_tor);
    let mut hindered = facts("listening", "ready");
    hindered.transport.problem = "relay: no answer".into();
    cases.push(hindered);
    let mut unset = facts("none", "none");
    unset.transport.configured = false;
    cases.push(unset);
    for f in &cases {
        for (tone, word, hint) in [tor_lamp(f), nostr_lamp(f)] {
            assert!((0..=3).contains(&tone));
            assert!(!word.is_empty() && hint.len() > word.len(), "{word}: a hint for every case");
        }
    }
}

#[test]
fn relay_problems_preserve_the_other_channel() {
    let mut facts = Facts::default();
    facts.transport.problem = "unreachable".into();
    assert!(facts.chat_hindered() && facts.payment_hindered());
    facts.problem_channel = "chat".into();
    assert!(facts.chat_hindered() && !facts.payment_hindered());
    facts.problem_channel = "payments".into();
    assert!(!facts.chat_hindered() && facts.payment_hindered());
    facts.transport.problem.clear();
    assert!(!facts.chat_hindered() && !facts.payment_hindered());
}

#[test]
fn the_nostr_lamp_follows_the_message_service() {
    assert_eq!(nostr_lamp(&facts("listening", "ready")).0, 1);
    let mut hindered = facts("listening", "ready");
    hindered.transport.problem = "relay: no answer".into();
    assert_eq!(nostr_lamp(&hindered).0, 2);
    assert_eq!(nostr_lamp(&facts("listening", "starting")).0, 3);
    assert_eq!(nostr_lamp(&facts("listening", "down")).0, 2);
    assert_eq!(nostr_lamp(&facts("listening", "none")).0, 0);
    let mut off = facts("listening", "ready");
    off.nostr_off = true;
    assert_eq!(nostr_lamp(&off).0, 0);
    // over Tor with Tor switched off it cannot work; directly it can
    let mut no_tor = facts("none", "down");
    no_tor.tor_off = true;
    assert_eq!(nostr_lamp(&no_tor).0, 2);
    let mut direct = facts("none", "ready");
    direct.tor_off = true;
    direct.direct_chat = true;
    assert_eq!(nostr_lamp(&direct).0, 1);
    assert_eq!(nostr_lamp(&Facts::default()).0, 2, "no answer from the wallet");
}
