//! The mailbox against a small relay on the loopback interface: two
//! profiles, real gift wraps, real WebSocket connections, no Tor.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};
#[path = "../../../test-support/temp.rs"]
mod temp;
use temp::Temp;

use fly_mailbox_nostr::store::{ReplyStore, StoreError, StoredReply, MAX_REPLIES};
use fly_mailbox_nostr::{Connecting, Connector, NostrMailbox, Timing, SharedNote, RECONNECT_AFTER, RECONNECT_MAX};
use fly_nostr::nostr::contact_session::{Audience, ContactSession, Note, RelayInbox};
use fly_paycore_mailbox::{Mailbox, Published};
use fly_paycore_mailbox_pipe::{serve, Config, PipeMailbox};
use futures_util::{SinkExt, StreamExt};
use ::nostr::prelude::{FinalizeEvent as _, FinalizeUnsignedEvent as _, FinalizeEventAsync as _, GiftWrapBuilder};
use ::nostr::prelude::{ClientMessage, Event, EventBuilder, Keys, Kind, PublicKey, Tag};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio_tungstenite::tungstenite::Message as Wire;

const S1: &str = "BEGINSLATEPACK. 4H1qx1wHe668tFW yC2gfL8PPd8kSgv pcXQhyRkHbyKHZg GN75o7uWoT3dkib R2tj1fFGN2FoRLY GWmtgsneoXf7N4D uVWuyZSamPhfF1u AHRaYWvhF7jQvKx wNJAc7qmVm9JVcm NJLEw4k5BU7jY6S eb. ENDSLATEPACK.";
const S2: &str = "BEGINSLATEPACK. 5H1qx1wHe668tFW yC2gfL8PPd8kSgv pcXQhyRkHbyKHZg GN75o7uWoT3dkib R2tj1fFGN2FoRLY GWmtgsneoXf7N4D uVWuyZSamPhfF1u AHRaYWvhF7jQvKx wNJAc7qmVm9JVcm NJLEw4k5BU7jY6S eb. ENDSLATEPACK.";
const OTHER: &str = "BEGINSLATEPACK. 6H1qx1wHe668tFW yC2gfL8PPd8kSgv pcXQhyRkHbyKHZg GN75o7uWoT3dkib R2tj1fFGN2FoRLY GWmtgsneoXf7N4D uVWuyZSamPhfF1u AHRaYWvhF7jQvKx wNJAc7qmVm9JVcm NJLEw4k5BU7jY6S eb. ENDSLATEPACK.";

const UP: u8 = 0;
/// Takes the event and says nothing; the event is lost.
const DOWN: u8 = 1;
/// Stores the event, but the acknowledgement is lost.
const SILENT: u8 = 2;
/// Answers every event with a refusal in its own words.
const REFUSING: u8 = 3;
/// What the refusing relay says, as it stands in its JSON answer.
/// Anybody's text: a control character, a letter of another script, and
/// (with what is appended to it) more than anyone should be shown.
const REFUSAL: &str = "blocked: not\\u0007 on the list \\u0444";

#[derive(Default)]
struct RelayState {
    mode: AtomicU8,
    events: Mutex<Vec<Event>>,
    subs: Mutex<Vec<(String, UnboundedSender<String>)>>,
    publishes: AtomicU32,
    connections: AtomicU32,
    /// Reads and writes only for a connection that has proved its key (NIP-42).
    auth: std::sync::atomic::AtomicBool,
    /// Keys that have proved themselves, in order.
    authed: Mutex<Vec<PublicKey>>,
    refusals: AtomicU32,
    /// Takes a gift wrap only if it carries its addressee and nothing else,
    /// in the words of the relay that taught us this.
    strict: std::sync::atomic::AtomicBool,
}
struct Relay {
    url: String,
    state: Arc<RelayState>,
}
impl Relay {
    fn start() -> TestResult<Relay> {
        let state = Arc::new(RelayState::default());
        let shared = state.clone();
        let (ready, port) = std::sync::mpsc::channel();
        std::thread::spawn(move || -> TestResult {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().checked()?;
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.checked()?;
                ready.send(listener.local_addr().checked()?.port()).checked()?;
                loop {
                    let (socket, peer) = listener.accept().await.checked()?;
                    assert!(peer.ip().is_loopback());
                    let state = shared.clone();
                    tokio::spawn(async move {
                        let Ok(ws) = tokio_tungstenite::accept_async(socket).await else { return Ok(()) };
                        state.connections.fetch_add(1, Ordering::SeqCst);
                        let (mut sink, mut stream) = ws.split();
                        let (out, mut outbox) = unbounded_channel::<String>();
                        // the challenge comes with the first refusal, not with
                        // the greeting: whatever the client sends first is
                        // certain to be turned away once
                        let mut proved = !state.auth.load(Ordering::SeqCst);
                        let challenge = "[\"AUTH\",\"a-challenge-for-this-connection\"]".to_string();
                        tokio::spawn(async move {
                            while let Some(text) = outbox.recv().await {
                                if text.is_empty() {
                                    let _ = sink.send(Wire::Close(None)).await;
                                    return;
                                }
                                if sink.send(Wire::Text(text.into())).await.is_err() {
                                    return;
                                }
                            }
                        });
                        while let Some(Ok(frame)) = stream.next().await {
                            let Wire::Text(text) = frame else { continue };
                            match ClientMessage::from_json(text.as_str()) {
                                Ok(ClientMessage::Auth(event)) => {
                                    let good = event.verify().is_ok()
                                        && event.kind == Kind::Authentication
                                        && event.as_json().contains("a-challenge-for-this-connection");
                                    if good {
                                        proved = true;
                                        state.authed.lock().checked()?.push(event.pubkey);
                                    }
                                    let _ = out.send(format!("[\"OK\",\"{}\",{good},\"\"]", event.id));
                                }
                                Ok(ClientMessage::Req { subscription_id, .. }) if !proved => {
                                    state.refusals.fetch_add(1, Ordering::SeqCst);
                                    let _ = out.send(format!(
                                        "[\"CLOSED\",\"{subscription_id}\",\"auth-required: prove who is reading\"]"
                                    ));
                                    let _ = out.send(challenge.clone());
                                }
                                Ok(ClientMessage::Event(event)) if !proved => {
                                    state.refusals.fetch_add(1, Ordering::SeqCst);
                                    let _ = out.send(format!(
                                        "[\"OK\",\"{}\",false,\"auth-required: prove who is writing\"]",
                                        event.id
                                    ));
                                    let _ = out.send(challenge.clone());
                                }
                                Ok(ClientMessage::Req { subscription_id, .. }) => {
                                    let sub = subscription_id.to_string();
                                    for e in state.events.lock().checked()?.iter() {
                                        let _ = out.send(format!("[\"EVENT\",\"{sub}\",{}]", e.as_json()));
                                    }
                                    let _ = out.send(format!("[\"EOSE\",\"{sub}\"]"));
                                    state.subs.lock().checked()?.push((sub, out.clone()));
                                }
                                Ok(ClientMessage::Event(event)) => {
                                    state.publishes.fetch_add(1, Ordering::SeqCst);
                                    let mode = state.mode.load(Ordering::SeqCst);
                                    if mode == DOWN || event.verify().is_err() {
                                        continue;
                                    }
                                    if state.strict.load(Ordering::SeqCst) && event.tags.len() != 1 {
                                        state.refusals.fetch_add(1, Ordering::SeqCst);
                                        let _ = out.send(format!(
                                            "[\"OK\",\"{}\",false,\"blocked: expiration not allowed on gift wraps\"]",
                                            event.id
                                        ));
                                        continue;
                                    }
                                    if mode == REFUSING {
                                        let _ = out.send(format!("[\"OK\",\"{}\",false,\"{REFUSAL}{}\"]", event.id, "!".repeat(400)));
                                        continue;
                                    }
                                    let fresh = {
                                        let mut events = state.events.lock().checked()?;
                                        let fresh = !events.iter().any(|e| e.id == event.id);
                                        if fresh {
                                            events.push(event.as_ref().clone());
                                        }
                                        fresh
                                    };
                                    if fresh {
                                        for (sub, to) in state.subs.lock().checked()?.iter() {
                                            let _ = to.send(format!("[\"EVENT\",\"{sub}\",{}]", event.as_json()));
                                        }
                                    }
                                    if mode == UP {
                                        let _ = out.send(format!("[\"OK\",\"{}\",true,\"\"]", event.id));
                                    }
                                }
                                _ => {}
                            }
                        }
                        TestResult::Ok(())
                    });
                }
            })
        });
        Ok(Relay {
            url: format!("ws://127.0.0.1:{}", port.recv().checked()?),
            state,
        })
    }
    fn stored(&self) -> TestResult<Vec<Event>> {
        Ok(self.state.events.lock().checked()?.clone())
    }
    fn set(&self, mode: u8) {
        self.state.mode.store(mode, Ordering::SeqCst);
    }
}

