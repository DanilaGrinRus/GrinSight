//! Build and verify NIP-99 listings. Rendering uses only sanitized text.
use fly_board_pow::{leading_zero_bits, mine, nonce_tag, EventTemplate};
use fly_nostr_research::nostr::sanitize::is_display_dangerous;
use fly_paycore_board_pipe::{
    Category, Draft, Listing, LISTING_SECS, MAX_EVENT, PROOF_BITS,
};
use nostr_sdk::{Event, EventBuilder, Keys, Kind, Tag, Timestamp};
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicBool;

pub(crate) const KIND: Kind = Kind::Custom(30402);
const MAX_TITLE: usize = 120;
const MAX_TEXT: usize = 2_000;
const MAX_TAGS: usize = 16;
const CLOCK_GRACE: u64 = 3600;

pub(crate) fn display(raw: &str, max: usize) -> String {
    raw.chars()
        .filter(|&c| c == '\n' || !is_display_dangerous(c))
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn oneline(raw: &str, max: usize) -> String {
    fly_nostr_research::nostr::sanitize::sanitize_name(raw, max).unwrap_or_default()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn has_wallet_reference(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    ["grin1", "npub1", "glaux2:", "glaux3:", "grinsight:contact?", "nsec1"]
        .iter().any(|candidate| text.contains(candidate))
}

fn warning(locale: &str) -> &'static str {
    match locale {
        "ru" => "Никто не проверял это объявление и автора.",
        "de" => "Niemand hat diese Anzeige oder ihren Verfasser überprüft.",
        "fr" => "Personne n’a vérifié cette annonce ni son auteur.",
        "ja" => "この掲載内容と投稿者は第三者の確認を受けていません。",
        "ko" => "이 게시글과 작성자는 확인되지 않았습니다.",
        "zh" => "这条信息和发布者未经核验。",
        _ => "No one has checked this listing or its author.",
    }
}

fn category(tag: &str) -> Option<Category> {
    [Category::Sell, Category::Buy, Category::Swap, Category::Services, Category::Work]
        .into_iter().find(|category| category.tag() == tag)
}

fn valid_tag(tag: &str) -> bool {
    !tag.is_empty() && tag.chars().count() <= 32
        && tag.chars().all(|c| c == '-' || c == '_' || c.is_numeric() || c.is_lowercase())
        && !has_wallet_reference(tag)
}

fn valid_price(price: &str) -> bool {
    let (whole, fraction) = price.split_once('.').unwrap_or((price, ""));
    !whole.is_empty() && whole.len() <= 11 && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.len() <= 9 && fraction.bytes().all(|b| b.is_ascii_digit())
        && price.bytes().any(|b| b.is_ascii_digit() && b != b'0') && !price.ends_with('.')
}

pub(crate) fn location_tag(location: &str) -> Option<String> {
    let lower = location.trim().to_lowercase();
    let slug = match lower.as_str() {
        "россия" | "russia" | "russland" | "russie" | "ロシア" | "러시아" | "俄罗斯" => "russia",
        "таиланд" | "thailand" | "thaïlande" | "タイ" | "태국" | "泰国" => "thailand",
        "германия" | "germany" | "deutschland" | "allemagne" | "ドイツ" | "독일" | "德国" => "germany",
        "франция" | "france" | "frankreich" | "フランス" | "프랑스" | "法国" => "france",
        "япония" | "japan" | "japon" | "日本" | "일본" => "japan",
        "китай" | "china" | "chine" | "中国" | "중국" => "china",
        "москва" | "moscow" | "moskau" | "moscou" | "モスクワ" | "모스크바" | "莫斯科" => "moscow",
        "париж" | "paris" | "パリ" | "파리" | "巴黎" => "paris",
        "берлин" | "berlin" | "ベルリン" | "베를린" | "柏林" => "berlin",
        "бангкок" | "bangkok" | "バンコク" | "방콕" | "曼谷" => "bangkok",
        "токио" | "tokyo" | "tokio" | "東京" | "도쿄" | "东京" => "tokyo",
        _ if valid_tag(&lower) => &lower,
        _ => return None,
    };
    Some(slug.to_owned())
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
        || draft.text.is_empty() || draft.text.chars().count() > MAX_TEXT || draft.tags.len() > 5
        || draft.price.as_ref().is_some_and(|price| !valid_price(price))
        || draft.tags.iter().any(|tag| !valid_tag(tag) || category(tag).is_some() || tag == "grin")
        || has_wallet_reference(&draft.title) || has_wallet_reference(&draft.text)
    {
        return None;
    }
    let title = oneline(&draft.title, MAX_TITLE);
    let body = display(&draft.text, MAX_TEXT);
    if title.is_empty() || body.is_empty() || has_wallet_reference(&body) || has_wallet_reference(&title) {
        return None;
    }
    let text = format!("{body}\n\n{}", warning(locale));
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
    if let Some(location) = &draft.location {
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
    }
    let author = key.public_key().to_hex();
    let template = EventTemplate { pubkey: &author, created_at, kind: 30402, tags: &tags, content: &text };
    let solution = mine(&template, PROOF_BITS, 0, cancelled).ok()?;
    tags.push(nonce_tag(solution.nonce, PROOF_BITS));
    let tags = tags.into_iter().map(Tag::parse).collect::<Result<Vec<_>, _>>().ok()?;
    let event = EventBuilder::new(KIND, text).tags(tags)
        .custom_created_at(Timestamp::from_secs(created_at)).sign_with_keys(key).ok()?;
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
    if event.kind != KIND || created > now.saturating_add(CLOCK_GRACE) || event.tags.len() > MAX_TAGS
        || event.content.chars().count() > MAX_TEXT || serde_json::to_vec(event).ok()?.len() > MAX_EVENT
        || leading_zero_bits(event.id.as_bytes()) < PROOF_BITS
    {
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
    tags.retain(|tag| *tag != "grin");
    let author = event.pubkey.to_hex();
    let id_hash = Sha256::digest(serde_json::to_vec(&[author.as_str(), id]).ok()?);
    let location = value(event, "location").map(|raw| oneline(raw, MAX_TITLE));
    let price = match only_tag(event, "price") {
        Some([_, amount, currency, ..]) if currency.eq_ignore_ascii_case("grin") && valid_price(amount) =>
            Some(amount.clone()),
        _ => None,
    };
    Some(Listing {
        id: hex(&id_hash), event_id: event.id.to_hex(), author, identifier: id.to_owned(),
        title: oneline(title, MAX_TITLE), text: display(&event.content, MAX_TEXT),
        category: cat, price, location,
        tags: tags.into_iter().map(|tag| oneline(tag, 32)).filter(|s| !s.is_empty()).collect(),
        created_at: created, expires_at: expires, sold: value(event, "status") == Some("sold"), others,
    })
}

pub(crate) fn deletion(key: &Keys, coordinate: String, at: u64) -> Option<Event> {
    let tag = Tag::parse(["a", &coordinate]).ok()?;
    EventBuilder::new(Kind::EventDeletion, "").tags([tag])
        .custom_created_at(Timestamp::from_secs(at)).sign_with_keys(key).ok()
}
