//! `State::apply`: the one function every event of the journal goes through.
//! Moved out of state.rs unchanged (0.5.3); the arms became methods in
//! `apply/*.rs`, their bodies unchanged (0.5.4A).

use super::*;

mod session;
mod sends;
mod incoming;
mod contacts;
mod evidence;

impl State {
    /// The only function that changes wallet state. Used both when an event
    /// has just been committed and when the journal is replayed.
    pub(crate) fn apply(&mut self, ev: &Event) -> Result<(), CoreError> {
        match ev {
            Event::Init { account, branch, archive_conflict_undo, archive_instances } => self.apply_init(account, branch, archive_conflict_undo, archive_instances),
            Event::DraftKeyReused { slate_id } => self.apply_draft_key_reused(slate_id),
            Event::BranchMove { branch } => self.apply_branch_move(branch),
            Event::LegacyCounter { next } => self.apply_legacy_counter(next),
            Event::Recovery { branch } => self.apply_recovery(branch),
            Event::SigningSessionEnded => self.apply_signing_session_ended(),
            Event::Prepared(rec) => self.apply_prepared(rec),
            Event::Cancelled { op } => self.apply_cancelled(op),
            Event::ExpiredContactCancelled { op } => self.apply_expired_contact_cancelled(op),
            Event::InterruptedClosed(interrupted) => self.apply_interrupted_closed(interrupted),
            Event::Armed { op, s2, sel } => self.apply_armed(op, s2, sel),
            Event::ReplyHeld { op, s2 } => self.apply_reply_held(op, s2),
            Event::IdentitySet {
                secret,
                public,
                imported,
            } => self.apply_identity_set(secret, public, imported),
            Event::ContactSet { key, name, address, glaux_invite, chat_only } => self.apply_contact_set(key, name, address, glaux_invite, chat_only),
            Event::ContactChecked { key, on } => self.apply_contact_checked(key, on),
            Event::ContactRemoved { key } => self.apply_contact_removed(key),
            Event::ContactLink { pair, linked } => self.apply_contact_link(*pair, *linked),
            Event::MessageOut { id, to, at, text, group_choice, group_targets, envelope, expires_at } => self.apply_message_out(id, to, at, text, group_choice, group_targets, envelope, expires_at),
            Event::MessageIn { id, from, at, text } => self.apply_message_in(id, from, at, text),
            Event::MessageArchived { with, id, out, at, text, local_exit } => self.apply_message_archived(with, id, out, at, text, local_exit),
            Event::ConversationCleared { key } => self.apply_conversation_cleared(key),
            Event::MessageNote { id, what } => self.apply_message_note(id, what),
            Event::Delivery { op, what } => self.apply_delivery(op, what),
            Event::ArmedLate {
                op,
                s2,
                inputs,
                change,
                branch,
                index,
                sel,
            } => self.apply_armed_late(op, s2, inputs, change, branch, index, sel),
            Event::Final {
                op,
                tx,
                excess,
                s3,
                proof,
            } => self.apply_final(op, tx, excess, s3, proof),
            Event::Broadcast { op, outcome } => self.apply_broadcast(op, outcome),
            Event::InvoicePaid(rec) => self.apply_invoice_paid(rec),
            Event::InvoiceArmed { slate_id, i2 } => self.apply_invoice_armed(slate_id, i2),
            Event::InvoiceFinal {
                slate_id,
                tx,
                excess,
                s3,
            } => self.apply_invoice_final(slate_id, tx, excess, s3),
            Event::Draft(rec) => self.apply_draft(rec),
            Event::DraftAbandon { slate_id } => self.apply_draft_abandon(slate_id),
            Event::ReceiptSeen { op } => self.apply_receipt_seen(op),
            Event::Direct { op } => self.apply_direct(op),
            Event::SendAgain { op } => self.apply_send_again(op),
            Event::Keep { commit, on } => self.apply_keep(commit, on),
            Event::AutoReceive { on } => self.apply_auto_receive(on),
            Event::ResetLegacyChainEvidence => self.apply_reset_legacy_chain_evidence(),
            Event::EnableArchiveConflictUndo => self.apply_enable_archive_conflict_undo(),
            Event::EnableArchiveInstances => self.apply_enable_archive_instances(),
            Event::Reanchor { height, hash, since, extends, settled, deep, recall } => {
                let settled = settled.then_some(if *deep { R_SETTLED } else { R_UNDO });
                self.apply_reanchor(height, hash, since, extends, settled, *recall && !*deep)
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
            Event::OldSearch {} => self.apply_old_search(),
            Event::OldSearchFrom(born) => self.apply_old_search_from(born),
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
