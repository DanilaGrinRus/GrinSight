use super::*;
use crate::contact_v2::Permit;
use sha2::{Digest, Sha256};
use std::io;

#[cfg(test)]
#[path = "presentation_tests.rs"]
mod tests;

/// The operation identifies the exact signed record and profile generation.
/// Persist the association in the same transaction as the new one-use code.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    operation: String,
    pub(super) handle: String,
    hold: bool,
    pub(super) managed: bool,
}
impl Binding {
    pub(super) fn clear(&mut self, hold: bool) {
        self.operation.clear();
        self.handle.clear();
        self.hold = hold;
    }
}

impl Saved {
    pub(super) fn revoke(&mut self, id: &str) -> Result<(), HostFail> {
        let index = self
            .separate
            .iter()
            .position(|c| c.handle == id)
            .ok_or_else(|| bad_params("unknown invitation"))?;
        self.separate.remove(index);
        if self.presentation.handle == id {
            self.presentation.clear(false);
        }
        Ok(())
    }

    fn witness(&self) -> io::Result<Key> {
        let bytes = zeroize::Zeroizing::new(
            serde_json::to_vec(&(
                self.owner,
                self.mode,
                &self.epoch,
                &self.presentation,
                &self.separate,
            ))
            .map_err(io::Error::other)?,
        );
        Ok(Sha256::digest(&*bytes).into())
    }

    fn recover(&mut self, witness: Option<Key>, now: u64) -> Result<bool, HostFail> {
        if !self.presentation.managed && witness.is_none() {
            return Ok(false);
        }
        if self.presentation.managed && Some(self.witness().map_err(profile_io)?) == witness {
            return Ok(false);
        }
        // Restored admission state is not proof that a token is unspent.
        // Preserve outstanding decisions and rotate only the invitation epoch.
        self.separate.clear();
        self.legacy_code.clear();
        self.epoch = if self.mode == Mode::Card {
            random_id()?
        } else {
            String::new()
        };
        self.since = self.since.max(now);
        self.presentation.clear(false);
        self.presentation.managed = true;
        Ok(true)
    }

    fn presentation(
        &mut self,
        operation: &str,
        previous: Option<&Permit>,
        renew: bool,
    ) -> Result<(Value, bool), HostFail> {
        if self.mode != Mode::Card {
            return Ok((json!({"state":"ready","mode":self.mode}), false));
        }
        if self.epoch.is_empty()
            || operation.len() != 64
            || !operation.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(bad_params("invalid invitation operation"));
        }
        if self.presentation.hold && !renew {
            return Ok((json!({"state":"revoked","mode":self.mode}), false));
        }
        if self.presentation.operation == operation {
            if let Some(c) = self
                .separate
                .iter()
                .find(|c| c.handle == self.presentation.handle)
            {
                if c.limit.remaining(c.used) == Some(1) && c.used == 0 {
                    let pair = Permit {
                        epoch: self.epoch.clone(),
                        handle: c.handle.clone(),
                        code: c.code.clone(),
                    };
                    if previous.is_some_and(|p| p.handle == pair.handle && p != &pair) {
                        return Err(bad_params("saved invitation mismatch"));
                    }
                    return Ok((json!({"state":"ready","mode":self.mode,"pair":pair}), false));
                }
            }
        }
        if self.separate.len() >= MAX_SEPARATE
            && self
                .separate
                .iter()
                .all(|c| c.limit.remaining(c.used) != Some(0))
        {
            return Ok((json!({"state":"full","mode":self.mode}), false));
        }
        let issued = self.issue(&json!({"epoch":self.epoch,"limit":1}))?;
        let pair = Permit {
            epoch: self.epoch.clone(),
            handle: field(&issued, "id").to_owned(),
            code: field(&issued, "code").to_owned(),
        };
        self.presentation = Binding {
            operation: operation.to_owned(),
            handle: pair.handle.clone(),
            hold: false,
            managed: true,
        };
        Ok((json!({"state":"ready","mode":self.mode,"pair":pair}), true))
    }
}

impl Service {
    pub(super) fn present(&mut self, mut draft: Saved, args: &Value) -> Result<Value, HostFail> {
        if field(args, "nostr") != hex::encode(draft.owner) {
            return Err(bad_params("changed identity"));
        }
        let prior: Option<Permit> =
            serde_json::from_value(args["pair"].clone()).map_err(|_| bad_params("invitation"))?;
        let (result, changed) = draft.presentation(
            field(args, "operation"),
            prior.as_ref(),
            args["renew"].as_bool() == Some(true),
        )?;
        if changed {
            self.save(draft)?;
        }
        Ok(result)
    }

    pub(super) fn save_witness(&self, draft: &Saved) -> io::Result<()> {
        if !draft.presentation.managed {
            return Ok(());
        }
        let next = draft.witness()?;
        if self.saved.as_ref().map(Saved::witness).transpose()? == Some(next) {
            return Ok(());
        }
        self.invitation_guard
            .as_ref()
            .ok_or_else(|| io::Error::other("invitation guard unavailable"))?
            .save(&Some(next))
    }

    pub(super) fn load_guarded(&mut self, now: u64) -> Result<(), HostFail> {
        let mut draft: Saved = self
            .file
            .as_ref()
            .ok_or_else(|| bad_params("request store"))?
            .load()
            .map_err(profile_io)?;
        let witness = match &self.invitation_guard {
            Some(file) => file.load::<Option<Key>>().map_err(profile_io)?,
            None if draft.presentation.managed => {
                return Err(bad_params("invitation guard unavailable"))
            }
            None => None,
        };
        if draft.recover(witness, now)? {
            self.save(draft)?;
        } else {
            self.saved = Some(draft);
        }
        Ok(())
    }
}
