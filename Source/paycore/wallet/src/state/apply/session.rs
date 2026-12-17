//! `State::apply`, the wallet itself: its start, key branches, signing sessions and the owner's marks.
//! Arms of the one `match` in apply.rs, moved unchanged (0.5.4A).

use super::*;

impl State {
    pub(super) fn apply_init(
        &mut self,
        account: &u32,
        branch: &u32,
        archive_conflict_undo: &bool,
        archive_instances: &bool,
    ) -> Result<(), CoreError> {
        if self.branch.current().is_some() {
            return Err(CoreError::Corrupt);
        }
        self.account = *account;
        self.archive_conflict_undo = *archive_conflict_undo;
        self.archive_instances = *archive_instances;
        self.branch
            .note_branch(*branch)
            .map_err(|_| CoreError::Corrupt)
    }

    pub(super) fn apply_branch_move(&mut self, branch: &u32) -> Result<(), CoreError> {
        self
            .branch
            .note_branch(*branch)
            .map_err(|_| CoreError::Corrupt)
    }

    pub(super) fn apply_legacy_counter(&mut self, next: &u32) -> Result<(), CoreError> {
        self
            .branch
            .legacy_raise(*next)
            .map_err(|_| CoreError::Corrupt)
    }

    pub(super) fn apply_recovery(&mut self, branch: &u32) -> Result<(), CoreError> {
        self.branch
            .note_branch(*branch)
            .map_err(|_| CoreError::Corrupt)?;
        // what was handed out of m/a/0/n before the rollback or move is
        // not known until the search for old outputs is over
        self.branch.legacy_forget();
        // A missing suffix may contain InvoiceFinal. Never treat
        // these older arms as proof of a private interruption.
        self.journal_invoice_arms.clear();
        self.checkpoint_invoice_arms.clear();
        // K15: nothing prepared before the rollback may be signed
        for s in self.sends.values_mut() {
            s.locked = true;
            // Until release, a lost suffix voids the evidence even
            // when an earlier normal session had already ended.
            if !s.cancelled {
                s.ended_unsigned = false;
            }
            // A normal end of session no longer proves this contact
            // payment had no signature in the lost journal suffix.
            if s.delivery.is_some() && !s.cancelled {
                s.session_expired = false;
            }
        }
        // an issued invoice that was not armed can no longer be signed
        for d in self.drafts.values_mut() {
            if d.invoice.is_some() && d.armed.is_none() {
                d.session_expired = true;
            }
        }
        Ok(())
    }

    pub(super) fn apply_signing_session_ended(&mut self) -> Result<(), CoreError> {
        // A partial local return has no result that this session can
        // deliver. The signed invoice continues to hold every input,
        // including if a previously observed block is rolled back.
        for s in self.sends.values_mut().filter(|s| s.invoice_return && s.fin.is_none() && !s.cancelled) {
            // A local reply with no delivered transaction must not use
            // a receive slot forever. Preserve it if the guard found
            // a rollback: a lost transaction may still be observed.
            if !s.locked {
                if let Some(draft) = self.drafts.get_mut(&hex(&s.slate_id)).filter(|d| !d.bound) {
                    draft.abandoned = true;
                    draft.s1.clear();
                }
            }
            s.released = s.armed.is_some() || s.locked;
            s.cancelled = true;
        }
        for s in self.sends.values_mut().filter(|s| s.armed.is_none() && !s.cancelled && !s.locked) {
            // This is independent of the key path (including m/0/0/n).
            // A recovery-locked send never enters this loop.
            s.ended_unsigned = !s.invoice && !s.invoice_return && !s.late
                && s.delivery.is_none() && s.fin.is_none();
            s.locked = true;
            s.session_expired = true;
        }
        for d in self.drafts.values_mut().filter(|d| d.invoice.is_some() && d.armed.is_none() && !d.abandoned) {
            d.session_expired = true;
        }
        Ok(())
    }

    pub(super) fn apply_keep(&mut self, commit: &Vec<u8>, on: &bool) -> Result<(), CoreError> {
        // only an output the wallet holds, unspent, takes a mark;
        // taking one off needs no output
        let key = hex(commit);
        if *on {
            if !self.outputs.get(&key).is_some_and(|o| o.spent.is_none()) {
                return Err(CoreError::NotFound);
            }
            self.kept.insert(key);
        } else {
            self.kept.remove(&key);
        }
        Ok(())
    }

    pub(super) fn apply_auto_receive(&mut self, on: &bool) -> Result<(), CoreError> {
        self.auto_receive_chosen = true;
        self.auto_receive = if *on {
            Some(self.tip.as_ref().map(|t| t.0).unwrap_or(0))
        } else {
            None
        };
        Ok(())
    }
}
