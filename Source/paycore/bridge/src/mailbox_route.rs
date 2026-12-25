use crate::ports::{Envelope, GlauxControl, Incoming, Mailbox, Published};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    Glaux,
    Nostr,
}

impl Route {
    pub(super) fn of(envelope: &Envelope) -> Self {
        if envelope.bytes.starts_with(fly_paycore_mailbox::GLAUX_ENVELOPE_MAGIC) {
            Self::Glaux
        } else {
            Self::Nostr
        }
    }
}

pub(super) struct Mailboxes {
    pub people: super::PersonRoutes,
    pub nostr: Option<Box<dyn Mailbox>>,
    pub glaux: Option<Box<dyn GlauxControl>>,
    pub glaux_keys: BTreeSet<[u8; 32]>,
    // Fast path for handling the item just returned by next_incoming. All older
    // requests resolve through the transports' own inbox or retained reply.
    current: Option<([u8; 32], bool)>,
    glaux_first: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct Local {
        records: BTreeSet<[u8; 32]>,
        inbox: VecDeque<[u8; 32]>,
        unreadable: bool,
    }
    impl Local {
        fn new(ids: &[[u8; 32]]) -> Self {
            Self {
                records: ids.iter().copied().collect(),
                inbox: ids.iter().copied().collect(),
                unreadable: false,
            }
        }
    }
    impl Mailbox for Local {
        fn seal(&mut self, _: &[u8; 32], _: &str) -> Result<Envelope, String> {
            Err("unused".into())
        }
        fn publish(&mut self, _: &Envelope) -> Published {
            Published::Busy
        }
        fn next_incoming(&mut self) -> Option<Incoming> {
            self.inbox.pop_front().map(|id| Incoming {
                id,
                from: [1; 32],
                text: "message".into(),
            })
        }
        fn owns_incoming(&mut self, id: &[u8; 32]) -> Result<bool, String> {
            if self.unreadable {
                return Err("unreadable".into());
            }
            Ok(self.records.contains(id))
        }
        fn resend_reply(&mut self, id: &[u8; 32]) -> Option<Published> {
            self.records.contains(id).then_some(Published::Accepted)
        }
        fn reply(&mut self, _: &[u8; 32], _: &str) -> Published {
            Published::Unknown
        }
        fn done(&mut self, id: &[u8; 32]) {
            self.records.remove(id);
        }
    }
    impl GlauxControl for Local {
        fn active(&self) -> bool {
            true
        }
        fn status(&self) -> serde_json::Value {
            serde_json::Value::Null
        }
        fn configure(&mut self, _: bool, _: &str, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn inspect_invite(&self, _: &str) -> Result<([u8; 32], Option<[u8; 32]>, String), String> {
            Err("unused".into())
        }
        fn update_contacts(&mut self, _: &[([u8; 32], String)]) {}
    }
    #[test]
    fn contact_v2_receipt_must_come_from_the_bound_transport() {
        let (key, id) = ([1; 32], [2; 32]);
        let mut routes = Mailboxes::new(None);
        assert!(routes.permits_incoming(&id, &key));
        assert!(routes.people.bind(key, crate::ContactChannel { current: true,
            id: [5; 32], owner: [6; 32], network: 1, encryption: [7; 32],
            destination: None, i2p_only: false, glaux: true, active: true, checked: true, moved: false, address: None,
        }));
        routes.glaux_keys.insert(key);
        assert!(!routes.permits_incoming(&id, &key));
        routes.current = Some((id, false));
        assert!(!routes.permits_incoming(&id, &key));
        routes.current = Some((id, true));
        assert!(!routes.permits_incoming(&[8; 32], &key));
        assert!(routes.permits_incoming(&id, &key));
        routes.glaux_keys.remove(&key);
        assert!(!routes.permits_incoming(&id, &key));
    }

    #[test]
    fn damaged_glaux_inbox_cannot_block_a_known_relay_reply_or_authorize_an_unknown_one() {
        let id = [1; 32];
        let mut routes = Mailboxes::new(Some(Box::new(Local::new(&[id]))));
        let mut glaux = Local::new(&[]);
        glaux.unreadable = true;
        routes.glaux = Some(Box::new(glaux));
        assert_eq!(routes.resend_reply(&id), Some(Published::Accepted));
        assert!(routes.finish_incoming(&id).is_ok());
        assert_eq!(routes.resend_reply(&id), Some(Published::Busy));
        assert!(matches!(routes.for_reply(&id), Err(error) if error == "unreadable"));
    }

    #[test]
    fn unresolved_requests_do_not_limit_new_mail_and_restart_resolves_the_original_transport() {
        let ids: Vec<_> = (0u8..160).map(|n| [n; 32]).collect();
        let mut routes = Mailboxes::new(Some(Box::new(Local::new(&[]))));
        routes.glaux = Some(Box::new(Local::new(&ids)));
        for expected in &ids {
            assert_eq!(routes.next_incoming().map(|m| m.id), Some(*expected));
        }
        let mut restored = Mailboxes::new(Some(Box::new(Local::new(&[]))));
        restored.glaux = Some(Box::new(Local::new(&ids)));
        let first_id = [0; 32];
        assert_eq!(restored.resend_reply(&first_id), Some(Published::Accepted));
        assert!(restored.finish_incoming(&first_id).is_ok());
        assert!(restored.for_reply(&first_id).is_err());
        assert!(restored.finish_incoming(&[255; 32]).is_err());
    }
}

impl Mailboxes {
    pub fn new(nostr: Option<Box<dyn Mailbox>>) -> Self {
        Self {
            people: super::PersonRoutes::default(),
            nostr,
            glaux: None,
            glaux_keys: BTreeSet::new(),
            current: None,
            glaux_first: false,
        }
    }

