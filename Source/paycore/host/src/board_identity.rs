//! Public board identity only. The owner prepares the release record offline.
use fly_paycore_board_pipe::BoardIdentity;

// Owner board key created 01.12.2026; record signed offline by the owner.
const RELEASE_SIGNED_RECORD: &str = r#"{"id":"49c0a95589d097836dac35aa9137ee4c4cc1590edf30deb9b7ad34ed62842edc","pubkey":"70d27b49dfb3e6c6cba5a7f322a2e6f0550312a0e20b6a8bc4894e878ca0b220","created_at":1796114612,"kind":30078,"tags":[["d","grinsight-board-v1"]],"content":"{\"name\":\"GrinSight\",\"rules\":\"Объявления о товарах, услугах и работе за GRIN. Никто не проверяет объявления и их авторов: сделка — между вами и автором. Не публикуйте личные данные других людей и незаконные предложения. Listings for goods, services and jobs paid in GRIN. Nobody checks listings or their authors: a deal is between you and the author. Do not post other people's personal data or illegal offers.\",\"relays\":[\"wss://relay.floonet.dev\",\"wss://relay.primal.net\",\"wss://relay.snort.social\"]}","sig":"9e17c58ed659354fd085c73ee3cb461fb41aa267a954ce2ee6fea97478e4b62a9af9d843d0ceed41af5ac409876f47fdf8671319b567d0328e6510327bf07017"}"#;
const RELEASE_PUBLIC_KEY: &str =
    "70d27b49dfb3e6c6cba5a7f322a2e6f0550312a0e20b6a8bc4894e878ca0b220";
const REVOKED: &[&str] = &[];
// Direct (no Tor) board relays, chosen 01.12.2026 from the 0.4.9 measurements.
// None of them is a default chat relay; the board process also drops any that
// matches the user's chat relays.
const DIRECT_RELAYS: &[&str] = &[
    "wss://relay.primal.net",
    "wss://nostr.mom",
    "wss://relay.snort.social",
];

/// More for the board on either way, measured 01.01.2027: they take listings,
/// contacts, letters and withdrawals without a sign-in and answer through Tor.
/// Every wallet writes to them and reads them all the time: a relay asked only
/// when another one is silent would hold nothing that the others can see.
/// Not in the chat's list.
const MORE_RELAYS: &[&str] = &["wss://nostr.data.haus", "wss://nostr.mom"];

#[cfg(all(feature = "release-package", not(feature = "test-chain")))]
const _: () = assert!(
    !RELEASE_PUBLIC_KEY.is_empty()
        && !RELEASE_SIGNED_RECORD.is_empty()
        && !matches!(
            RELEASE_PUBLIC_KEY.as_bytes(),
            b"79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
        ),
    "GrinSight release requires the owner's public board key and signed record"
);

const TEST_RECORD: &str = include_str!("board_test_record.json");

pub(super) fn identity() -> Option<BoardIdentity> {
    // Only releases and explicit public previews use the owner's board.
    // The test chain always stays on the public test board.
    let release = cfg!(all(feature = "release-package", not(feature = "test-chain")));
    let (identifier, record, public_key) =
        if !release || (RELEASE_PUBLIC_KEY.is_empty() && RELEASE_SIGNED_RECORD.is_empty()) {
            let value: serde_json::Value = serde_json::from_str(TEST_RECORD).ok()?;
            (
                "grinsight-board-test",
                TEST_RECORD,
                value.get("pubkey")?.as_str()?.to_owned(),
            )
        } else {
            (
                "grinsight-board-v1",
                RELEASE_SIGNED_RECORD,
                RELEASE_PUBLIC_KEY.to_owned(),
            )
        };
    Some(BoardIdentity {
        public_key,
        record: record.to_owned(),
        revoked: REVOKED.iter().map(|key| (*key).to_owned()).collect(),
        identifier: identifier.to_owned(),
    })
}

pub(super) fn direct_relays() -> Vec<String> {
    DIRECT_RELAYS
        .iter()
        .chain(MORE_RELAYS.iter().filter(|relay| !DIRECT_RELAYS.contains(relay)))
        .map(|relay| (*relay).to_owned())
        .collect()
}

/// The relays the board asks through Tor, beside those the owner chose for the chat.
pub(super) fn tor_relays() -> Vec<String> {
    crate::connection::DEFAULT_RELAYS.lines().chain(MORE_RELAYS.iter().copied()).map(str::to_owned).collect()
}

/// The relays of published contacts, one contact of each key. Set when the
/// wallet is built; without them the contacts live on the board's relays alone.
pub(super) fn book_relays() -> Vec<String> {
    option_env!("GRINSIGHT_BOOK_RELAYS").unwrap_or_default().split_whitespace().map(str::to_owned).collect()
}

#[cfg(test)]
mod release_record_tests {
    use super::{DIRECT_RELAYS, MORE_RELAYS, RELEASE_PUBLIC_KEY, RELEASE_SIGNED_RECORD};

    #[cfg(all(feature = "preview-public-board", not(feature = "test-chain")))]
    #[test]
    fn preview_uses_owner_board() {
        assert!(super::identity().is_some_and(|board|
            board.identifier == "grinsight-board-v1" && board.public_key == RELEASE_PUBLIC_KEY));
    }

    #[test]
    fn release_record_matches_the_owner_key_and_board() -> Result<(), String> {
        let event: serde_json::Value =
            serde_json::from_str(RELEASE_SIGNED_RECORD).map_err(|e| e.to_string())?;
        assert_eq!(event.get("pubkey").and_then(|v| v.as_str()), Some(RELEASE_PUBLIC_KEY));
        assert_eq!(event.get("kind").and_then(|v| v.as_u64()), Some(30078));
        assert_eq!(
            event.pointer("/tags/0/1").and_then(|v| v.as_str()),
            Some("grinsight-board-v1")
        );
        Ok(())
    }

    #[test]
    fn direct_relays_never_reuse_default_chat_relays() {
        for relay in DIRECT_RELAYS.iter().chain(MORE_RELAYS) {
            assert!(!crate::connection::DEFAULT_RELAYS.lines().any(|chat| chat == *relay), "{relay}");
        }
    }
}