struct Loopback {
    relays: Vec<String>,
    /// Longest wait for one connection.
    wait: Duration,
}
impl Loopback {
    fn one(relay: &str) -> Loopback {
        Loopback { relays: vec![relay.to_string()], wait: Duration::from_secs(5) }
    }
}
#[test]
#[ignore = "requires a built fly-paycore-host and a Python interpreter"]
fn real_hosts_exchange_chat_on_a_loopback_relay() -> TestResult {
    let relay = Relay::start()?;
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools-audit/check_loopback_chat.py");
    let status = std::process::Command::new(std::env::var_os("GRINSIGHT_AUDIT_PYTHON").unwrap_or_else(|| "python".into()))
        .arg("-B").arg(script)
        .arg("--host").arg(std::env::var_os("GRINSIGHT_AUDIT_HOST").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "built host path required")))?)
        .arg("--mailbox").arg(env!("CARGO_BIN_EXE_fly-mailbox"))
        .arg("--relay").arg(&relay.url).status().checked()?;
    assert!(status.success(), "host-to-host chat did not complete");
    let stored = relay.stored()?;
    // Two ordinary messages, then six comparison words and the acknowledgement.
    let distinct: std::collections::HashSet<_> = stored.iter().map(|event| event.id).collect();
    assert_eq!(distinct.len(), 9);
    assert!(stored.iter().all(|event| event.kind == Kind::GiftWrap && event.verify().is_ok()));
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the compiled host integration test with the test-chain feature"]
async fn funded_payments_confirm_through_two_hosts_directly_and_over_socks5() -> TestResult {
    check_host_relays("funded_contact_uses_the_real_mailbox_and_confirms_both_wallets", 2).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the compiled host integration test with the test-chain feature"]
async fn nostr_with_glaux_contacts_directly_and_over_socks5() -> TestResult {
    // Seven Nostr messages plus payment and reply. No GlauxMail traffic on the relay.
    check_host_relays("glaux_i2p::real_nostr_after_glaux_exchange", 9).await
}

async fn check_host_relays(scenario: &str, expected_events: usize) -> TestResult {
    let test_bin = std::env::var_os("GRINSIGHT_AUDIT_HOST_TEST").checked()?;
    for proxied in [false, true] {
        let relay = Relay::start()?;
        let (proxy, connections, proxy_task) = loopback_socks5(&relay).await?;
        let mut test = std::process::Command::new(&test_bin);
        test.args(["--exact", scenario, "--ignored", "--nocapture"])
            .env("GRINSIGHT_AUDIT_MAILBOX", env!("CARGO_BIN_EXE_fly-mailbox"))
            .env("GRINSIGHT_AUDIT_RELAY", &relay.url)
            .env_remove("GRINSIGHT_AUDIT_SOCKS_PORT");
        if proxied {
            test.env("GRINSIGHT_AUDIT_SOCKS_PORT", proxy.port().to_string());
        }
        assert!(test.status().checked()?.success(), "funded transfer failed (SOCKS5={proxied})");
        assert_eq!(connections.load(Ordering::SeqCst) > 0, proxied);
        let events = relay.stored()?;
        let distinct: std::collections::HashSet<_> = events.iter().map(|event| event.id).collect();
        assert_eq!(distinct.len(), expected_events, "{scenario}");
        assert!(events.iter().all(|event| event.kind == Kind::GiftWrap && event.verify().is_ok()));
        println!("SOCKS5={proxied}: {expected_events} signed envelopes, one posted transaction, confirmed by both synthetic wallets");
        proxy_task.abort();
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires run_glaux_udp_netns.sh and the funded host integration binary"]
fn signed_signals_establish_the_udp_route_for_a_funded_contact_payment() -> TestResult {
    let relay = Relay::start()?;
    let status = std::process::Command::new(std::env::var_os("GRINSIGHT_AUDIT_HOST_TEST").checked()?)
        .args(["--ignored", "--exact", "glaux_udp::automatic_glaux_contact_confirms_over_udp_when_tcp_is_blocked", "--nocapture"])
        .env("GRINSIGHT_AUDIT_SIGNAL_RELAY", &relay.url)
        .env("GRINSIGHT_AUDIT_MAILBOX", env!("CARGO_BIN_EXE_fly-mailbox"))
        .status().checked()?;
    assert!(status.success());
    let events = relay.stored()?;
    let distinct: std::collections::HashSet<_> = events.iter().map(|event| event.id).collect();
    assert!(distinct.len() >= 4, "missing offers or answers for one of the two UDP connections");
    assert!(events.iter().all(|event| event.kind == Kind::GiftWrap && event.verify().is_ok()));
    println!("GlauxMail Nostr signalling: {} distinct signed encrypted events", distinct.len());
    Ok(())
}

/// An address where nothing listens, and how often it was tried.
const NOBODY: &str = "ws://127.0.0.1:1";
static KNOCKS: AtomicU32 = AtomicU32::new(0);
impl Connector for Loopback {
    fn relays(&self) -> usize {
        self.relays.len()
    }
    fn timeout(&self) -> Duration {
        self.wait
    }
    fn name(&self, relay: usize) -> String {
        format!("relay {relay}")
    }
    fn connect(&mut self, keys: &Keys, audience: Audience, relay: usize, note: SharedNote) -> Connecting {
        let url = self.relays.get(relay).cloned().unwrap_or_default();
        if url == NOBODY {
            KNOCKS.fetch_add(1, Ordering::SeqCst);
        }
        let (wait, keys) = (self.wait, keys.clone());
        Box::pin(async move {
            let endpoint = if let Some(endpoint) = url.strip_prefix("delayed:") {
                tokio::time::sleep(Duration::from_millis(650)).await;
                endpoint
            } else { &url };
            RelayInbox::connect_loopback_noted(keys, audience, endpoint, wait, &note).await
        })
    }
}

impl Temp {
    fn new(tag: &str) -> TestResult<Temp> {
        Temp::make("fly-mailbox", tag, None)
    }
}
/// Ask until a message is there.
fn wait_incoming(m: &mut impl Mailbox) -> fly_paycore_mailbox::Incoming {
    let until = std::time::Instant::now().checked_add(Duration::from_secs(20)).unwrap_or_else(std::time::Instant::now);
    loop {
        if let Some(found) = m.next_incoming() {
            return found;
        }
        assert!(std::time::Instant::now() < until, "no message arrived");
    }
}
fn timing() -> Timing {
    Timing {
        delivery_window: Duration::from_secs(600),
        publish_timeout: Duration::from_secs(2),
        poll: Duration::from_millis(300),
        ..Timing::default()
    }
}
fn mailbox(keys: &Keys, contacts: &[&Keys], relay: &str, dir: &Temp, timing: Timing) -> TestResult<NostrMailbox<Loopback>> {
    let contacts: Vec<[u8; 32]> = contacts.iter().map(|k| k.public_key().to_bytes()).collect();
    Ok(NostrMailbox::new(
        keys.clone(),
        &contacts,
        Loopback::one(relay),
        ReplyStore::open(&dir.0, [9; 32]).checked()?,
        timing,
    )
    .checked()?)
}
fn id_of(bytes: &[u8]) -> TestResult<[u8; 32]> {
    Ok(*Event::from_json(std::str::from_utf8(bytes).checked()?).checked()?.id.as_bytes())
}

/// A payment message goes out, the reply comes back, and every repeat on
/// the way is the same message.
#[test]
fn a_message_crosses_and_the_reply_comes_back() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("a")?, Temp::new("b")?);
    let mut a = mailbox(&alice, &[&bob], &relay.url, &da, timing())?;
    let mut b = mailbox(&bob, &[&alice], &relay.url, &db, timing())?;
    let to_bob = bob.public_key().to_bytes();
    let from_alice = alice.public_key().to_bytes();

    // sealing touches neither the relay nor the text's privacy
    let envelope = a.seal(&to_bob, S1).checked()?;
    assert_eq!(relay.state.connections.load(Ordering::SeqCst), 0, "sealing connected to the relay");
    assert_eq!(envelope.event_id, id_of(&envelope.bytes)?);
    assert!(!String::from_utf8_lossy(&envelope.bytes).contains("BEGINSLATEPACK"));
    assert!(!String::from_utf8_lossy(&envelope.bytes).contains("expiration"));
    assert_ne!(a.seal(&to_bob, S1).checked()?.event_id, envelope.event_id);

    assert_eq!(a.publish(&envelope), Published::Accepted);
    assert_eq!(a.publish(&envelope), Published::Accepted);
    assert_eq!(relay.stored()?.len(), 1, "a repeat became a second message");
    assert_eq!(*relay.stored()?.first().checked()?.id.as_bytes(), envelope.event_id);

    // the recipient gets it, again and again until it says it is done
    let got = wait_incoming(&mut b);
    assert_eq!((got.id, got.from, got.text.as_str()), (envelope.event_id, from_alice, S1));
    assert!(b.next_incoming().is_none(), "the same message twice in one round");
    assert_eq!(b.next_incoming().map(|m| m.id), Some(envelope.event_id));
    assert!(b.next_incoming().is_none());

    // nothing is stored for it yet
    assert_eq!(b.resend_reply(&got.id), None);
    assert_eq!(b.reply(&got.id, S2), Published::Accepted);
    assert_eq!(relay.stored()?.len(), 2);
    let reply_id = *relay.stored()?.get(1).checked()?.id.as_bytes();
    // asked again, the mailbox sends the stored reply, not a new one
    assert_eq!(b.resend_reply(&got.id), Some(Published::Accepted));
    assert_eq!(b.reply(&got.id, OTHER), Published::Accepted);
    assert_eq!(relay.stored()?.len(), 2, "the reply was built again");
    b.done(&got.id);
    assert!(b.next_incoming().is_none());
    assert!(b.next_incoming().is_none(), "a finished message came again");

    let back = a.next_incoming().checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "the reply did not arrive")))?;
    assert_eq!((back.id, back.from, back.text.as_str()), (reply_id, to_bob, S2));
    a.done(&back.id);
    assert!(a.next_incoming().is_none());
    assert!(a.next_incoming().is_none());
    Ok(())
}

/// A payment may wait for the whole configured window. Chat keeps its own
/// short one: a conversation tells a repeated message apart only among the
/// messages it still keeps, so a relay must not return a week of them.
#[test]
fn a_week_for_payments_does_not_lengthen_chat() -> TestResult {
    let relay = Relay::start()?;
    let (a, b) = (Keys::generate(), Keys::generate());
    let (first, second) = (Temp::new("week-a")?, Temp::new("week-b")?);
    let week = Duration::from_secs(7 * 24 * 60 * 60);
    let mut sender = mailbox(&a, &[&b], &relay.url, &first, Timing { delivery_window: week, ..timing() })?;
    let to = b.public_key().to_bytes();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).checked()?.as_secs();
    let payment = sender.seal(&to, S1).checked()?;
    let chat = sender.seal(&to, &format!("{}hello", fly_paycore_mailbox::MESSAGE_PREFIX)).checked()?;
    let near = |deadline: u64, window: Duration| {
        let end = now.saturating_add(window.as_secs());
        (end.saturating_sub(2)..=end.saturating_add(5)).contains(&deadline)
    };
    assert!(near(payment.expires_at, week), "a payment waits a week");
    assert!(near(chat.expires_at, fly_mailbox_nostr::CHAT_WINDOW), "chat keeps its short window");
    // one second over the protocol's limit is refused when the mailbox is made
    let over = Timing { delivery_window: week.saturating_add(Duration::from_secs(1)), ..timing() };
    assert!(mailbox(&a, &[&b], &relay.url, &second, over).is_err());
    Ok(())
}

#[test]
fn chat_text_is_private_and_slatepack_quoted_in_chat_stays_text() -> TestResult {
    let relay = Relay::start()?;
    let (a, b) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("chat-a")?, Temp::new("chat-b")?);
    let mut sender = mailbox(&a, &[&b], &relay.url, &da, timing())?;
    let mut recipient = mailbox(&b, &[&a], &relay.url, &db, timing())?;
    let text = format!("{}Текст в чате\n{S1}", fly_paycore_mailbox::MESSAGE_PREFIX);
    let to = b.public_key().to_bytes();
    assert!(sender.seal(&to, fly_paycore_mailbox::MESSAGE_PREFIX).is_err());
    let too_long = format!("{}{}", fly_paycore_mailbox::MESSAGE_PREFIX, "x".repeat(2001));
    assert!(sender.seal(&to, &too_long).is_err());
    let envelope = sender.seal(&to, &text).checked()?;
    assert_eq!(relay.state.connections.load(Ordering::SeqCst), 0);
    assert_eq!(sender.publish_chat(&envelope), Published::Accepted);
    assert_eq!(sender.publish_chat(&envelope), Published::Accepted);
    assert_eq!(relay.stored()?.len(), 1);
    assert!(!relay.stored()?.first().checked()?.as_json().contains("GSTEXT1"));
    let received = wait_incoming(&mut recipient);
    assert_eq!(received.id, envelope.event_id);
    assert_eq!(received.from, a.public_key().to_bytes());
    assert_eq!(received.text, text);
    Ok(())
}

/// A letter on its second way names the first one in a tag; the words stay the
/// same, so a wallet that does not know the tag shows them as they are.
#[test]
fn a_repeated_letter_carries_the_number_of_the_first() -> TestResult {
    use fly_paycore_mailbox::{letter_copy, read_letter, MESSAGE_PREFIX};
    let relay = Relay::start()?;
    let (a, b) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("copy-a")?, Temp::new("copy-b")?);
    let mut sender = mailbox(&a, &[&b], &relay.url, &da, timing())?;
    let mut recipient = mailbox(&b, &[&a], &relay.url, &db, timing())?;
    let to = b.public_key().to_bytes();
    assert!(sender.seal(&to, &letter_copy(&[7; 32], "")).is_err());
    assert!(sender.seal(&to, &letter_copy(&[7; 32], "gs-invite-v1:{}")).is_err());
    let longest = "x".repeat(fly_paycore_mailbox::MAX_MESSAGE_LEN);
    let envelope = sender.seal(&to, &letter_copy(&[7; 32], &longest)).checked()?;
    assert_eq!(sender.publish_chat(&envelope), Published::Accepted);
    let received = wait_incoming(&mut recipient);
    assert_eq!(received.id, envelope.event_id);
    assert_eq!(read_letter(&received.text), Some((Some([7; 32]), longest.as_str())));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).checked()?.as_secs();
    assert!(envelope.expires_at >= now.saturating_add(timing().delivery_window.as_secs()).saturating_sub(2), "it waits as long as a payment");
    // a broken number is no number, and the words are not lost
    let odd = format!("{MESSAGE_PREFIX}\u{2}7\u{3}hello");
    assert_eq!(read_letter(&odd), Some((None, "\u{2}7\u{3}hello")));
    Ok(())
}

#[test]
fn relay_trouble_is_reported_as_it_is() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (da, db, dc) = (Temp::new("a")?, Temp::new("b")?, Temp::new("c")?);
    let mut a = mailbox(&alice, &[&bob], &relay.url, &da, timing())?;
    let to_bob = bob.public_key().to_bytes();
    let envelope = a.seal(&to_bob, S1).checked()?;

    relay.set(DOWN);
    assert_eq!(a.publish(&envelope), Published::Unknown);
    assert!(relay.stored()?.is_empty());
    relay.set(SILENT);
    assert_eq!(a.publish(&envelope), Published::Unknown);
    assert_eq!(relay.stored()?.len(), 1);
    relay.set(UP);
    assert_eq!(a.publish(&envelope), Published::Accepted);
    assert_eq!(relay.stored()?.len(), 1);
    assert!(relay.state.publishes.load(Ordering::SeqCst) >= 3);

    // no relay at all: sealing still works, publishing is "unknown"
    let mut offline = mailbox(&alice, &[&bob], "ws://127.0.0.1:9", &dc, timing())?;
    let sealed = offline.seal(&to_bob, S1).checked()?;
    assert_eq!(offline.publish(&sealed), Published::Unknown);
    assert!(offline.next_incoming().is_none());

    // what is refused before the network
    assert!(a.seal(&Keys::generate().public_key().to_bytes(), S1).is_err(), "sealed for a stranger");
    assert!(a.seal(&to_bob, "{\"not\":\"armor\"}").is_err());
    let mut junk = envelope.clone();
    junk.bytes = b"{}".to_vec();
    let before = relay.state.publishes.load(Ordering::SeqCst);
    assert_eq!(a.publish(&junk), Published::Unknown);
    let mut tampered = envelope.clone();
    let at = tampered.bytes.len() / 2;
    let byte = tampered.bytes.get_mut(at).checked()?;
    *byte = if *byte == b'a' { b'b' } else { b'a' };
    assert_eq!(a.publish(&tampered), Published::Unknown);
    assert_eq!(relay.state.publishes.load(Ordering::SeqCst), before, "a bad envelope reached the relay");

    // a closed delivery window is said to be closed
    let short = Timing { delivery_window: Duration::from_secs(1), ..timing() };
    let mut hasty = mailbox(&alice, &[&bob], &relay.url, &db, short)?;
    let late = hasty.seal(&to_bob, S1).checked()?;
    std::thread::sleep(Duration::from_millis(2100));
    assert_eq!(hasty.publish(&late), Published::Expired);
    assert_eq!(relay.stored()?.len(), 1);
    Ok(())
}

