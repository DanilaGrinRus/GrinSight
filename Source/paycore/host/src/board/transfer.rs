//! Version 1 transfer records are a whitelist, independent of the encrypted
//! module format. Lists preserve order and let the reader reject duplicate IDs.
use super::*;
use fly_paycore_board_pipe::{valid_photo_host, valid_photos, Category, Photo};
use zeroize::{Zeroize, Zeroizing};

const INVALID: &str = "board:state";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BoardSnapshot {
    enabled: bool,
    own: Vec<Publication>,
    favorites: Vec<Conversation>,
    bookmarks: Vec<View>,
    hidden: Vec<Hidden>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    photo_host: Option<String>,
    auto_photos: bool,
    retired_replies: Vec<Retired>,
    links: Vec<ContactLink>,
    backup: CopyMetadata,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CopyMetadata {
    enabled: bool,
    seq: u64,
    created: u64,
    written: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hidden {
    author: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    title: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Retired {
    id: String,
    created_at: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContactLink {
    contact: String,
    listing: String,
    offered: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Description {
    photos: Vec<Photo>,
    title: String,
    text: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    category: Option<Category>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    price: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    location: Option<String>,
    tags: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct View {
    id: String,
    event_id: String,
    author: String,
    identifier: String,
    description: Description,
    created_at: u64,
    expires_at: u64,
    sold: bool,
    others: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct PrivateKey(String);

impl Drop for PrivateKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Publication {
    draft: Description,
    view: View,
    key: PrivateKey,
    locale: String,
    published_at: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    publication_token: Option<String>,
    archived: bool,
    notifications: bool,
    threads: Vec<Thread>,
    waiting: Vec<IncomingRequest>,
    overflow: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    blocked: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Thread {
    peer: String,
    messages: Vec<Reply>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IncomingRequest {
    peer: String,
    message: Reply,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Conversation {
    view: View,
    key: PrivateKey,
    messages: Vec<Reply>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    id: String,
    kind: MessageKind,
    text: String,
    incoming: bool,
    created_at: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    delivery: Option<Delivery>,
    reviewed: bool,
    unseen: bool,
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.text.zeroize();
    }
}

fn digest_id(id: &str) -> bool {
    crate::profile::is_lower_hex(id, 64)
}

fn blocked(id: &str) -> String {
    if digest_id(id) {
        format!("board:{id}")
    } else {
        INVALID.into()
    }
}

impl View {
    fn from_listing(id: &str, src: &Listing) -> Result<Self, String> {
        if id != src.id {
            return Err(INVALID.into());
        }
        Ok(Self {
            id: src.id.clone(),
            event_id: src.event_id.clone(),
            author: src.author.clone(),
            identifier: src.identifier.clone(),
            created_at: src.created_at,
            expires_at: src.expires_at,
            sold: src.sold,
            others: src.others,
            description: Description {
                title: src.title.clone(),
                text: src.text.clone(),
                category: src.category,
                price: src.price.clone(),
                location: src.location.clone(),
                photos: src.photos.clone(),
                tags: src.tags.clone(),
            },
        })
    }
}

impl TryFrom<&Chat> for Reply {
    type Error = String;
    fn try_from(src: &Chat) -> Result<Self, String> {
        if src.retry_envelope.is_some() || src.delivery == Some(Delivery::Unknown) {
            return Err(blocked(&src.id));
        }
        Ok(Self {
            id: src.id.clone(),
            kind: src.kind,
            text: src.text.clone(),
            incoming: src.incoming,
            created_at: src.created_at,
            delivery: src.delivery,
            reviewed: src.reviewed,
            unseen: src.unseen,
        })
    }
}

fn conversation(rows: &[Chat]) -> Result<Vec<Reply>, String> {
    // A reply no relay ever confirmed can no longer be sent again: past its
    // window it would only hold the file back for ever.
    let cutoff = super::now().saturating_sub(fly_paycore_board_pipe::REPLY_WINDOW);
    rows.iter().filter(|row| row.delivery != Some(Delivery::Unknown) || row.created_at >= cutoff)
        .map(Reply::try_from).collect()
}

fn pending(job: &Job) -> bool {
    matches!(
        job,
        Job::Edit { .. }
            | Job::PrepareReply { .. }
            | Job::DeliverReply { .. }
            | Job::BackupWrite { .. }
    )
}

impl Service {
    pub(crate) fn transfer_snapshot(&self) -> Result<BoardSnapshot, String> {
        if self.damaged {
            return Err(INVALID.into());
        }
        if self.in_flight.as_ref().is_some_and(pending)
            || self.queued.as_ref().is_some_and(|(job, _)| pending(job))
            || self
                .backup_queued
                .as_ref()
                .is_some_and(|(job, _)| pending(job))
        {
            return Err("board:active".into());
        }
        self.file
            .as_ref()
            .ok_or(INVALID)?
            .check_current(&self.saved)
            .map_err(|_| INVALID)?;
        let titles = self
            .hidden_titles
            .as_ref()
            .ok_or(INVALID)?
            .load()
            .map_err(|_| INVALID)?;
        BoardSnapshot::from_saved(&self.saved, titles)
    }
}

impl BoardSnapshot {
    fn from_saved(src: &Saved, mut titles: BTreeMap<String, String>) -> Result<Self, String> {
        if src.backup.forget {
            return Err("board:backup".into());
        }
        let mut own = Vec::new();
        for (id, item) in &src.own {
            if item.publication_pending
                || item.pending_change.is_some()
                || item.view.event_id.is_empty()
            {
                return Err(blocked(id));
            }
            let draft = &item.draft;
            let mut threads = Vec::new();
            let mut waiting = Vec::new();
            for (peer, rows) in &item.threads {
                threads.push(Thread {
                    peer: peer.clone(),
                    messages: conversation(rows)?,
                });
            }
            // Next to more conversations than are let in now a few may wait. The
            // file holds as many together as every version takes: the newest.
            let room = MAX_ADMITTED.saturating_sub(item.threads.len());
            for (peer, msg) in item.waiting.iter().skip(item.waiting.len().saturating_sub(room)) {
                waiting.push(IncomingRequest {
                    peer: peer.clone(),
                    message: Reply::try_from(msg)?,
                });
            }
            own.push(Publication {
                draft: Description {
                    photos: draft.photos.clone(),
                    title: draft.title.clone(),
                    text: draft.text.clone(),
                    category: Some(draft.category),
                    price: draft.price.clone(),
                    location: draft.location.clone(),
                    tags: draft.tags.clone(),
                },
                view: View::from_listing(id, &item.view)?,
                key: PrivateKey(::hex::encode(item.key.0.as_slice())),
                locale: item.locale.clone(),
                published_at: item.published_at,
                publication_token: item.publication_token.clone(),
                archived: item.archived,
                notifications: item.notifications,
                threads,
                waiting,
                overflow: item.overflow,
                blocked: item.blocked.clone(),
            });
        }
        let mut favorites = Vec::new();
        for (id, item) in &src.favorites {
            favorites.push(Conversation {
                view: View::from_listing(id, &item.view)?,
                key: PrivateKey(::hex::encode(item.key.0.as_slice())),
                messages: conversation(&item.messages)?,
            });
        }
        let result = Self {
            enabled: src.enabled,
            own,
            favorites,
            bookmarks: src
                .bookmarks
                .iter()
                .map(|(id, listing)| View::from_listing(id, listing))
                .collect::<Result<_, _>>()?,
            hidden: src
                .hidden
                .iter()
                .map(|key| Hidden {
                    author: key.clone(),
                    title: titles.remove(key),
                })
                .collect(),
            photo_host: src.photo_host.clone(),
            auto_photos: src.auto_photos,
            retired_replies: src
                .retired_replies
                .iter()
                .map(|(id, at)| Retired {
                    id: id.clone(),
                    created_at: *at,
                })
                .collect(),
            links: src
                .links
                .iter()
                .map(|(key, link)| ContactLink {
                    contact: key.clone(),
                    listing: link.listing.clone(),
                    offered: link.offered.clone(),
                })
                .collect(),
            backup: CopyMetadata {
                enabled: src.backup.enabled,
                seq: src.backup.seq,
                created: src.backup.created,
                written: src.backup.written.clone(),
            },
        };
        result.validate()?;
        Ok(result)
    }
}

fn public_key(key: &PrivateKey) -> Result<String, String> {
    use grin_util::secp::{
        key::{PublicKey, SecretKey},
        Secp256k1,
    };
    if !digest_id(&key.0) {
        return Err(INVALID.into());
    }
    let mut bytes = Zeroizing::new([0u8; 32]);
    ::hex::decode_to_slice(&key.0, bytes.as_mut()).map_err(|_| INVALID)?;
    let secp = Secp256k1::new();
    let mut secret = SecretKey::from_slice(&secp, bytes.as_ref()).map_err(|_| INVALID)?;
    let public = PublicKey::from_secret_key(&secp, &secret);
    secret.0.zeroize();
    let point = public.map_err(|_| INVALID)?.serialize_vec(&secp, true);
    Ok(hex(point.get(1..33).ok_or(INVALID)?))
}

fn valid_price(text: &str) -> bool {
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    (1..=11).contains(&whole.len())
        && part.len() <= 9
        && !text.ends_with('.')
        && whole
            .bytes()
            .chain(part.bytes())
            .all(|b| b.is_ascii_digit())
        && text.bytes().any(|b| matches!(b, b'1'..=b'9'))
}

impl Description {
    fn valid(&self, draft: bool) -> bool {
        self.title.chars().count() <= 120
            && self.text.chars().count() <= fly_paycore_board_pipe::MAX_LISTING_TEXT
            && self.price.as_deref().is_none_or(valid_price)
            && self
                .location
                .as_deref()
                .is_none_or(|s| s.chars().count() <= 120)
            && self.tags.len() <= (if draft { 5 } else { 16 })
            && self.tags.iter().all(|s| s.chars().count() <= 32)
            && (!draft || self.category.is_some())
            && (self.category != Some(Category::People) || self.photos.is_empty())
            && valid_photos(&self.photos)
    }
}

impl View {
    fn valid(&self) -> bool {
        digest_id(&self.author)
            && digest_id(&self.event_id)
            && !self.identifier.is_empty()
            && self.identifier.len() <= 128
            && self.identifier.bytes().all(|b| b.is_ascii_graphic())
            && listing_id(&self.author, &self.identifier).is_ok_and(|id| id == self.id)
            && self.description.valid(false)
            && (!self.sold || self.description.photos.is_empty())
    }
}

impl Reply {
    fn valid(&self) -> bool {
        digest_id(&self.id)
            && self.text.len() <= fly_paycore_board_pipe::MAX_REPLY
            && if self.incoming {
                self.delivery.is_none()
            } else {
                matches!(self.delivery, Some(Delivery::Accepted | Delivery::Refused))
                    && !self.unseen
            }
    }
}

fn valid_thread(messages: &[Reply]) -> bool {
    let mut ids = BTreeSet::new();
    messages.len() <= MAX_MESSAGES && messages.iter().all(|m| m.valid() && ids.insert(&m.id))
}

impl BoardSnapshot {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let mut hidden = BTreeSet::new();
        let mut retired = BTreeSet::new();
        let mut contacts = BTreeSet::new();
        let mut bookmarks = BTreeSet::new();
        if self.own.iter().filter(|o| !o.archived).count() > MAX_ACTIVE
            || self.own.iter().filter(|o| o.archived).count() > MAX_ARCHIVE
            || self.favorites.len() > MAX_FAVORITES
            || self.bookmarks.len() > MAX_BOOKMARKS
            || self.hidden.len() > MAX_HIDDEN
            || self.links.len() > MAX_LINKS
            || self.retired_replies.len() > MAX_RETIRED_REPLIES
            || self
                .photo_host
                .as_deref()
                .is_some_and(|host| !valid_photo_host(host))
            || (!self.backup.written.is_empty() && !digest_id(&self.backup.written))
            || self.hidden.iter().any(|h| {
                !digest_id(&h.author)
                    || !hidden.insert(&h.author)
                    || h.title.as_deref().is_some_and(|s| s.chars().count() > 120)
            })
            || self
                .retired_replies
                .iter()
                .any(|r| !digest_id(&r.id) || !retired.insert(&r.id))
            || self.links.iter().any(|l| {
                !digest_id(&l.contact)
                    || !digest_id(&l.listing)
                    || !contacts.insert(&l.contact)
                    || l.offered.chars().count() > 120
            })
            || self
                .bookmarks
                .iter()
                .any(|v| !v.valid() || !bookmarks.insert(&v.id))
        {
            return Err(INVALID.into());
        }
        let mut ids = BTreeSet::new();
        for item in &self.own {
            let mut peers = BTreeSet::new();
            let mut waiting = BTreeSet::new();
            let mut blocked = BTreeSet::new();
            if !item.draft.valid(true)
                || !item.view.valid()
                || !ids.insert(&item.view.id)
                || public_key(&item.key)? != item.view.author
                || item.locale.len() > 32
                || item.publication_token.as_deref().is_some_and(|s| {
                    s.is_empty()
                        || s.len() > 80
                        || !s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                })
                || item.waiting.len() > MAX_REQUESTS
                || item.threads.len().saturating_add(item.waiting.len()) > MAX_ADMITTED
                || item.threads.iter().any(|t| {
                    !digest_id(&t.peer) || !peers.insert(&t.peer) || !valid_thread(&t.messages)
                })
                || item.waiting.iter().any(|t| {
                    !digest_id(&t.peer)
                        || !t.message.incoming
                        || !t.message.valid()
                        || !waiting.insert(&t.message.id)
                })
                || item.blocked.len() > MAX_BLOCKED
                || !item.blocked.iter().all(|key| digest_id(key) && blocked.insert(key))
            {
                return Err(INVALID.into());
            }
        }
        for item in &self.favorites {
            if !item.view.valid()
                || !ids.insert(&item.view.id)
                || !valid_thread(&item.messages)
                || public_key(&item.key)? == item.view.author
            {
                return Err(INVALID.into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Service {
        pub(crate) fn seed_transfer_test(&mut self) -> Result<(), String> {
            let mut saved = sample()?;
            saved.enabled = false;
            self.store(saved).map_err(|_| INVALID.to_string())
        }
    }

    fn sample() -> Result<Saved, String> {
        let mut src = Saved {
            enabled: true,
            ..Saved::default()
        };
        let key = Key([7; 32]);
        let author = public_key(&PrivateKey(::hex::encode(key.0.as_slice())))?;
        let id = listing_id(&author, "sample").map_err(|_| INVALID)?;
        let peer = "de".repeat(32);
        src.hidden.insert(peer.clone());
        src.direct_inbox.insert(id.clone());
        let draft = Draft {
            icon: String::new(),
            photos: vec![Photo {
                host: "blossom.nostr.build".into(),
                sha256: "aa".repeat(32),
            }],
            title: "Фото".into(),
            text: "Описание".into(),
            category: Category::Sell,
            price: Some("0.1".into()),
            location: None,
            tags: vec![],
        };
        let view = Listing {
            id: id.clone(),
            event_id: "03".repeat(32),
            author,
            identifier: "sample".into(),
            title: draft.title.clone(),
            text: draft.text.clone(),
            category: Some(draft.category),
            price: draft.price.clone(),
            location: None,
            tags: vec![],
            icon: draft.icon.clone(),
            photos: draft.photos.clone(),
            created_at: 100,
            expires_at: 200,
            sold: false,
            others: false,
        };
        let message = Chat {
            id: "04".repeat(32),
            kind: MessageKind::Text,
            text: "Сообщение".into(),
            incoming: true,
            created_at: 101,
            delivery: None,
            retry_envelope: None,
            reviewed: false,
            accepted: false,
            unseen: true,
        };
        src.own.insert(
            id,
            Own {
                draft,
                view,
                key,
                locale: "ru".into(),
                published_at: 100,
                publication_token: None,
                publication_pending: false,
                pending_change: None,
                archived: false,
                notifications: true,
                threads: BTreeMap::from([(peer, vec![message])]),
                waiting: vec![],
                overflow: false,
                blocked: vec!["09".repeat(32)],
            },
        );
        Ok(src)
    }

    #[test]
    fn a_reply_never_confirmed_leaves_the_file_after_its_week() -> Result<(), String> {
        let mut src = sample()?;
        let unknown = |at| Chat { id: "05".repeat(32), kind: MessageKind::Text, text: "?".into(), incoming: false, created_at: at,
            delivery: Some(Delivery::Unknown), retry_envelope: None, reviewed: false, accepted: false, unseen: false };
        let rows = |src: &mut Saved, at| {
            for rows in src.own.values_mut().flat_map(|own| own.threads.values_mut()) {
                rows.retain(|m| m.incoming);
                rows.push(unknown(at));
            }
        };
        rows(&mut src, crate::board::now());
        assert!(BoardSnapshot::from_saved(&src, BTreeMap::new()).is_err(), "it may still be sent again");
        rows(&mut src, 101);
        BoardSnapshot::from_saved(&src, BTreeMap::new())?;
        Ok(())
    }

    // Every version takes 114 together: all conversations go, and of those who
    // wait the newest that still fit.
    #[test]
    fn a_transfer_takes_as_many_of_the_waiting_as_fit() -> Result<(), String> {
        let mut src = sample()?;
        let own = src.own.values_mut().next().ok_or(INVALID)?;
        let first = own.threads.values().flatten().next().ok_or(INVALID)?.clone();
        let said = |n: usize| Chat { id: format!("{n:064x}"), ..first.clone() };
        own.threads = (0..110).map(|n| (format!("{n:064x}"), vec![said(n)])).collect();
        own.waiting = (200..208).map(|n| (format!("{n:064x}"), said(n))).collect();
        let snapshot = BoardSnapshot::from_saved(&src, BTreeMap::new())?;
        let item = snapshot.own.first().ok_or(INVALID)?;
        assert_eq!(item.threads.len(), 110);
        let waiting: Vec<_> = item.waiting.iter().map(|w| w.peer.clone()).collect();
        assert_eq!(waiting, (204..208).map(|n| format!("{n:064x}")).collect::<Vec<_>>());
        Ok(())
    }

    #[test]
    fn conversations_never_outgrow_the_file_they_lie_in() -> Result<(), String> {
        let mut src = sample()?;
        for rows in src.own.values_mut().flat_map(|own| own.threads.values_mut()) {
            for n in 0..10u64 {
                rows.push(Chat { id: format!("{n:064x}"), kind: MessageKind::Text, text: "x".repeat(100), incoming: n != 0,
                    created_at: 200 + n, delivery: None, retry_envelope: None, reviewed: false, accepted: false, unseen: false });
            }
        }
        // room for four messages: the text in quotes and the fields beside it
        src.trim_threads(4 * (102 + crate::board::MESSAGE_FIELDS), 205);
        let left: Vec<u64> = src.own.values().flat_map(|own| own.threads.values()).flatten().map(|m| m.created_at).collect();
        assert_eq!(left, [200, 207, 208, 209], "the owner's own words stay, the oldest of the others go");
        assert_eq!(src.retired_replies.len(), 2, "only what a relay may still bring is remembered");
        Ok(())
    }

    #[test]
    fn transfer_board_retains_author_and_checks_key_photo_and_hidden_titles() -> Result<(), String>
    {
        let src = sample()?;
        let labels = BTreeMap::from([("de".repeat(32), "Тест".into())]);
        let snapshot = BoardSnapshot::from_saved(&src, labels)?;
        let wire = serde_json::to_string(&snapshot).map_err(|_| INVALID)?;
        assert!(!wire.contains("direct_inbox") && !wire.contains("direct_allowed"));
        assert!(!wire.contains("retry_envelope"));
        let mut parsed: BoardSnapshot = serde_json::from_str(&wire).map_err(|_| INVALID)?;
        parsed.validate()?;
        assert_eq!(
            parsed.hidden.first().and_then(|h| h.title.as_deref()),
            Some("Тест")
        );
        let broken = wire.replace(&"aa".repeat(32), "missing");
        let bad: BoardSnapshot = serde_json::from_str(&broken).map_err(|_| INVALID)?;
        assert!(bad.validate().is_err());
        parsed.own.first_mut().ok_or(INVALID)?.key = PrivateKey("08".repeat(32));
        assert!(parsed.validate().is_err());
        Ok(())
    }

    #[test]
    fn transfer_board_never_drops_pending_edits_or_retry_envelopes() -> Result<(), String> {
        let mut src = sample()?;
        src.own.values_mut().next().ok_or(INVALID)?.pending_change = Some(Edit::Withdraw);
        assert!(BoardSnapshot::from_saved(&src, BTreeMap::new()).is_err());
        let item = src.own.values_mut().next().ok_or(INVALID)?;
        item.pending_change = None;
        item.threads
            .values_mut()
            .flatten()
            .next()
            .ok_or(INVALID)?
            .retry_envelope = Some("pending".into());
        assert!(BoardSnapshot::from_saved(&src, BTreeMap::new()).is_err());
        Ok(())
    }
}
