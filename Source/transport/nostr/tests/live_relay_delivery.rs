//! Explicitly opted-in public-relay test with ephemeral test keys only.
#![cfg(not(target_arch = "wasm32"))]
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

use std::{path::PathBuf, time::Duration};
use fly_nostr_research::nostr::contact_session::{ContactSession, Publication};
use fly_nostr_research::nostr::{queue_record::{Network, QueueIdentity, QueueKey}, queue_store};
use fly_tor::SharedTor;
use nostr_sdk::Keys;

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
        let sender = ContactSession::connect(tor.clone(), alice.clone(), bob.public_key(), &relay, Duration::from_secs(90))
            .await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "sender session")))?;
        let mut recipient = ContactSession::connect(tor, bob.clone(), alice.public_key(), &relay, Duration::from_secs(90))
            .await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "recipient session")))?;
        let text = "GrinSight synthetic self-test";
        let prepared = sender.prepare(text).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "prepare")))?;
        let queue_dir = tor_dir.join("synthetic-outbox");
        std::fs::create_dir(&queue_dir).checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "synthetic queue dir")))?;
        let identity = QueueIdentity { network: Network::Floonet, wallet_id: [7; 32], slot: [3; 16],
            sender: alice.public_key(), recipient: bob.public_key() };
        let key = QueueKey::derive(&[9; 32], &identity).checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "synthetic key")))?;
        queue_store::persist(&queue_dir, &key, &identity, &prepared, nostr_sdk::Timestamp::now().as_secs()).checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "persist")))?;
        assert_eq!(sender.publish_stored(&queue_dir, &key, &identity, Duration::from_secs(45)).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "publish")))?, Publication::RelayAccepted);
        assert_eq!(recipient.receive(Duration::from_secs(45)).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "receive")))?, text);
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
        let sender = ContactSession::connect(tor.clone(), alice.clone(), bob.public_key(), &relay, Duration::from_secs(90))
            .await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "sender session")))?;
        let text = "GrinSight offline-recipient self-test";
        let prepared = sender.prepare(text).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "prepare")))?;
        let queue_dir = tor_dir.join("synthetic-outbox"); std::fs::create_dir(&queue_dir).checked()?;
        let identity = QueueIdentity { network: Network::Floonet, wallet_id: [7; 32], slot: [3; 16],
            sender: alice.public_key(), recipient: bob.public_key() };
        let key = QueueKey::derive(&[9; 32], &identity).checked()?;
        queue_store::persist(&queue_dir, &key, &identity, &prepared, nostr_sdk::Timestamp::now().as_secs()).checked()?;
        assert_eq!(sender.publish_stored(&queue_dir, &key, &identity, Duration::from_secs(45)).await.checked()?, Publication::RelayAccepted);
        sender.close().await;
        // Only now is the recipient session created and subscribed.
        let mut recipient = ContactSession::connect(tor, bob, alice.public_key(), &relay, Duration::from_secs(90))
            .await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "recipient session")))?;
        assert_eq!(recipient.receive(Duration::from_secs(45)).await.checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "offline delivery")))?, text);
        recipient.close().await;
        Ok(())
    })
}
