//! `State::apply`, what the wallet holds about the chain: resets, migrations of older journals, a new anchor.
//! Arms of the one `match` in apply.rs, moved unchanged (0.5.4A).

use super::*;

impl State {
    pub(super) fn apply_reset_legacy_chain_evidence(&mut self) -> Result<(), CoreError> {
        self.discard_chain_evidence(false, None, false);
        self.legacy_chain_evidence = false;
        self.tip = None;
        self.old = Some(OldSearch::start());
        self.undo.clear();
        self.v_base = None;
        self.v_deltas.clear();
        Ok(())
    }

    pub(super) fn apply_enable_archive_conflict_undo(&mut self) -> Result<(), CoreError> {
        // Older journals must first replay the decisions that were
        // actually made. A folded snapshot may have lost the branch
        // that supplied an archive conflict. Recheck such evidence
        // before letting it release any current input.
        self.archive_conflict_undo = true;
        if self.old.is_some() {
            let mut rescan = false;
            for (id, send) in &mut self.sends {
                if let Some(height) = send.conflict_height {
                    let from_block = self.undo.iter().any(|u| u.height == height && u.conflicts.contains(id));
                    if !from_block {
                        send.conflict_height = None;
                        send.conflict_from_archive = false;
                        send.revive();
                        rescan = true;
                    }
                }
            }
            if rescan {
                self.old = Some(OldSearch::start());
            }
        }
        Ok(())
    }

    pub(super) fn apply_enable_archive_instances(&mut self) -> Result<(), CoreError> {
        self.archive_instances = true;
        if self.old.is_some() && self.tip.is_some() {
            // Preserve the selected tip, past outputs and directly
            // witnessed kernels. Older archives did not label inferred
            // conflicts; keep the reserve when their origin is unknown.
            for (id, send) in &mut self.sends {
                if let Some(height) = send.conflict_height {
                    if !self.undo.iter().any(|u| u.height == height && u.conflicts.contains(id)) {
                        send.conflict_height = None;
                        send.conflict_from_archive = false;
                        send.revive();
                    }
                }
            }
            self.begin_archive_search(None);
        }
        Ok(())
    }

    pub(super) fn apply_reanchor(
        &mut self,
        height: &u64,
        hash: &Vec<u8>,
        since: &Option<(u64, Vec<u8>)>,
        extends: &Option<bool>,
        settled: Option<u64>,
        recall: bool,
    ) -> Result<(), CoreError> {
        // Blocks the wallet never saw lie between its position and
        // the new one: what it holds may have been spent there and
        // what it was paid there it does not know. The search for
        // old outputs settles both. A wallet without a position
        // has missed nothing it knew about.
        if self.tip.is_some() {
            match extends {
                Some(false) => {
                    let anew = self.search_anew(self.born.as_ref().map(Born::since));
                    self.discard_chain_evidence(since.is_some(), settled, recall);
                    self.legacy_chain_evidence = false;
                    self.old = Some(anew);
                }
                Some(true) => {
                    self.begin_archive_search(since.clone());
                }
                None => {
                    // Replay the original transition before migrating at open.
                    self.old = Some(self.search_anew(since.clone()));
                    self.legacy_chain_evidence = true;
                }
            }
        }
        self.tip = Some((*height, hash.clone()));
        self.continuous_since = *height;
        self.undo.clear();
        self.v_base = None;
        self.v_deltas.clear();
        // completeness by scanning does not survive a gap
        if self.auto_receive.is_some() {
            self.auto_receive = Some(*height);
        }
        Ok(())
    }

    pub(super) fn apply_old_search_from(&mut self, born: &Born) -> Result<(), CoreError> {
        // Only a wallet that has seen nothing yet can be told where to begin:
        // later the same words would put known outputs out of its sight.
        if self.tip.is_some() || self.old.is_some() || born.hash.len() != 32 {
            return Err(CoreError::Refused("a search from a date begins a restored wallet"));
        }
        self.born = Some(born.clone());
        self.begin_archive_search(Some(born.since()));
        Ok(())
    }

    pub(super) fn apply_old_search(&mut self) -> Result<(), CoreError> {
        self.born = None;
        // a restored wallet begins its first search before it stands anywhere
        let whole = self.tip.is_some() || self.old.is_some();
        self.begin_archive_search(None);
        if let Some(search) = &mut self.old { search.whole = whole; }
        Ok(())
    }
}
