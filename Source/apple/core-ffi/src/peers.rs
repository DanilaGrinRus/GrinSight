//! The connected nodes for a table: numbers as the chain process gave them.

use crate::calls::{list, Answer};
use fly_safe_display::foreign_line;
use fly_ui_rules::peers;
use serde_json::{json, Value};

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    if name != "view" { return Err("unknown_call"); }
    let data = args.get("data").ok_or("bad_call")?;
    let rows = list(data, "rows");
    let sort = args.get("sort").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).ok_or("bad_call")?;
    let count = |key: &str| data.get(key).and_then(Value::as_u64).unwrap_or(0);
    let line = |said: &str| foreign_line(said, 80).text;
    Ok(json!({
        "tor": data.get("tor").and_then(Value::as_bool), "can_replace": peers::can_replace(rows),
        "down": peers::total(rows, "down"), "up": peers::total(rows, "up"),
        "requested": count("requested"), "pending": count("pending"), "done": count("done"),
        "onions": count("onions"), "onion_live": count("onion_live"), "onion_rejected": count("onion_rejected"),
        "rows": peers::sorted(rows, sort).into_iter().map(|peer| json!({
            "address": line(&peer.address), "way": if peer.onion { "onion" } else if peer.tor { "tor" } else { "ip" },
            "down": peer.down, "up": peer.up, "delay": peer.delay, "height": peer.height, "age": peer.age, "role": line(&peer.role), "state": line(&peer.state),
        })).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use crate::calls::ask;
    use serde_json::json;

    #[test]
    fn unknown_numbers_stay_unknown() {
        let read = ask("peers.view", json!({ "sort": 3, "data": { "tor": false, "rows": [{ "address": "#1", "state": "rate", "down": 2048, "height": 0 }] } })).unwrap_or_default();
        assert_eq!((&read["rows"][0]["delay"], &read["rows"][0]["height"], &read["rows"][0]["down"]), (&json!(null), &json!(null), &json!("2.0")));
        assert_eq!((&read["can_replace"], &read["tor"]), (&json!(true), &json!(false)));
        assert_eq!(ask("peers.view", json!({ "data": {} })), Err("bad_call"));
    }
}
