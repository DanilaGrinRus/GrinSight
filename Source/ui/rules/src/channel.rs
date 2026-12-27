//! What the wallet remembers of a contact's channels. Local observations are
//! hints: a good result never grants permission to send.

use serde_json::Value;

const RETRY_AFTER: u64 = 120;
const WINDOW: u64 = 30 * 24 * 60 * 60;

/// How one channel to a contact answered lately.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Sample {
    /// Attempts that were answered.
    pub ok: u64,
    /// Attempts that were not.
    pub failed: u64,
    /// How long the last answer took, in milliseconds.
    pub last_ms: Option<u64>,
    /// When the last answer came, seconds.
    pub success: u64,
    /// When the last attempt failed, seconds.
    pub failure: u64,
}

/// The channels to a contact.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Reach {
    /// Messages a relay took; says nothing about the contact.
    pub relay: Sample,
    /// Messages.
    pub chat: Sample,
    /// Payments through messages.
    pub pay: Sample,
    /// Payments to the address through Tor.
    pub tor: Sample,
}

impl Reach {
    /// Reads the `reach` of a contact; `glaux`: its channel is GlauxMail.
    pub fn read(contact: &Value, glaux: bool) -> Option<Self> {
        let data = contact.get("reach")?;
        let read = |channel: &str| data.get(channel).and_then(Sample::read).unwrap_or_default();
        Some(Self {
            relay: if glaux { Sample::default() } else { read("nostr_relay") },
            chat: read(if glaux { "glaux_chat" } else { "nostr_chat" }),
            pay: read(if glaux { "glaux" } else { "nostr" }),
            tor: read("tor"),
        })
    }
}

impl Sample {
    fn read(data: &Value) -> Option<Self> {
        let ok = data.get("ok")?.as_u64()?;
        let failed = data.get("failed")?.as_u64()?;
        if !(1..=512).contains(&ok.checked_add(failed)?) {
            return None;
        }
        let time = |name: &str| data.get(name).and_then(Value::as_u64).unwrap_or_default();
        Some(Self {
            ok, failed,
            last_ms: data.get("last_ms").and_then(Value::as_u64)
                .filter(|&ms| ok > 0 && ms <= WINDOW * 1_000),
            success: time("last_ok"),
            failure: time("last_failed"),
        })
    }

    /// Whether the channel failed a moment ago and has not answered since.
    pub fn cooling(self, now: u64) -> bool {
        self.failed > 0 && self.failure > self.success
            && now.checked_sub(self.failure).is_some_and(|age| age < RETRY_AFTER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_recent_newer_failures_affect_auto() {
        let down = Sample { ok: 1, failed: 1, success: 250, failure: 300, ..Default::default() };
        assert!(!down.cooling(299));
        assert!(down.cooling(300));
        assert!(down.cooling(419));
        assert!(!down.cooling(420));
        assert!(!Sample { success: 301, ..down }.cooling(305));
        assert!(!Sample { success: 300, ..down }.cooling(305));
    }

    #[test]
    fn unrelated_domains_and_incomplete_results_cannot_penalize_a_channel() -> Result<(), &'static str> {
        assert!(Reach::read(&json!({}), false).is_none());
        let contact = json!({"reach":{
            "nostr":{"ok":1,"failed":1,"last_ms":76,"last_failed":230,"last_ok":220},
            "nostr_relay":{"ok":3,"failed":0,"last_ms":42},
            "tor":{"ok":2,"failed":0,"last_ms":1600},
            "glaux_chat":{"ok":0,"failed":1,"last_failed":230},
            "glaux":{"failed":1,"last_failed":230},
            "nostr_chat":{"ok":u64::MAX,"failed":1,"last_failed":230}
        }});
        let a = Reach::read(&contact, false).ok_or("Nostr")?;
        assert!(a.pay.cooling(240) && !a.chat.cooling(240) && !a.tor.cooling(240));
        assert_eq!((a.pay.last_ms, a.chat, a.relay.last_ms), (Some(76), Sample::default(), Some(42)));
        let b = Reach::read(&contact, true).ok_or("GlauxMail")?;
        assert!(b.chat.cooling(240) && !b.pay.cooling(240));
        assert_eq!(b.tor, a.tor);
        Ok(())
    }
}
