//! Messages between the wallet and the isolated classifieds transport.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use fly_paycore_pipe_link::{
    read_frame, read_hello, write_failed, write_frame, write_ready, Exchange, Link,
};
use serde::{Deserialize, Serialize};
use std::{io, path::Path, time::Duration};
use zeroize::{Zeroize, Zeroizing};

mod names;
mod places;
mod photos;
pub use names::{name_as_read, never_drawn, NAME_SHOWN};
pub use photos::{valid_photo_host, valid_photos, Photo, MAX_PHOTOS};

// The wire value is a name, never a URL or arbitrary image data.
pub fn board_icon(name: &str) -> &'static str {
    static ICONS: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
        #[derive(Deserialize)]
        struct Set<'a> { #[serde(borrow)] icons: Vec<Icon<'a>> }
        #[derive(Deserialize)]
        struct Icon<'a> { name: &'a str }
        serde_json::from_str::<Set<'static>>(include_str!("../board-icons.json"))
            .map(|s| s.icons.into_iter().map(|i| i.name).collect()).unwrap_or_default()
    });
    ICONS.iter().copied().find(|item| *item == name).unwrap_or("other")
}
pub use places::{has_wallet_reference, location_tag, lower, place_suggestions, valid_listing_tag};

pub const MAX_FRAME: usize = 256 * 1024;
pub const MAX_EVENT: usize = 8 * 1024;

/// Seven fixed tags plus nonce. Price, two place tags, the people marker
/// and the optional built-in icon share the remaining slots with hashtags.
pub fn hashtag_limit(price: bool, place: bool, people: bool, images: usize) -> usize {
    8usize.saturating_sub(usize::from(price))
        .saturating_sub(if place { 2 } else { 0 })
        .saturating_sub(usize::from(people)).saturating_sub(images).min(5)
}
pub const MAX_LISTING_TEXT: usize = 2_000;
pub const MAX_FEED: usize = 500;
pub const PAGE_SIZE: usize = 16;
pub const PROOF_BITS: u16 = 16;
pub const LISTING_SECS: u64 = 30 * 86_400;
pub const REPLY_WINDOW: u64 = 7 * 86_400;
pub const MAX_REPLY_CHARS: usize = 2_000;
pub const MAX_REPLY_BYTES: usize = 3_000;
pub const MAX_REPLY: usize = 4_096;
pub const WIDE_SECS: u64 = 7 * 86_400;
const VERSION: u8 = 4;
const REQUEST: u8 = 0x20;
const RESPONSE: u8 = 0xa0;
const POLL_BUDGET: Duration = Duration::from_millis(1);
const CALL_BUDGET: Duration = Duration::from_secs(45);

/// Envelope versions the classifieds may carry; the recipient verifies the signed invitation.
pub fn board_invite_format(text: &str) -> bool {
    text.len() <= 3000 && (text.starts_with("glaux3:") || text.starts_with("glaux4:") || text.starts_with("glaux5:"))
}

const LISTING_WARNING: &str = "No one has checked this listing or its author.";
/// What this wallet and its earlier versions put under a published text, in
/// the language of the author. A changed line leaves its old words here.
const LISTING_WARNINGS: [(&str, &str); 9] = [
    ("en", LISTING_WARNING),
    ("ru", "Никто не проверял это объявление и автора."),
    ("de", "Niemand hat diese Anzeige oder ihren Verfasser überprüft."),
    ("fr", "Personne n’a vérifié cette annonce ni son auteur."),
    ("ja", "この掲載内容と投稿者は第三者の確認を受けていません。"),
    ("ko", "이 게시글과 작성자는 확인되지 않았습니다."),
    ("zh", "这条信息和发布者未经核验。"),
    ("es", "Nadie ha comprobado este anuncio ni a su autor."),
    ("tr", "Bu ilanı ve sahibini kimse doğrulamadı."),
];

pub fn listing_warning(locale: &str) -> &'static str {
    LISTING_WARNINGS.iter().find(|(name, _)| *name == locale).map_or(LISTING_WARNING, |(_, line)| line)
}

/// The author's own words, without the warning put under them. The window has
/// the same warning once for all, in the language of its reader. Only a
/// paragraph of its own at the very end is taken off: a listing published
/// again by an earlier version ends with two.
pub fn listing_words(text: &str) -> &str {
    let mut words = text.trim_end();
    while let Some(rest) = LISTING_WARNINGS.iter()
        .find_map(|(_, line)| words.strip_suffix(line)?.strip_suffix("\n\n"))
    {
        words = rest.trim_end();
    }
    words
}