/// A reply that could not be sent survives a restart and is sent as it was.
/// A relay that lets only proven keys read and write (NIP-42) is answered
/// with the profile's key, without anyone being asked, and then works like
/// any other. Being asked to prove the key is not a failure.
#[test]
fn a_relay_that_asks_for_authentication_is_answered() -> TestResult {
    let relay = Relay::start()?;
    relay.state.auth.store(true, Ordering::SeqCst);
    let (ka, kb) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("auth-a")?, Temp::new("auth-b")?);
    let mut a = mailbox(&ka, &[&kb], &relay.url, &da, timing())?;
    let mut b = mailbox(&kb, &[&ka], &relay.url, &db, timing())?;
    let b_key = kb.public_key().to_bytes();

    let sealed = a.seal(&b_key, S1).checked()?;
    let outcome = a.publish(&sealed);
    assert_eq!((outcome, a.problem()), (Published::Accepted, None));
    let got = wait_incoming(&mut b);
    assert_eq!((got.from, got.text.as_str()), (ka.public_key().to_bytes(), S1));
    assert_eq!(b.reply(&got.id, S2), Published::Accepted);
    b.done(&got.id);
    let back = wait_incoming(&mut a);
    assert_eq!((back.from, back.text.as_str()), (b_key, S2));
    assert_eq!((a.problem(), b.problem()), (None, None));
    // each side proved its own key and no other; the relay did turn both
    // away before that
    let authed = relay.state.authed.lock().checked()?.clone();
    assert!(authed.contains(&ka.public_key()) && authed.contains(&kb.public_key()));
    assert!(authed.iter().all(|k| *k == ka.public_key() || *k == kb.public_key()));
    assert!(relay.state.refusals.load(Ordering::SeqCst) >= 2, "the relay turns each side away once");
    assert_eq!(relay.state.connections.load(Ordering::SeqCst), 2, "one connection each, not one per attempt");
    Ok(())
}

/// What a relay sees of a payment is a gift wrap with its addressee and
/// nothing else: no deadline for the relay to object to or to tell our
/// messages by. The deadline is inside; a message that is read after it has
/// passed is not taken, and a reply past its deadline is not sent.
#[test]
fn the_deadline_travels_inside_the_envelope() -> TestResult {
    let relay = Relay::start()?;
    relay.state.strict.store(true, Ordering::SeqCst);
    let (ka, kb) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("inside-a")?, Temp::new("inside-b")?);
    let brief = Timing { delivery_window: Duration::from_secs(2), ..timing() };
    let mut a = mailbox(&ka, &[&kb], &relay.url, &da, brief)?;
    let b_key = kb.public_key().to_bytes();

    let began = std::time::Instant::now();
    let sealed = a.seal(&b_key, S1).checked()?;
    assert!(!String::from_utf8_lossy(&sealed.bytes).contains("expiration"));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).checked()?.as_secs();
    assert!((now.saturating_add(1)..=now.saturating_add(3)).contains(&sealed.expires_at), "the caller is told the deadline");
    let outcome = a.publish(&sealed);
    assert_eq!((outcome, a.problem()), (Published::Accepted, None), "a strict relay took it");
    assert_eq!(relay.state.refusals.load(Ordering::SeqCst), 0);
    let stored = relay.stored()?;
    assert_eq!((stored.len(), stored.first().checked()?.tags.len()), (1, 1));
    assert_eq!(stored.first().checked()?.tags.public_keys().next(), Some(kb.public_key()));

    // read in time: taken, and answered
    let mut b = mailbox(&kb, &[&ka], &relay.url, &db, brief)?;
    let got = wait_incoming(&mut b);
    assert!(began.elapsed() < Duration::from_secs(2), "the test was too slow to mean anything");
    assert_eq!(got.text, S1);
    assert_eq!(b.reply(&got.id, S2), Published::Accepted);
    assert_eq!(relay.stored()?.iter().filter(|e| e.tags.len() != 1).count(), 0);
    // the stored reply is not sent once its own deadline has passed
    std::thread::sleep(Duration::from_millis(2200));
    assert_eq!(b.resend_reply(&got.id), Some(Published::Expired));
    // Crossing the deadline does not offer the unacknowledged message to a
    // new application poll, even on the same still-open session.
    assert!(b.next_incoming().is_none());
    assert!(b.next_incoming().is_none());
    assert_eq!(a.publish(&sealed), Published::Expired, "the core's deadline stops publication");
    let stored = relay.stored()?.len();

    // read late: the relay still serves both messages, nobody takes them
    drop((a, b));
    let (da2, db2) = (Temp::new("inside-a2")?, Temp::new("inside-b2")?);
    let mut late_b = mailbox(&kb, &[&ka], &relay.url, &db2, brief)?;
    let mut late_a = mailbox(&ka, &[&kb], &relay.url, &da2, brief)?;
    for _ in 0..4 {
        assert!(late_b.next_incoming().is_none(), "a payment past its deadline was handed to the core");
        assert!(late_a.next_incoming().is_none(), "a reply past its deadline was handed to the core");
    }
    assert_eq!(relay.stored()?.len(), stored);
    Ok(())
}

/// What stands in the way is said in words: the relay's own answer, cut to
/// plain text; that the relay cannot be reached; and nothing once it works.
/// A relay that cannot be reached is tried again after a pause that grows.
#[test]
fn the_reason_of_a_failure_is_kept_for_the_user() -> TestResult {
    let relay = Relay::start()?;
    let (ka, kb) = (Keys::generate(), Keys::generate());
    let dir = Temp::new("reason")?;
    let mut a = mailbox(&ka, &[&kb], &relay.url, &dir, timing())?;
    let sealed = a.seal(&kb.public_key().to_bytes(), S1).checked()?;
    assert_eq!(a.problem(), None);

    relay.set(REFUSING);
    assert_eq!(a.publish(&sealed), Published::Unknown);
    let said = a.problem().checked()?;
    assert!(said.starts_with("the relay did not accept the message: blocked: not? on the list ?!!!"), "{said}");
    assert!(said.len() <= 240 && said.chars().all(|c| c.is_ascii_graphic() || c == ' '), "{said}");
    // a relay that takes the message and says nothing
    relay.set(DOWN);
    assert_eq!(a.publish(&sealed), Published::Unknown);
    assert_eq!(a.problem().as_deref(), Some("the relay did not answer in time"));
    relay.set(UP);
    assert_eq!(a.publish(&sealed), Published::Accepted);
    assert_eq!(a.problem(), None, "it works: there is nothing to say");

    // no relay at that address: said so, and not knocked on at every call
    let dead = Temp::new("dead")?;
    let (first, longest) = (Duration::from_millis(400), Duration::from_millis(1000));
    let patient = Timing { reconnect: first, reconnect_max: longest, ..timing() };
    let mut c = mailbox(&ka, &[&kb], NOBODY, &dead, patient)?;
    let knocks = || KNOCKS.load(Ordering::SeqCst);
    let try_many = |c: &mut NostrMailbox<Loopback>| {
        for _ in 0..20 {
            assert_eq!(c.publish(&sealed), Published::Unknown);
            assert!(c.next_incoming().is_none());
        }
    };
    try_many(&mut c);
    assert_eq!(knocks(), 1);
    let said = c.problem().checked()?;
    assert!(said.starts_with("the relay could not be reached"), "{said}");
    // after the first pause once more, then twice as long, then no longer
    // than the limit
    std::thread::sleep(first + Duration::from_millis(50));
    try_many(&mut c);
    assert_eq!(knocks(), 2);
    std::thread::sleep(first + Duration::from_millis(50));
    try_many(&mut c);
    assert_eq!(knocks(), 2, "the pause did not grow");
    std::thread::sleep(first);
    try_many(&mut c);
    assert_eq!(knocks(), 3);
    std::thread::sleep(longest + Duration::from_millis(50));
    try_many(&mut c);
    std::thread::sleep(longest + Duration::from_millis(50));
    try_many(&mut c);
    assert_eq!(knocks(), 5, "the pause grew past its limit");
    assert_eq!(c.problem().checked()?, said, "the reason stays while nothing new is known");
    // the product's pauses
    assert_eq!((RECONNECT_AFTER, RECONNECT_MAX), (Duration::from_secs(5), Duration::from_secs(300)));
    assert_eq!((Timing::default().reconnect, Timing::default().reconnect_max), (RECONNECT_AFTER, RECONNECT_MAX));
    Ok(())
}

#[test]
fn a_stored_reply_survives_a_restart() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("a")?, Temp::new("b")?);
    let mut a = mailbox(&alice, &[&bob], &relay.url, &da, timing())?;
    let envelope = a.seal(&bob.public_key().to_bytes(), S1).checked()?;
    assert_eq!(a.publish(&envelope), Published::Accepted);

    let mut b = mailbox(&bob, &[&alice], &relay.url, &db, timing())?;
    let got = b.next_incoming().checked()?;
    relay.set(DOWN);
    assert_eq!(b.reply(&got.id, S2), Published::Unknown);
    assert_eq!(relay.stored()?.len(), 1);
    drop(b);

    // a new start: the request comes again from the relay, the reply from disk
    relay.set(UP);
    let mut b = mailbox(&bob, &[&alice], &relay.url, &db, timing())?;
    let again = b.next_incoming().checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "the request did not come again")))?;
    assert_eq!(again.id, got.id);
    assert_eq!(b.reply(&again.id, OTHER), Published::Accepted);
    b.done(&again.id);
    let back = a.next_incoming().checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "the reply did not arrive")))?;
    assert_eq!(back.text, S2, "the reply was built again after the restart");
    assert_eq!(relay.stored()?.len(), 2);

    // with another storage key the stored reply is not found (the key is
    // part of the file name) and asking to resend sends nothing; a new
    // `reply` after that is not tried here
    let contacts = [alice.public_key().to_bytes()];
    let mut wrong = NostrMailbox::new(
        bob.clone(),
        &contacts,
        Loopback::one(&relay.url),
        ReplyStore::open(&db.0, [8; 32]).checked()?,
        timing(),
    )
    .checked()?;
    let again = wrong.next_incoming().checked()?;
    assert_eq!(wrong.resend_reply(&again.id), None, "another key names another file");
    assert_eq!(relay.stored()?.len(), 2);
    Ok(())
}

/// Only contacts are heard, and only payment messages are handed on.
#[test]
fn strangers_and_chatter_are_not_handed_on() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob, carol) = (Keys::generate(), Keys::generate(), Keys::generate());
    let (da, db, dc) = (Temp::new("a")?, Temp::new("b")?, Temp::new("c")?);
    let mut a = mailbox(&alice, &[&bob], &relay.url, &da, timing())?;
    // carol knows alice, alice does not know carol
    let mut c = mailbox(&carol, &[&alice], &relay.url, &dc, timing())?;
    let from_carol = c.seal(&alice.public_key().to_bytes(), S1).checked()?;
    assert_eq!(c.publish(&from_carol), Published::Accepted);
    // bob sends ordinary text, then a payment message
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().checked()?;
    rt.block_on(async {
        let session = ContactSession::connect_loopback(bob.clone(), alice.public_key(), &relay.url, Duration::from_secs(5))
            .await
            .checked()?;
        let rumor = EventBuilder::new(Kind::PrivateDirectMessage, "see you at eight")
            .tag(Tag::public_key(alice.public_key()))
            .finalize_unsigned(bob.public_key());
        let chat = GiftWrapBuilder::new(alice.public_key(), rumor).finalize_async(&bob).await.checked()?;
        session.publish_envelope(&chat.as_json(), u64::MAX, Duration::from_secs(2)).await.checked()?;
        session.close().await;
        TestResult::Ok(())
    })?;
    let mut b = mailbox(&bob, &[&alice], &relay.url, &db, timing())?;
    let pay = b.seal(&alice.public_key().to_bytes(), S2).checked()?;
    assert_eq!(b.publish(&pay), Published::Accepted);
    assert_eq!(relay.stored()?.len(), 3);

    let got = a.next_incoming().checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "the payment message did not arrive")))?;
    assert_eq!((got.from, got.text.as_str()), (bob.public_key().to_bytes(), S2));
    a.done(&got.id);
    assert!(a.next_incoming().is_none());
    assert!(a.next_incoming().is_none(), "something else was handed on");
    // a mailbox cannot be made with itself or with too many contacts
    let me = [alice.public_key().to_bytes()];
    assert!(NostrMailbox::new(alice.clone(), &me, Loopback::one(&relay.url),
        ReplyStore::open(&da.0, [9; 32]).checked()?, timing()).is_err());
    Ok(())
}

