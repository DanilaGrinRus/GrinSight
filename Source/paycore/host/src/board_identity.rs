//! Public board identity only. The owner prepares the release record offline.
use fly_paycore_board_pipe::BoardIdentity;

const RELEASE_SIGNED_RECORD: &str = "";
const RELEASE_PUBLIC_KEY: &str = "";
const REVOKED: &[&str] = &[];
const DIRECT_RELAYS: &[&str] = &[];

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
    let (identifier, record, public_key) =
        if RELEASE_PUBLIC_KEY.is_empty() && RELEASE_SIGNED_RECORD.is_empty() {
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
        .map(|relay| (*relay).to_owned())
        .collect()
}
