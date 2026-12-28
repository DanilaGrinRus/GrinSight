//! An inbox with a single contact, for tests of what one conversation does.

use super::*;
#[cfg(test)]
use nostr_sdk::client::Client;

const DELIVERY_TTL_SECS: u64 = 15 * 60;

/// [`RelayInbox`] seen from one contact.
pub struct ContactSession {
    inbox: RelayInbox,
    contact: PublicKey,
}

impl ContactSession {
    fn over(inbox: RelayInbox, contact: PublicKey) -> Self {
        Self { inbox, contact }
    }

    /// See [`RelayInbox::connect_direct_chat`].
    pub async fn connect_direct_chat(keys: Keys, contact: PublicKey, endpoint: &str, timeout: Duration, note: &Note)
        -> Result<Self, SessionError> {
        RelayInbox::connect_direct_chat(keys, Audience::Contacts(vec![contact]), endpoint, timeout, note).await
            .map(|inbox| Self::over(inbox, contact))
    }

    /// See [`RelayInbox::connect_proxy_chat`].
    pub async fn connect_proxy_chat(keys: Keys, contact: PublicKey, endpoint: &str, timeout: Duration, note: &Note,
        proxy: std::net::SocketAddr) -> Result<Self, SessionError> {
        RelayInbox::connect_proxy_chat(keys, Audience::Contacts(vec![contact]), endpoint, timeout, note, proxy).await
            .map(|inbox| Self::over(inbox, contact))
    }

    /// See [`RelayInbox::connect_loopback`].
    #[cfg(feature = "loopback-testing")]
    pub async fn connect_loopback(keys: Keys, contact: PublicKey, relay: &str, timeout: Duration)
        -> Result<Self, SessionError> {
        RelayInbox::connect_loopback(keys, Audience::Contacts(vec![contact]), relay, timeout).await
            .map(|inbox| Self::over(inbox, contact))
    }

    /// See [`RelayInbox::connect_loopback_noted`].
    #[cfg(feature = "loopback-testing")]
    pub async fn connect_loopback_noted(keys: Keys, contact: PublicKey, relay: &str, timeout: Duration, note: &Note)
        -> Result<Self, SessionError> {
        RelayInbox::connect_loopback_noted(keys, Audience::Contacts(vec![contact]), relay, timeout, note).await
            .map(|inbox| Self::over(inbox, contact))
    }

    #[cfg(test)]
    pub(super) async fn connect_client(client: Client, keys: Keys, contact: PublicKey, relay: Url, timeout: Duration)
        -> Result<Self, SessionError> {
        Self::connect_client_noted(client, keys, contact, relay, timeout, None).await
    }

    #[cfg(test)]
    pub(super) async fn connect_client_noted(client: Client, keys: Keys, contact: PublicKey, relay: Url, timeout: Duration,
        note: Option<&Note>) -> Result<Self, SessionError> {
        RelayInbox::open(client, keys, Audience::Contacts(vec![contact]), relay, timeout, note).await
            .map(|inbox| Self::over(inbox, contact))
    }

    /// Create an encrypted v2 envelope; no network request is made here.
    pub async fn prepare(&self, text: &str) -> Result<PreparedMessage, SessionError> {
        seal_chat(&self.inbox.keys, self.contact, text, Duration::from_secs(DELIVERY_TTL_SECS)).await
    }

    /// Format a Goblin-compatible rumor around one supplied armor block.
    #[cfg(test)]
    pub(super) async fn prepare_payment_rumor(&self, armor: &str, note: Option<&str>) -> Result<PreparedMessage, SessionError> {
        seal_payment(&self.inbox.keys, self.contact, armor, note, Duration::from_secs(DELIVERY_TTL_SECS)).await
    }

    /// The text of the next message, acknowledged at once.
    pub async fn receive(&mut self, timeout: Duration) -> Result<String, SessionError> {
        Ok(self.receive_message(timeout).await?.rumor.content)
    }

    /// The next message, acknowledged at once.
    pub async fn receive_message(&mut self, timeout: Duration) -> Result<ReceivedMessage, SessionError> {
        let message = self.receive_pending(timeout).await?;
        self.acknowledge_received(message.envelope_id)?;
        Ok(message)
    }

    /// See [`RelayInbox::receive_pending`].
    pub async fn receive_pending(&mut self, timeout: Duration) -> Result<ReceivedMessage, SessionError> {
        self.inbox.receive_pending(&self.contact, timeout).await
    }

    /// See [`RelayInbox::defer_received`].
    pub fn defer_received(&mut self, id: EventId) -> Result<(), SessionError> {
        self.inbox.defer_received(&self.contact, id)
    }

    /// See [`RelayInbox::acknowledge_received`].
    pub fn acknowledge_received(&mut self, id: EventId) -> Result<(), SessionError> {
        self.inbox.acknowledge_received(&self.contact, id)
    }

    /// See [`RelayInbox::publish_envelope`].
    pub async fn publish_envelope(&self, envelope_json: &str, deadline: u64, timeout: Duration) -> Result<Publication, SessionError> {
        self.inbox.publish_envelope(self.contact, envelope_json, deadline, timeout, None).await
    }

    /// The inbox underneath.
    pub fn inbox(&self) -> &RelayInbox {
        &self.inbox
    }

    /// See [`RelayInbox::close`].
    pub async fn close(self) {
        self.inbox.close().await;
    }
}
