//! A dedicated NIP-59 subscription for contact requests. Its only output is
//! a bounded request and its authenticated author, never a payment or contact.

use super::{
    not_expired, seal_rumor, valid_timeout, ContactSession, PublicKey, RelayMessage, RelayPoolNotification,
    SessionError, Timestamp, MAX_DELIVERY_TTL,
};
use crate::nostr::verified_unwrap::unwrap_verified_sender;
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::sync::broadcast::error::TryRecvError;

pub(super) const PREFIX: &str = "gs-invite-v1:";
const READ_BUDGET: usize = 16;

// The bridge validates JSON and the host checks the schema. Even quoted
// payment armor is unnecessary in this narrowly scoped channel.
fn framed(text: &str) -> bool {
    text.len() <= 2_000
        && text.strip_prefix(PREFIX).is_some_and(|body| {
            body.starts_with('{')
                && body.ends_with('}')
                && !body.chars().any(char::is_control)
                && !body.contains("BEGINSLATEPACK.")
        })
}

/// An inbox addressed to our key. Consumes a fresh session so it cannot
/// feed the contact's regular pending, deferred or payment queues.
pub struct InvitationSession {
    inbox: ContactSession,
    // Preserve the exact event ID on a lost OK. A fresh wrap on every retry
    // would store duplicate messages at the same relay.
    pending: Option<([u8; 32], super::PreparedMessage)>,
}

impl InvitationSession {
    /// Use the same route, signer and subscription as an ordinary session.
    pub fn new(session: ContactSession) -> Self {
        Self {
            inbox: session,
            pending: None,
        }
    }

    /// Seal the deadline inside the rumor. A positive result refers solely
    /// to the relay's OK for this exact gift wrap.
    pub async fn send(
        &mut self,
        recipient: PublicKey,
        text: &str,
        timeout: Duration,
    ) -> Result<bool, SessionError> {
        let s = &self.inbox;
        if !framed(text) || recipient == s.keys.public_key() || !valid_timeout(timeout) {
            return Err(SessionError::InvalidInput);
        }
        let id: [u8; 32] = Sha256::new()
            .chain_update(recipient.to_bytes())
            .chain_update(text.as_bytes())
            .finalize()
            .into();
        if self.pending.as_ref().is_none_or(|(previous, _)| *previous != id) {
            let next = seal_rumor(
                &s.keys,
                recipient,
                text.to_owned(),
                vec![],
                Duration::from_secs(MAX_DELIVERY_TTL),
            )
            .await?;
            self.pending = Some((id, next));
        }
        let (_, sealed) = self.pending.as_ref().ok_or(SessionError::EncryptionFailed)?;
        if sealed.expires_at <= Timestamp::now().as_secs() {
            return Err(SessionError::Expired);
        }
        let sent = tokio::time::timeout(timeout, s.client.send_event_to([s.relay.clone()], &sealed.event)).await;
        Ok(matches!(sent, Ok(Ok(output)) if output.success.len() == 1))
    }

    /// Examine only events already available. Limit decryption work even
    /// when the relay has filled the subscription with unrelated messages.
    pub async fn try_read(&mut self) -> Result<Option<([u8; 32], String, u64)>, SessionError> {
        let s = &mut self.inbox;
        for _ in 0..READ_BUDGET {
            let event = if let Some(event) = s.pending.pop_front() {
                event
            } else {
                match s.incoming.try_recv() {
                    Ok(RelayPoolNotification::Message {
                        message: RelayMessage::Event { subscription_id, event },
                        ..
                    }) if subscription_id.as_ref() == &s.subscription => event.into_owned(),
                    Ok(RelayPoolNotification::Message {
                        message: RelayMessage::Closed { subscription_id, .. },
                        ..
                    }) if subscription_id.as_ref() == &s.subscription => {
                        return Err(SessionError::SubscriptionFailed)
                    }
                    Ok(RelayPoolNotification::Shutdown) | Err(TryRecvError::Closed | TryRecvError::Lagged(_)) => {
                        return Err(SessionError::Closed);
                    }
                    Err(TryRecvError::Empty) => break,
                    _ => continue,
                }
            };
            let now = Timestamp::now().as_secs();
            if s.seen.contains(&event.id) || event.tags.len() != 1 || !not_expired(&event, now) {
                continue;
            }
            let Ok(opened) = unwrap_verified_sender(&s.keys, &event).await else {
                continue;
            };
            s.remember(event.id);
            let rumor = opened.rumor;
            let Some(deadline) = rumor.tags.expiration().map(|t| t.as_secs()) else {
                continue;
            };
            let created = rumor.created_at.as_secs();
            if opened.sender != s.keys.public_key()
                && rumor.tags.len() == 2
                && rumor.tags.public_keys().next() == Some(&s.keys.public_key())
                && deadline > now
                && deadline > created
                && deadline <= created.saturating_add(MAX_DELIVERY_TTL)
                && created <= now.saturating_add(300)
                && framed(&rumor.content)
            {
                return Ok(Some((opened.sender.to_bytes(), rumor.content, deadline)));
            }
        }
        Ok(None)
    }
}
