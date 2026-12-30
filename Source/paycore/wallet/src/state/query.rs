//! Questions to the state: sessions, contacts, branches, standard keys, what is reserved, statuses, drafts.
//! Methods of `State`, moved out of state.rs unchanged (0.5.3).

use super::*;

impl State {
    pub(crate) fn new(account: u32) -> State {
        State {
            branch: BranchState::default(),
            account,
            outputs: BTreeMap::new(),
            sends: BTreeMap::new(),
            drafts: BTreeMap::new(),
            checkpoint_invoice_arms: BTreeSet::new(),
            journal_invoice_arms: BTreeSet::new(),
            tip: None,
            continuous_since: 0,
            undo: Vec::new(),
            legacy_chain_evidence: false,
            archive_conflict_undo: false,
            archive_instances: false,
            auto_receive: None,
            auto_receive_chosen: false,
            kept: std::collections::BTreeSet::new(),
            v_base: None,
            v_deltas: Vec::new(),
            identity: None,
            contacts: BTreeMap::new(),
            contact_links: BTreeSet::new(),
            old: None,
            born: None,
            conversations: Conversations::default(),
            group_choices: BTreeMap::new(),
            past_payments: Vec::new(),
        }
    }

    /// An operation whose S1 went out by itself and can still be answered.
    pub(super) fn delivery_open(&self, s: &SendRec) -> bool {
        s.delivery.is_some() && !s.locked && self.send_status(&s.op) == Some(SendStatus::Prepared)
    }

