//! One-time codes for one person. The first to answer such a code is proved to
//! hold the link, or to have seen the screen. Whoever comes second with the
//! same code is noticed: one of the two is not the person it was made for.
use super::*;
use crate::contact_v2::{marked, Mark};

/// How long after its end a code is still told from an unknown one.
const REMEMBERED: u64 = 30 * 86400;

fn lasts(mark: Mark) -> u64 {
    match mark {
        Mark::Link => TTL,
        Mark::Meeting => 600,
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Personal {
    pub(super) purpose: Mark,
    until: u64,
    /// The Nostr keys of those who answered, in the order of arrival.
    pub(super) first: Option<Key>,
    pub(super) second: Option<Key>,
    /// The owner has said which of the two it was.
    #[serde(default)]
    pub(super) settled: bool,
}

impl Personal {
    pub(super) fn describe(&self, row: &mut serde_json::Map<String, Value>) {
        row.insert("purpose".into(), json!(self.purpose));
        row.insert("until".into(), json!(self.until));
        row.insert("second".into(), json!(self.second.is_some()));
    }
}

impl SeparateCard {
    /// What an answer proves now. After its time a code still lets its person
    /// ask, but as anybody else.
    pub(super) fn proves(&self, now: u64) -> Option<Mark> {
        self.personal.as_ref().filter(|p| now < p.until).map(|p| p.purpose)
    }

    fn forgotten(&self, now: u64) -> bool {
        self.personal.as_ref().is_some_and(|p| p.until.saturating_add(REMEMBERED) <= now)
    }
}

impl Saved {
    /// Frees a place for a new code. A code still open is never given up. Of
    /// the used ones those of one person go last: they tell who came second.
    pub(super) fn make_room(&mut self) -> Result<(), HostFail> {
        if self.separate.len() < MAX_SEPARATE {
            return Ok(());
        }
        let spent = |c: &SeparateCard| c.limit.remaining(c.used) == Some(0);
        let index = self.separate.iter().position(|c| spent(c) && c.personal.is_none())
            .or_else(|| self.separate.iter().position(spent))
            .ok_or_else(|| bad_params("card capacity"))?;
        self.separate.remove(index);
        Ok(())
    }

    /// A new code for one person. It proves something in every mode that lets
    /// requests in.
    pub(super) fn share(&mut self, args: &Value, now: u64) -> Result<Value, HostFail> {
        let purpose = Mark::deserialize(&args["purpose"]).map_err(|_| bad_params("purpose"))?;
        if self.mode == Mode::Off {
            return Err(bad_params("requests are off"));
        }
        self.separate.retain(|c| !c.forgotten(now));
        self.make_room()?;
        let until = now.saturating_add(lasts(purpose));
        let card = SeparateCard {
            handle: random_id()?,
            code: hex::encode(marked(purpose).map_err(bad_params)?),
            limit: CardLimit::default(),
            used: 0,
            personal: Some(Personal { purpose, until, first: None, second: None, settled: false }),
        };
        let issued = json!({"id":card.handle,"code":card.code,"until":until,"lasts":lasts(purpose)});
        self.separate.push(card);
        Ok(issued)
    }
}

#[cfg(test)]
#[path = "personal_tests.rs"]
mod tests;