    pub fn running(&self) -> bool {
        self.nostr.is_some() || self.glaux.as_ref().is_some_and(|m| m.active())
    }

    pub(super) fn permits_incoming(&self, id: &[u8; 32], from: &[u8; 32]) -> bool {
        self.people.get(from).is_none_or(|channel| {
            channel.active && channel.glaux == self.glaux_keys.contains(from)
                && self.current == Some((*id, channel.glaux))
        })
    }

    pub(super) fn nostr_waiting(&mut self, to: &[u8; 32]) -> bool {
        !self.glaux_keys.contains(to) && self.nostr.as_mut().is_some_and(|m| !m.ready_for_send())
    }

    pub(super) fn set_nostr_contacts(&mut self, contacts: &[[u8; 32]]) -> Result<(), String> {
        if self.current.is_some_and(|(_, glaux)| !glaux) {
            self.current = None;
        }
        self.nostr.as_mut().map_or(Ok(()), |mailbox| mailbox.set_contacts(contacts))
    }

    pub(super) fn drop_nostr(&mut self) {
        self.nostr = None;
        if self.current.is_some_and(|(_, glaux)| !glaux) {
            self.current = None;
        }
    }
    pub fn is_current_glaux(&self, id: &[u8; 32]) -> bool {
        self.current == Some((*id, true))
    }

    fn for_envelope(&mut self, envelope: &Envelope) -> Option<&mut dyn Mailbox> {
        if Route::of(envelope) == Route::Glaux {
            return self.glaux.as_deref_mut().map(|m| m as &mut dyn Mailbox);
        }
        self.nostr.as_deref_mut().map(|m| m as &mut dyn Mailbox)
    }

    pub fn for_reply(&mut self, id: &[u8; 32]) -> Result<&mut dyn Mailbox, String> {
        let glaux = match self.current.filter(|(current, _)| current == id) {
            Some((_, route)) => route,
            None => {
                // An unrelated local read error must not hide a request the
                // other mailbox positively identifies. Never guess an owner.
                let owner = self
                    .glaux
                    .as_mut()
                    .map(|m| m.owns_incoming(id))
                    .transpose();
                if matches!(owner, Ok(Some(true))) {
                    true
                } else if self
                    .nostr
                    .as_mut()
                    .map(|m| m.owns_incoming(id))
                    .transpose()?
                    .unwrap_or(false)
                {
                    false
                } else {
                    return Err(owner.err().unwrap_or_else(|| {
                        "Unknown incoming message or its transport is unavailable".into()
                    }));
                }
            }
        };
        if glaux {
            return self
                .glaux
                .as_deref_mut()
                .map(|m| m as &mut dyn Mailbox)
                .ok_or_else(|| "GlauxMail is unavailable".into());
        }
        self.nostr
            .as_deref_mut()
            .map(|m| m as &mut dyn Mailbox)
            .ok_or_else(|| "Relay mailbox is unavailable".into())
    }

    fn next_glaux(&mut self) -> Option<Incoming> {
        let next = self.glaux.as_mut()?.next_incoming()?;
        self.current = Some((next.id, true));
        Some(next)
    }

    fn next_nostr(&mut self) -> Option<Incoming> {
        let next = self.nostr.as_mut()?.next_incoming()?;
        self.current = Some((next.id, false));
        Some(next)
    }
}

impl Mailbox for Mailboxes {
    fn seal(&mut self, to: &[u8; 32], text: &str) -> Result<Envelope, String> {
        if !self.people.permits(to, self.glaux_keys.contains(to)) {
            return Err("contact channel needs a new approval".into());
        }
        let route: Option<&mut dyn Mailbox> = if self.glaux_keys.contains(to) {
            self.glaux.as_deref_mut().map(|m| m as &mut dyn Mailbox)
        } else {
            self.nostr.as_deref_mut().map(|m| m as &mut dyn Mailbox)
        };
        route
            .ok_or_else(|| "the contact's transport is unavailable".to_string())?
            .seal(to, text)
    }

    fn publish(&mut self, envelope: &Envelope) -> Published {
        self.for_envelope(envelope)
            .map_or(Published::Busy, |m| m.publish(envelope))
    }

    fn publish_chat(&mut self, envelope: &Envelope) -> Published {
        self.for_envelope(envelope)
            .map_or(Published::Busy, |m| m.publish_chat(envelope))
    }

    fn next_incoming(&mut self) -> Option<Incoming> {
        self.glaux_first = !self.glaux_first;
        if self.glaux_first {
            self.next_glaux().or_else(|| self.next_nostr())
        } else {
            self.next_nostr().or_else(|| self.next_glaux())
        }
    }

    fn resend_reply(&mut self, id: &[u8; 32]) -> Option<Published> {
        match self.for_reply(id) {
            Ok(m) => m.resend_reply(id),
            Err(_) => Some(Published::Busy),
        }
    }

    fn reply(&mut self, id: &[u8; 32], text: &str) -> Published {
        self.for_reply(id)
            .map_or(Published::Busy, |m| m.reply(id, text))
    }

    fn done(&mut self, id: &[u8; 32]) {
        let _ = self.finish_incoming(id);
    }
    fn finish_incoming(&mut self, id: &[u8; 32]) -> Result<(), String> {
        self.for_reply(id)?.finish_incoming(id)?;
        if self.current.is_some_and(|(key, _)| key == *id) {
            self.current = None;
        }
        Ok(())
    }
    fn decline_incoming(&mut self, id: &[u8; 32]) -> Result<(), String> {
        self.for_reply(id)?.decline_incoming(id)?;
        if self.current.is_some_and(|(key, _)| key == *id) {
            self.current = None;
        }
        Ok(())
    }
}
