//! `State::apply`: the one function every event of the journal goes through.
//! Moved out of state.rs unchanged (0.5.3).

use super::*;

impl State {
    /// The only function that changes wallet state. Used both when an event
    /// has just been committed and when the journal is replayed.
    pub(crate) fn apply(&mut self, ev: &Event) -> Result<(), CoreError> {
        match ev {
            Event::Init { account, branch, archive_conflict_undo, archive_instances } => {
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
            Event::DraftKeyReused { slate_id } => {
                let d = self.drafts.get_mut(&hex(slate_id)).ok_or(CoreError::NotFound)?;
                d.key_reused = true;
                if !d.bound && d.armed.is_none() && d.kernel_height.is_none() {
                    d.abandoned = true;
                    d.s1.clear();
                }
                Ok(())
            }
            Event::BranchMove { branch } => self
                .branch
                .note_branch(*branch)
                .map_err(|_| CoreError::Corrupt),
            Event::LegacyCounter { next } => self
                .branch
                .legacy_raise(*next)
                .map_err(|_| CoreError::Corrupt),
            Event::Recovery { branch } => {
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
            Event::SigningSessionEnded => {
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
            Event::Prepared(rec) => {
                if rec.request.as_ref().is_some_and(|req| self.sends.values().any(|s| s.request.as_ref().is_some_and(|other| other.id == req.id))) {
                    return Err(CoreError::Conflict);
                }
                let key = hex(&rec.op);
                if rec.invoice_return {
                    let parent = rec.replaces.and_then(|op| self.sends.get(&hex(&op))).ok_or(CoreError::Corrupt)?;
                    let paid = parent.invoice && parent.fin.is_some();
                    let uncertain = parent.locked && self.interrupted_send(&parent.op).is_some();
                    if !(paid || uncertain) || parent.inputs.is_empty()
                        || rec.inputs != parent.inputs || rec.change.is_some() || rec.late || rec.delivery.is_some()
                    {
                        return Err(CoreError::Corrupt);
                    }
                }
                if self.sends.contains_key(&key) || rec.receipt_seen || rec.ended_unsigned
                    || rec.armed.is_some()
                    || rec.fin.is_some()
                    || rec.cancelled
                    || rec.locked
                    || rec.armed_sel.is_some()
                    || rec.held.is_some()
                {
                    return Err(CoreError::Corrupt);
                }
                if let Some(d) = &rec.delivery {
                    self.outbound_contact(&d.contact, "the recipient is not a contact")?;
                    let clean = d.contact.len() == 32
                        && d.event_id.len() == 32
                        && !d.envelope.is_empty()
                        && d.envelope.len() <= crate::MAX_ENVELOPE_LEN
                        && d.unknown == 0
                        && d.accepted == 0
                        && !d.expired
                        && d.last == 0;
                    if !clean {
                        return Err(CoreError::Corrupt);
                    }
                    if self.sends.values().any(|x| {
                        x.delivery
                            .as_ref()
                            .is_some_and(|y| y.event_id == d.event_id)
                    }) {
                        return Err(CoreError::Conflict);
                    }
                }
                if rec.late {
                    // nothing is reserved and no path is issued yet
                    if !rec.inputs.is_empty() || rec.change.is_some() || rec.replaces.is_some() {
                        return Err(CoreError::Corrupt);
                    }
                    self.sends.insert(key, (**rec).clone());
                    return Ok(());
                }
                for c in &rec.inputs {
                    let o = self.outputs.get(&hex(c)).ok_or(CoreError::Corrupt)?;
                    let free = match self.reserved_by(c) {
                        None => true,
                        Some(holder) => rec.replaces == Some(holder.op),
                    };
                    if o.spent.is_some() || !free {
                        return Err(CoreError::Refused("input not available"));
                    }
                }
                note_path(&mut self.branch, rec.branch, rec.index)?;
                self.sends.insert(key, (**rec).clone());
                Ok(())
            }
            Event::Cancelled { op } => {
                let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
                if s.armed.is_some() {
                    return Err(CoreError::Refused("an S2 was already chosen for signing"));
                }
                if s.cancelled {
                    return Err(CoreError::Refused("already cancelled"));
                }
                s.cancelled = true;
                // what a rollback locked may have been signed in the part
                // of the journal that was lost: said so from here on
                s.released = s.locked;
                Ok(())
            }
            Event::ExpiredContactCancelled { op } => {
                if !self.expired_contact(op) {
                    return Err(CoreError::Refused("only an expired contact payment can be cancelled this way"));
                }
                let send = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
                send.cancelled = true;
                Ok(())
            }
            Event::InterruptedClosed(interrupted) => {
                if !self.can_close_interrupted(*interrupted) {
                    return Err(CoreError::Refused("this signing attempt cannot be closed"));
                }
                match interrupted {
                    Interrupted::Send(op) => {
                        let send = self.sends.get_mut(&hex(op)).ok_or(CoreError::Corrupt)?;
                        send.cancelled = true;
                    }
                    Interrupted::Invoice(id) => {
                        let draft = self.drafts.get_mut(&hex(id)).ok_or(CoreError::Corrupt)?;
                        draft.abandoned = true;
                        self.journal_invoice_arms.remove(id);
                        self.checkpoint_invoice_arms.remove(id);
                    }
                }
                Ok(())
            }
            Event::Armed { op, s2, sel } => {
                let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
                if s.armed.is_some() || s.cancelled || s.locked || s.late {
                    return Err(CoreError::Refused("operation cannot be armed"));
                }
                if s.conflict_height.is_some() || s.dead {
                    return Err(CoreError::Refused(
                        "an input was spent by another transaction",
                    ));
                }
                s.armed = Some(s2.clone());
                s.armed_sel = sel.clone();
                Ok(())
            }
            Event::ReplyHeld { op, s2 } => {
                let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
                if s.armed.is_some()
                    || s.cancelled
                    || s.locked
                    || s.dead
                    || s.conflict_height.is_some()
                {
                    return Err(CoreError::Refused("operation takes no reply"));
                }
                if s.held.is_some() {
                    return Err(CoreError::Conflict);
                }
                if s2.is_empty() || s2.len() > crate::MAX_SLATE_LEN {
                    return Err(CoreError::Corrupt);
                }
                s.held = Some(s2.clone());
                Ok(())
            }
            Event::IdentitySet {
                secret,
                public,
                imported,
            } => {
                if secret.0.len() != 32 || public.len() != 32 {
                    return Err(CoreError::Corrupt);
                }
                // replies to what is on its way are addressed to the present
                // identity; changing it now would leave them unanswered
                if self.sends.values().any(|s| self.delivery_open(s)) {
                    return Err(CoreError::Refused(
                        "a delivered payment still waits for its reply",
                    ));
                }
                if self.contacts.contains_key(&hex(public)) {
                    return Err(CoreError::Refused("that key belongs to a contact"));
                }
                let mut previous = Vec::new();
                if let Some(old) = &self.identity {
                    if old.public == *public {
                        return Err(CoreError::Conflict);
                    }
                    previous.clone_from(&old.previous);
                    previous.push(old.public.clone());
                    if previous.len() > crate::MAX_PREVIOUS_IDENTITIES {
                        previous.remove(0);
                    }
                }
                self.identity = Some(IdentityRec {
                    secret: secret.clone(),
                    public: public.clone(),
                    imported: *imported,
                    previous,
                });
                // 0.5.0: the check code is made of both keys; with another key
                // of one's own every code is another, and no mark holds
                for contact in self.contacts.values_mut() {
                    contact.checked = false;
                }
                Ok(())
            }
            Event::ContactSet { key, name, address, glaux_invite, chat_only } => {
                let name_ok = !name.is_empty()
                    && name.len() <= crate::MAX_CONTACT_NAME
                    && !name.chars().any(char::is_control)
                    && name.trim() == name;
                if key.len() != 32 || !name_ok || address.as_ref().is_some_and(|a| a.len() != 32) {
                    return Err(CoreError::Refused("contact is not usable"));
                }
                if self.identity.as_ref().is_some_and(|i| i.public == *key) {
                    return Err(CoreError::Refused("that is this wallet's own key"));
                }
                let k = hex(key);
                let previous = self.contacts.get(&k);
                if previous.is_some_and(|c| c.glaux_invite.is_some() != glaux_invite.is_some()) {
                    return Err(CoreError::Refused("contact uses another transport"));
                }
                if let Some(invite) = glaux_invite {
                    let bytes = <&[u8; 32]>::try_from(key.as_slice()).map_err(|_| CoreError::Refused("contact is not usable"))?;
                    if !crate::usable_glaux_invite(invite) || !ed25519_dalek::VerifyingKey::from_bytes(bytes).is_ok_and(|k| !k.is_weak()) {
                        return Err(CoreError::Refused("contact is not usable"));
                    }
                }
                if previous.is_none() && self.contacts.len() >= crate::MAX_CONTACTS {
                    return Err(CoreError::Refused("too many contacts"));
                }
                // K199: the mark was for this key with this address; a name is the owner's own
                let checked = previous.is_some_and(|c| c.checked && c.address == *address);
                self.contacts.insert(
                    k,
                    ContactRec {
                        key: key.clone(),
                        name: name.clone(),
                        address: address.clone(),
                        glaux_invite: glaux_invite.clone(),
                        chat_only: *chat_only || previous.is_some_and(|c| c.chat_only),
                        checked,
                    },
                );
                Ok(())
            }
            Event::ContactChecked { key, on } => {
                let own = self.identity.is_some();
                let c = self.contacts.get_mut(&hex(key)).ok_or(CoreError::NotFound)?;
                if *on && c.glaux_invite.is_some() {
                    return Err(CoreError::Refused("the contact check code requires a Nostr contact"));
                }
                if *on && c.address.is_none() {
                    return Err(CoreError::Refused("the contact has no address to check"));
                }
                if *on && !own {
                    return Err(CoreError::Refused("the wallet has no transport identity"));
                }
                c.checked = *on;
                Ok(())
            }
            Event::ContactRemoved { key } => {
                let k = hex(key);
                if !self.contacts.contains_key(&k) {
                    return Err(CoreError::NotFound);
                }
                let waiting = self.sends.values().any(|s| {
                    self.delivery_open(s) && s.delivery.as_ref().is_some_and(|d| d.contact == *key)
                });
                if waiting {
                    return Err(CoreError::Refused(
                        "a payment to this contact still waits for its reply",
                    ));
                }
                self.contacts.remove(&k);
                // the conversation goes with the contact (K122)
                if self.conversations.0.contains_key(&k) {
                    std::sync::Arc::make_mut(&mut self.conversations.0).remove(&k);
                }
                Ok(())
            }
            Event::MessageOut { id, to, at, text, group_choice, group_targets, envelope, expires_at } => {
                self.outbound_contact(to, "not a contact")?;
                if id.len() != 32 || envelope.is_empty() || envelope.len() > crate::MAX_ENVELOPE_LEN {
                    return Err(CoreError::Refused("message is not usable"));
                }
                self.message_push(to, MessageRec {
                    id: id.clone(),
                    out: true,
                    at: *at,
                    text: text.clone(),
                    envelope: Some(envelope.clone()),
                    expires_at: *expires_at,
                    state: 0,
                })?;
                if *group_choice {
                    self.record_group_choice(text, to, *at, false)?;
                }
                if !group_targets.is_empty() { self.record_copy(text, to, group_targets)?; }
                Ok(())
            }
            Event::MessageIn { id, from, at, text } => {
                if id.len() != 32 {
                    return Err(CoreError::Refused("message is not usable"));
                }
                self.message_push(from, MessageRec {
                    id: id.clone(),
                    out: false,
                    at: *at,
                    text: text.clone(),
                    envelope: None,
                    expires_at: 0,
                    state: 0,
                })?;
                self.group_departure(text, from);
                Ok(())
            }
            Event::MessageArchived { with, id, out, at, text, local_exit } => {
                if id.len() != 32 {
                    return Err(CoreError::Refused("message is not usable"));
                }
                self.message_push(with, MessageRec {
                    id: id.clone(),
                    out: *out,
                    at: *at,
                    text: text.clone(),
                    envelope: None,
                    expires_at: 0,
                    state: ARCHIVED,
                })?;
                // it takes its place by its time among what is kept
                let k = hex(with);
                if let Some(list) = std::sync::Arc::make_mut(&mut self.conversations.0).get_mut(&k) {
                    list.sort_by_key(|m| m.at);
                }
                // The last participant can record a local exit with no envelope.
                // Imported transcripts can never establish a roster.
                if *out && *local_exit {
                    self.record_group_choice(text, with, *at, true)?;
                }
                Ok(())
            }
            Event::ConversationCleared { key } => {
                let k = hex(key);
                if key.len() != 32 || !self.contacts.contains_key(&k) {
                    return Err(CoreError::Refused("not a contact"));
                }
                if self.conversations.0.contains_key(&k) {
                    std::sync::Arc::make_mut(&mut self.conversations.0).remove(&k);
                }
                Ok(())
            }
            Event::MessageNote { id, what } => {
                if !matches!(*what, 1 | 2) {
                    return Err(CoreError::Corrupt);
                }
                let key = match self.conversations.find(id) {
                    Some((k, m)) if m.out && m.state == 0 => k.clone(),
                    Some(_) => return Err(CoreError::Conflict),
                    None => return Err(CoreError::NotFound),
                };
                let list = std::sync::Arc::make_mut(&mut self.conversations.0)
                    .get_mut(&key)
                    .ok_or(CoreError::NotFound)?;
                if let Some(m) = list.iter_mut().find(|m| m.id == *id) {
                    m.state = *what;
                    m.envelope = None;
                }
                trim_conversation(list);
                Ok(())
            }
            Event::Delivery { op, what } => {
                let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
                let d = s
                    .delivery
                    .as_mut()
                    .ok_or(CoreError::Refused("operation has no delivery"))?;
                match what {
                    1 => d.unknown = d.unknown.saturating_add(1),
                    2 => d.accepted = d.accepted.saturating_add(1),
                    3 => d.expired = true,
                    4 | 5 => {}
                    _ => return Err(CoreError::Corrupt),
                }
                d.last = *what;
                Ok(())
            }
            Event::ArmedLate {
                op,
                s2,
                inputs,
                change,
                branch,
                index,
                sel,
            } => {
                let key = hex(op);
                let s = self.sends.get(&key).ok_or(CoreError::NotFound)?;
                if s.armed.is_some() || s.cancelled || s.locked || !s.late || inputs.is_empty() {
                    return Err(CoreError::Refused("operation cannot be armed"));
                }
                let mut total = 0u64;
                for (n, c) in inputs.iter().enumerate() {
                    let o = self.outputs.get(&hex(c)).ok_or(CoreError::Corrupt)?;
                    if o.spent.is_some()
                        || self.reserved_by(c).is_some()
                        || inputs.iter().take(n).any(|d| d == c)
                    {
                        return Err(CoreError::Refused("input not available"));
                    }
                    total = total.checked_add(o.value).ok_or(CoreError::Corrupt)?;
                }
                // the frame must balance exactly against the S1 already sent
                let out = s
                    .amount
                    .checked_add(s.fee)
                    .and_then(|x| x.checked_add(change.as_ref().map(|c| c.1).unwrap_or(0)));
                if out != Some(total) {
                    return Err(CoreError::Corrupt);
                }
                note_path(&mut self.branch, *branch, *index)?;
                let s = self.sends.get_mut(&key).ok_or(CoreError::NotFound)?;
                s.inputs = inputs.clone();
                s.change = change.clone();
                s.branch = *branch;
                s.index = *index;
                s.armed = Some(s2.clone());
                s.armed_sel = sel.clone();
                Ok(())
            }
            Event::Final {
                op,
                tx,
                excess,
                s3,
                proof,
            } => {
                let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
                if s.armed.is_none() || s.fin.is_some() || s.cancelled {
                    return Err(CoreError::Corrupt);
                }
                s.fin = Some(FinalRec {
                    tx: tx.clone(),
                    excess: excess.clone(),
                    s3: s3.clone(),
                    proof: proof.clone(),
                });
                Ok(())
            }
            Event::Broadcast { op, outcome } => {
                let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
                if s.fin.is_none() {
                    return Err(CoreError::Refused("nothing to broadcast"));
                }
                let slot = match outcome {
                    0 => &mut s.broadcasts.0,
                    1 => &mut s.broadcasts.1,
                    _ => &mut s.broadcasts.2,
                };
                *slot = slot.saturating_add(1);
                Ok(())
            }
            Event::InvoicePaid(rec) => {
                let key = hex(&rec.op);
                if self.sends.contains_key(&key)
                    || !rec.invoice
                    || rec.invoice_return
                    || rec.armed.is_none()
                    || rec.fin.is_none()
                {
                    return Err(CoreError::Corrupt);
                }
                if self.sends.values().any(|s| s.slate_id == rec.slate_id) {
                    return Err(CoreError::Conflict);
                }
                for c in &rec.inputs {
                    let o = self.outputs.get(&hex(c)).ok_or(CoreError::Corrupt)?;
                    if o.spent.is_some() || self.reserved_by(c).is_some() {
                        return Err(CoreError::Refused("input not available"));
                    }
                }
                note_path(&mut self.branch, rec.branch, rec.index)?;
                self.sends.insert(key, (**rec).clone());
                Ok(())
            }
            Event::InvoiceArmed { slate_id, i2 } => {
                let d = self
                    .drafts
                    .get_mut(&hex(slate_id))
                    .ok_or(CoreError::NotFound)?;
                if d.invoice.is_none() || d.armed.is_some() || d.abandoned || d.session_expired {
                    return Err(CoreError::Refused("invoice cannot be armed"));
                }
                d.armed = Some(i2.clone());
                self.journal_invoice_arms.insert(*slate_id);
                Ok(())
            }
            Event::InvoiceFinal {
                slate_id,
                tx,
                excess,
                s3,
            } => {
                let d = self
                    .drafts
                    .get_mut(&hex(slate_id))
                    .ok_or(CoreError::NotFound)?;
                if d.armed.is_none() || d.fin.is_some() || d.abandoned {
                    return Err(CoreError::Corrupt);
                }
                self.journal_invoice_arms.remove(slate_id);
                self.checkpoint_invoice_arms.remove(slate_id);
                d.excess = excess.clone();
                d.fin = Some(FinalRec {
                    tx: tx.clone(),
                    excess: excess.clone(),
                    s3: s3.clone(),
                    proof: None,
                });
                Ok(())
            }
            Event::Draft(rec) => {
                if rec.request_id.is_some_and(|id| self.drafts.values().any(|d| d.request_id == Some(id))) {
                    return Err(CoreError::Conflict);
                }
                let key = hex(&rec.slate_id);
                if self.drafts.contains_key(&key) {
                    return Err(CoreError::Conflict);
                }
                note_path(&mut self.branch, rec.branch, rec.index)?;
                self.drafts.insert(key, (**rec).clone());
                Ok(())
            }
            Event::DraftAbandon { slate_id } => {
                let d = self
                    .drafts
                    .get_mut(&hex(slate_id))
                    .ok_or(CoreError::NotFound)?;
                if d.bound {
                    return Err(CoreError::Refused("draft is already bound"));
                }
                if d.armed.is_some() {
                    return Err(CoreError::Refused("an I2 was already chosen for signing"));
                }
                d.abandoned = true;
                // K200: what was given up is not kept
                d.s1.clear();
                Ok(())
            }
            Event::ReceiptSeen { op } => {
                let rec = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
                if rec.intent_digest.is_none() { return Err(CoreError::Corrupt); }
                rec.receipt_seen = true;
                Ok(())
            }
            Event::Direct { op } => {
                // only for a payment that is signed and in no block
                if self.send_status(op).ok_or(CoreError::NotFound)? != SendStatus::Finalized {
                    return Err(CoreError::Refused("only a signed payment that is in no block takes the direct way"));
                }
                let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
                s.direct = true;
                Ok(())
            }
            Event::Keep { commit, on } => {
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
            Event::AutoReceive { on } => {
                self.auto_receive_chosen = true;
                self.auto_receive = if *on {
                    Some(self.tip.as_ref().map(|t| t.0).unwrap_or(0))
                } else {
                    None
                };
                Ok(())
            }
            Event::ResetLegacyChainEvidence => {
                self.discard_chain_evidence();
                self.legacy_chain_evidence = false;
                self.tip = None;
                self.old = Some(OldSearch::start());
                self.undo.clear();
                self.v_base = None;
                self.v_deltas.clear();
                Ok(())
            }
            Event::EnableArchiveConflictUndo => {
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
                                send.dead = false;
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
            Event::EnableArchiveInstances => {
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
                                send.dead = false;
                            }
                        }
                    }
                    self.begin_archive_search(None);
                }
                Ok(())
            }
            Event::Reanchor { height, hash, since, extends } => {
                // Blocks the wallet never saw lie between its position and
                // the new one: what it holds may have been spent there and
                // what it was paid there it does not know. The search for
                // old outputs settles both. A wallet without a position
                // has missed nothing it knew about.
                if self.tip.is_some() {
                    match extends {
                        Some(false) => {
                            self.discard_chain_evidence();
                            self.legacy_chain_evidence = false;
                            self.old = Some(OldSearch::start());
                        }
                        Some(true) => {
                            self.begin_archive_search(since.clone());
                        }
                        None => {
                            // Replay the original transition before migrating at open.
                            self.old = Some(OldSearch::start_since(since.clone()));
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
            Event::Advance {
                height,
                hash,
                found,
                spent,
                kernels,
                v_delta,
            } => self.advance(*height, hash, found, spent, kernels, v_delta),
            Event::Rollback { height } => self.rollback(*height),
            Event::OldSearch {} => {
                self.begin_archive_search(None);
                Ok(())
            }
            Event::Old {
                piece,
                last,
                pieces,
                before,
                at_height,
                at_hash,
                found,
            } => self.old_piece(*piece, *last, *pieces, *before, *at_height, at_hash, found),
        }
    }
}
