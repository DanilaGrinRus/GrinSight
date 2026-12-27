//! Local observations are hints. A good result never grants permission to
//! send. The rule is shared with the SwiftUI window (`ui/rules`); the words
//! are this window's.
use super::*;

pub(super) use fly_ui_rules::channel::{Reach, Sample};

/// What this window says of a channel.
pub(super) trait ChannelWords {
    fn relay_summary(self) -> SharedString;
    fn summary(self, now: u64) -> SharedString;
}

impl ChannelWords for Sample {
    fn relay_summary(self) -> SharedString {
        if self.ok == 0 {
            return SharedString::new();
        }
        let mut line = fill(tr("Messages accepted by the relay: {}", "Реле приняло сообщений: {}"), &[&self.ok.to_string()]);
        append_time(self, &mut line);
        line.into()
    }

    fn summary(self, now: u64) -> SharedString {
        if self.ok == 0 && self.failed == 0 {
            return SharedString::new();
        }
        let mut line = fill(tr("Replies: {} of {}", "Ответов: {} из {}"),
            &[&self.ok.to_string(), &self.ok.saturating_add(self.failed).to_string()]);
        append_time(self, &mut line);
        if self.cooling(now) {
            line.push_str(" · ");
            line.push_str(tr("Recent failure", "Недавний сбой"));
        }
        line.into()
    }
}

fn append_time(sample: Sample, line: &mut String) {
    if let Some(ms) = sample.last_ms {
        let elapsed = if ms < 1000 {
            fill(tr("{} ms", "{} мс"), &[&ms.to_string()])
        } else {
            fill(tr("{} s", "{} с"), &[&format!("{:.1}", ms as f64 / 1000.0)])
        };
        line.push_str(" · ");
        line.push_str(&fill(tr("Last reply in {}", "Последний ответ за {}"), &[&elapsed]));
    }
}

#[cfg(test)]
#[test]
fn the_words_of_a_channel_name_its_last_answer() -> Result<(), &'static str> {
    let contact = json!({"reach":{
        "nostr":{"ok":1,"failed":1,"last_ms":76,"last_failed":230,"last_ok":220},
        "nostr_relay":{"ok":3,"failed":0,"last_ms":42},
        "nostr_chat":{"ok":u64::MAX,"failed":1,"last_failed":230}
    }});
    let reach = Reach::read(&contact, false).ok_or("Nostr")?;
    assert!(reach.pay.summary(240).contains("76"));
    assert!(reach.chat.summary(240).is_empty());
    assert!(reach.relay.relay_summary().contains("42"));
    Ok(())
}