    pub(crate) fn has_unfinished_session(&self) -> bool {
        self.sends.values().any(|s| !s.cancelled && (s.armed.is_none() && !s.locked || s.invoice_return && s.fin.is_none()))
            || self.drafts.values().any(|d| d.invoice.is_some() && d.armed.is_none() && !d.abandoned && !d.session_expired)
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>, CoreError> {
        serde_json::to_vec(self).map_err(|_| CoreError::Corrupt)
    }

    pub(crate) fn decode(b: &[u8]) -> Result<State, CoreError> {
        let mut state: State = serde_json::from_slice(b).map_err(|_| CoreError::Corrupt)?;
        // Use the same one-to-one and transport checks on a checkpoint as on replay.
        for pair in std::mem::take(&mut state.contact_links) {
            state.apply(&Event::ContactLink { pair, linked: true }).map_err(|_| CoreError::Corrupt)?;
        }
        Ok(state)
    }

    pub(crate) fn contact_pair(&self, pair: ContactPair) -> Result<(&ContactRec, &ContactRec), CoreError> {
        let nostr = self.contacts.get(&hex(&pair.nostr)).ok_or(CoreError::NotFound)?;
        let glaux = self.contacts.get(&hex(&pair.glaux)).ok_or(CoreError::NotFound)?;
        if nostr.key != pair.nostr || glaux.key != pair.glaux || nostr.glaux_invite.is_some() || glaux.glaux_invite.is_none() {
            return Err(CoreError::Refused("contact uses another transport"));
        }
        if nostr.address.is_some() && glaux.address.is_some() && nostr.address != glaux.address {
            return Err(CoreError::Refused("contact addresses do not match"));
        }
        Ok((nostr, glaux))
    }

    /// Glaux seals through its own identity. Only Nostr uses the wallet's transport identity.
    pub(crate) fn outbound_contact(&self, key: &[u8], missing: &'static str) -> Result<(), CoreError> {
        let contact = self.contacts.get(&hex(key));
        if self.identity.is_none() && !contact.is_some_and(|c| c.glaux_invite.is_some()) {
            return Err(CoreError::Refused("the wallet has no transport identity"));
        }
        contact.map(|_| ()).ok_or(CoreError::Refused(missing))
    }

    /// Adds a message to a contact's conversation: only a contact, a text
    /// of 1 to `MAX_MESSAGE_LEN` bytes, an id seen once; when there are more
    /// than `MAX_MESSAGES_PER_CONTACT` besides own messages still waiting for
    /// a relay, the oldest of the others goes (K122).
    pub(crate) fn message_push(&mut self, contact: &[u8], m: MessageRec) -> Result<(), CoreError> {
        let k = hex(contact);
        if contact.len() != 32 || !self.contacts.contains_key(&k) {
            return Err(CoreError::Refused("not a contact"));
        }
        if m.text.is_empty() || m.text.len() > crate::MAX_MESSAGE_LEN {
            return Err(CoreError::Refused("message is not usable"));
        }
        if self.conversations.find(&m.id).is_some() {
            return Err(CoreError::Conflict);
        }
        let list = std::sync::Arc::make_mut(&mut self.conversations.0).entry(k).or_default();
        list.push(m);
        trim_conversation(list);
        Ok(())
    }

    /// Whether `ev` is acceptable in this state, without changing it.
    /// Branches of this account that outputs of this seed found on the
    /// chain use, whoever handed them out.
    pub(crate) fn branches_on_chain(&self) -> Vec<u32> {
        let mut seen: Vec<u32> = self
            .outputs
            .values()
            .filter_map(|o| match own_path(&o.key_id) {
                Some(KeyPath::Branch { account, branch, .. }) if account == self.account => Some(branch),
                _ => None,
            })
            .collect();
        seen.sort_unstable();
        seen.dedup();
        seen
    }

    /// Open drafts whose key an output found on the chain already uses with
    /// another commitment. Found by the recheck after outputs arrive, which
    /// matters most while the search for old outputs is still running after
    /// a restore: paths handed out then are checked again here.
    pub(crate) fn drafts_with_reused_key(&self) -> Vec<SlateId> {
        self.drafts
            .values()
            .filter(|d| !d.key_reused && !d.abandoned && !d.bound && d.kernel_height.is_none())
            .filter(|d| self.outputs.values().any(|o| o.key_id == d.key_id && o.commit != d.commit))
            .map(|d| d.slate_id)
            .collect()
    }

    /// Whether the search for old outputs is still under way.
    pub(crate) fn old_search_running(&self) -> bool {
        self.old.as_ref().is_some_and(|search| search.next.is_some())
    }

    /// Whether this output is on a standard path `m/a/0/n` of this account:
    /// one grin-wallet finds with the same words.
    pub(crate) fn is_standard(&self, o: &OutputRec) -> bool {
        matches!(own_path(&o.key_id), Some(KeyPath::Legacy { account, .. }) if account == self.account)
    }

    /// The highest standard index `m/a/0/n` of this account among every
    /// output of the seed the wallet has seen, spent ones included.
    ///
    /// Only among the indexes this wallet hands out itself, below
    /// `LEGACY_RESERVED`. Other wallets gave the same words standard keys
    /// far above it (m/0/0/27231054 was seen): counted, they put the counter
    /// at its ceiling at once, and the wallet could make no output of its
    /// own - no change, no collecting, nothing received. Such a wallet goes
    /// on above; this one hands out below, so no key is given twice.
    pub(crate) fn highest_standard_index(&self) -> Option<u32> {
        self.outputs.values().filter_map(|o| self.standard_index(&o.key_id)).max()
    }

    /// The standard index `m/a/0/n` of a key this wallet hands out itself.
    fn standard_index(&self, key_id: &[u8]) -> Option<u32> {
        match own_path(key_id) {
            Some(KeyPath::Legacy { account, index }) if account == self.account && index < fly_paycore_keys::ledger::LEGACY_RESERVED => Some(index),
            _ => None,
        }
    }

    /// The same among the wallet's own records, given up ones included: a
    /// key handed out in a payment that is in no block yet is on no output,
    /// and a counter made known anew must still go past it.
    pub(crate) fn highest_recorded_standard_index(&self) -> Option<u32> {
        let changes = self.sends.values().filter_map(|s| s.change.as_ref().map(|(key_id, _, _)| key_id));
        self.drafts.values().map(|d| &d.key_id).chain(changes)
            .filter_map(|key_id| self.standard_index(key_id))
            .max()
    }

    /// Whether a new block holds an output on a drawn key with a record, which
    /// no record of this wallet explains: another wallet of the same words made
    /// it. A wallet that was restored, or went back to an older copy, may have
    /// lost the record itself, so it does not say so.
    pub(crate) fn given_out_elsewhere(&self, found: &[FoundOut]) -> bool {
        self.old.is_none() && self.branch.branches().len() == 1
            && found.iter().any(|o| {
                own_path(&o.key_id).is_some_and(|path| path.is_drawn()) && !self.commitment_known(&o.commit)
            })
    }

    /// Whether an output seen on the chain or a record of the wallet has this key.
    pub(crate) fn key_known(&self, key_id: &[u8]) -> bool {
        self.outputs.values().any(|o| o.key_id == key_id)
            || self.drafts.values().any(|d| d.key_id == key_id)
            || self.sends.values().any(|s| s.change.as_ref().is_some_and(|(key, _, _)| key == key_id))
    }

    /// Whether an output with this commitment was seen on the chain, or was
    /// already promised in one of the wallet's own records.
    pub(crate) fn commitment_known(&self, commit: &[u8]) -> bool {
        self.outputs.contains_key(&hex(commit))
            || self.drafts.values().any(|d| d.commit == commit)
            || self.sends.values().any(|s| s.change.as_ref().is_some_and(|(_, _, change)| change == commit))
    }

    /// K7 for standard paths across copies of one seed: an output on the
    /// chain at a standard index this journal has not handed out yet (the
    /// same words in grin-wallet or on another device).
    pub(crate) fn standard_index_used_elsewhere(&self) -> Option<u32> {
        let next = self.branch.legacy_next()?;
        self.highest_standard_index().filter(|h| *h >= next)
    }

    /// K7 across copies of one seed: an output found on the chain at an
    /// index of the current branch that this journal has not handed out yet.
    /// Handing that index out here would repeat a key already on the chain.
    pub(crate) fn current_branch_used_elsewhere(&self) -> bool {
        let Some((current, next)) = self.branch.peek() else {
            return false;
        };
        self.outputs.values().any(|o| {
            matches!(own_path(&o.key_id),
                Some(KeyPath::Branch { account, branch, index })
                    if account == self.account && branch == current && index >= next)
        })
    }

    /// Validate on a private copy. Install it only after the journal commit succeeds.
    pub(crate) fn staged(&self, ev: &Event) -> Result<Self, CoreError> {
        let mut next = self.clone();
        next.apply(ev)?;
        Ok(next)
    }

    pub(super) fn in_flight(s: &SendRec) -> bool {
        !s.cancelled && !s.dead && s.kernel_height.is_none()
    }

    /// Operation holding `commit` in reserve, if any.
    pub(super) fn reserved_by(&self, commit: &[u8]) -> Option<&SendRec> {
        self.reserved_by_except(commit, None)
    }

    pub(crate) fn reserved_by_except(&self, commit: &[u8], expired: Option<&OpId>) -> Option<&SendRec> {
        self.sends
            .values()
            .find(|s| expired != Some(&s.op) && Self::in_flight(s) && s.inputs.iter().any(|c| c == commit))
    }

    /// Whether the wallet must not hand this payment over by itself: it was
    /// dead once, or a coin of it was made anew after it was signed. Then it
    /// may have been paid already, by itself or by a second payment.
    pub(crate) fn needs_the_owners_word(&self, s: &SendRec) -> bool {
        // The height by which these coins were chosen, or agreed to anew.
        let known = s.r_height.max(s.armed_sel.as_ref().map_or(0, |(height, _)| *height)).max(s.again.unwrap_or(0));
        s.stopped || s.inputs.iter().any(|input| self.outputs.get(&hex(input))
            .is_some_and(|o| o.returned && o.height > known))
    }

    /// A signed payment in no block that waits for the owner's word.
    pub(crate) fn stopped_send(&self, op: &OpId) -> Option<&SendRec> {
        self.sends.get(&hex(op)).filter(|s| {
            !s.invoice && s.fin.as_ref().is_some_and(|fin| !fin.tx.is_empty())
                && self.effective_status(s) == SendStatus::Finalized
                && self.needs_the_owners_word(s) && self.replaced_by(op).is_none()
        })
    }

    pub(crate) fn expired_contact(&self, op: &OpId) -> bool {
        self.send_status(op) == Some(SendStatus::Prepared)
            && self.sends.get(&hex(op)).is_some_and(|send| send.locked && send.session_expired && send.delivery.is_some())
    }

    pub(crate) fn interrupted_arms(&self) -> BTreeSet<Interrupted> {
        let sends = self.sends.values()
            .filter(|s| !s.cancelled && s.armed.is_some() && s.fin.is_none())
            .map(|s| Interrupted::Send(s.op));
        let invoices = self.checkpoint_invoice_arms.union(&self.journal_invoice_arms)
            .copied().map(Interrupted::Invoice);
        sends.chain(invoices).collect()
    }

    pub(crate) fn interrupted_send(&self, op: &OpId) -> Option<&SendRec> {
        self.sends.get(&hex(op)).filter(|s| {
            !s.invoice && !s.invoice_return && !s.inputs.is_empty()
                && self.effective_status(s) == SendStatus::Unknown
                && self.replaced_by(op).is_none()
        })
    }

    /// The same durable conditions apply when staging and replaying a close.
    pub(crate) fn can_close_interrupted(&self, interrupted: Interrupted) -> bool {
        match interrupted {
            Interrupted::Send(op) => self.interrupted_send(&op).is_some_and(|s| !s.locked),
            Interrupted::Invoice(id) => {
                (self.journal_invoice_arms.contains(&id) || self.checkpoint_invoice_arms.contains(&id))
                    && self.drafts.get(&hex(&id)).is_some_and(|d| {
                        d.invoice.is_some() && d.armed.is_some() && d.fin.is_none()
                            && !d.bound && !d.abandoned && !d.key_reused && d.kernel_height.is_none()
                    })
            }
        }
    }

    pub(crate) fn send_status(&self, op: &OpId) -> Option<SendStatus> {
        let s = self.sends.get(&hex(op))?;
        Some(self.effective_status(s))
    }

    /// A protected payment and its local return spend identical inputs. Derive
    /// the loser from current evidence so undo needs no extra journal frame.
    pub(crate) fn effective_status(&self, s: &SendRec) -> SendStatus {
        let status = Self::status_for(s);
        if !matches!(status, SendStatus::Finalized | SendStatus::Contested | SendStatus::Unknown) {
            return status;
        }
        let lost = if s.invoice_return {
            s.replaces.and_then(|op| self.sends.get(&hex(&op))).is_some_and(|p| p.kernel_height.is_some())
        } else {
            (s.invoice || (s.locked && s.armed.is_some() && s.fin.is_none())) && self.sends.values().any(|x| {
                x.invoice_return && x.replaces == Some(s.op) && x.kernel_height.is_some()
            })
        };
        if lost { SendStatus::Dead } else { status }
    }

    pub(crate) fn status_for(s: &SendRec) -> SendStatus {
        if s.cancelled && s.released {
            SendStatus::Released
        } else if s.cancelled {
            SendStatus::Cancelled
        } else if s.kernel_height.is_some() {
            SendStatus::Confirmed
        } else if s.dead {
            SendStatus::Dead
        } else if s.conflict_height.is_some() {
            SendStatus::Contested
        } else if s.fin.is_some() {
            SendStatus::Finalized
        } else if s.armed.is_some() {
            SendStatus::Unknown
        } else {
            SendStatus::Prepared
        }
    }

    /// `mined`: payments whose kernel the verified chain shows below the kept
    /// blocks. They explain only a conflict the search of old outputs
    /// assumed, never one witnessed in a block.
    pub(crate) fn any_contested(&self, mined: &BTreeSet<OpId>) -> bool {
        self.sends.values()
            .any(|s| Self::in_flight(s) && s.conflict_height.is_some() && !self.conflict_explained(s, mined))
    }

    fn conflict_explained(&self, s: &SendRec, mined: &BTreeSet<OpId>) -> bool {
        if s.conflict_from_archive && (mined.contains(&s.op)
            || self.sends.values().any(|other| mined.contains(&other.op)
                && (other.replaces == Some(s.op) || s.replaces == Some(other.op)) && other.inputs == s.inputs))
        {
            return true;
        }
        // Either half of a replacement can win. Its confirmed kernel explains
        // the other half's conflict until a rollback removes that evidence.
        let original_confirmed = s.replaces.and_then(|op| self.sends.get(&hex(&op)))
            .is_some_and(|original| original.kernel_height.is_some() && original.inputs == s.inputs);
        let replacement_confirmed = self.sends.values()
            .any(|other| other.replaces == Some(s.op) && other.kernel_height.is_some());
        original_confirmed || replacement_confirmed
    }

    /// A signed payment counted as dead only because the search of old
    /// outputs did not show its inputs. Its own transaction may have spent
    /// them in the blocks the wallet missed: without change, nothing it left
    /// on the chain says so. Only its kernel can tell.
    pub(crate) fn dead_by_inference(&self, s: &SendRec, mined: &BTreeSet<OpId>) -> bool {
        s.dead && s.conflict_from_archive && self.historical_candidate(s) && !self.conflict_explained(s, mined)
    }

    /// A signed payment whose kernel may lie before the retained blocks.
    pub(crate) fn historical_candidate(&self, send: &SendRec) -> bool {
        send.fin.is_some() && !send.cancelled && !send.released && send.kernel_height.is_none()
            && send.r_height < self.continuous_since
            && (send.conflict_height.is_none() || send.conflict_from_archive)
            && !send.inputs.iter().any(|input| self.known_output(input).is_some_and(|output| output.spent.is_none()))
    }

    /// K197: the payment under way that replaces this one, if there is one.
    pub(crate) fn replaced_by(&self, op: &OpId) -> Option<OpId> {
        self.sends.values().find(|x| Self::in_flight(x) && x.replaces == Some(*op)).map(|x| x.op)
    }

    /// Whether a payment that replaces this one is under way or confirmed. A
    /// cancelled or dead one makes room for another.
    pub(crate) fn replacement_stands(&self, op: &OpId) -> bool {
        self.sends.values().any(|x| x.replaces == Some(*op) && !x.cancelled && !x.dead)
    }

    /// Whether these inputs exclude every payment under way that `op`, now
    /// replaced itself, was made to replace.
    pub(crate) fn excludes_the_replaced(&self, op: &OpId, inputs: &[OutputRec]) -> bool {
        let mut seen = BTreeSet::new();
        let mut next = self.sends.get(&hex(op)).and_then(|s| s.replaces);
        while let Some(op) = next.filter(|op| seen.insert(*op)) {
            let Some(old) = self.sends.get(&hex(&op)) else { break };
            if Self::in_flight(old) && !inputs.iter().any(|input| old.inputs.contains(&input.commit)) {
                return false;
            }
            next = old.replaces;
        }
        true
    }

    /// Bulk equivalent of replaced_by, including its first-match ordering.
    pub(crate) fn active_replacements(&self) -> BTreeMap<OpId, OpId> {
        let mut result = BTreeMap::new();
        for s in self.sends.values().filter(|s| Self::in_flight(s)) {
            if let Some(original) = s.replaces {
                result.entry(original).or_insert(s.op);
            }
        }
        result
    }

    pub(crate) fn open_drafts(&self) -> usize {
        self.drafts
            .values()
            // After I2 has been chosen the issuer cannot accept another
            // answer. Keep the record for replay, publication and tracking.
            // One that is in a block takes no place either.
            .filter(|d| !d.abandoned && !d.bound && d.kernel_height.is_none() && d.armed.is_none() && d.fin.is_none())
            .filter(|d| self.receipt_found_by(d).is_none() && self.known_output(&d.commit).is_none())
            .count()
    }

    pub(crate) fn expired_drafts(&self, now: u64, ttl: u64) -> Vec<SlateId> {
        // After a new anchor nothing says yet which drafts were paid.
        if self.old_search_running() { return Vec::new(); }
        self.drafts
            .values()
            // A chosen invoice response survives until settlement or review.
            // It cannot be abandoned and must not interrupt other expirations.
            .filter(|d| !d.abandoned && !d.bound && d.kernel_height.is_none() && d.armed.is_none())
            // Its money is here, or was and is spent: there is nothing left to give up.
            .filter(|d| self.receipt_found_by(d).is_none() && self.known_output(&d.commit).is_none())
            .filter(|d| {
                d.created
                    .map(|c| now.saturating_sub(c) >= ttl)
                    .unwrap_or(false)
            })
            .map(|d| d.slate_id)
            .collect()
    }
}
