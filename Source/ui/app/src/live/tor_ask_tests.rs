use super::tor_status::{tor_outcome, TorOutcome};
use super::*;

/// A payment that waits at the wallet's address is told from one the
/// message transport brought by its name alone.
#[test]
fn a_payment_through_tor_is_known_by_its_name() {
    assert_eq!(tor_ask("tor:7"), Some(7));
    assert_eq!(tor_ask(&format!("{TOR_ASK}{}", u64::MAX)), Some(u64::MAX));
    for other in ["", "tor:", "tor:x", "tor:-1", "7", "ab12", "TOR:7", "tor:7 "] {
        assert_eq!(tor_ask(other), None, "{other}");
    }
}

/// The outcome of a payment sent over Tor is shown in the window it was
/// sent from: the reply opens the signing, a failure says why; a closed
/// window gets neither.
#[test]
fn the_outcome_of_tor_is_shown_where_the_payment_was_sent() {
    assert_eq!(tor_outcome(true, false, None), TorOutcome::Wait);
    assert_eq!(tor_outcome(true, true, None), TorOutcome::Sign);
    assert_eq!(tor_outcome(true, false, Some("no answer")), TorOutcome::Failed("no answer".into()));
    // an earlier failure does not hide a reply that came after a second try
    assert_eq!(tor_outcome(true, true, Some("no answer")), TorOutcome::Sign);
    for (held, failed) in [(false, None), (true, None), (false, Some("no answer"))] {
        assert_eq!(tor_outcome(false, held, failed), TorOutcome::Gone);
    }
}

/// Why a payment did not get through is said in the window's words;
/// what another wallet said is kept after them.
#[test]
fn the_reason_tor_failed_is_said_in_the_windows_words() {
    assert!(tor_reason("Tor did not reach the wallet at this address (onion service not found)").starts_with("Tor did not reach the wallet at this address: it is closed"));
    assert_eq!(tor_reason("the wallet at this address refused: busy"), "The wallet at this address refused: busy");
    assert_eq!(tor_reason("the wallet at this address did not answer in time"), "The wallet at this address did not answer in time");
    assert!(tor_reason("Tor gave no outcome; whether the wallet at this address got the payment is not known").contains("is not known"));
    assert_eq!(
        tor_reason("The recipient wallet is busy (HTTP 429). Try again in 002 s."),
        "The recipient wallet is busy (HTTP 429). Try again in 2 s.",
    );
    assert_eq!(
        tor_reason("The recipient wallet is busy (HTTP 503). Try again in -1 s."),
        "The recipient wallet is busy (HTTP 503). Try again later.",
    );
    assert_eq!(tor_reason("something new"), "something new");
}

/// A refusal whose reason tells the user what to wait for says so; one
/// the window does not know keeps the general words and shows nothing
/// of the wallet's own text.
#[test]
fn a_refusal_with_a_known_reason_says_what_to_wait_for() {
    let refusal = |message: &str| say(&CallError::Rpc { code: -32011, name: "refused".into(), message: message.into() });
    assert!(refusal("the search for old outputs is not over").contains("still searching"));
    assert!(refusal("chain state unknown").contains("first block"));
    let general = refusal("refused");
    assert!(general.starts_with("The wallet will not do this now"));
    assert_eq!(refusal("anything <b>else</b>"), general);
    assert_eq!(refusal(""), general);
}

/// What Tor to an address refuses is said in words that tell the user
/// what to do; the wallet's own words are not shown as they are.
#[test]
fn refusals_of_tor_are_said_plainly() {
    let refused = |message: &str| CallError::Rpc { code: -32011, name: "refused".into(), message: message.into() };
    assert!(say_tor(&refused("refused: Tor is not ready yet")).contains("still connecting"));
    assert!(say_tor(&refused("the sender no longer waits")).contains("No payment was made"));
    assert!(say_tor(&refused("the payment names no address")).contains("by hand"));
    assert_eq!(say_tor(&refused("payment is not prepared")), say(&refused("payment is not prepared")));
    // O54: files held by another process are said as that; another failure names its step
    assert!(profile_io_words("the journal did not open: Io(Kind(WouldBlock))").contains("another GrinSight process"));
    assert!(profile_io_words("the journal did not open: Io(Custom { kind: WouldBlock, error: \"journal is locked\" })").contains("another GrinSight process"));
    assert_eq!(profile_io_words("PermissionDenied"), "The wallet's files could not be read or written (PermissionDenied)");
    assert_eq!(profile_io_words(""), "The wallet's files could not be read or written");
    // O52: a message that is not taken says why, each reason in its own words
    let vague = say(&refused("something the window has no words for"));
    let reasons = ["the wallet has no transport identity", "not a contact", "message is not usable", "too many messages are waiting for this contact", "the transport cannot seal now", "there are not two outputs to collect", "the outputs would not pay the fee of collecting them"];
    let said: std::collections::BTreeSet<String> = reasons.iter().map(|r| say(&refused(r))).collect();
    assert_eq!(said.len(), reasons.len());
    assert!(!said.contains(&vague));
    assert!(say_tor(&CallError::Rpc { code: -32032, name: "no_onion".into(), message: String::new() }).contains("not set up"));
    assert_eq!(say_tor(&CallError::Timeout), say(&CallError::Timeout));
}