/// The reply store on its own: create-only, bounded, authenticated.
#[test]
fn the_reply_store_is_create_only_bounded_and_authenticated() -> TestResult {
    let dir = Temp::new("store")?;
    let store = ReplyStore::open(&dir.0, [1; 32]).checked()?;
    let reply = StoredReply { contact: [5; 32], deadline: 1_234_567_890_123, envelope: "{\"sealed\":true}".into() };
    assert_eq!(store.get(&[7; 32]).checked()?, None);
    store.put(&[7; 32], &reply).checked()?;
    assert_eq!(store.get(&[7; 32]).checked()?, Some(reply.clone()));
    assert!(matches!(store.put(&[7; 32], &reply), Err(StoreError::Io(std::io::ErrorKind::AlreadyExists))));
    // nothing readable on disk, and the name does not give the message away
    let files = std::fs::read_dir(&dir.0).checked()?.collect::<std::io::Result<Vec<_>>>().checked()?;
    assert_eq!(files.len(), 1);
    let name = files.first().checked()?.file_name().to_string_lossy().into_owned();
    assert!(!name.contains(&"07".repeat(8)));
    let raw = std::fs::read(files.first().checked()?.path()).checked()?;
    assert!(!raw.windows(6).any(|w| w == b"sealed"));
    assert!(!raw.windows(8).any(|w| w == [5u8; 8]));
    // every changed byte is noticed; a truncated file too
    for i in (0..raw.len()).step_by(3) {
        let mut bad = raw.clone();
        *bad.get_mut(i).checked()? ^= 1;
        std::fs::write(files.first().checked()?.path(), &bad).checked()?;
        assert!(store.get(&[7; 32]).is_err(), "byte {i}");
    }
    std::fs::write(files.first().checked()?.path(), raw.get(..10).checked()?).checked()?;
    assert!(store.get(&[7; 32]).is_err());
    std::fs::write(files.first().checked()?.path(), &raw).checked()?;
    assert_eq!(store.get(&[7; 32]).checked()?, Some(reply.clone()));
    // a file moved under another message's name is refused
    let other = ReplyStore::open(&dir.0, [1; 32]).checked()?;
    other.put(&[8; 32], &reply).checked()?;
    let names = std::fs::read_dir(&dir.0).checked()?.map(|entry| entry.map(|entry| entry.path())).collect::<std::io::Result<Vec<_>>>().checked()?;
    let [first, second] = names.as_slice() else { return Err(TestFailure::new("expected two reply files")); };
    let (x, y) = (std::fs::read(first).checked()?, std::fs::read(second).checked()?);
    std::fs::write(first, &y).checked()?;
    std::fs::write(second, &x).checked()?;
    assert!(store.get(&[7; 32]).is_err() && store.get(&[8; 32]).is_err());
    std::fs::write(first, &x).checked()?;
    std::fs::write(second, &y).checked()?;
    // another key reads nothing
    assert_eq!(ReplyStore::open(&dir.0, [2; 32]).checked()?.get(&[7; 32]).checked()?, None);
    // Bounded, including records for which the request lifetime is unknown.
    let mut n = 2usize;
    let mut id = [0u8; 32];
    while n < MAX_REPLIES {
        let slot = id.first_chunk_mut::<8>().checked()?;
        *slot = u64::try_from(n).checked()?.checked_add(100).checked()?.to_le_bytes();
        let mut other = reply.clone();
        other.contact[0] = u8::try_from(n / 100).checked()?;
        store.put(&id, &other).checked()?;
        n = n.checked_add(1).checked()?;
    }
    assert!(matches!(store.put(&[0xEE; 32], &reply), Err(StoreError::Full)));
    assert_eq!(store.get(&[7; 32]).checked()?, Some(reply.clone()), "a full store lost a reply");
    assert_eq!(store.get(&id).checked()?.map(|kept| kept.envelope), Some(reply.envelope));
    Ok(())
}

/// Both test constructors are restricted to the local machine.
#[test]
fn the_test_connector_reaches_loopback_only() -> TestResult {
    use fly_nostr::nostr::contact_session::SessionError;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().checked()?;
    let wait = Duration::from_secs(1);
    let note = Note::default();
    for relay in [
        "ws://relay.example",
        "wss://relay.example",
        "ws://192.168.1.10:7000",
        "ws://8.8.8.8",
        "wss://127.0.0.1:7000",
        "ws://localhost:7000",
        "http://127.0.0.1:7000",
        "not a url",
    ] {
        let plain = rt.block_on(ContactSession::connect_loopback(alice.clone(), bob.public_key(), relay, wait));
        assert_eq!(plain.err(), Some(SessionError::InvalidInput), "{relay}");
        let noted = rt.block_on(ContactSession::connect_loopback_noted(alice.clone(), bob.public_key(), relay, wait, &note));
        assert_eq!(noted.err(), Some(SessionError::InvalidInput), "{relay}");
    }
    Ok(())
}

#[test]
fn direct_chat_rejects_nonlocal_plaintext_and_onion_names_before_connecting() -> TestResult {
    use fly_nostr::nostr::contact_session::SessionError;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().checked()?;
    let (a, b) = (Keys::generate(), Keys::generate());
    let note = Note::default();
    for endpoint in ["ws://relay.example", "wss://relay.onion", "wss://relay.onion.",
        "wss://user:password@relay.example", "wss://relay.example/?token=private"] {
        let err = rt.block_on(ContactSession::connect_direct_chat(
            a.clone(), b.public_key(), endpoint, Duration::from_secs(1), &note)).err();
        assert_eq!(err, Some(SessionError::InvalidInput));
    }
    Ok(())
}

fn behind_pipe(me: &Keys, contacts: Vec<[u8; 32]>, dir: &Temp, relay: &Relay) -> TestResult<PipeMailbox> {
    let config = Config {
        identity_secret: me.secret_key().to_secret_bytes(),
        identity_public: me.public_key().to_bytes(),
        store_key: [9; 32],
        relay: relay.url.clone(),
        chat_relay: String::new(),
        data_dir: dir.0.to_string_lossy().into_owned(),
        contacts,
        delivery_window_secs: 600,
        publish_timeout_ms: 2000,
        poll_ms: 300,
        start_timeout_secs: 10,
        socks_proxy: String::new(),
        direct_chat: false,
        payments_without_tor: false,
        tor_bridges: String::new(),
    };
    let (client_reads, mut server_writes) = std::io::pipe().checked()?;
    let (mut server_reads, client_writes) = std::io::pipe().checked()?;
    std::thread::spawn(move || {
        serve(&mut server_reads, &mut server_writes, |config: Config| {
            let url = config.relay.clone();
            fly_mailbox_nostr::from_config(&config, move |_| Ok(Loopback::one(&url)))
        })
    });
    PipeMailbox::connect(client_reads, client_writes, &config, Duration::from_secs(8)).checked()
}

/// The same mailbox behind the process pipe: the wallet's side talks to
/// `serve`, which runs the Nostr mailbox on another thread.
#[test]
fn the_mailbox_works_behind_the_pipe() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("pa")?, Temp::new("pb")?);
    let mut a = behind_pipe(&alice, vec![bob.public_key().to_bytes()], &da, &relay)?;
    let mut b = behind_pipe(&bob, vec![alice.public_key().to_bytes()], &db, &relay)?;
    let envelope = a.seal(&bob.public_key().to_bytes(), S1).checked()?;
    assert_eq!(envelope.event_id, id_of(&envelope.bytes)?);
    assert!(a.seal(&Keys::generate().public_key().to_bytes(), S1).is_err());
    assert_eq!(a.publish(&envelope), Published::Accepted);
    assert_eq!(a.publish(&envelope), Published::Accepted);
    assert_eq!(relay.stored()?.len(), 1);
    let got = wait_incoming(&mut b);
    assert_eq!((got.id, got.from, got.text.as_str()), (envelope.event_id, alice.public_key().to_bytes(), S1));
    assert_eq!(b.resend_reply(&got.id), None);
    assert_eq!(b.incoming_info(&got.id).checked()?, (false, Some(envelope.expires_at)));
    assert_eq!(b.reply(&got.id, S2), Published::Accepted);
    assert_eq!(b.incoming_info(&got.id).checked()?, (true, Some(envelope.expires_at)));
    assert!(b.decline_incoming(&got.id).is_err(), "a saved answer cannot become a refusal");
    assert_eq!(b.reply(&got.id, OTHER), Published::Accepted);
    assert_eq!(relay.stored()?.len(), 2, "the reply was built again");
    b.done(&got.id);
    assert!(b.next_incoming().is_none());
    let back = a.next_incoming().checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "the reply did not arrive")))?;
    assert_eq!(back.text, S2);
    // the reply went to disk under the data directory, encrypted
    let stored: Vec<_> = std::fs::read_dir(db.0.join("replies")).checked()?.flatten().collect();
    assert_eq!(stored.len(), 1);
    // a configuration the transport cannot use is refused at the start
    let (client_reads, mut server_writes) = std::io::pipe().checked()?;
    let (mut server_reads, client_writes) = std::io::pipe().checked()?;
    std::thread::spawn(move || {
        serve(&mut server_reads, &mut server_writes, |config: Config| {
            fly_mailbox_nostr::from_config(&config, move |_| Ok(Loopback::one("")))
        })
    });
    let bad = Config {
        identity_secret: [0; 32],
        identity_public: [0; 32],
        store_key: [9; 32],
        relay: relay.url.clone(),
        chat_relay: String::new(),
        data_dir: "relative/path".into(),
        contacts: vec![],
        delivery_window_secs: 600,
        publish_timeout_ms: 2000,
        poll_ms: 300,
        start_timeout_secs: 5,
        socks_proxy: String::new(),
        direct_chat: false,
        payments_without_tor: false,
        tor_bridges: String::new(),
    };
    for (direct_chat, proxy) in [(true, ""), (false, "127.0.0.1:9050")] {
        let mut cfg = bad.clone();
        cfg.identity_secret = alice.secret_key().to_secret_bytes();
        cfg.identity_public = alice.public_key().to_bytes();
        cfg.contacts = vec![bob.public_key().to_bytes()];
        cfg.data_dir = da.0.to_string_lossy().into_owned();
        cfg.direct_chat = direct_chat;
        cfg.socks_proxy = proxy.into();
        let mut limited = fly_mailbox_nostr::from_config(&cfg, |_| Ok(Loopback::one(&relay.url))).checked()?;
        assert!(limited.seal(&bob.public_key().to_bytes(), S1).is_err());
        assert_eq!(limited.publish(&envelope), Published::Busy);
        assert_eq!(limited.reply(&got.id, S2), Published::Busy);
        assert_eq!(limited.resend_reply(&got.id), Some(Published::Busy));
    }
    let r = PipeMailbox::connect(client_reads, client_writes, &bad, Duration::from_secs(5));
    assert!(r.err().checked()?.starts_with("the transport did not start: "));
    Ok(())
}

#[test]
fn explicit_decline_survives_restart_and_leaves_other_payments_available() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("decline-a")?, Temp::new("decline-b")?);
    let mut a = behind_pipe(&alice, vec![bob.public_key().to_bytes()], &da, &relay)?;
    let mut b = behind_pipe(&bob, vec![alice.public_key().to_bytes()], &db, &relay)?;
    let first = a.seal(&bob.public_key().to_bytes(), S1).checked()?;
    assert_eq!(a.publish(&first), Published::Accepted);
    let got = wait_incoming(&mut b);
    assert!(b.decline_incoming(&[7; 32]).is_err());
    b.decline_incoming(&got.id).checked()?;
    b.decline_incoming(&got.id).checked()?;
    drop(b);
    let mut b = behind_pipe(&bob, vec![alice.public_key().to_bytes()], &db, &relay)?;
    assert_eq!(b.resend_reply(&first.event_id), Some(Published::Expired));
    assert_eq!(b.reply(&first.event_id, S2), Published::Expired);
    let second = a.seal(&bob.public_key().to_bytes(), OTHER).checked()?;
    assert_eq!(a.publish(&second), Published::Accepted);
    let got = wait_incoming(&mut b);
    assert_eq!(got.id, second.event_id);
    b.done(&got.id);
    assert!(b.next_incoming().is_none());
    assert_eq!(relay.stored()?.len(), 2);
    Ok(())
}