pub fn listing_body_limit(locale: &str) -> usize {
    MAX_LISTING_TEXT.saturating_sub(listing_warning(locale).chars().count().saturating_add(2))
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Route {
    Tor { bridges: String },
    Direct,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BoardIdentity {
    pub public_key: String,
    pub record: String,
    pub revoked: Vec<String>,
    pub identifier: String,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// A contact-book copy must not enable classifieds traffic.
    #[serde(default)]
    pub backup_only: bool,
    pub route: Route,
    pub identity: BoardIdentity,
    pub tor_relays: Vec<String>,
    pub chat_relays: Vec<String>,
    pub direct_relays: Vec<String>,
    /// Relays of published contacts only: no listing and no letter goes there.
    #[serde(default)]
    pub book_relays: Vec<String>,
    pub data_dir: String,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Key(pub [u8; 32]);

impl Drop for Key {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Sell,
    Buy,
    Swap,
    Services,
    Work,
    /// A person who can be reached: the address book of the board.
    /// The listing holds a name and a few words; contact details go only by
    /// a private reply, when its owner sends them.
    People,
}

impl Category {
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Sell => "sell",
            Self::Buy => "buy",
            Self::Swap => "swap",
            Self::Services => "services",
            Self::Work => "work",
            Self::People => "people",
        }
    }
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub photos: Vec<Photo>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    pub title: String,
    pub text: String,
    pub category: Category,
    #[serde(default)]
    pub price: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Listing {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub photos: Vec<Photo>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// Stable local identifier derived from the author and the NIP-01 d tag.
    pub id: String,
    pub event_id: String,
    pub author: String,
    pub identifier: String,
    pub title: String,
    pub text: String,
    pub category: Option<Category>,
    pub price: Option<String>,
    pub location: Option<String>,
    pub tags: Vec<String>,
    pub created_at: u64,
    pub expires_at: u64,
    pub sold: bool,
    pub others: bool,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Edit {
    Publish,
    Extend,
    Withdraw,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Text,
    ContactCard,
    GlauxOffer,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub kind: MessageKind,
    pub text: String,
}

/// Serialized inside the encrypted rumor. Measure the same representation
/// at composition, before wrapping and on receipt (including JSON escapes).
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateReply {
    pub version: u8,
    pub listing: String,
    pub message: Message,
}

pub fn reply_fits(text: &str) -> bool {
    text.len() <= MAX_REPLY_BYTES && text.chars().count() <= MAX_REPLY_CHARS
        && serde_json::to_vec(&PrivateReply {
            version: 1,
            listing: "0".repeat(64),
            message: Message { kind: MessageKind::Text, text: text.to_owned() },
        }).is_ok_and(|bytes| bytes.len() <= MAX_REPLY)
}

#[test]
fn reply_limits_include_utf8_and_escaped_json() {
    assert!(reply_fits(&"x".repeat(2000)));
    assert!(!reply_fits(&"x".repeat(2001)));
    assert!(reply_fits(&"я".repeat(1500)));
    assert!(!reply_fits(&"я".repeat(1501)));
    assert!(reply_fits(&"\"".repeat(1985)));
    assert!(!reply_fits(&"\"".repeat(1986)));
}

/// Only per-listing and per-reply signing keys cross this boundary.
#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Feed {
        others: bool,
        offset: Option<usize>,
    },
    Publish {
        edit: Edit,
        key: Key,
        identifier: String,
        draft: Draft,
        locale: String,
        published_at: Option<u64>,
        previous_created_at: Option<u64>,
        direct_confirmed: bool,
    },
    PrepareReply {
        key: Key,
        recipient: String,
        listing: String,
        message: Message,
        ticket: String,
    },
    DeliverReply {
        recipient: String,
        event_id: String,
        envelope: String,
        direct_confirmed: bool,
    },
    NextIncoming {
        key: Key,
        listing: String,
        since: u64,
    },
    Done {
        id: String,
    },
    /// The owner's sealed copy of the contact book, kind 30078 under
    /// its own key and `d` tag, on a connection of its own: read the copies,
    /// write one, or write an empty one and ask the relays to delete it.
    BackupRead {
        key: Key,
        d: String,
    },
    BackupWrite {
        key: Key,
        d: String,
        content: String,
        created_at: u64,
        forget: bool,
        direct_confirmed: bool,
    },
}

/// One copy of the contact book a relay returned: still sealed.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub struct BackupCopy {
    pub content: String,
    pub created_at: u64,
}

/// The most bytes of the content of a copy.
pub const MAX_BACKUP: usize = 48 * 1024;

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Accepted,
    Unknown,
    Refused,
}

/// How far the relays have been read.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedState {
    /// Some relays are still being read: ask again for the rest.
    Reading,
    /// The reading is over and some relay did not answer.
    Missing,
    /// Every relay answered.
    Whole,
}

