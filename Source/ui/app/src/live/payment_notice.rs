//! Tell the Android core service which auto-finalized payment the user started.

use fly_host_link::Client;
use serde_json::json;
use std::time::Duration;

pub(super) fn track(client: &Client, op: &str) {
    // Notification delivery is optional. A denied or unavailable service
    // must not turn preparation of an already reserved payment into failure.
    let _ = client.call(
        "service.track_payment",
        json!({ "op": op }),
        Duration::from_secs(2),
    );
}
