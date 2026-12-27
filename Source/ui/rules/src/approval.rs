//! The incoming payments that wait for the owner's yes or no.

use crate::{flag, number, text};
use serde_json::{json, Value};

/// More than this many are not kept: whoever sends must not fill the list.
const MOST: usize = 16;

/// An incoming payment the transport brought, waiting for a yes or a no.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incoming {
    /// The delivery it came with.
    pub id: String,
    /// The payment's text.
    pub slate: String,
    /// The key of the contact, or nothing.
    pub from: String,
    /// When the sender stops waiting, in seconds; `None` when it was not said.
    pub expires_at: Option<u64>,
}

impl Incoming {
    /// One request as [`Incoming::write`] gave it out.
    pub fn read(value: &Value) -> Option<Incoming> {
        Some(Incoming {
            id: text(value, "id")?,
            slate: text(value, "slate")?,
            from: text(value, "from").unwrap_or_default(),
            expires_at: number(value, "expires_at"),
        })
    }

    /// The same request for a window that keeps the list itself.
    pub fn write(&self) -> Value {
        json!({"id": self.id, "slate": self.slate, "from": self.from, "expires_at": self.expires_at})
    }

    /// Whether the sender still waits at `now`, in seconds.
    pub fn active_at(&self, now: u64) -> bool {
        self.expires_at.is_none_or(|deadline| deadline > now)
    }
}

/// What one event of the wallet changes in the list.
pub fn update(requests: &mut Vec<Incoming>, event: &Value, now: u64) {
    let Some(id) = text(event, "id") else { return };
    let kind = event.get("kind").and_then(Value::as_str);
    if matches!(kind, Some("payment_answered" | "reply_window_expired" | "dropped"))
        || (kind == Some("reply_pending") && flag(event, "stored"))
    {
        requests.retain(|request| request.id != id);
        return;
    }
    if kind != Some("needs_approval") { return; }
    let Some(request) = Incoming::read(event) else { return };
    requests.retain(|request| request.active_at(now));
    if !request.active_at(now) || requests.iter().any(|known| known.id == id) || requests.len() >= MOST { return; }
    requests.push(request);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: u32, expires_at: Option<u64>) -> Value {
        json!({"kind":"needs_approval", "id":id.to_string(), "slate":"S1", "from":"k", "expires_at":expires_at})
    }

    #[test]
    fn a_request_is_kept_once_until_it_is_answered() {
        let mut waiting = Vec::new();
        update(&mut waiting, &request(1, None), 50);
        update(&mut waiting, &request(1, None), 50);
        assert_eq!(waiting.len(), 1);
        // a reply that was not stored leaves the question open
        update(&mut waiting, &json!({"kind":"reply_pending", "id":"1", "stored":false}), 50);
        assert_eq!(waiting.len(), 1);
        let again: Vec<_> = waiting.iter().filter_map(|kept| Incoming::read(&kept.write())).collect();
        assert_eq!(again, waiting);
        update(&mut waiting, &json!({"kind":"reply_pending", "id":"1", "stored":true}), 50);
        assert!(waiting.is_empty());
    }

    #[test]
    fn the_list_is_bounded_and_forgets_what_expired() {
        let mut waiting = Vec::new();
        update(&mut waiting, &request(0, Some(50)), 50);
        assert!(waiting.is_empty(), "too late already");
        for id in 0..20 { update(&mut waiting, &request(id, Some(100)), 50); }
        assert_eq!(waiting.len(), MOST);
        update(&mut waiting, &request(30, Some(200)), 100);
        assert_eq!(waiting.len(), 1);
    }
}
