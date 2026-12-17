//! An optional, read-only report. Keep it out of history, notices and wallet state.
use super::{bad_params, json, Fail, Value};

pub(super) fn read(
    request: &Value,
    query: impl FnOnce(&str) -> Result<String, String>,
) -> Result<Value, Fail> {
    let kernel = request
        .get("kernel")
        .and_then(Value::as_str)
        .filter(|s| {
            s.len() == 66
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
        .ok_or_else(|| bad_params("kernel"))?;
    let line = json!({"action":"tx_observation", "kernel":kernel}).to_string();
    // Older workers may refuse the action or return an unrelated report.
    // Neither a worker error nor an unrecognised field belongs on the card.
    Ok(query(&line)
        .ok()
        .and_then(|raw| report(&raw))
        .unwrap_or(Value::Null))
}

fn report(raw: &str) -> Option<Value> {
    let data: Value = serde_json::from_str(raw).ok()?;
    let phase = data.get("phase")?.as_str()?;
    if !matches!(
        phase,
        "observing" | "ended" | "reorg" | "block" | "unavailable"
    ) {
        return None;
    }
    let count = data.get("count")?.as_u64()?;
    let saturated = data.get("saturated")?.as_bool()?;
    if count > 16 || (saturated && count != 16) {
        return None;
    }
    let minute = |key: &str| match data.get(key)? {
        Value::Null => Some(None),
        v => Some(Some(v.as_u64()?)),
    };
    let first = minute("first_minute")?;
    let last = minute("last_minute")?;
    if (count == 0 && (first.is_some() || last.is_some()))
        || first.zip(last).is_some_and(|(a, b)| a > b)
    {
        return None;
    }
    Some(
        json!({"phase":phase, "count":count, "saturated":saturated, "first_minute":first, "last_minute":last}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tx_observation_only_exposes_the_bounded_report() {
        let kernel = "09".repeat(33);
        let request = json!({"action":"tx_observation","kernel":kernel,"peer_addresses":true});
        let expected = json!({"phase":"observing","count":3,"saturated":false,"first_minute":100,"last_minute":101});
        let mut worker = expected.clone();
        worker["sources"] = json!(["private"]);
        let result = read(&request, |line| {
            assert_eq!(
                serde_json::from_str::<Value>(line).ok(),
                Some(json!({"action":"tx_observation","kernel":kernel}))
            );
            Ok(worker.to_string())
        });
        assert_eq!(result.ok(), Some(expected));
        assert_eq!(
            read(&request, |_| Err("old worker".into())).ok(),
            Some(Value::Null)
        );
        assert_eq!(read(&request, |_| Ok("{}".into())).ok(), Some(Value::Null));
        for (key, value) in [
            ("count", json!(17)),
            ("phase", json!("unknown")),
            ("last_minute", json!(99)),
            ("saturated", json!(true)),
        ] {
            let mut invalid = worker.clone();
            invalid[key] = value;
            assert!(report(&invalid.to_string()).is_none());
        }
        for bad in ["".into(), "09".repeat(32), "XY".repeat(33)] {
            let mut called = false;
            assert!(read(&json!({"kernel":bad}), |_| {
                called = true;
                Ok(String::new())
            })
            .is_err());
            assert!(!called);
        }
    }
}