#[test]
fn a_ready_reply_does_not_wait_for_a_stalled_relay() -> TestResult {
    struct Stalled(Loopback);
    impl Connector for Stalled {
        fn relays(&self) -> usize { 2 }
        fn timeout(&self) -> Duration { Duration::from_secs(10) }
        fn connect(&mut self, keys: &Keys, audience: Audience, relay: usize, note: SharedNote) -> Connecting {
            if relay == 0 { return Box::pin(std::future::pending()); }
            self.0.connect(keys, audience, 0, note)
        }
    }
    let relay = Relay::start()?;
    let (alice, bob, carol) = (Keys::generate(), Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("fast-a")?, Temp::new("fast-b")?);
    let mut a = mailbox(&alice, &[&bob], &relay.url, &da, timing())?;
    let reply = a.seal(&bob.public_key().to_bytes(), S2).checked()?;
    assert_eq!(a.publish(&reply), Published::Accepted);
    let mut b = NostrMailbox::new(
        bob.clone(), &[alice.public_key().to_bytes(), carol.public_key().to_bytes()],
        Stalled(Loopback::one(&relay.url)),
        ReplyStore::open(&db.0, [9; 32]).checked()?,
        Timing { look_budget: Duration::from_secs(6), ..timing() },
    ).checked()?;
    let start = std::time::Instant::now();
    assert_eq!(wait_incoming(&mut b).id, reply.event_id);
    assert!(start.elapsed() < Duration::from_secs(4));
    let first = start.elapsed();
    b.done(&reply.event_id);
    let mut samples = Vec::new();
    for _ in 0..20 {
        let next = a.seal(&bob.public_key().to_bytes(), S2).checked()?;
        assert_eq!(a.publish(&next), Published::Accepted);
        let start = std::time::Instant::now();
        assert_eq!(wait_incoming(&mut b).id, next.event_id);
        samples.push(start.elapsed());
        b.done(&next.event_id);
    }
    samples.sort_unstable();
    println!("LOCAL_MAILBOX first={first:?} n=20 median={:?} p95={:?}", samples.get(9), samples.get(18));
    Ok(())
}

#[test]
fn contacts_update_behind_the_pipe_without_reconnecting_other_contacts() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob, carol) = (Keys::generate(), Keys::generate(), Keys::generate());
    let (da, dc) = (Temp::new("update-a")?, Temp::new("update-c")?);
    let (alice_key, bob_key, carol_key) = (alice.public_key().to_bytes(), bob.public_key().to_bytes(), carol.public_key().to_bytes());
    let mut a = behind_pipe(&alice, vec![], &da, &relay)?;
    let mut c = mailbox(&carol, &[&alice], &relay.url, &dc, timing())?;
    assert!(a.seal(&bob_key, S1).is_err());

    a.set_contacts(&[bob_key, carol_key]).checked()?;
    let to_bob = a.seal(&bob_key, S1).checked()?;
    assert_eq!(a.publish(&to_bob), Published::Accepted);
    let from_carol = c.seal(&alice_key, S1).checked()?;
    assert_eq!(c.publish(&from_carol), Published::Accepted);
    let pending = wait_incoming(&mut a);
    assert_eq!((pending.id, pending.from), (from_carol.event_id, carol_key));
    assert!(a.owns_incoming(&pending.id).checked()?);
    let connections = relay.state.connections.load(Ordering::SeqCst);

    assert!(a.set_contacts(&[bob_key, alice_key]).is_err());
    assert!(a.set_contacts(&vec![bob_key; fly_mailbox_nostr::MAX_CONTACTS.saturating_add(1)]).is_err());
    assert!(a.owns_incoming(&pending.id).checked()?);
    a.set_contacts(&[bob_key]).checked()?;
    assert!(!a.owns_incoming(&pending.id).checked()?);
    assert_eq!(a.reply(&pending.id, S2), Published::Unknown);
    assert!(a.seal(&carol_key, S1).is_err());
    let after_removal = c.seal(&alice_key, OTHER).checked()?;
    assert_eq!(c.publish(&after_removal), Published::Accepted);
    assert!(a.next_incoming().is_none());
    assert_eq!(a.publish(&to_bob), Published::Accepted);
    assert_eq!(relay.state.connections.load(Ordering::SeqCst), connections);
    Ok(())
}

fn mailbox_at(keys: &Keys, contacts: &[&Keys], relays: &[&str], wait: Duration, dir: &Temp, timing: Timing) -> TestResult<NostrMailbox<Loopback>> {
    let contacts: Vec<[u8; 32]> = contacts.iter().map(|k| k.public_key().to_bytes()).collect();
    Ok(NostrMailbox::new(
        keys.clone(),
        &contacts,
        Loopback { relays: relays.iter().map(|r| r.to_string()).collect(), wait },
        ReplyStore::open(&dir.0, [9; 32]).checked()?,
        timing,
    )
    .checked()?)
}

#[test]
fn a_busy_chat_relay_cannot_starve_a_payment_on_another_relay() -> TestResult {
    let chat = Relay::start()?;
    let payment = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (dc, dp, db) = (Temp::new("fair-chat")?, Temp::new("fair-payment")?, Temp::new("fair-in")?);
    let mut chatter = mailbox(&alice, &[&bob], &chat.url, &dc, timing())?;
    let mut payer = mailbox(&alice, &[&bob], &payment.url, &dp, timing())?;
    let mut receiver = mailbox_at(&bob, &[&alice], &[&chat.url, &payment.url],
        Duration::from_secs(5), &db, timing())?;
    // Warm both subscriptions before queuing the burst.
    let until = std::time::Instant::now().checked_add(Duration::from_secs(10)).checked()?;
    loop {
        assert!(receiver.next_incoming().is_none());
        if !chat.state.subs.lock().checked()?.is_empty() && !payment.state.subs.lock().checked()?.is_empty() {
            break;
        }
        assert!(std::time::Instant::now() < until, "subscriptions did not start");
    }
    let to = bob.public_key().to_bytes();
    let request = payer.seal(&to, S1).checked()?;
    assert_eq!(payer.publish(&request), Published::Accepted);
    for index in 0..4 {
        let note = chatter.seal(&to, &format!("GSTEXT1\nmessage {index}")).checked()?;
        assert_eq!(chatter.publish_chat(&note), Published::Accepted);
    }
    let mut ids = Vec::new();
    for _ in 0..5 {
        let item = wait_incoming(&mut receiver);
        ids.push(item.id);
        receiver.done(&item.id);
    }
    assert!(ids.iter().take(2).any(|id| id == &request.event_id));
    assert_eq!(ids.into_iter().collect::<std::collections::BTreeSet<_>>().len(), 5);
    Ok(())
}

/// K203: a message goes to every relay and is taken from whichever has it,
/// once. A relay that is gone or silent costs only itself: the message is
/// taken while another relay works, and nothing is said while one does.
#[test]
fn a_message_goes_to_every_relay_and_arrives_once() -> TestResult {
    let (r1, r2) = (Relay::start()?, Relay::start()?);
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("ma")?, Temp::new("mb")?);
    let both = [r1.url.as_str(), r2.url.as_str()];
    let wait = Duration::from_secs(2);
    let mut a = mailbox_at(&alice, &[&bob], &both, wait, &da, timing())?;
    let mut b = mailbox_at(&bob, &[&alice], &both, wait, &db, timing())?;
    let sealed = a.seal(&bob.public_key().to_bytes(), "GSTEXT1\nhello").checked()?;
    assert_eq!(a.publish_chat(&sealed), Published::Accepted);
    assert_eq!((r1.stored()?.len(), r2.stored()?.len()), (1, 1), "it went to both");
    let got = wait_incoming(&mut b);
    assert_eq!(got.text, "GSTEXT1\nhello");
    b.done(&got.id);
    // the copy at the other relay is not handed out again
    for _ in 0..4 {
        assert!(b.next_incoming().is_none(), "the same message came twice");
    }
    assert_eq!(r1.stored()?.first().checked()?.id, r2.stored()?.first().checked()?.id);
    let payment = a.seal(&bob.public_key().to_bytes(), S1).checked()?;
    assert_eq!(a.publish(&payment), Published::Accepted);
    assert_eq!((r1.stored()?.len(), r2.stored()?.len()), (2, 1));
    assert_eq!(a.notice(), None, "every relay works: nothing to note");
    // one relay silent: still taken, and nothing to say
    r1.set(DOWN);
    let second = a.seal(&bob.public_key().to_bytes(), "GSTEXT1\nsecond").checked()?;
    assert_eq!(a.publish_chat(&second), Published::Accepted);
    assert_eq!(a.problem(), None, "a relay works: nothing is in the way");
    // both silent: not taken, and that is said with the relay's name
    r2.set(DOWN);
    let third = a.seal(&bob.public_key().to_bytes(), "GSTEXT1\nthird").checked()?;
    assert_eq!(a.publish_chat(&third), Published::Unknown);
    let said = a.problem().checked()?;
    assert!(said.starts_with("relay "), "{said}");
    assert_eq!(a.notice(), None, "a role without a relay is the problem's to say");
    // a relay where nobody listens next to a working one
    let dc = Temp::new("mc")?;
    r2.set(UP);
    // (not NOBODY: its knocks are counted by another test)
    let mut c = mailbox_at(&alice, &[&bob], &["ws://127.0.0.1:2", r2.url.as_str()], wait, &dc, timing())?;
    assert_eq!(c.publish_chat(&third), Published::Accepted);
    assert_eq!(c.problem(), None);
    // the relay that refused the connection is noted apart, and delivery is not called hindered
    let until = std::time::Instant::now().checked_add(Duration::from_secs(5)).checked()?;
    while c.notice().is_none() && std::time::Instant::now() < until {
        let _ = c.next_incoming();
    }
    let noted = c.notice().checked()?;
    assert!(noted.starts_with("1 of 2 relays: relay "), "{noted}");
    assert_eq!(c.problem(), None);
    Ok(())
}

/// K203: a relay that takes the connection and never answers holds no call
/// of the port past its time - neither a publication nor a look for
/// messages, whatever the number of contacts. Connections are opened in the
/// background: a look for messages never waits for one.
#[test]
fn a_slow_relay_holds_no_call_past_its_time() -> TestResult {
    let hole = std::net::TcpListener::bind("127.0.0.1:0").checked()?;
    let silent = format!("ws://127.0.0.1:{}", hole.local_addr().checked()?.port());
    let kept = std::sync::Arc::new(Mutex::new(Vec::new()));
    let keep = kept.clone();
    std::thread::spawn(move || -> TestResult {
        for s in hole.incoming() {
            // taken and never answered
            keep.lock().checked()?.push(s);
        }
        Ok(())
    });
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let many: Vec<Keys> = (0..6).map(|_| Keys::generate()).collect();
    let mut contacts: Vec<&Keys> = many.iter().collect();
    contacts.push(&bob);
    let dir = Temp::new("slow")?;
    let budget = Duration::from_millis(2500);
    let tight = Timing { call_budget: budget, look_budget: Duration::from_millis(800), ..timing() };
    let wait = Duration::from_secs(30);
    let mut a = mailbox_at(&alice, &contacts, &[silent.as_str(), relay.url.as_str()], wait, &dir, tight)?;
    let sealed = a.seal(&bob.public_key().to_bytes(), "GSTEXT1\nhello").checked()?;
    for _ in 0..3 {
        let began = std::time::Instant::now();
        let _ = a.next_incoming();
        assert!(began.elapsed() < Duration::from_millis(1300), "a look waited: {:?}", began.elapsed());
    }
    let began = std::time::Instant::now();
    assert_eq!(a.publish_chat(&sealed), Published::Accepted, "the working relay took it");
    assert!(began.elapsed() < budget + Duration::from_millis(500), "{:?}", began.elapsed());
    // only a relay that never answers: the call ends at its time
    let d2 = Temp::new("slow2")?;
    let mut b = mailbox_at(&alice, &[&bob], &[silent.as_str()], wait, &d2, tight)?;
    let began = std::time::Instant::now();
    assert_eq!(b.publish(&sealed), Published::Unknown);
    assert!(began.elapsed() < budget + Duration::from_millis(500), "{:?}", began.elapsed());
    let began = std::time::Instant::now();
    assert!(b.next_incoming().is_none());
    assert!(began.elapsed() < Duration::from_millis(1300), "{:?}", began.elapsed());
    Ok(())
}


#[tokio::test]
async fn socks5_sends_the_domain_to_the_proxy_and_refusal_never_dials_directly() -> TestResult {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    let proxy = TcpListener::bind("127.0.0.1:0").await.checked()?;
    let endpoint = proxy.local_addr().checked()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let observed = async {
        let (mut stream, _) = proxy.accept().await.checked()?;
        let mut buf = [0u8; 2];
        stream.read_exact(&mut buf).await.checked()?;
        assert_eq!(buf[0], 5);
        let mut methods = vec![0; usize::from(buf[1])];
        stream.read_exact(&mut methods).await.checked()?;
        stream.write_all(&[5, 0]).await.checked()?;
        let mut req = [0u8; 5];
        stream.read_exact(&mut req).await.checked()?;
        assert_eq!(&req[..4], &[5, 1, 0, 3]);
        let mut domain = vec![0; usize::from(req[4])];
        stream.read_exact(&mut domain).await.checked()?;
        assert_eq!(domain, b"relay-wallet-test.invalid");
        assert_eq!(stream.read_u16().await.checked()?, 443);
        stream.write_all(&[5, 5, 0, 1, 127, 0, 0, 1, 0, 1]).await.checked()
    };
    let note = Note::default();
    let connect = ContactSession::connect_proxy_chat(alice.clone(), bob.public_key(),
        "wss://relay-wallet-test.invalid", Duration::from_secs(2), &note, endpoint);
    let (result, observed) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(connect, observed) }).await.checked()?;
    observed?;
    assert!(result.is_err());
    drop(proxy);
    let local = TcpListener::bind("127.0.0.1:0").await.checked()?;
    let url = format!("ws://{}", local.local_addr().checked()?);
    assert!(ContactSession::connect_proxy_chat(alice, bob.public_key(), &url,
        Duration::from_secs(2), &note, endpoint).await.is_err());
    assert!(tokio::time::timeout(Duration::from_millis(150), local.accept()).await.is_err());
    Ok(())
}

