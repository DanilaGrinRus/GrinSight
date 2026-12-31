//! A process of its own: the correction is one for the whole process.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};
use fly_nostr::nostr::{contact_session::seal_chat, device_time};
use nostr_sdk::prelude::{Keys, Timestamp};
use std::time::Duration;

/// The clock of the device is three hours off, either way: the deadline that
/// the other side reads is by the time the chain confirmed (ADR-093).
#[tokio::test]
async fn a_message_does_not_expire_by_a_wrong_clock() -> TestResult {
    let (alice, bob) = (Keys::generate(), Keys::generate());
    let shown = Timestamp::now().as_secs();
    for right in [shown + 3 * 3600, shown - 3 * 3600, shown] {
        device_time::note(right);
        let sealed = seal_chat(&alice, bob.public_key(), "hello", Duration::from_secs(900)).await.checked()?;
        assert!(sealed.envelope().2.abs_diff(right + 900) < 60, "{right} against {shown}");
    }
    Ok(())
}
