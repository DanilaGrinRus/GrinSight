//! Tell the Android core service which auto-finalized payment the user started.

use fly_host_link::Client;
use serde_json::json;
use std::time::Duration;

pub(super) fn track(client: &Client, op: &str, name: &str, amount: u64) {
    let name = fly_safe_display::foreign_line(name, fly_safe_display::NAME_CHARS);
    let amount = fly_safe_display::amount(amount).replace('\u{202f}', "");
    // Notification delivery is optional. A denied or unavailable service
    // must not turn preparation of an already reserved payment into failure.
    let _ = client.call(
        "service.track_payment",
        json!({ "op": op, "name": name.text, "amount": amount }),
        Duration::from_secs(2),
    );
}
