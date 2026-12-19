use super::*;
use crate::contact_v2::Permit;
use sha2::{Digest, Sha256};
use std::io;

#[cfg(test)]
#[path = "presentation_tests.rs"]
mod tests;

/// The operation identifies the exact signed record and profile generation.
/// Persist the association in the same transaction as the permanent code.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    operation: String,
    pub(super) handle: String,
    pub(super) managed: bool,
}
impl Binding {
    pub(super) fn clear(&mut self) {
        self.operation.clear();
        self.handle.clear();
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
            self.presentation.clear();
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
        // Restored admission state is not proof that a token is still valid.
        // Preserve outstanding decisions and rotate only the invitation epoch.
        self.separate.clear();
        self.legacy_code.clear();
        self.epoch = if self.mode == Mode::Card {
            random_id()?
        } else {
            String::new()
        };
        self.since = self.since.max(now);
        self.presentation.clear();
        self.presentation.managed = true;
        Ok(true)
    }

    fn presentation(
        &mut self,
        operation: &str,
        previous: Option<&Permit>,
        rotate: Option<&str>,
    ) -> Result<(Value, bool), HostFail> {
        if self.mode != Mode::Card {
            if rotate.is_some() {
                return Err(bad_params("invitation mode changed"));
            }
            return Ok((json!({"state":"ready","mode":self.mode}), false));
        }
        if self.epoch.is_empty()
            || operation.len() != 64
            || !operation.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(bad_params("invalid invitation operation"));
        }
        let previous_invalid = self.presentation.managed || previous.is_some();
        let active = self
            .separate
            .iter()
            .position(|c| c.handle == self.presentation.handle);
        if let Some(expected) = rotate {
            if active.is_none()
                || expected.is_empty()
                || expected != self.presentation.handle
                || self.presentation.operation != operation
                || previous.is_none_or(|p| p.handle != expected)
            {
                return Err(bad_params("invitation changed"));
            }
        }
        if let Some(index) = active {
            let c = self
                .separate
                .get(index)
                .ok_or_else(|| bad_params("invitation"))?;
            let pair = Permit {
                epoch: self.epoch.clone(),
                handle: c.handle.clone(),
                code: c.code.clone(),
            };
            if previous.is_some_and(|p| p.handle == pair.handle && p != &pair) {
                return Err(bad_params("saved invitation mismatch"));
            }
            if rotate.is_none() && matches!(c.limit, CardLimit::Unlimited) {
                // Rebind a new signature to the same live profile invitation.
                // A missing or older pair can mean the vault write was interrupted.
                let changed = self.presentation.operation != operation;
                if changed {
                    self.presentation.operation = operation.to_owned();
                }
                let replaced = previous.is_some_and(|p| p.handle != pair.handle);
                return Ok((
                    json!({"state":"ready","mode":self.mode,"pair":pair,"previous_invalid":replaced}),
                    changed,
                ));
            }
            // Replace our slot in the candidate copy only. Never evict another
            // active invitation, including at maximum capacity.
            self.separate.remove(index);
        }
        if self.separate.len() >= MAX_SEPARATE
            && self
                .separate
                .iter()
                .all(|c| c.limit.remaining(c.used) != Some(0))
        {
            return Ok((json!({"state":"full","mode":self.mode}), false));
        }
        let issued = self.issue(&json!({"epoch":self.epoch,"limit":"unlimited"}))?;
        let pair = Permit {
            epoch: self.epoch.clone(),
            handle: field(&issued, "id").to_owned(),
            code: field(&issued, "code").to_owned(),
        };
        self.presentation = Binding {
            operation: operation.to_owned(),
            handle: pair.handle.clone(),
            managed: true,
        };
        Ok((
            json!({"state":"ready","mode":self.mode,"pair":pair,"previous_invalid":previous_invalid}),
            true,
        ))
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
            args["expected_handle"].as_str(),
        )?;
        if changed {
            self.save(draft)?;
        }
        Ok(result)
    }

    pub(super) fn save_guarded(&self, file: &ModuleFile, draft: &Saved) -> io::Result<()> {
        if !draft.presentation.managed {
            return file.save(draft);
        }
        let next = draft.witness()?;
        let old = self
            .saved
            .as_ref()
            .filter(|s| s.presentation.managed)
            .map(Saved::witness)
            .transpose()?;
        if old == Some(next) {
            return file.save(draft);
        }
        let guard = self
            .invitation_guard
            .as_ref()
            .ok_or_else(|| io::Error::other("invitation guard unavailable"))?;
        guard.save(&Some(next))?;
        if let Err(error) = file.save(draft) {
            // A sync error may occur even after replacement. Restore the
            // previous witness only when the prior inbox is still on disk.
            // An ambiguous commit must trigger normal recovery on reload.
            if self
                .saved
                .as_ref()
                .is_some_and(|prior| file.check_current(prior).is_ok())
            {
                guard.save(&old)?;
            }
            return Err(error);
        }
        Ok(())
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
