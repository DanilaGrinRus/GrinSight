//! Extract a fixed allow-list from the live core, not the replay log or UI pages.
use super::*;
use crate::state::{hex, DraftRec, SendRec};
use crate::{slates, Core, Dir, Guard, Keychain, OpId, PaymentProof, SendStatus, SlateStage};
use std::fmt::Write;

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    /// `historical` supplies only current, verified (height, exact) kernel evidence.
    /// `approvals` names incoming payment requests not yet answered by the bridge.
    pub fn transfer_snapshot(
        &self,
        historical: impl Fn(&OpId) -> Option<(u64, bool)>,
        approvals: impl Iterator<Item = [u8; 32]>,
    ) -> Result<WalletSnapshot, String> {
        let mut open: Vec<String> = approvals.map(|id| hex(&id)).collect();
        let (snapshot, unfinished, mail) = self.project(historical)?;
        open.extend(unfinished);
        if !open.is_empty() {
            return Err(format!("payment:{}", open.join(",")));
        }
        if !mail.is_empty() {
            return Err(format!("mail:{}", mail.join(",")));
        }
        Ok(snapshot)
    }

    /// The same archive for a copy the wallet renews by itself (ADR-080).
    /// What is unfinished does not hold it back: such a payment is left out
    /// and counted, mail not yet handed over is archived.
    pub fn copy_snapshot(
        &self,
        historical: impl Fn(&OpId) -> Option<(u64, bool)>,
    ) -> Result<(WalletSnapshot, usize), String> {
        let (snapshot, unfinished, _) = self.project(historical)?;
        Ok((snapshot, unfinished.len()))
    }

    /// The archive, the payments not finished yet and the mail not handed
    /// over yet. Only finished payments are in the archive.
    fn project(
        &self,
        historical: impl Fn(&OpId) -> Option<(u64, bool)>,
    ) -> Result<(WalletSnapshot, Vec<String>, Vec<String>), String> {
        let mut open = Vec::new();
        let mut payments = Vec::new();
        for (key, send) in &self.st.sends {
            if *key != hex(&send.op) {
                return Err(INVALID.into());
            }
            let status = self.st.effective_status(send);
            let history = if send.kernel_height.is_none() && send.fin.is_some() && !send.cancelled {
                historical(&send.op)
            } else {
                None
            };
            if let Some(height) = send.kernel_height.or(history.map(|(height, _)| height)) {
                payments.push(outgoing(send, height, history.map(|(_, exact)| exact))?);
            } else if !matches!(status, SendStatus::Cancelled | SendStatus::Dead) {
                // Includes a released reservation with an unknown signing outcome.
                open.push(key.clone());
            }
        }
        for (key, draft) in &self.st.drafts {
            if *key != hex(&draft.slate_id) {
                return Err(INVALID.into());
            }
            if let Some(height) = draft.kernel_height {
                // A late kernel can appear even after the owner gave up the draft.
                payments.push(incoming(draft, height, false)?);
            } else if let Some(height) = self.st.receipt_found_by(draft).filter(|_| draft.excess.len() == 33) {
                // Without an excess (an invoice whose signing was lost) it stays open.
                payments.push(incoming(draft, height, true)?);
            } else if !draft.abandoned {
                open.push(key.clone());
            }
        }

        let live: std::collections::BTreeSet<_> =
            payments.iter().map(|p| (p.incoming, p.slate_id.clone())).collect();
        payments.extend(
            self.st.past_payments.iter()
                .filter(|p| !live.contains(&(p.incoming, p.slate_id.clone())))
                .cloned(),
        );

        let mut contacts = Vec::new();
        for (key, c) in &self.st.contacts {
            if *key != hex(&c.key) {
                return Err(INVALID.into());
            }
            contacts.push(Contact {
                key: key.clone(),
                name: c.name.clone(),
                address: c.address.as_deref().map(hex),
                glaux_invite: c.glaux_invite.clone(),
                chat_only: c.chat_only,
                checked: c.checked,
            });
        }
        let mut groups = Vec::new();
        for (key, g) in &self.st.group_choices {
            let (owner, group) = key.split_once(':').ok_or(INVALID)?;
            groups.push(Group {
                owner: owner.into(),
                group: group.into(),
                name: g.name.clone(),
                members: g.members.clone(),
                left: g.left,
                told: g.told.iter().cloned().collect(),
                at: g.at,
                id: g.id.clone(),
            });
        }
        let mut messages = Vec::new();
        let mut mail = Vec::new();
        for (contact, list) in self.st.conversations.0.iter() {
            let peer = self.st.contacts.get(contact).ok_or(INVALID)?;
            let first = messages.len();
            for m in list {
                let mut state = match (m.out, m.state) {
                    (_, crate::state::ARCHIVED) => MessageState::Archived,
                    (false, 0) => MessageState::Received,
                    (true, 1) => MessageState::RelayAccepted,
                    (true, 2) => MessageState::Expired,
                    (true, 0) => MessageState::Waiting,
                    _ => return Err(INVALID.into()),
                };
                if state == MessageState::Waiting && peer.glaux_invite.is_some() {
                    if m.id.len() != 32 {
                        return Err(INVALID.into());
                    }
                    mail.push(hex(&m.id));
                    state = MessageState::Archived;
                }
                messages.push(Message {
                    contact: contact.clone(),
                    id: hex(&m.id),
                    out: m.out,
                    at: m.at,
                    text: m.text.clone(),
                    state,
                });
            }
            // What waited in GlauxMail counts as an old message now. A full
            // conversation gives up its oldest for it, as it does in the wallet.
            while messages.get(first..).is_some_and(|own: &[Message]| own.iter().filter(|m| m.state != MessageState::Waiting).count() > crate::MAX_MESSAGES_PER_CONTACT) {
                let Some(oldest) = messages.iter().skip(first).position(|m| m.state != MessageState::Waiting) else { break };
                messages.remove(first.saturating_add(oldest));
            }
        }
        let nostr = if let Some(identity) = &self.st.identity {
            let key = self.identity_secret().ok_or(INVALID)?;
            let mut secret = Secret(String::with_capacity(64));
            for byte in key.iter() {
                write!(&mut secret.0, "{byte:02x}").map_err(|_| INVALID)?;
            }
            Some(Nostr {
                public: hex(&identity.public),
                secret,
            })
        } else {
            None
        };
        let snapshot = WalletSnapshot {
            address: hex(&self.receive_address().map_err(|_| INVALID)?),
            nostr,
            contacts,
            contact_links: self
                .st
                .contact_links
                .iter()
                .map(|p| Link {
                    nostr: hex(&p.nostr),
                    glaux: hex(&p.glaux),
                })
                .collect(),
            messages,
            groups,
            payments,
            unrecorded: self
                .st
                .unrecorded()
                .into_iter()
                .map(|o| FoundOutput {
                    commit: hex(&o.commit),
                    amount: o.value,
                    height: o.height,
                    by_search: o.old,
                    coinbase: o.coinbase,
                    spent: o.spent_in(),
                })
                .collect(),
            kept: self.st.kept.iter().cloned().collect(),
            auto_receive_off: self.st.auto_receive_chosen && self.st.auto_receive.is_none(),
            automatic_blocks: self.automatic_blocks().map_err(|_| INVALID)?,
            spent_before: self.st.spent_before(MAX_SPENT_COINS).into_iter()
                .map(|o| SpentCoin { commit: hex(&o.commit), key: hex(&o.key_id), amount: o.value, pos: o.pos, returned: o.returned })
                .collect(),
        };
        snapshot.validate()?;
        Ok((snapshot, open, mail))
    }
}