/// A listing its author took off, and when.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Gone {
    pub id: String,
    pub at: u64,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    Feed {
        listings: Vec<Listing>,
        next: Option<usize>,
        state: FeedState,
        /// Listings their authors took off. Sent with the first page.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        gone: Vec<Gone>,
    },
    /// The relays are being read and nothing new came yet: ask again.
    FeedPending,
    Published {
        status: Delivery,
        deletion: Option<Delivery>,
        listing: Listing,
    },
    Prepared {
        id: String,
        envelope: String,
    },
    Sent {
        status: Delivery,
        id: String,
    },
    Incoming {
        id: String,
        outer_id: String,
        sender: String,
        listing: String,
        created_at: u64,
        message: Message,
    },
    Empty,
    /// The copies found, newest first.
    Backups {
        copies: Vec<BackupCopy>,
    },
    BackupWritten {
        status: Delivery,
    },
    Error {
        code: ErrorCode,
    },
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    Unavailable,
    DirectConsent,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid board frame")
}

fn encode<T: Serialize>(value: &T) -> io::Result<Zeroizing<Vec<u8>>> {
    let bytes = Zeroizing::new(serde_json::to_vec(value).map_err(|_| invalid())?);
    if bytes.len() >= MAX_FRAME {
        return Err(invalid());
    }
    Ok(bytes)
}

fn decode<T: for<'a> Deserialize<'a>>(frame: &[u8]) -> io::Result<T> {
    serde_json::from_slice(frame).map_err(|_| invalid())
}

pub struct Starting(fly_paycore_pipe_link::Starting);

impl Starting {
    pub fn poll(&mut self) -> Option<Result<PipeBoard, String>> {
        self.0.poll().map(|result| result.map(PipeBoard))
    }
}

pub struct PipeBoard(Link);

impl PipeBoard {
    pub fn spawn_begin(program: &Path, config: &Config) -> Result<Starting, String> {
        let payload = encode(config).map_err(|e| e.to_string())?;
        let mut hello = Zeroizing::new(vec![VERSION]);
        hello.extend_from_slice(&payload);
        Link::spawn_begin(
            program,
            &mut hello,
            VERSION,
            Duration::from_secs(150),
            MAX_FRAME,
        )
        .map(Starting)
    }

    pub fn alive(&self) -> bool {
        self.0.alive()
    }

    pub fn begin(&mut self, request: &Request) -> bool {
        encode(request).is_ok_and(|value| self.0.begin_exchange(REQUEST, &value, CALL_BUDGET))
    }

    pub fn poll(&mut self) -> Option<io::Result<Response>> {
        match self.0.wait_exchange(POLL_BUDGET) {
            Exchange::Pending => None,
            Exchange::Complete(Some((RESPONSE, payload))) => {
                let response = decode(&Zeroizing::new(payload));
                if response.is_err() {
                    self.0.hang_up();
                }
                Some(response)
            }
            _ => {
                self.0.hang_up();
                Some(Err(invalid()))
            }
        }
    }
}

/// One request at a time over the link. The caller's async link handles
/// latency and cancellation by dropping the child without waiting for a relay.
pub fn serve<T>(
    reader: &mut dyn io::Read,
    writer: &mut dyn io::Write,
    start: impl FnOnce(Config) -> Result<T, &'static str>,
    mut handle: impl FnMut(&mut T, Request) -> Response,
) -> io::Result<()> {
    let hello = Zeroizing::new(read_hello(reader, MAX_FRAME)?);
    let Some((&VERSION, body)) = hello.split_first() else {
        return Err(invalid());
    };
    let mut state = match start(decode(body)?) {
        Ok(state) => state,
        Err(reason) => return write_failed(writer, reason, MAX_FRAME),
    };
    write_ready(writer, VERSION, MAX_FRAME)?;
    while let Some((tag, payload)) = read_frame(reader, MAX_FRAME)? {
        let payload = Zeroizing::new(payload);
        if tag != REQUEST {
            return Err(invalid());
        }
        let response = handle(&mut state, decode(&payload)?);
        write_frame(writer, RESPONSE, &encode(&response)?, MAX_FRAME)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{listing_warning, listing_words, LISTING_WARNINGS};

    #[test]
    fn the_words_of_the_author_come_without_the_warning_of_any_language() {
        for (locale, line) in LISTING_WARNINGS {
            assert_eq!(listing_warning(locale), line);
            assert_eq!(listing_words(&format!("Bike\n\nRiga\n\n{line}")), "Bike\n\nRiga");
            // published again by an earlier version, here under another window language
            assert_eq!(listing_words(&format!("Bike\n\n{line}\n\n{}", listing_warning("ru"))), "Bike");
            // the author's own words, even the same ones
            for own in [format!("{line}\n\nBike"), format!("Bike. {line}"), format!("Bike\n{line}"), line.to_owned()] {
                assert_eq!(listing_words(&own), own);
            }
        }
        assert_eq!(listing_warning("pt"), listing_warning("en"));
    }
}
