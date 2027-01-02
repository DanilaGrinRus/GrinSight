//! Building a bridge and setting it up: the chain feed, timings, the mailbox, Nostr and GlauxMail, contacts, defaults.
//! Methods of `Bridge`, moved out of lib.rs unchanged (0.5.3).

use super::*;
use fly_paycore_mailbox::{invitation_frame, Invitation, InvitationBatch, INVITATION_PREFIX, MAX_INVITATIONS};

fn valid_invitation(text: &str) -> bool {
    invitation_frame(text) && text.strip_prefix(INVITATION_PREFIX)
        .is_some_and(|body| serde_json::from_str::<Value>(body).is_ok_and(|v| v.is_object()))
}

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    /// Wrap a core the host has opened.
    pub fn new(core: Core<D, G, K>, mut ports: Ports) -> Self {
        let mailboxes = mailbox_route::Mailboxes::new(ports.mailbox.take());
        // What the wallet had read an hour before it was closed: a payment that
        // was received by then does not become uncertain by opening the wallet.
        let vouched = core.tip_height().map(|tip| tip.saturating_sub(VOUCHED_AT_START));
        Bridge {
            core,
            money_keys: None,
            missed_blocks: false,
            offer_expected: false,
            tor_answered: None,
            read_requests: VecDeque::new(),
            held_back: BTreeSet::new(),
            ports,
            mailboxes,
            auto_sign: false,
            auto_finalize: BTreeMap::new(),
            blocked_chat: BTreeSet::new(),
            proofs: Default::default(),
            refuted: Default::default(),
            manual_finalize: BTreeSet::new(),
            approvals: VecDeque::new(),
            resending: VecDeque::new(),
            auto_reply_budget: AutoReplyBudget::default(),
            strikes: BTreeMap::new(),
            pump_cursor: 0,
            publish_retry: (PUBLISH_RETRY_FIRST, PUBLISH_RETRY_MAX),
            publish_wait: BTreeMap::new(),
            reserves: BTreeMap::new(),
            given: VecDeque::new(),
            letter_reserves: BTreeMap::new(),
            answer_reserves: BTreeMap::new(),
            glaux_dials: BTreeMap::new(),
            message_wait: BTreeMap::new(),
            reply_wait: BTreeMap::new(),
            last_message_attempt: None,
            phrases: contact_phrase::Phrases::default(),
            slatepack: false,
            auto_receive_default: false,
            auto_receive_failure: None,
            auto_receive_failure_notice: false,
            feed: None,
            awaiting_chain_anchor: false,
            chain_sync_tail: None,
            factory: None,
            asked: Asked::default(),
            old_cache_released: false,
            kernel_history: historical_kernel::History::default(),
            vouched,
            old_read_at: None,
            old_coming_for: OLD_COMING_FOR,
            at_tip: false,
            k_conf_owner: None,
            posted: BTreeMap::new(),
            posted_invoices: BTreeMap::new(),
            broadcast_every: BROADCAST_EVERY,
            fold_after: FOLD_AFTER,
            onion: onion::Side::default(),
        }
    }

    /// The clocks this bridge was given, for the worker that waits for it.
    pub(crate) fn local_clock(&self) -> ports::LocalClock {
        self.ports.local.clone()
    }

    /// Give the bridge the chain layer to take verified blocks from. Without
    /// one, chain facts reach the core only through [`Bridge::core_mut`].
    pub fn set_chain_feed(&mut self, feed: Box<dyn ChainFeed>) {
        self.kernel_history.clear();
        self.feed = Some(feed);
        self.awaiting_chain_anchor = false;
        self.chain_sync_tail = None;
    }

    /// Change for how long after a piece of old outputs the next one is
    /// taken to be on its way ([`OLD_COMING_FOR`]). Tests use zero.
    pub fn set_old_coming_for(&mut self, coming_for: Duration) {
        self.old_coming_for = coming_for;
    }

    /// Change how often a finished transaction is handed to the chain
    /// layer again ([`BROADCAST_EVERY`]). Tests use zero.
    pub fn set_broadcast_every(&mut self, every: Duration) {
        self.broadcast_every = every;
    }

    /// Change after how many frames the journal is folded ([`FOLD_AFTER`]).
    /// Tests use a few.
    pub fn set_fold_after(&mut self, frames: u64) {
        self.fold_after = frames.max(1);
    }

    /// Change the pauses between publications of one envelope (the first
    /// and the longest). Tests use zero.
    pub fn set_publish_retry(&mut self, first: Duration, longest: Duration) {
        self.publish_retry = (first, longest.max(first));
    }

    /// Let the bridge start the transport itself: now, and again whenever
    /// its identity or network changes. While the wallet has no identity
    /// there is no transport. A transport given in [`Ports::mailbox`] is replaced.
    pub fn set_mailbox_factory(&mut self, factory: ports::MailboxFactory) {
        self.stop_nostr();
        self.install_nostr(Some(factory));
    }

    /// Retire both relay clients before checking consent for their replacements.
    pub fn replace_nostr(
        &mut self,
        factory: Option<ports::MailboxFactory>,
        signal: Option<ports::MailboxFactory>,
        still_allowed: impl FnOnce() -> bool,
    ) -> bool {
        if let Some(glaux) = self.mailboxes.glaux.as_mut() {
            glaux.replace_signal_factory(None);
        }
        self.stop_nostr();
        let allowed = still_allowed();
        if allowed {
            if let (Some(glaux), Some(signal)) = (self.mailboxes.glaux.as_mut(), signal) {
                glaux.replace_signal_factory(Some(signal));
            }
        }
        self.install_nostr(factory.filter(|_| allowed));
        allowed
    }

    pub(crate) fn install_nostr(&mut self, factory: Option<ports::MailboxFactory>) {
        self.factory = factory;
        self.start_nostr();
        if self.mailboxes.nostr.is_none() {
            self.phrases.clear_transport();
        }
    }

    /// Host-only conversation requests, via the existing Nostr chat route.
    /// An unknown key must never select GlauxMail, update contacts or enter
    /// the ordinary message/payment journal. No corresponding RPC exists.
    pub fn invitation_step(
        &mut self,
        listen: bool,
        outgoing: Option<Invitation>,
    ) -> Result<InvitationBatch, String> {
        if outgoing.as_ref().is_some_and(|(_, text)| !valid_invitation(text)) {
            return Err("invalid conversation request".into());
        }
        let sending = outgoing.is_some();
        let mailbox = self.mailboxes.nostr.as_mut().ok_or("Nostr is unavailable")?;
        let (accepted, mut incoming) = mailbox.invitation_step(listen, outgoing)?;
        if (accepted && !sending) || (!listen && !incoming.is_empty()) || incoming.len() > MAX_INVITATIONS {
            return Err("invalid invitation reply".into());
        }
        // A malformed sender cannot suppress other senders' valid requests.
        incoming.retain(|(_, text)| valid_invitation(text));
        Ok((accepted, incoming))
    }

    /// Give the session an independent GlauxMail transport.
    pub fn set_glaux_mailbox(&mut self, mailbox: Box<dyn ports::GlauxControl>) {
        self.mailboxes.glaux = Some(mailbox);
        self.update_glaux_contacts();
    }

    /// Issue a one-day GlauxMail invitation after the board caller has obtained direct-address consent.
    pub fn issue_board_glaux_invite(&mut self, listing: [u8; 32]) -> Result<String, String> {
        self.mailboxes.glaux.as_mut().ok_or("GlauxMail invitation issuance is unavailable")?
            .issue_board_invite(listing)
    }

    pub(crate) fn update_glaux_contacts(&mut self) {
        let mut known = self.core.contacts();
        // Of two with one encryption key only the first is reached: whoever the
        // owner compared goes before the rest, also after a restart. The mark
        // stands at the Nostr contact this one is linked with.
        let compared: std::collections::BTreeSet<_> = known.iter().filter(|c| c.checked).map(|c| c.key).collect();
        known.sort_by_key(|c| !self.core.contact_linked_key(&c.key).is_some_and(|other| compared.contains(&other)));
        let mut contacts: Vec<_> = known.into_iter()
            .filter_map(|c| c.glaux_invite.map(|invite| (c.key, invite))).collect();
        self.mailboxes.glaux_keys = contacts.iter().map(|(key, _)| *key).collect();
        contacts.retain(|(key, _)| self.mailboxes.people.permits(key, true));
        // A switched-off channel keeps the mail of a contact. A key that is no
        // contact any more has no channel to wait for: its mail is finished.
        let mut routes = self.mailboxes.people.clone();
        routes.keep(|key| self.core.has_contact(key));
        if let Some(mailbox) = self.mailboxes.glaux.as_mut() {
            mailbox.set_person_routes(&routes);
            mailbox.update_contacts(&contacts);
        }
    }

    pub(crate) fn update_nostr_contacts(&mut self, previous: Vec<[u8; 32]>) {
        let contacts = self.contact_keys();
        if contacts == previous {
            return;
        }
        let _ = self.mailboxes.set_nostr_contacts(&contacts);
    }

    /// Stop the transport and start it again from what the journal says.
    pub(crate) fn restart_transport(&mut self) {
        self.update_glaux_contacts();
        if self.factory.is_none() {
            return;
        }
        self.stop_nostr();
        self.start_nostr();
    }

    pub(crate) fn stop_nostr(&mut self) {
        // the old one goes first: two transports must not answer for one identity
        self.mailboxes.drop_nostr();
        self.reset_retries(mailbox_route::Route::Nostr);
    }

    fn suspend_chain(&mut self) {
        self.at_tip = false;
        self.awaiting_chain_anchor = false;
        self.chain_sync_tail = None;
        if let Some(feed) = self.feed.as_mut() {
            feed.suspend_network();
        }
    }

    /// Close the network ports whose route changes, let the host install
    /// the new route, and start them again on it. A port named in `kept`
    /// was started with settings the change does not touch: it is left
    /// alone, and so is whatever waits in it (0.5.4A). A change that could
    /// not be saved selects no route: then nothing is kept.
    pub fn reconfigure_network(
        &mut self,
        kept: ports::Kept,
        install: impl FnOnce() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        if !kept.chain {
            self.suspend_chain();
        }
        if !kept.nostr {
            self.stop_nostr();
        }
        if !kept.onion {
            self.suspend_onion_network();
        }
        // Read the live listener's own permission here on the wallet thread,
        // before installing a new Tor route. The UI may have changed it.
        let keep_mail = kept.glaux || (kept.glaux_if_permitted
            && self.mailboxes.glaux.as_ref().is_some_and(|mail| mail.allowed_beside_tor()));
        if let Some(glaux) = self.mailboxes.glaux.as_mut() {
            if !keep_mail {
                glaux.suspend_network();
            } else if !kept.nostr {
                // the signalling runs on the Nostr route
                glaux.pause_signalling();
            }
        }
        let result = install();
        if result.is_err() {
            if keep_mail {
                if let Some(glaux) = self.mailboxes.glaux.as_mut() {
                    glaux.suspend_network();
                }
            }
            if kept.chain {
                self.suspend_chain();
            }
            if kept.nostr {
                self.stop_nostr();
            }
            if kept.onion {
                self.suspend_onion_network();
            }
        } else if !kept.onion {
            self.resume_onion_network();
        }
        if !keep_mail || result.is_err() {
            self.reset_retries(mailbox_route::Route::Glaux);
        }
        if !kept.nostr || result.is_err() {
            self.start_nostr();
        }
        self.update_glaux_contacts();
        result
    }

    pub(crate) fn start_nostr(&mut self) {
        let contacts = self.contact_keys();
        let Some(factory) = self.factory.as_mut() else {
            return;
        };
        let (Some(identity_secret), Some(store_key), Some(identity)) = (
            self.core.identity_secret(),
            self.core.transport_store_key(),
            self.core.identity(),
        ) else {
            return;
        };
        let spec = ports::TransportSpec {
            identity_secret,
            identity_public: identity.public,
            store_key,
            contacts,
        };
        if let Ok(mailbox) = factory(&spec) {
            self.mailboxes.nostr = Some(mailbox);
        }
    }

    pub(crate) fn contact_keys(&self) -> Vec<[u8; 32]> {
        let mut keys: Vec<_> = self.core.contacts().into_iter()
            .filter(|c| c.glaux_invite.is_none() && self.mailboxes.people.permits(&c.key,false)).map(|c| c.key).collect();
        keys.sort_unstable();
        keys
    }

    pub(crate) fn identity_json(&self) -> Result<Value, Fail> {
        Ok(match self.core.identity() {
            None => json!({ "public": null }),
            Some(i) => json!({
                "public": hex(&i.public),
                "npub": fly_paycore_wallet::npub_encode(&i.public)?,
                "imported": i.imported,
                "previous": i
                    .previous
                    .iter()
                    .map(fly_paycore_wallet::npub_encode)
                    .collect::<Result<Vec<_>, _>>()?,
            }),
        })
    }

    /// Exchange slates as Slatepack text, the format other Grin wallets
    /// read and write, instead of using the `SlateCodec` port. Text coming
    /// in may be plain or encrypted for this wallet's address; text going
    /// out is plain, so it relies on the channel for privacy: the message
    /// transport encrypts it, a user pasting it by hand should know.
    pub fn set_slatepack(&mut self, on: bool) {
        self.slatepack = on;
    }

    /// Unattended receive is on by default: switched on as soon as the
    /// chain can authenticate range proofs, unless the owner chose.
    pub fn set_auto_receive_default(&mut self, on: bool) {
        self.auto_receive_default = on;
    }

    pub(crate) fn decode_text(&mut self, text: &str) -> Result<Vec<u8>, String> {
        if self.slatepack {
            self.core
                .slatepack_decode(text)
                .map_err(|_| "not Slatepack text this wallet can read".to_string())
        } else {
            self.ports.codec.decode(text)
        }
    }

    pub(crate) fn delivery_addresses(&self, contact: &[u8; 32]) -> Result<Option<([u8; 32], [u8; 32])>, CoreError> {
        if !self.slatepack {
            return Ok(None);
        }
        self.core.contacts().into_iter().find(|c| &c.key == contact)
            .and_then(|c| c.address)
            .map(|recipient| self.core.receive_address().map(|sender| (sender, recipient)))
            .transpose()
    }

    /// Let replies that arrive through the mailbox be signed without asking
    /// the user. Off by default. It is a host decision and deliberately not
    /// a JSON method. Even when on, signing happens only while the chain
    /// layer reports a selected tip and the wallet state stands on it.
    pub fn set_auto_sign(&mut self, on: bool) {
        self.auto_sign = on;
    }

    /// The proofs in force. The host keeps them and leaves out those on hold.
    pub fn set_proofs(&mut self, proofs: crate::Proofs) {
        self.proofs = proofs;
    }

    /// While `words_due` says so the wallet takes no money and gives no address.
    pub fn close_receiving_while(&mut self, words_due: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.core.close_receiving_while(words_due);
    }

    /// The persons whose words differed. The host keeps them until the owner
    /// compares the words again and they match.
    pub fn set_refuted(&mut self, refuted: crate::Refuted) {
        self.refuted = refuted;
    }

    /// The host owns this list in encrypted profile storage. The receiver
    /// checks it only after classifying a plain chat envelope.
    pub fn set_blocked_chat(&mut self, keys: &BTreeSet<[u8; 32]>) {
        if self.blocked_chat != *keys {
            self.blocked_chat.clone_from(keys);
        }
    }

    /// The core, for reads by the host.
    pub fn core(&self) -> &Core<D, G, K> {
        &self.core
    }

    /// The core, for the chain layer (`chain_advance`, `chain_rollback`,
    /// `chain_reanchor`, `checkpoint`).
    pub fn core_mut(&mut self) -> &mut Core<D, G, K> {
        &mut self.core
    }

    /// Give the core back (closing the wallet).
    pub fn into_core(self) -> Core<D, G, K> {
        self.core
    }
}