fn outgoing(send: &SendRec, height: u64, exact: Option<bool>) -> Result<Payment, String> {
    let result = send.fin.as_ref().ok_or(INVALID)?;
    let proof = proof_fields(result.proof.as_ref(), send.amount, &result.excess)?;
    Ok(Payment {
        slate_id: hex(&send.slate_id),
        op: Some(hex(&send.op)),
        incoming: false,
        invoice: send.invoice,
        amount: send.amount,
        fee: Some(send.fee),
        at: None,
        contact: send.delivery.as_ref().map(|d| hex(&d.contact)),
        recipient: proof.as_ref().map(|p| p.receiver.clone()),
        excess: hex(&result.excess),
        height,
        height_bound: exact.map_or(send.by_search, |exact| !exact),
        historical: exact.is_some(),
        output_bound: None,
        proof,
    })
}

fn incoming(draft: &DraftRec, height: u64, height_bound: bool) -> Result<Payment, String> {
    let invoice = draft.invoice.is_some();
    let fee_source = if invoice {
        draft.armed.as_deref()
    } else {
        (!draft.s1.is_empty()).then_some(draft.s1.as_slice())
    };
    let fee = if let Some(input) = fee_source {
        let slate = slates::summary(input).map_err(|_| INVALID)?;
        let stage = if invoice {
            SlateStage::I2
        } else {
            SlateStage::S1
        };
        if slate.id != draft.slate_id || slate.stage != stage {
            return Err(INVALID.into());
        }
        (slate.fee > 0).then_some(slate.fee)
    } else {
        None
    };
    let signed = if draft.s2.is_empty() {
        None
    } else {
        slates::transfer_receipt(draft).map_err(|_| INVALID)?
    };
    let proof = proof_fields(signed.as_ref(), draft.value, &draft.excess)?;
    Ok(Payment {
        slate_id: hex(&draft.slate_id),
        op: None,
        incoming: true,
        invoice,
        amount: draft.value,
        fee,
        at: draft.created,
        contact: None,
        recipient: proof.as_ref().map(|p| p.receiver.clone()),
        excess: hex(&draft.excess),
        height,
        height_bound,
        historical: false,
        output_bound: Some(draft.bound),
        proof,
    })
}

// The proof in the transfer reuses the enclosing payment's amount and excess.
// Never silently repair a disagreement with the original journal entry.
fn proof_fields(
    proof: Option<&PaymentProof>,
    amount: u64,
    excess: &[u8],
) -> Result<Option<Proof>, String> {
    let Some(p) = proof else { return Ok(None) };
    if p.amount != amount || p.excess != excess {
        return Err(INVALID.into());
    }
    Ok(Some(Proof {
        sender: hex(&p.sender_address),
        receiver: hex(&p.receiver_address),
        signature: hex(&p.signature),
    }))
}