async fn loopback_socks5(relay: &Relay) -> TestResult<(std::net::SocketAddr, Arc<AtomicU32>, tokio::task::JoinHandle<()>)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use ::nostr::prelude::Url;
    let url = Url::parse(&relay.url).checked()?;
    let target: std::net::SocketAddr = format!("127.0.0.1:{}", url.port().checked()?).parse().checked()?;
    let listener = TcpListener::bind("127.0.0.1:0").await.checked()?;
    let addr = listener.local_addr().checked()?;
    let count = Arc::new(AtomicU32::new(0));
    let bridges = count.clone();
    let server = tokio::spawn(async move {
        while let Ok((mut incoming, _)) = listener.accept().await {
            let bridges = bridges.clone();
            tokio::spawn(async move {
                let mut hello = [0; 2];
                incoming.read_exact(&mut hello).await.checked()?;
                assert_eq!(hello[0], 5);
                let mut methods = vec![0; usize::from(hello[1])];
                incoming.read_exact(&mut methods).await.checked()?;
                incoming.write_all(&[5, 0]).await.checked()?;
                let mut head = [0; 4];
                incoming.read_exact(&mut head).await.checked()?;
                assert_eq!(&head[..3], &[5, 1, 0]);
                match head[3] {
                    1 => assert_eq!(incoming.read_u32().await.checked()?, u32::from_be_bytes([127, 0, 0, 1])),
                    3 => {
                        let mut host = vec![0; usize::from(incoming.read_u8().await.checked()?)];
                        incoming.read_exact(&mut host).await.checked()?;
                        assert_eq!(host, b"127.0.0.1");
                    }
                    _ => return Err(TestFailure::new("unexpected address type")),
                }
                assert_eq!(incoming.read_u16().await.checked()?, target.port());
                let mut local = TcpStream::connect(target).await.checked()?;
                incoming.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 1]).await.checked()?;
                bridges.fetch_add(1, Ordering::SeqCst);
                let _ = tokio::io::copy_bidirectional(&mut incoming, &mut local).await;
                TestResult::Ok(())
            });
        }
    });
    Ok((addr, count, server))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_travels_in_both_directions_through_a_local_socks5_proxy() -> TestResult {
    let relay = Relay::start()?;
    let (addr, count, server) = loopback_socks5(&relay).await?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let note = Note::default();
    let connect = |keys, other| ContactSession::connect_proxy_chat(keys, other, &relay.url, Duration::from_secs(5), &note, addr);
    let (a, b) = tokio::join!(connect(alice.clone(), bob.public_key()), connect(bob.clone(), alice.public_key()));
    let (mut a, mut b) = (a.checked()?, b.checked()?);
    async fn transfer(keys: &Keys, other: PublicKey, tx: &mut ContactSession, rx: &mut ContactSession, text: &str) -> TestResult {
        use fly_nostr::nostr::contact_session::{seal_chat, Publication};
        let (id, json, until) = seal_chat(keys, other, text, Duration::from_secs(60)).await.checked()?.envelope();
        assert_eq!(tx.publish_envelope(&json, until, Duration::from_secs(2)).await.checked()?, Publication::RelayAccepted);
        let got = rx.receive_message(Duration::from_secs(2)).await.checked()?;
        assert_eq!(got.rumor().content, text);
        assert_eq!(*got.envelope_id().as_bytes(), id);
        Ok(())
    }
    transfer(&alice, bob.public_key(), &mut a, &mut b, "GSTEXT1\nhello").await?;
    transfer(&bob, alice.public_key(), &mut b, &mut a, "GSTEXT1\nreply").await?;
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(relay.stored()?.len(), 2);
    server.abort();
    Ok(())
}

/// Real transport processes on both sides. Route changes restart the child;
/// the envelope held by the wallet and the receiver's reply file keep their IDs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_and_proxied_payments_preserve_the_envelopes_across_revocation_and_restart() -> TestResult {
    use fly_paycore_mailbox_pipe::{Config, PipeMailbox};
    let primary = Relay::start()?;
    let (proxy, count, server) = loopback_socks5(&primary).await?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (alice_dir, bob_dir) = (Temp::new("payment-direct")?, Temp::new("payment-proxy")?);
    let config = |me: &Keys, other: &Keys, dir: &Temp, direct: bool| Config {
        identity_secret: me.secret_key().to_secret_bytes(),
        identity_public: me.public_key().to_bytes(),
        store_key: [7; 32],
        relay: primary.url.clone(),
        chat_relay: String::new(),
        data_dir: dir.0.to_string_lossy().into_owned(),
        contacts: vec![other.public_key().to_bytes()],
        delivery_window_secs: 600,
        publish_timeout_ms: 1200,
        poll_ms: 100,
        start_timeout_secs: 5,
        tor_bridges: String::new(),
        direct_chat: direct,
        socks_proxy: if direct { String::new() } else { proxy.to_string() },
        payments_without_tor: false,
    };
    let exe = mailbox_exe()?;
    let launch = |cfg: &Config| PipeMailbox::spawn_begin_without_tor(
        &exe, cfg, Duration::from_secs(5)
    ).and_then(|start| start.wait()).checked();
    let mut ac = config(&alice, &bob, &alice_dir, true);
    let mut bc = config(&bob, &alice, &bob_dir, false);
    let dest = bob.public_key().to_bytes();
    let mut a = launch(&ac)?;
    assert!(a.seal(&dest, S1).is_err());
    drop(a);
    ac.payments_without_tor = true;
    let mut a = launch(&ac)?;
    let envelope = a.seal(&dest, S1).checked()?;
    primary.set(SILENT);
    assert_eq!(a.publish(&envelope), Published::Unknown);
    assert_eq!(primary.stored()?.first().checked()?.id.as_bytes(), &envelope.event_id);
    drop(a);
    ac.payments_without_tor = false;
    let mut a = launch(&ac)?;
    assert_eq!(a.publish(&envelope), Published::Busy);
    drop(a);
    ac.payments_without_tor = true;
    let mut a = launch(&ac)?;
    primary.set(UP);
    assert_eq!(a.publish(&envelope), Published::Accepted);
    assert_eq!(primary.stored()?.len(), 1);

    let mut b = launch(&bc)?;
    assert!(b.next_incoming().is_none());
    drop(b);
    bc.payments_without_tor = true;
    let mut b = launch(&bc)?;
    let incoming = wait_incoming(&mut b);
    assert_eq!((incoming.id, incoming.text.as_str()), (envelope.event_id, S1));
    primary.set(SILENT);
    assert_eq!(b.reply(&incoming.id, S2), Published::Busy);
    assert!(b.incoming_info(&incoming.id).checked()?.0);
    assert_eq!(primary.stored()?.len(), 1, "recorded before any relay publication");
    assert_eq!(b.resend_reply(&incoming.id), Some(Published::Unknown));
    let signed_reply = primary.stored()?.get(1).checked()?.as_json();
    drop(b);
    bc.payments_without_tor = false;
    let mut b = launch(&bc)?;
    assert_eq!(b.resend_reply(&incoming.id), Some(Published::Busy));
    drop(b);
    bc.payments_without_tor = true;
    let mut b = launch(&bc)?;
    primary.set(UP);
    assert_eq!(b.resend_reply(&incoming.id), Some(Published::Accepted));
    let received = wait_incoming(&mut a);
    assert_eq!(received.text, S2);
    assert_eq!(received.id, id_of(signed_reply.as_bytes())?);
    a.done(&received.id);
    assert!(a.next_incoming().is_none());
    let events = primary.stored()?;
    assert_eq!(events.len(), 2);
    assert_eq!(events.get(1).checked()?.as_json(), signed_reply);
    assert!(events.iter().all(|e| e.kind == Kind::GiftWrap && e.verify().is_ok()));
    assert!(count.load(Ordering::SeqCst) >= 2);
    server.abort();
    Ok(())
}

#[test]
fn payment_uses_the_same_envelope_when_the_primary_relay_has_no_ack() -> TestResult {
    let primary = Relay::start()?;
    let alternate = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (alice_dir, bob_dir) = (Temp::new("payment-alt-a")?, Temp::new("payment-alt-b")?);
    let urls = [primary.url.as_str(), alternate.url.as_str()];
    let timing = Timing { publish_timeout: Duration::from_secs(5), ..Timing::default() };
    let connect_timeout = Duration::from_secs(5);
    let mut a = mailbox_at(&alice, &[&bob], &urls, connect_timeout, &alice_dir, timing)?;
    let mut b = mailbox_at(&bob, &[&alice], &[&alternate.url], connect_timeout, &bob_dir, timing)?;
    // Open both subscriptions before publication so the primary gets the
    // first attempt, stores that event, and returns no acknowledgement.
    for _ in 0..2 { assert!(a.next_incoming().is_none()); }
    primary.set(SILENT);
    let envelope = a.seal(&bob.public_key().to_bytes(), S1).checked()?;
    let outcome = a.publish(&envelope);
    assert_eq!(outcome, Published::Accepted, "primary {}, alternate {}, problem {:?}",
        primary.stored()?.len(), alternate.stored()?.len(), a.problem());
    let stored = primary.stored()?;
    let fallback = alternate.stored()?;
    assert_eq!(stored.len(), 1);
    assert_eq!(fallback.len(), 1);
    assert_eq!(stored.first().checked()?.as_json(), fallback.first().checked()?.as_json());
    let got = wait_incoming(&mut b);
    assert_eq!((got.id, got.text.as_str()), (envelope.event_id, S1));
    assert_eq!(b.reply(&got.id, S2), Published::Accepted);
    let reply = wait_incoming(&mut a);
    assert_eq!(reply.text, S2);
    a.done(&reply.id);
    assert!(a.next_incoming().is_none());
    Ok(())
}

// Cross-built Android tests run beside their helper on the emulator.
// Cargo's compile-time path points to the build host.
fn mailbox_exe() -> TestResult<PathBuf> {
    #[cfg(target_os = "android")]
    { Ok(std::env::current_exe().checked()?.with_file_name("fly-mailbox")) }
    #[cfg(not(target_os = "android"))]
    { Ok(PathBuf::from(env!("CARGO_BIN_EXE_fly-mailbox"))) }
}

fn split_pipe(
    me: &Keys, contacts: Vec<[u8; 32]>, dir: &Temp, payments: &Relay, chat: &Relay, allow_payments: bool,
) -> TestResult<PipeMailbox> {
    let config = Config {
        identity_secret: me.secret_key().to_secret_bytes(),
        identity_public: me.public_key().to_bytes(),
        store_key: [7; 32],
        relay: payments.url.clone(),
        chat_relay: chat.url.clone(),
        data_dir: dir.0.to_string_lossy().into_owned(),
        contacts,
        delivery_window_secs: 600,
        publish_timeout_ms: 2000,
        poll_ms: 100,
        start_timeout_secs: 5,
        tor_bridges: String::new(),
        direct_chat: true,
        socks_proxy: String::new(),
        payments_without_tor: allow_payments,
    };
    PipeMailbox::spawn_begin_without_tor(
        &mailbox_exe()?, &config, Duration::from_secs(8),
    ).and_then(|start| start.wait()).checked()
}

#[test]
fn chat_and_payments_use_only_their_configured_relays() -> TestResult {
    use fly_paycore_mailbox::MESSAGE_PREFIX;

    let payments = Relay::start()?;
    let chat = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (alice_dir, bob_dir) = (Temp::new("split-alice")?, Temp::new("split-bob")?);
    let mut a = split_pipe(&alice, vec![bob.public_key().to_bytes()], &alice_dir, &payments, &chat, true)?;
    let mut b = split_pipe(&bob, vec![alice.public_key().to_bytes()], &bob_dir, &payments, &chat, true)?;
    let to = bob.public_key().to_bytes();
    let text = format!("{MESSAGE_PREFIX}hello");
    let note = a.seal(&to, &text).checked()?;
    let payment = a.seal(&to, S1).checked()?;
    assert_eq!(a.publish_chat(&note), Published::Accepted);
    assert_eq!(a.publish(&payment), Published::Accepted);
    assert_eq!(payments.stored()?.len(), 1);
    assert_eq!(payments.stored()?.first().checked()?.id.as_bytes(), &payment.event_id);
    assert_eq!(chat.stored()?.len(), 1);
    assert_eq!(chat.stored()?.first().checked()?.id.as_bytes(), &note.event_id);
    let mut seen = std::collections::BTreeSet::new();
    let until = std::time::Instant::now().checked_add(Duration::from_secs(10)).checked()?;
    while seen.len() < 2 && std::time::Instant::now() < until {
        if let Some(incoming) = b.next_incoming() {
            assert!(incoming.text == S1 || incoming.text == text);
            seen.insert(incoming.id);
            b.done(&incoming.id);
        }
    }
    assert_eq!(seen, [note.event_id, payment.event_id].into_iter().collect());

    // Report only the failing role, including through the helper pipe.
    payments.set(REFUSING);
    let second = a.seal(&to, S1).checked()?;
    assert_eq!(a.publish(&second), Published::Unknown);
    assert!(a.problem().checked()?.starts_with("Payments: "));
    assert_eq!(a.notice(), None, "the pipe carries the note, and a failed role is not a note");
    chat.set(REFUSING);
    let other = a.seal(&to, &format!("{MESSAGE_PREFIX}other")).checked()?;
    assert_eq!(a.publish_chat(&other), Published::Unknown);
    let both = a.problem().checked()?;
    assert!(!both.starts_with("Payments: ") && !both.starts_with("Chat: "));
    payments.set(UP);
    assert_eq!(a.publish(&second), Published::Accepted);
    assert!(a.problem().checked()?.starts_with("Chat: "));
    chat.set(UP);
    assert_eq!(a.publish_chat(&other), Published::Accepted);
    assert_eq!(a.problem(), None);
    Ok(())
}

