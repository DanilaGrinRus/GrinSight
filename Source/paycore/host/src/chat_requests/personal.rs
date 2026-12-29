//! One-time codes for one person. The first to answer such a code is proved to
//! hold the link, or to have seen the screen. Whoever else comes with the same
//! code is noticed: at most one of them is the person it was made for.
use super::*;
use crate::contact_v2::{marked, Mark};

/// More people than this with one code: it was published, and nobody who has it
/// is the one it was made for any more than another.
pub(super) const MANY: usize = 8;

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
    pub(super) came: Vec<Key>,
    /// How many of them there were when the owner said whose the code was. One
    /// who comes later is asked about again.
    #[serde(default)]
    pub(super) settled: usize,
}

impl Personal {
    pub(super) fn first(&self) -> Option<Key> { self.came.first().copied() }

    /// Somebody other than all who came before.
    pub(super) fn new(&self, from: Key) -> bool {
        !self.came.is_empty() && self.came.len() < MANY && !self.came.contains(&from)
    }

    pub(super) fn came(&mut self, from: Key) {
        if self.came.len() < MANY && !self.came.contains(&from) { self.came.push(from); }
    }

    /// The owner has to say who it was made for.
    pub(super) fn doubtful(&self) -> bool { self.came.len() > 1 && self.settled < self.came.len() }

    pub(super) fn describe(&self, row: &mut serde_json::Map<String, Value>) {
        row.insert("purpose".into(), json!(self.purpose));
        row.insert("until".into(), json!(self.until));
        row.insert("came".into(), json!(self.came.len()));
    }
}

impl SeparateCard {
    /// What an answer proves now. After its time a code still lets its person
    /// ask, but as anybody else.
    pub(super) fn proves(&self, now: u64) -> Option<Mark> {
        self.personal.as_ref().filter(|p| now < p.until).map(|p| p.purpose)
    }

    fn forgotten(&self, now: u64) -> bool {
        self.personal.as_ref().is_some_and(|p| !p.doubtful() && p.until.saturating_add(REMEMBERED) <= now)
    }
}

impl Saved {
    /// Frees a place for a new code. A code still open is never given up. Of
    /// the used ones those of one person go last: they tell who else came.
    pub(super) fn make_room(&mut self, now: u64) -> Result<(), HostFail> {
        if self.separate.len() < MAX_SEPARATE {
            return Ok(());
        }
        let spent = |c: &SeparateCard| c.limit.remaining(c.used) == Some(0);
        let over = |c: &SeparateCard| c.personal.as_ref().is_some_and(|p| p.came.is_empty() && p.until <= now);
        let index = self.separate.iter().position(|c| spent(c) && c.personal.is_none())
            .or_else(|| self.separate.iter().position(over))
            .or_else(|| self.separate.iter().position(|c| spent(c) && c.personal.as_ref().is_some_and(|p| !p.doubtful())))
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
        self.make_room(now)?;
        let until = now.saturating_add(lasts(purpose));
        let card = SeparateCard {
            handle: random_id()?,
            code: hex::encode(marked(purpose).map_err(bad_params)?),
            limit: CardLimit::default(),
            used: 0,
            personal: Some(Personal { purpose, until, came: Vec::new(), settled: 0 }),
        };
        let issued = json!({"id":card.handle,"code":card.code,"until":until,"lasts":lasts(purpose)});
        self.separate.push(card);
        Ok(issued)
    }
}

#[cfg(test)]
#[path = "personal_tests.rs"]
mod tests;
