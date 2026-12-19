//! NIP-99 listings. Image tags carry public, content-addressed references only.
use fly_board_pow::{leading_zero_bits, mine, nonce_tag, EventTemplate};
use fly_nostr::nostr::sanitize::is_display_dangerous;
use fly_paycore_board_pipe::{
    listing_warning, location_tag, valid_listing_tag, Category, Draft, Listing, LISTING_SECS,
    valid_photos, Photo, MAX_EVENT, MAX_LISTING_TEXT, MAX_PHOTOS, PROOF_BITS,
};
pub(crate) use fly_paycore_board_pipe::has_wallet_reference;
use ::nostr::prelude::FinalizeEvent as _;
use ::nostr::prelude::{Event, EventBuilder, Keys, Kind, Tag, Timestamp};
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicBool;

pub(crate) const KIND: Kind = Kind::Custom(30402);
const MAX_TITLE: usize = 120;
const MAX_TEXT: usize = MAX_LISTING_TEXT;
const MAX_TAGS: usize = 16;
pub(crate) const MAX_EVENT_TAGS: usize = MAX_TAGS.saturating_add(MAX_PHOTOS);
const CLOCK_GRACE: u64 = 3600;
/// 0.5.2B: every published contact carries this tag, so that the people
/// of GrinSight can be found by it, here and in other Nostr programs.
pub(crate) const PEOPLE_TAG: &str = "grinsight";

pub(crate) fn display(raw: &str, max: usize) -> String {
    raw.chars()
        .filter(|&c| c == '\n' || !is_display_dangerous(c))
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn oneline(raw: &str, max: usize) -> String {
    fly_nostr::nostr::sanitize::sanitize_name(raw, max).unwrap_or_default()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn category(tag: &str) -> Option<Category> {
    [Category::Sell, Category::Buy, Category::Swap, Category::Services, Category::Work, Category::People]
        .into_iter().find(|category| category.tag() == tag)
}

fn valid_price(price: &str) -> bool {
    let (whole, fraction) = price.split_once('.').unwrap_or((price, ""));
    !whole.is_empty() && whole.len() <= 11 && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.len() <= 9 && fraction.bytes().all(|b| b.is_ascii_digit())
        && price.bytes().any(|b| b.is_ascii_digit() && b != b'0') && !price.ends_with('.')
}

fn is_identifier(text: &str) -> bool {
    !text.is_empty() && text.len() <= 128 && text.bytes().all(|b| b.is_ascii_graphic())
}

pub(crate) struct Publication<'a> {
    pub key: &'a Keys,
    pub identifier: &'a str,
    pub coordinate: &'a str,
    pub draft: &'a Draft,
    pub locale: &'a str,
    pub created_at: u64,
    pub published_at: u64,
    pub sold: bool,
}

pub(crate) fn build(input: Publication<'_>, cancelled: &AtomicBool) -> Option<Event> {
    let Publication { key, identifier, coordinate, draft, locale, created_at, published_at, sold } = input;
    if !is_identifier(identifier) || draft.title.is_empty() || draft.title.chars().count() > MAX_TITLE
        || !valid_photos(&draft.photos) || (draft.category == Category::People && !draft.photos.is_empty())
        || draft.text.is_empty() || draft.text.chars().count() > MAX_TEXT || draft.tags.len() > 5
        || draft.price.as_ref().is_some_and(|price| !valid_price(price))
        || draft.tags.iter().any(|tag| !valid_listing_tag(tag) || category(tag).is_some() || tag == "grin" || tag == PEOPLE_TAG)
        || has_wallet_reference(&draft.title) || has_wallet_reference(&draft.text)
    {
        return None;
    }
    let title = oneline(&draft.title, MAX_TITLE);
    let body = display(&draft.text, MAX_TEXT);
    if title.is_empty() || body.is_empty() || has_wallet_reference(&body) || has_wallet_reference(&title) {
        return None;
    }
    let text = format!("{body}\n\n{}", listing_warning(locale));
    if text.chars().count() > MAX_TEXT {
        return None;
    }
    let mut tags = Vec::new();
    let mut push = |key: &str, value: &str| tags.push(vec![key.to_owned(), value.to_owned()]);
    push("d", identifier);
    push("title", &title);
    push("published_at", &published_at.to_string());
    push("expiration", &created_at.checked_add(LISTING_SECS)?.to_string());
    push("a", coordinate);
    push("t", draft.category.tag());
    push("t", "grin");
    if draft.category == Category::People {
        push("t", PEOPLE_TAG);
    }
    if let Some(location) = draft.location.as_deref().filter(|s| !s.trim().is_empty()) {
        let safe = oneline(location, MAX_TITLE);
        if has_wallet_reference(&safe) || location.chars().count() > MAX_TITLE {
            return None;
        }
        push("location", &safe);
        push("t", &location_tag(&safe)?);
    }
    for item in &draft.tags {
        push("t", item);
    }
    if let Some(price) = &draft.price {
        tags.push(vec!["price".into(), price.to_owned(), "GRIN".into()]);
    }
    if sold {
        // The final "nonce" also counts toward the receiver's limit.
        if tags.len().saturating_add(2) > MAX_TAGS {
            let index = tags.iter().rposition(|tag| tag.first().is_some_and(|v| v == "t")
                && tag.get(1).is_some_and(|v| draft.tags.contains(v)))?;
            tags.remove(index);
        }
        tags.push(vec!["status".into(), "sold".into()]);
    } else {
        if tags.len().saturating_add(draft.photos.len()).saturating_add(1) > MAX_TAGS {
            return None;
        }
        for photo in &draft.photos {
            tags.push(vec!["image".into(), photo.url()]);
        }
    }
    let author = key.public_key().to_hex();
    let template = EventTemplate { pubkey: &author, created_at, kind: 30402, tags: &tags, content: &text };
    let solution = mine(&template, PROOF_BITS, 0, cancelled).ok()?;
    tags.push(nonce_tag(solution.nonce, PROOF_BITS));
    let tags = tags.into_iter().map(Tag::parse).collect::<Result<Vec<_>, _>>().ok()?;
    let event = EventBuilder::new(KIND, text).tags(tags)
        .custom_created_at(Timestamp::from_secs(created_at)).finalize(key).ok()?;
    (event.id.to_bytes() == solution.id && serde_json::to_vec(&event).ok()?.len() <= MAX_EVENT)
        .then_some(event)
}

fn only_tag<'a>(event: &'a Event, name: &str) -> Option<&'a [String]> {
    let mut hits = event.tags.iter().map(Tag::as_slice)
        .filter(|parts| parts.first().is_some_and(|part| part == name));
    let value = hits.next()?;
    hits.next().is_none().then_some(value)
}