#[test]
fn awaiting_approval_does_not_hold_back_chat_or_another_reply() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("pending-in")?, Temp::new("pending-out")?);
    let mut a = mailbox(&alice, &[&bob], &relay.url, &da, timing())?;
    let mut b = mailbox(&bob, &[&alice], &relay.url, &db, timing())?;
    let to = bob.public_key().to_bytes();
    let request = a.seal(&to, S1).checked()?;
    let chat = a.seal(&to, "GSTEXT1\nhello").checked()?;
    let answer = a.seal(&to, S2).checked()?;
    assert_eq!(a.publish(&request), Published::Accepted);
    assert_eq!(a.publish_chat(&chat), Published::Accepted);
    assert_eq!(a.publish(&answer), Published::Accepted);
    let waiting = wait_incoming(&mut b);
    assert_eq!(waiting.id, request.event_id);
    for other in [&chat, &answer] {
        let fresh = b.next_incoming().checked()?;
        assert_eq!(fresh.id, other.event_id);
        b.done(&fresh.id);
        assert!(b.owns_incoming(&waiting.id).checked()?);
    }
    assert!(b.next_incoming().is_none());
    assert_eq!(wait_incoming(&mut b), waiting);
    assert_eq!(b.resend_reply(&waiting.id), None);
    assert_eq!(b.reply(&waiting.id, S2), Published::Accepted);
    b.done(&waiting.id);
    assert!(b.next_incoming().is_none());
    assert_eq!(b.resend_reply(&waiting.id), Some(Published::Accepted));
    assert_eq!(relay.stored()?.len(), 4);
    Ok(())
}

#[test]
fn a_full_deferred_queue_never_evicts_a_request() -> TestResult {
    use fly_nostr::nostr::contact_session::MAX_DEFERRED;
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("many-in")?, Temp::new("many-out")?);
    let mut a = mailbox(&alice, &[&bob], &relay.url, &da, timing())?;
    let mut b = mailbox(&bob, &[&alice], &relay.url, &db, timing())?;
    let mut ids = Vec::new();
    for _ in 0..=MAX_DEFERRED {
        let request = a.seal(&bob.public_key().to_bytes(), S1).checked()?;
        assert_eq!(a.publish(&request), Published::Accepted);
        ids.push(request.event_id);
    }
    for id in ids.iter().take(MAX_DEFERRED) {
        assert_eq!(wait_incoming(&mut b).id, *id);
    }
    assert!(b.next_incoming().is_none());
    for id in ids.iter().take(MAX_DEFERRED) {
        assert!(b.owns_incoming(id).checked()?);
    }
    assert_eq!(wait_incoming(&mut b).id, *ids.first().checked()?);
    b.done(ids.first().checked()?);
    // The next deferred request is eligible for retry, and the one
    // which had no space is still on the subscription.
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..MAX_DEFERRED {
        let item = wait_incoming(&mut b);
        assert!(seen.insert(item.id));
        b.done(&item.id);
    }
    assert_eq!(seen, ids.into_iter().skip(1).collect());
    assert!(b.next_incoming().is_none());
    Ok(())
}

#[test]
fn idle_disconnect_is_visible_and_reconnect_preserves_the_pending_request() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("idle-a")?, Temp::new("idle-b")?);
    let mut a = mailbox(&alice, &[&bob], &relay.url, &da, timing())?;
    let mut b = mailbox(&bob, &[&alice], &relay.url, &db, timing())?;
    let request = a.seal(&bob.public_key().to_bytes(), S1).checked()?;
    assert_eq!(a.publish(&request), Published::Accepted);
    let waiting = wait_incoming(&mut b);
    assert_eq!(b.problem(), None);
    let (_, socket) = relay.state.subs.lock().checked()?.last().checked()?.clone();
    socket.send(String::new()).checked()?;
    for down in [true, false] {
        let until = std::time::Instant::now().checked_add(Duration::from_secs(30)).checked()?;
        while b.problem().is_some() != down {
            assert!(std::time::Instant::now() < until, "expected disconnected={down}");
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(b.owns_incoming(&waiting.id).checked()?);
    }
    assert!(b.next_incoming().is_none());
    assert_eq!(wait_incoming(&mut b), waiting);
    b.done(&waiting.id);
    assert!(b.next_incoming().is_none());
    Ok(())
}

/// Dozens of contacts and a relay full of strangers' mail: one connection,
/// and the payment behind the junk arrives.
#[test]
fn a_flood_of_strangers_costs_one_connection_and_hides_nothing() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("flood-a")?, Temp::new("flood-b")?);
    let mut a = mailbox(&alice, &[&bob], &relay.url, &da, timing())?;
    let request = a.seal(&bob.public_key().to_bytes(), S1).checked()?;
    assert_eq!(a.publish(&request), Published::Accepted);
    {
        let mut events = relay.state.events.lock().checked()?;
        let payload = "A".repeat(60_000);
        for _ in 0..300 {
            events.push(EventBuilder::new(Kind::GiftWrap, payload.clone()).tag(Tag::public_key(bob.public_key()))
                .finalize(&Keys::generate()).checked()?);
        }
    }
    let before = relay.state.connections.load(Ordering::SeqCst);
    let others: Vec<Keys> = (0..40).map(|_| Keys::generate()).collect();
    let mut contacts: Vec<&Keys> = others.iter().collect();
    contacts.push(&alice);
    let mut b = mailbox_at(&bob, &contacts, &[relay.url.as_str()], Duration::from_secs(60), &db,
        Timing { poll: Duration::from_millis(20), ..timing() })?;
    assert_eq!(wait_incoming(&mut b).id, request.event_id);
    assert_eq!(relay.state.connections.load(Ordering::SeqCst), before.saturating_add(1));
    Ok(())
}

/// A connection that ended is opened again, and what came meanwhile is found.
#[test]
fn an_inbox_that_ended_is_opened_again_and_nothing_is_missed() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("ended-a")?, Temp::new("ended-b")?);
    let mut b = mailbox(&bob, &[&alice], &relay.url, &db, Timing { reconnect: Duration::from_millis(100), ..timing() })?;
    assert!(b.next_incoming().is_none());
    let (sub, socket) = relay.state.subs.lock().checked()?.last().checked()?.clone();
    socket.send(format!("[\"CLOSED\",\"{sub}\",\"error: enough\"]")).checked()?;
    let mut a = mailbox(&alice, &[&bob], &relay.url, &da, timing())?;
    let request = a.seal(&bob.public_key().to_bytes(), S1).checked()?;
    assert_eq!(a.publish(&request), Published::Accepted);
    assert_eq!(wait_incoming(&mut b).id, request.event_id);
    Ok(())
}

/// One contact has no place left, by letters another relay brought. Its mail
/// here is not read, and the end of this connection is still noticed.
#[test]
fn a_contact_without_a_place_does_not_hide_that_an_inbox_ended() -> TestResult {
    use fly_nostr::nostr::contact_session::MAX_DEFERRED;
    let (first, second) = (Relay::start()?, Relay::start()?);
    let (alice, bob, carol) = (Keys::generate(), Keys::generate(), Keys::generate());
    let (da, db, dc) = (Temp::new("hidden-a")?, Temp::new("hidden-b")?, Temp::new("hidden-c")?);
    let mut a = mailbox(&alice, &[&bob], &first.url, &da, timing())?;
    for _ in 0..MAX_DEFERRED {
        let request = a.seal(&bob.public_key().to_bytes(), S1).checked()?;
        assert_eq!(a.publish(&request), Published::Accepted);
    }
    let copies = first.state.events.lock().checked()?.clone();
    second.state.events.lock().checked()?.extend(copies);
    let mut b = mailbox_at(&bob, &[&alice, &carol], &[first.url.as_str(), second.url.as_str()], Duration::from_secs(60), &db,
        Timing { reconnect: Duration::from_millis(100), ..timing() })?;
    let mut held = std::collections::BTreeSet::new();
    while held.len() < MAX_DEFERRED { held.insert(wait_incoming(&mut b).id); }
    let (sub, socket) = second.state.subs.lock().checked()?.last().checked()?.clone();
    socket.send(format!("[\"CLOSED\",\"{sub}\",\"error: enough\"]")).checked()?;
    let mut c = mailbox(&carol, &[&bob], &second.url, &dc, timing())?;
    let request = c.seal(&bob.public_key().to_bytes(), S1).checked()?;
    assert_eq!(c.publish(&request), Published::Accepted);
    let until = std::time::Instant::now().checked_add(Duration::from_secs(30)).checked()?;
    while wait_incoming(&mut b).id != request.event_id {
        assert!(std::time::Instant::now() < until, "the mail of the other contact did not come");
    }
    Ok(())
}

