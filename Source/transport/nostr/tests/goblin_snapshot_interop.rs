//! Offline interface test against the unmodified Goblin source snapshot at
//! commit bc62dd68ebd7a7d09ee753ecb5ea209266e21730. This exercises message
//! codecs, not the Goblin application, its wallet, Tor or a public relay.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

use fly_nostr::nostr::{protocol as fly_protocol, verified_unwrap, wrapv3 as fly_wrap};
use goblin_codec_snapshot::{protocol as goblin_protocol, wrapv3 as goblin_wrapv3};
use ::nostr::prelude::{FinalizeUnsignedEvent as _, FinalizeEventAsync as _, GiftWrapBuilder};
use ::nostr::prelude::{EventBuilder, Keys, Kind, Tag};
use sha2::{Digest, Sha256};

// Called by the isolated chain runner. Only fixed disposable test identities
// can be used. Neither the envelope nor its plaintext is written to a log.
#[tokio::test]
async fn chain_slatepack_interop_peer() -> TestResult {
    use std::io::{Read, Write};
    use nostr_legacy::{Event, JsonUtil, Keys};
    let direction = match std::env::var("FLY_TEST_GOBLIN_DIRECTION") {
        Ok(value) => value,
        Err(_) => return Ok(()),
    };
    let mut data = Vec::new();
    std::io::stdin().take(131_073).read_to_end(&mut data).checked()?;
    assert!(data.len() <= 131_072);
    let event = Event::from_json(&data).checked()?;
    event.verify().checked()?;
    let keys = |last: u8| Keys::parse(&format!("{last:064x}")).checked();
    let (sender, recipient) = match direction.as_str() {
        "s1" => (keys(1)?, keys(2)?),
        "s2" => (keys(2)?, keys(1)?),
        _ => return Err(TestFailure::new("unknown test direction")),
    };
    let decoded = goblin_wrapv3::unwrap(&recipient, &event).await.checked()?;
    assert_eq!(decoded.sender, sender.public_key());
    let armor = goblin_protocol::extract_slatepack(&decoded.rumor.content).checked()?;
    let encoded = goblin_wrapv3::wrap(&sender, &recipient.public_key(),
        goblin_protocol::build_payment_content(&armor), goblin_protocol::build_rumor_tags(None)).checked()?;
    let binary: String = encoded.as_json().bytes().map(|c| format!("{c:02x}")).collect();
    writeln!(std::io::stdout(), "FLY_GOBLIN_EVENT={binary}").checked()?;
    Ok(())
}

#[tokio::test]
async fn goblin_and_fly_exchange_v2_and_v3_payment_messages() -> TestResult {
    let snapshot = [
        (
            "LICENSE",
            include_bytes!("../../vendor/goblin-bc62dd68/LICENSE").as_slice(),
            "c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4",
        ),
        (
            "protocol.rs",
            include_bytes!("../../vendor/goblin-bc62dd68/protocol.rs").as_slice(),
            "14be36da11c03e66028d40152d5e8bcca12bf63e4d2b0019cf53282094a6c54c",
        ),
        (
            "sanitize.rs",
            include_bytes!("../../vendor/goblin-bc62dd68/sanitize.rs").as_slice(),
            "d43d4f7ec9cf4440aefbfe056051ec2e35d03f38565874b21287fae66e19ebc4",
        ),
        (
            "wrapv3.rs",
            include_bytes!("../../vendor/goblin-bc62dd68/wrapv3.rs").as_slice(),
            "18efe20a3de26d3be727b91479d9da06e76cb306e91a9145fed133a99970d965",
        ),
    ];
    for (file, bytes, expected) in snapshot {
        assert_eq!(format!("{:x}", Sha256::digest(bytes)), expected, "{file}");
    }

    let goblin = Keys::generate(); let fly = Keys::generate(); let outsider = Keys::generate();
    let armor = "BEGINSLATEPACK. synthetic ENDSLATEPACK.";
    let goblin_text = goblin_protocol::build_payment_content(armor);
    use nostr_legacy::JsonUtil;
    let old_keys = |keys: &Keys| nostr_legacy::SecretKey::from_slice(&keys.secret_key().to_secret_bytes())
        .map(nostr_legacy::Keys::new).checked();
    let legacy_goblin = old_keys(&goblin)?;
    let legacy_outsider = old_keys(&outsider)?;
    let legacy_fly = nostr_legacy::PublicKey::from_slice(fly.public_key().as_bytes()).checked()?;
    let goblin_event = goblin_wrapv3::wrap(&legacy_goblin, &legacy_fly, goblin_text,
        goblin_protocol::build_rumor_tags(Some("test"))).checked()?;
    let goblin_event = ::nostr::event::Event::from_json(goblin_event.as_json()).checked()?;
    let opened = verified_unwrap::unwrap_verified_sender(&fly, &goblin_event).await.checked()?;
    assert_eq!(opened.sender, goblin.public_key());
    assert_eq!(fly_protocol::extract_slatepack(&opened.rumor.content).as_deref(), Some(armor));
    assert!(verified_unwrap::unwrap_verified_sender(&fly, &goblin_event).await.is_ok_and(|message| message.sender != outsider.public_key()));

    let fly_text = fly_protocol::build_payment_content(armor);
    let rumor = EventBuilder::new(Kind::PrivateDirectMessage, fly_text.clone())
        .tag(Tag::public_key(goblin.public_key())).tags(fly_protocol::build_rumor_tags(None))
        .finalize_unsigned(fly.public_key());
    let v2 = GiftWrapBuilder::new(goblin.public_key(), rumor).finalize_async(&fly).await.checked()?;
    let v3 = fly_wrap::wrap(&fly, &goblin.public_key(), fly_text, fly_protocol::build_rumor_tags(None)).checked()?;
    for event in [v2, v3] {
        let event = nostr_legacy::Event::from_json(event.as_json()).checked()?;
        let opened = goblin_wrapv3::unwrap(&legacy_goblin, &event).await.checked()?;
        assert_eq!(opened.sender, legacy_fly);
        assert_eq!(goblin_protocol::extract_slatepack(&opened.rumor.content).as_deref(), Some(armor));
        assert!(goblin_wrapv3::unwrap(&legacy_outsider, &event).await.is_err());
    }
    Ok(())
}