fn value<'a>(event: &'a Event, name: &str) -> Option<&'a str> {
    only_tag(event, name)?.get(1).map(String::as_str)
}

pub(crate) fn read(event: &Event, coordinate: &str, now: u64) -> Option<Listing> {
    let created = event.created_at.as_secs();
    if event.kind != KIND || created > now.saturating_add(CLOCK_GRACE) || event.tags.len() > MAX_EVENT_TAGS
        || event.content.chars().count() > MAX_TEXT || serde_json::to_vec(event).ok()?.len() > MAX_EVENT
        || leading_zero_bits(event.id.as_bytes()) < PROOF_BITS
    {
        return None;
    }
    let images: Vec<_> = event.tags.iter().map(Tag::as_slice)
        .filter(|t| t.first().is_some_and(|k| k == "image")).collect();
    if event.tags.len().saturating_sub(images.len()) > MAX_TAGS {
        return None;
    }
    let [_, nonce, target] = only_tag(event, "nonce")? else { return None };
    if nonce.parse::<u64>().is_err() || target.parse::<u16>().ok()? < PROOF_BITS {
        return None;
    }
    let expires = value(event, "expiration")?.parse::<u64>().ok()?;
    if expires <= now || expires <= created
        || expires > created.saturating_add(LISTING_SECS).saturating_add(CLOCK_GRACE)
        || event.verify().is_err()
    {
        return None;
    }
    let id = value(event, "d")?;
    let title = value(event, "title")?;
    if !is_identifier(id) || title.chars().count() > MAX_TITLE {
        return None;
    }
    let mut tags: Vec<_> = event.tags.iter().map(Tag::as_slice)
        .filter_map(|parts| match parts { [name, value, ..] if name == "t" => Some(value.as_str()), _ => None }).collect();
    let coordinates: Vec<_> = event.tags.iter().map(Tag::as_slice)
        .filter(|parts| parts.first().is_some_and(|tag| tag == "a")).collect();
    let others = match coordinates.as_slice() {
        [] if tags.contains(&"grin") => true,
        [tag] if tag.get(1).is_some_and(|value| value == coordinate) => false,
        _ => return None,
    };
    let cat = tags.iter().find_map(|tag| category(tag));
    tags.retain(|tag| *tag != "grin" && *tag != PEOPLE_TAG);
    let author = event.pubkey.to_hex();
    let id_hash = Sha256::digest(serde_json::to_vec(&[author.as_str(), id]).ok()?);
    let location = value(event, "location").map(|raw| oneline(raw, MAX_TITLE));
    let price = match only_tag(event, "price") {
        Some([_, amount, currency, ..]) if currency.eq_ignore_ascii_case("grin") && valid_price(amount) =>
            Some(amount.clone()),
        _ => None,
    };
    let sold = value(event, "status") == Some("sold");
    let mut photos = Vec::new();
    if !sold && cat != Some(Category::People) {
        for image in images {
            if let Some(photo) = image.get(1).and_then(|s| Photo::parse(s)) {
                if !photos.iter().any(|p: &Photo| p.sha256 == photo.sha256) {
                    photos.push(photo);
                    if photos.len() == MAX_PHOTOS { break; }
                }
            }
        }
    }
    Some(Listing {
        id: hex(&id_hash), event_id: event.id.to_hex(), author, identifier: id.to_owned(),
        title: oneline(title, MAX_TITLE), text: display(&event.content, MAX_TEXT),
        category: cat, price, location,
        tags: tags.into_iter().map(|tag| oneline(tag, 32)).filter(|s| !s.is_empty()).collect(),
        created_at: created, expires_at: expires, sold, others, photos,
    })
}

pub(crate) fn deletion(key: &Keys, coordinate: String, at: u64) -> Option<Event> {
    let tag = Tag::parse(["a", &coordinate]).ok()?;
    EventBuilder::new(Kind::EventDeletion, "").tags([tag])
        .custom_created_at(Timestamp::from_secs(at)).finalize(key).ok()
}