/// Two complete mailbox processes, no previous contacts, no payment route.
/// A backlog of ordinary text and payment messages is not a request.
#[test]
fn invitation_between_strangers_uses_only_the_chat_relay() -> TestResult {
    use fly_paycore_mailbox::{INVITATION_PREFIX, MESSAGE_PREFIX};

    let (payments, chat) = (Relay::start()?, Relay::start()?);
    let (alice, bob, carol) = (Keys::generate(), Keys::generate(), Keys::generate());
    let (da, db, dc) = (Temp::new("invite-a")?, Temp::new("invite-b")?, Temp::new("invite-c")?);
    let to = bob.public_key().to_bytes();
    let ordinary = format!("{MESSAGE_PREFIX}hello");
    let text = format!(r#"{INVITATION_PREFIX}{{"id":"test-private-request"}}"#);
    let mut c = mailbox(&carol, &[&bob], &chat.url, &dc, timing())?;
    let note = c.seal(&to, &ordinary).checked()?;
    assert_eq!(c.publish_chat(&note), Published::Accepted);
    let pay = c.seal(&to, S1).checked()?;
    assert_eq!(c.publish(&pay), Published::Accepted);
    assert!(c.seal(&to, &text).is_err());
    assert!(c.seal(&to, &format!("{MESSAGE_PREFIX}{text}")).is_err());

    let mut a = split_pipe(&alice, vec![], &da, &payments, &chat, false)?;
    assert!(a.seal(&to, &ordinary).is_err());
    let until = std::time::Instant::now().checked_add(Duration::from_secs(10)).checked()?;
    loop {
        let (ok, items) = a.invitation_step(false, Some((to, text.clone()))).checked()?;
        assert!(items.is_empty());
        if ok { break; }
        assert!(std::time::Instant::now() < until, "no request receipt");
        std::thread::sleep(Duration::from_millis(25));
    }
    let stored = chat.stored()?;
    assert_eq!(stored.len(), 3);
    let request = stored.last().checked()?;
    assert_eq!(request.tags.len(), 1);
    assert!(!request.as_json().contains("test-private-request"));
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().checked()?;
    let gift = rt.block_on(fly_nostr::nostr::verified_unwrap::unwrap_verified_sender(&bob, request)).checked()?;
    assert_eq!(gift.sender, alice.public_key());
    assert_eq!(gift.rumor.content, text);
    let lifetime = gift.rumor.tags.expiration().checked()?.as_secs().saturating_sub(gift.rumor.created_at.as_secs());
    assert!((604_798..=604_800).contains(&lifetime));

    let mut b = split_pipe(&bob, vec![], &db, &payments, &chat, false)?;
    assert_eq!(b.invitation_step(false, None).checked()?, (false, vec![]));
    let until = std::time::Instant::now().checked_add(Duration::from_secs(10)).checked()?;
    loop {
        let (ok, items) = b.invitation_step(true, None).checked()?;
        assert!(!ok);
        if !items.is_empty() {
            assert_eq!(items, vec![(alice.public_key().to_bytes(), text.clone())]);
            break;
        }
        assert!(std::time::Instant::now() < until, "no authenticated request");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(b.next_incoming().is_none());
    assert!(b.seal(&alice.public_key().to_bytes(), &ordinary).is_err());
    assert_eq!(b.invitation_step(false, None).checked()?, (false, vec![]));
    assert_eq!(payments.state.connections.load(Ordering::SeqCst), 0);
    Ok(())
}

/// A relay full of a stranger's ordinary mail does not hide a request.
#[test]
fn an_invitation_is_found_in_a_long_backlog() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob, carol) = (Keys::generate(), Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("invite-long-a")?, Temp::new("invite-long-b")?);
    let to = bob.public_key().to_bytes();
    let text = r#"gs-invite-v1:{"id":"behind-the-mail"}"#.to_owned();
    let mut a = mailbox(&alice, &[], &relay.url, &da, timing())?;
    let until = std::time::Instant::now().checked_add(Duration::from_secs(10)).checked()?;
    while !a.invitation_step(false, Some((to, text.clone()))).checked()?.0 {
        assert!(std::time::Instant::now() < until, "no request receipt");
        std::thread::sleep(Duration::from_millis(25));
    }
    for n in 0..300 {
        let event = fly_nostr::nostr::wrapv3::wrap(&carol, &bob.public_key(), format!("chatter {n}"), vec![]).checked()?;
        relay.state.events.lock().checked()?.push(event);
    }
    let mut b = mailbox_at(&bob, &[], &[&relay.url], Duration::from_secs(45), &db, timing())?;
    let until = std::time::Instant::now().checked_add(Duration::from_secs(60)).checked()?;
    loop {
        let (_, items) = b.invitation_step(true, None).checked()?;
        if !items.is_empty() {
            assert_eq!(items, vec![(alice.public_key().to_bytes(), text)]);
            break;
        }
        assert!(std::time::Instant::now() < until, "the request was lost in the backlog");
        std::thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

#[test]
fn invitation_receipt_cannot_acknowledge_a_different_request() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let dir = Temp::new("invite-receipt")?;
    let mut a = mailbox(&alice, &[], &relay.url, &dir, timing())?;
    let to = bob.public_key().to_bytes();
    for bad in [S1.to_string(), "GSTEXT1\nhello".to_string(), format!("gs-invite-v1:{{{S1}}}"),
                format!("gs-invite-v1:{{{}}}", "a".repeat(2_000))] {
        assert!(a.invitation_step(true, Some((to, bad))).is_err());
    }
    assert_eq!(relay.state.connections.load(Ordering::SeqCst), 0);

    let first = r#"gs-invite-v1:{"id":1}"#.to_owned();
    let second = r#"gs-invite-v1:{"id":2}"#.to_owned();
    assert_eq!(a.invitation_step(true, Some((to, first))).checked()?, (false, vec![]));
    let until = std::time::Instant::now().checked_add(Duration::from_secs(10)).checked()?;
    while relay.stored()?.is_empty() {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(Duration::from_millis(25));
    }
    // The first event was accepted, the new one cannot be.
    relay.set(REFUSING);
    while relay.state.publishes.load(Ordering::SeqCst) < 2 {
        assert_eq!(a.invitation_step(true, Some((to, second.clone()))).checked()?, (false, vec![]));
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(a.invitation_step(true, Some((to, second))).checked()?, (false, vec![]));
    assert_eq!(a.invitation_step(false, None).checked()?, (false, vec![]));
    Ok(())
}

#[test]
fn invitation_retries_keep_the_same_encrypted_event_after_lost_ok() -> TestResult {
    let relay = Relay::start()?;
    relay.set(SILENT);
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let dir = Temp::new("invite-retry")?;
    let quick = Timing { publish_timeout: Duration::from_millis(400), ..timing() };
    let mut a = mailbox(&alice, &[], &relay.url, &dir, quick)?;
    let item = (bob.public_key().to_bytes(), r#"gs-invite-v1:{"id":3}"#.to_owned());
    let until = std::time::Instant::now().checked_add(Duration::from_secs(10)).checked()?;
    loop {
        let (ok, _) = a.invitation_step(false, Some(item.clone())).checked()?;
        if ok { break; }
        if !relay.stored()?.is_empty() {
            relay.set(UP);
        }
        assert!(std::time::Instant::now() < until, "no retry after missing receipt");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(relay.state.publishes.load(Ordering::SeqCst) >= 2);
    assert_eq!(relay.stored()?.len(), 1);
    Ok(())
}

#[test]
fn invitation_requires_an_inner_deadline_and_recipient_and_never_becomes_a_payment() -> TestResult {
    use ::nostr::prelude::Timestamp;
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let dir = Temp::new("invite-input")?;
    let text = r#"gs-invite-v1:{"id":"valid"}"#;
    let bad = r#"gs-invite-v1:{"id":"bad"}"#;
    let malformed = format!(r#"gs-invite-v1:{{"quoted":"{S1}"}}"#);
    let now = Timestamp::now().as_secs();
    let valid = now.saturating_add(600);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().checked()?;
    rt.block_on(async {
        for (content, recipient, expiry) in [
            (bad, bob.public_key(), None),
            (bad, bob.public_key(), Some(now.saturating_sub(1))),
            (bad, bob.public_key(), Some(now.saturating_add(700_000))),
            (bad, alice.public_key(), Some(valid)),
            (malformed.as_str(), bob.public_key(), Some(valid)),
            (text, bob.public_key(), Some(valid)),
        ] {
            let mut rumor = EventBuilder::new(Kind::PrivateDirectMessage, content).tag(Tag::public_key(recipient));
            if let Some(at) = expiry {
                rumor = rumor.tag(Tag::expiration(Timestamp::from_secs(at)));
            }
            let event = GiftWrapBuilder::new(bob.public_key(), rumor.finalize_unsigned(alice.public_key())).finalize_async(&alice).await.checked()?;
            relay.state.events.lock().checked()?.push(event);
        }
        TestResult::Ok(())
    })?;
    let mut b = mailbox(&bob, &[&alice], &relay.url, &dir, timing())?;
    let until = std::time::Instant::now().checked_add(Duration::from_secs(10)).checked()?;
    loop {
        let (_, items) = b.invitation_step(true, None).checked()?;
        if !items.is_empty() {
            assert_eq!(items, vec![(alice.public_key().to_bytes(), text.to_owned())]);
            break;
        }
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(b.next_incoming().is_none(), "payment armor inside a request reached the regular inbox");
    Ok(())
}

/// The subscription opens with the mailbox, before the wallet asks for
/// anything. A contact added right then is heard over the same connection,
/// also for what was sent before it was a contact.
#[test]
fn cold_chat_subscribes_on_open_and_hears_an_added_contact_on_the_same_connection() -> TestResult {
    let relay = Relay::start()?;
    let (me, first, second) = (Keys::generate(), Keys::generate(), Keys::generate());
    let (dir, other) = (Temp::new("chat-subscribe")?, Temp::new("chat-added")?);
    let mut b = mailbox(&second, &[&me], &relay.url, &other, timing())?;
    let chat = b.seal(&me.public_key().to_bytes(), "GSTEXT1\nhello").checked()?;
    assert_eq!(b.publish_chat(&chat), Published::Accepted);
    let subscribed = || -> TestResult<usize> { Ok(relay.state.subs.lock().checked()?.len()) };
    let before = subscribed()?;
    let first = first.public_key().to_bytes();
    let mut pipe = behind_pipe(&me, vec![first], &dir, &relay)?;
    let start = std::time::Instant::now();
    while subscribed()? == before {
        assert!(start.elapsed() < Duration::from_secs(3), "waiting for an unrelated wallet call");
        std::thread::sleep(Duration::from_millis(10));
    }
    pipe.set_contacts(&[first, second.public_key().to_bytes()]).checked()?;
    let got = wait_incoming(&mut pipe);
    assert_eq!((got.id, got.from), (chat.event_id, second.public_key().to_bytes()));
    assert_eq!(relay.state.connections.load(Ordering::SeqCst), 2, "one connection of each mailbox");
    Ok(())
}

#[test]
fn cold_chat_reaches_the_recipient_on_a_later_relay() -> TestResult {
    let first = Relay::start()?;
    let common = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let (da, db) = (Temp::new("cold-a")?, Temp::new("cold-b")?);
    let delayed = format!("delayed:{}", common.url);
    let urls = [first.url.as_str(), delayed.as_str()];
    let mut a = mailbox_at(&alice, &[&bob], &urls, Duration::from_secs(3), &da, timing())?;
    let mut b = mailbox(&bob, &[&alice], &common.url, &db, timing())?;
    let chat = a.seal(&bob.public_key().to_bytes(), "GSTEXT1\nafter restart").checked()?;
    assert_eq!(a.publish_chat(&chat), Published::Accepted);
    assert_eq!(first.stored()?.len(), 1);
    assert_eq!(common.stored()?.len(), 1, "the only common relay was still connecting");
    assert_eq!(first.stored()?.first().checked()?.id, common.stored()?.first().checked()?.id);
    let got = wait_incoming(&mut b);
    assert_eq!(got.text, "GSTEXT1\nafter restart");
    b.done(&got.id);
    assert!(b.next_incoming().is_none());
    // The newly opened subscription also has to survive the send.
    let reply = b.seal(&alice.public_key().to_bytes(), "GSTEXT1\nreply").checked()?;
    assert_eq!(b.publish_chat(&reply), Published::Accepted);
    assert_eq!(wait_incoming(&mut a).id, reply.event_id);
    assert_eq!(common.state.connections.load(Ordering::SeqCst), 2);
    Ok(())
}

#[test]
fn cold_chat_can_use_a_late_relay_while_the_first_is_silent() -> TestResult {
    let first = Relay::start()?;
    first.set(DOWN);
    let common = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let dir = Temp::new("cold-silent")?;
    let delayed = format!("delayed:{}", common.url);
    let urls = [first.url.as_str(), delayed.as_str()];
    let mut a = mailbox_at(&alice, &[&bob], &urls, Duration::from_secs(3), &dir, timing())?;
    let chat = a.seal(&bob.public_key().to_bytes(), "GSTEXT1\nhello").checked()?;
    assert_eq!(a.publish_chat(&chat), Published::Accepted);
    assert_eq!(common.stored()?.len(), 1);
    Ok(())
}

#[test]
fn quick_primary_failure_waits_for_a_connecting_alternate() -> TestResult {
    let primary = Relay::start()?;
    primary.set(REFUSING);
    let alternate = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let dir = Temp::new("late-alternate")?;
    let delayed = format!("delayed:{}", alternate.url);
    let urls = [primary.url.as_str(), delayed.as_str()];
    let budget = Duration::from_secs(5);
    let mut a = mailbox_at(&alice, &[&bob], &urls, budget, &dir,
        Timing { publish_timeout: budget, ..Timing::default() })?;
    let envelope = a.seal(&bob.public_key().to_bytes(), S1).checked()?;
    let started = std::time::Instant::now();
    assert_eq!(a.publish(&envelope), Published::Accepted);
    assert!(started.elapsed() < budget);
    assert_eq!(alternate.stored()?.len(), 1);
    Ok(())
}

fn sec_probe_wait_for(m: &mut impl Mailbox, id: &[u8; 32]) -> Option<fly_paycore_mailbox::Incoming> {
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < until {
        match m.next_incoming() {
            Some(found) if found.id == *id => return Some(found),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    None
}

// A delivery window longer than the week the sealing code allows is refused
// when the mailbox starts, in words; it is not left to fail every sealing
// later. A week exactly starts, seals and replies.
#[test]
fn a_delivery_window_over_a_week_is_refused_at_start() -> TestResult {
    let relay = Relay::start()?;
    let (alice, bob) = (Keys::generate(), Keys::generate());
    for secs in [7 * 86_400u64, 7 * 86_400 + 1, 30 * 86_400] {
        let (da, db) = (Temp::new("window-a")?, Temp::new("window-b")?);
        let long = Timing { delivery_window: Duration::from_secs(secs), ..timing() };
        let started = NostrMailbox::new(bob.clone(), &[alice.public_key().to_bytes()], Loopback::one(&relay.url),
            ReplyStore::open(&db.0, [9; 32]).checked()?, long);
        if secs > 7 * 86_400 {
            assert_eq!(started.err().as_deref(), Some("the delivery window is longer than a week"), "{secs}s");
            continue;
        }
        let mut b = started.checked()?;
        assert!(b.seal(&alice.public_key().to_bytes(), S1).is_ok(), "{secs}s");
        // an incoming request from a normally configured contact, then the reply
        let mut a = mailbox(&alice, &[&bob], &relay.url, &da, timing())?;
        let request = a.seal(&bob.public_key().to_bytes(), S1).checked()?;
        assert_eq!(a.publish(&request), Published::Accepted);
        assert!(sec_probe_wait_for(&mut b, &request.event_id).is_some(), "{secs}s");
        assert_eq!((b.reply(&request.event_id, S2), b.problem()), (Published::Accepted, None), "{secs}s");
    }
    Ok(())
}
