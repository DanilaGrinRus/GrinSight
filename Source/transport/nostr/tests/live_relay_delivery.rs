//! Explicitly opted-in public-relay test with ephemeral test keys only.
#![cfg(not(target_arch = "wasm32"))]
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

use std::{path::PathBuf, time::Duration};
use fly_nostr::nostr::contact_session::{seal_chat, Audience, Note, Publication, RelayInbox};
use fly_tor::SharedTor;
use ::nostr::prelude::Keys;

#[test]
#[ignore = "publishes one encrypted synthetic event to a public relay over Tor"]
fn live_two_clients_deliver_v2_via_tor() -> TestResult {
    assert_eq!(std::env::var("FLY_ALLOW_TOR_NOSTR_DELIVERY").as_deref(), Ok("1"));
    let root = PathBuf::from(std::env::var_os("FLY_ROOT").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "FLY_ROOT required")))?);
    let temp = std::fs::canonicalize(std::env::temp_dir()).checked()?;
    assert_eq!(temp, std::fs::canonicalize(root.join(".tmp")).checked()?);
    let name = format!("fly-nostr-delivery-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).checked()?.as_nanos());
    let tor_dir = temp.join(name);
    std::fs::create_dir(&tor_dir).checked()?;
    let relay = std::env::var("FLY_TEST_NOSTR_RELAY").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "test relay required")))?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().checked()?;
    runtime.block_on(async {
        let tor = SharedTor::bootstrap(&tor_dir, Duration::from_secs(120)).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "bootstrap")))?;
        let alice = Keys::generate(); let bob = Keys::generate();
        let sender = RelayInbox::connect(tor.clone(), alice.clone(), Audience::Contacts(vec![bob.public_key()]), &relay, Duration::from_secs(90), &Note::default())
            .await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "sender session")))?;
        let recipient = RelayInbox::connect(tor, bob.clone(), Audience::Contacts(vec![alice.public_key()]), &relay, Duration::from_secs(90), &Note::default())
            .await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "recipient session")))?;
        let text = "GrinSight synthetic self-test";
        let prepared = seal_chat(&alice, bob.public_key(), text, Duration::from_secs(900)).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "prepare")))?;
        // as the mail process sends it: the sealed envelope it keeps, published as is
        let (_, envelope, deadline) = prepared.envelope();
        assert_eq!(sender.publish_envelope(bob.public_key(), &envelope, deadline, Duration::from_secs(45), None).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "publish")))?, Publication::RelayAccepted);
        assert_eq!(recipient.receive_pending(&alice.public_key(), Duration::from_secs(45)).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "receive")))?.rumor().content, text);
        sender.close().await;
        recipient.close().await;
        Ok(())
    })
}

#[test]
#[ignore = "publishes one encrypted synthetic event to a public relay over Tor"]
fn live_offline_recipient_fetches_stored_event() -> TestResult {
    assert_eq!(std::env::var("FLY_ALLOW_TOR_NOSTR_DELIVERY").as_deref(), Ok("1"));
    let root = PathBuf::from(std::env::var_os("FLY_ROOT").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "FLY_ROOT required")))?);
    let temp = std::fs::canonicalize(std::env::temp_dir()).checked()?;
    assert_eq!(temp, std::fs::canonicalize(root.join(".tmp")).checked()?);
    let name = format!("fly-nostr-offline-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).checked()?.as_nanos());
    let tor_dir = temp.join(name); std::fs::create_dir(&tor_dir).checked()?;
    let relay = std::env::var("FLY_TEST_NOSTR_RELAY").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "test relay required")))?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().checked()?;
    runtime.block_on(async {
        let tor = SharedTor::bootstrap(&tor_dir, Duration::from_secs(120)).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "bootstrap")))?;
        let alice = Keys::generate(); let bob = Keys::generate();
        let sender = RelayInbox::connect(tor.clone(), alice.clone(), Audience::Contacts(vec![bob.public_key()]), &relay, Duration::from_secs(90), &Note::default())
            .await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "sender session")))?;
        let text = "GrinSight offline-recipient self-test";
        let prepared = seal_chat(&alice, bob.public_key(), text, Duration::from_secs(900)).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "prepare")))?;
        let (_, envelope, deadline) = prepared.envelope();
        assert_eq!(sender.publish_envelope(bob.public_key(), &envelope, deadline, Duration::from_secs(45), None).await.checked()?, Publication::RelayAccepted);
        sender.close().await;
        // Only now is the recipient session created and subscribed.
        let recipient = RelayInbox::connect(tor, bob, Audience::Contacts(vec![alice.public_key()]), &relay, Duration::from_secs(90), &Note::default())
            .await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "recipient session")))?;
        assert_eq!(recipient.receive_pending(&alice.public_key(), Duration::from_secs(45)).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "offline delivery")))?.rumor().content, text);
        recipient.close().await;
        Ok(())
    })
}
