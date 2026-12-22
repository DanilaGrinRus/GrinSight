//! Local observations are hints. A good result never grants permission to send.
use super::*;

const RETRY_AFTER: u64 = 120;
const WINDOW: u64 = 30 * 24 * 60 * 60;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) struct Sample {
    ok: u64,
    failed: u64,
    last_ms: Option<u64>,
    success: u64,
    failure: u64,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Reach {
    pub(super) relay: Sample,
    pub(super) chat: Sample,
    pub(super) pay: Sample,
    pub(super) tor: Sample,
}

impl Reach {
    pub(super) fn read(contact: &Value, glaux: bool) -> Option<Self> {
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

    pub(super) fn cooling(self, now: u64) -> bool {
        self.failed > 0 && self.failure > self.success
            && now.checked_sub(self.failure).is_some_and(|age| age < RETRY_AFTER)
    }

    pub(super) fn relay_summary(self) -> SharedString {
        if self.ok == 0 {
            return SharedString::new();
        }
        let mut line = fill(tr("Messages accepted by the relay: {}", "Реле приняло сообщений: {}"), &[&self.ok.to_string()]);
        self.append_time(&mut line);
        line.into()
    }

    pub(super) fn summary(self, now: u64) -> SharedString {
        if self.ok == 0 && self.failed == 0 {
            return SharedString::new();
        }
        let mut line = fill(tr("Replies: {} of {}", "Ответов: {} из {}"),
            &[&self.ok.to_string(), &self.ok.saturating_add(self.failed).to_string()]);
        self.append_time(&mut line);
        if self.cooling(now) {
            line.push_str(" · ");
            line.push_str(tr("Recent failure", "Недавний сбой"));
        }
        line.into()
    }

    fn append_time(self, line: &mut String) {
        if let Some(ms) = self.last_ms {
            let elapsed = if ms < 1000 {
                fill(tr("{} ms", "{} мс"), &[&ms.to_string()])
            } else {
                fill(tr("{} s", "{} с"), &[&format!("{:.1}", ms as f64 / 1000.0)])
            };
            line.push_str(" · ");
            line.push_str(&fill(tr("Last reply in {}", "Последний ответ за {}"), &[&elapsed]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(a.pay.summary(240).contains("76"));
        assert!(a.chat.summary(240).is_empty());
        assert!(a.relay.relay_summary().contains("42"));
        let b = Reach::read(&contact, true).ok_or("GlauxMail")?;
        assert!(b.chat.cooling(240) && !b.pay.cooling(240));
        assert_eq!(b.tor, a.tor);
        Ok(())
    }
}
