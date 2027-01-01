//! Local checks for the board service without spawning a network helper.
use super::*;
use crate::checked::{Checked, TestFailure, TestResult};
use fly_paycore_board_pipe::Category;
use zeroize::Zeroizing;

use crate::module_file::fixture;

fn success<T>(result: Result<T, HostFail>) -> TestResult<T> {
    result.map_err(|error| TestFailure::new(error.kind))
}

fn draft() -> Draft {
    Draft {
        title: "Synthetic board state".into(),
        text: "Private fixture text".into(),
        category: Category::Sell,
        price: None,
        location: None,
        tags: vec![],
        photos: vec![], icon: "other".into(),
    }
}

fn view(id: &str, author: &str, time: u64) -> Listing {
    let draft = draft();
    Listing {
        id: id.into(),
        event_id: "a".repeat(64),
        author: author.into(),
        identifier: "fixture".into(),
        title: draft.title,
        text: draft.text,
        category: Some(draft.category),
        price: draft.price,
        location: draft.location,
        tags: draft.tags,
        photos: draft.photos, icon: draft.icon,
        created_at: time,
        expires_at: time.saturating_add(fly_paycore_board_pipe::LISTING_SECS),
        sold: false,
        others: false,
    }
}

#[test]
fn renewal_requires_the_original_event_on_the_current_board() -> TestResult {
    let mut card = own("card", "author", 100)?;
    card.draft.category = Category::People;
    card.view.category = Some(Category::People);
    let mut record = card.view.clone();
    let time = record.expires_at - 1;
    let cards = BTreeMap::from([(record.id.clone(), card)]);
    let check = |event: &Listing, t| renewal_due(&cards, std::slice::from_ref(event), t, |_| true);
    assert!(renewal_due(&cards, &[], time, |_| true).is_none());
    assert_eq!(check(&record, time).as_deref(), Some("card"));
    assert!(check(&record, time + 1).is_none());
    record.others = true;
    assert!(check(&record, time).is_none());
    record.others = false;
    record.event_id = "b".repeat(64);
    assert!(check(&record, time).is_none());
    // cut short, or answered by no relay: the board still shows the earlier event, and it is tried again
    let mut waiting = cards.clone();
    let entry = waiting.get_mut("card").checked()?;
    entry.pending_change = Some(Edit::Extend);
    entry.publication_pending = true;
    let again = |id: &'static str| renewal_due(&waiting, std::slice::from_ref(&record), time, move |given| given == id);
    assert_eq!(again("card").as_deref(), Some("card"));
    assert!(again("another").is_none(), "not seen on the board since the start");
    waiting.get_mut("card").checked()?.pending_change = Some(Edit::Withdraw);
    assert!(renewal_due(&waiting, std::slice::from_ref(&record), time, |_| true).is_none());
    Ok(())
}

fn own(id: &str, author: &str, time: u64) -> TestResult<Own> {
    let data = json!({
        "draft":draft(),
        "view":view(id,author,time),
        "key":Key([11;32]),
        "locale":"en",
        "published_at":time,
        "archived":false,
        "notifications":true,
        "threads":{},
    });
    // Keep state fixtures on the same public decoding path as saved profiles.
    serde_json::from_value(data).checked()
}

#[test]
fn mine_keeps_unconfirmed_contact_distinct_after_restart() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let mut contact = draft();
    contact.category = Category::People;
    success(board.publish_draft(contact, "en".into(), None, true, false))?;
    let pending = success(board.feed(&json!({"view":"mine"})))?;
    assert_eq!(pending.pointer("/my_listings/0/publication_working"), Some(&json!(true)));
    drop(board);
    let mut restored = Service::new(&places, &secrets);
    let mine = success(restored.feed(&json!({"view":"mine"})))?;
    let row = mine.pointer("/my_listings/0").checked()?;
    assert_eq!(row.get("publication_pending"), Some(&json!(true)));
    assert_eq!(row.get("publication_working"), Some(&json!(false)));
    assert_eq!(row.get("retryable_publication"), Some(&json!(true)));
    let id = row.get("id").and_then(Value::as_str).checked()?;
    success(restored.queue_edit("retry", id.into(), true))?;
    let (_, request) = restored.queued.take().checked()?;
    assert!(matches!(request, Request::Publish { edit: Edit::Publish, direct_confirmed: true, .. }));
    Ok(())
}

/// A contact published anew takes the place of the former one on every relay:
/// the same key and name, a later time. Its letters go on, and there is never a second.
#[test]
fn a_wallet_has_one_contact_and_always_under_the_same_key() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    board.contact_key = crate::backup::contact_secret(&[7; 32], secrets.network).map(|key| Key(*key));
    let mut contact = draft();
    contact.category = Category::People;
    success(board.publish_draft(contact.clone(), "en".into(), None, true, false))?;
    let (_, Request::Publish { identifier, published_at: Some(first), .. }) = board.queued.take().checked()? else { return Err(TestFailure::new("publish")) };
    assert_eq!(identifier, CONTACT);
    let id = board.saved.own.keys().next().checked()?.clone();
    contact.text = "Other words".into();
    let refused = board.publish_draft(contact.clone(), "en".into(), None, true, false);
    assert_eq!(refused.err().map(|error| error.kind), Some(module_error("board_contact_exists").kind));
    // taken off within the same second, with someone blocked
    let entry = board.saved.own.get_mut(&id).checked()?;
    entry.archived = true;
    entry.view.created_at = first + 2;
    entry.blocked.push("c".repeat(64));
    success(board.publish_draft(contact.clone(), "en".into(), None, true, false))?;
    assert_eq!(board.saved.own.len(), 1);
    let entry = board.saved.own.get(&id).checked()?;
    assert!(entry.view.created_at > first + 2 && !entry.archived && entry.draft == contact);
    assert_eq!(entry.blocked.len(), 1);
    // an ordinary listing keeps a key of its own
    success(board.publish_draft(draft(), "en".into(), None, true, false))?;
    let authors: std::collections::BTreeSet<_> = board.saved.own.values().map(|entry| entry.view.author.clone()).collect();
    assert_eq!(authors.len(), 2);
    Ok(())
}

#[test]
fn expired_uncertain_listing_can_be_extended_with_its_original_identity() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    let time = now().saturating_sub(fly_paycore_board_pipe::LISTING_SECS).saturating_sub(100);
    let mut row = own(&id, &"b".repeat(64), time)?;
    row.publication_pending = true;
    board.saved.own.insert(id.clone(), row);
    assert!(board.queue_edit("retry", id.clone(), false).is_err());
    success(board.queue_edit("extend", id.clone(), false))?;
    let (_, request) = board.queued.take().checked()?;
    assert!(matches!(request, Request::Publish { edit: Edit::Extend, key, identifier,
        previous_created_at: Some(previous), .. } if previous == time && identifier == "fixture" && key.0 == [11;32]));
    let extended = view(&id, &"b".repeat(64), now());
    board.published(&id, Edit::Extend, extended, Delivery::Accepted, None);
    let mut restored = Service::new(&places, &secrets);
    let mine = success(restored.feed(&json!({"view":"mine"})))?;
    assert_eq!(mine.pointer("/my_listings/0/publication_pending"), Some(&json!(false)));
    assert_eq!(mine.pointer("/my_listings/0/expired"), Some(&json!(false)));
    Ok(())
}

#[test]
fn a_read_reply_evicted_from_history_stays_read_across_restart() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    let sender = "b".repeat(64);
    let mut listing = own(&id, &"c".repeat(64), now())?;
    let at = now().saturating_sub(150);
    let message = |i: u64| Chat {
        id: format!("{i:064x}"), kind: MessageKind::Text, text: "test".into(), incoming: true,
        created_at: at.saturating_add(i), delivery: None, retry_envelope: None, reviewed: false, accepted: false, unseen: false,
    };
    listing.threads.insert(sender.clone(), (0..100).map(message).collect());
    board.saved.own.insert(id.clone(), listing);
    success(board.append(&id, &sender, message(100)))?;
    drop(board);
    let mut restored = Service::new(&places, &secrets);
    assert!(!success(restored.append(&id, &sender, Chat { unseen: true, ..message(0) }))?);
    let retained = restored.saved.own.get(&id).checked()?.threads.get(&sender).checked()?;
    assert_eq!(retained.len(), 100);
    assert_eq!(retained.first().checked()?.id, message(1).id);
    assert_eq!(restored.saved.unseen(), 0);
    Ok(())
}

/// The card a deal is paid by is the last one the owner took: a declined card
/// may name anybody, also a person who is in the address book already.
#[test]
fn a_declined_card_is_not_the_card_of_the_conversation() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let (id, sender) = ("a".repeat(64), "b".repeat(64));
    let mut listing = own(&id, &"c".repeat(64), now())?;
    let card = |i: u64, reviewed: bool, accepted: bool| Chat {
        id: format!("{i:064x}"), kind: MessageKind::ContactCard, text: format!("card {i}"), incoming: true,
        created_at: now(), delivery: None, retry_envelope: None, reviewed, accepted, unseen: false,
    };
    listing.threads.insert(sender.clone(), vec![card(1, true, false)]);
    board.saved.own.insert(id.clone(), listing);
    let told = |board: &Service| -> TestResult<Value> {
        Ok(success(board.thread(&json!({"id": id, "thread": sender})))?.pointer("/threads/0/card").checked()?.clone())
    };
    assert_eq!(told(&board)?, Value::Null);
    let messages = board.saved.own.get_mut(&id).checked()?.threads.get_mut(&sender).checked()?;
    messages.extend([card(2, true, true), card(3, true, false), card(4, false, false)]);
    assert_eq!(told(&board)?, json!("card 2"), "a card declined later changes nothing");
    let saved = board.saved.clone();
    success(board.store(saved))?;
    drop(board);
    assert_eq!(told(&Service::new(&places, &secrets))?, json!("card 2"));
    Ok(())
}

#[test]
fn glaux_retry_must_match_the_current_addresses_and_privacy_mode() {
    let b32 = format!("{}.b32.i2p", "a".repeat(52));
    let ip = "127.0.0.1:5000";
    let status = json!({"route":"i2p","advertise":"","i2p":b32});
    let card = |contact: Value| format!("glaux5:{}", json!({"invite":{"contact":contact}}));
    let dual = card(json!({"endpoint":ip,"i2p":b32}));
    let single = card(json!({"i2p":b32}));
    assert!(public_reference(&dual.to_ascii_uppercase()));
    assert!(!same_glaux_destination(&dual, &status));
    assert!(same_glaux_destination(&single, &status));
    assert!(!same_glaux_destination(&single, &json!({"route":"i2p","i2p":""})));
    assert!(same_glaux_destination(&dual, &json!({"route":"auto","advertise":ip,"i2p":b32})));
    assert!(!same_glaux_destination(&dual, &json!({"route":"auto","advertise":"127.0.0.1:6000","i2p":b32})));
}

#[test]
fn only_an_unexpired_board_invitation_can_reuse_the_original_envelope() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let listing = "a".repeat(64);
    let author = "b".repeat(64);
    for hours in [23_u64, 25, 192] {
        let mut board = Service::new(&places, &secrets);
        let at = now().saturating_sub(hours.saturating_mul(3600));
        let expires = at.saturating_add(86_400);
        let wire = format!("glaux4:{}", json!({"invite":{"expires":expires}}));
        assert!(!live_board_invitation(&wire, expires));
        let row = Chat {
            id: "d".repeat(64), kind: MessageKind::GlauxOffer, text: wire, incoming: false, created_at: at,
            delivery: Some(Delivery::Unknown), retry_envelope: Some("saved".into()), reviewed: false, accepted: false, unseen: false,
        };
        board.saved.favorites.insert(listing.clone(), Favorite {
            view: view(&listing, &author, now()), key: Key([3;32]), messages: vec![row],
        });
        let result = board.retry_reply(&listing, &author, MessageKind::GlauxOffer, None, "retry", true);
        assert_eq!(result.is_some(), hours == 23);
        assert_eq!(board.queued.is_some(), hours == 23);
    }
    Ok(())
}

#[test]
fn uncertain_publication_uses_same_identity_and_event_inputs_after_restart() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let token = Some("001a".to_owned());
    let mut service = Service::new(&places, &secrets);
    let first = success(service.publish_draft(draft(), "en".into(), token.clone(), true, true))?;
    let id = first.get("id").and_then(Value::as_str).checked()?.to_owned();
    let (_, initial) = service.queued.take().checked()?;
    let mut listing = service.saved.own.get(&id).checked()?.view.clone();
    listing.event_id = "3".repeat(64);
    service.published(&id, Edit::Publish, listing.clone(), Delivery::Unknown, None);
    drop(service);
    let mut restored = Service::new(&places, &secrets);
    let again = success(restored.publish_draft(draft(), "en".into(), token.clone(), true, true))?;
    assert_eq!(again.get("id"), first.get("id"));
    assert_eq!(restored.saved.own.len(), 1);
    let (_, repeated) = restored.queued.take().checked()?;
    // Same key, identifier, published_at, locale, data and routing consent.
    assert!(serde_json::to_value(initial).checked()? == serde_json::to_value(repeated).checked()?);
    restored.published(&id, Edit::Publish, listing, Delivery::Accepted, None);
    drop(restored);
    let mut restored = Service::new(&places, &secrets);
    let accepted = success(restored.publish_draft(draft(), "en".into(), token.clone(), true, true))?;
    assert_eq!(accepted.pointer("/activity/state").and_then(Value::as_str), Some("accepted"));
    assert!(restored.queued.is_none());
    let mut changed = draft();
    changed.title.push('!');
    assert!(restored.publish_draft(changed, "en".into(), token, true, true).is_err());
    Ok(())
}

#[test]
fn a_card_may_be_the_first_message_to_a_person() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let (listing, author) = ("a".repeat(64), "b".repeat(64));
    let mut person = view(&listing, &author, now());
    person.category = Some(Category::People);
    board.feed.first_mut().checked()?.push(person);
    let peer = success(board.peer_for(&listing, Some(&author)))?;
    assert!(peer.2.is_some(), "nothing was said to this person yet");
    let card = Message { kind:MessageKind::ContactCard, text:"synthetic card".into() };
    success(board.post(listing.clone(), peer, card, "first".into(), true))?;
    let (_, request) = board.queued.take().checked()?;
    assert!(matches!(request, Request::PrepareReply { ref recipient, message:Message { kind:MessageKind::ContactCard, .. }, .. } if *recipient == author));
    drop(board);
    let reopened = Service::new(&places, &secrets);
    assert_eq!(reopened.saved.favorites.get(&listing).checked()?.view.author, author, "the conversation is kept");
    Ok(())
}

#[test]
fn uncertain_reply_reopens_with_one_envelope_and_one_recipient_notification() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut sender = Service::new(&places, &secrets);
    let listing = "a".repeat(64);
    let author = "b".repeat(64);
    let peer = "c".repeat(64);
    let rumor = "d".repeat(64);
    let outer = "e".repeat(64);
    let envelope = "test-sealed-envelope";
    sender.saved.favorites.insert(listing.clone(), Favorite {
        view:view(&listing, &author, now()), key:Key([33;32]), messages:Vec::new(),
    });
    let message = Message { kind:MessageKind::Text, text:"Local reply".into() };
    sender.response(Job::PrepareReply {
        id:listing.clone(), thread:author.clone(), message:message.clone(), ticket:"first".into(), direct_confirmed:true,
    }, Response::Prepared { id:outer.clone(), envelope:envelope.into() });
    let (job, request) = sender.queued.take().checked()?;
    assert!(matches!(request, Request::DeliverReply { envelope: ref body, .. } if body == envelope));
    sender.response(job, Response::Sent { id:outer.clone(), status:Delivery::Unknown });
    assert_eq!(sender.activity.as_ref().checked()?.state, "unknown");
    drop(sender);

    let mut reopened = Service::new(&places, &secrets);
    let unknown_page = success(reopened.thread(&json!({"id":listing})))?;
    assert_eq!(unknown_page.pointer("/threads/0/messages/0/delivery"), Some(&json!("unknown")));
    assert!(!unknown_page.to_string().contains(envelope));
    reopened.retry_reply(&listing, &author, message.kind, Some(&message.text), "retry", true).checked()?;
    let (job, repeated) = reopened.queued.take().checked()?;
    assert!(matches!(repeated, Request::DeliverReply { envelope: ref body, .. } if body == envelope));
    reopened.response(job, Response::Sent { id:outer.clone(), status:Delivery::Accepted });
    assert_eq!(reopened.activity.as_ref().checked()?.state, "accepted");
    drop(reopened);
    let mut sender = Service::new(&places, &secrets);
    let page = success(sender.thread(&json!({"id":listing})))?;
    let rows = page.pointer("/threads/0/messages").and_then(Value::as_array).checked()?;
    assert_eq!(rows.len(), 1);
    assert_eq!(page.pointer("/threads/0/messages/0/delivery"), Some(&json!("accepted")));
    assert!(sender.retry_reply(&listing,&author,message.kind,Some(&message.text),"new",true).is_none());

    let (_receiver_home, other_places, other_secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut receiver = Service::new(&other_places, &other_secrets);
    receiver.saved.own.insert(listing.clone(), own(&listing, &author, now())?);
    assert!(receiver.response(Job::Inbox { id:listing.clone() }, incoming(&listing,&peer,&rumor,&outer)).is_some());
    drop(receiver);
    let mut receiver = Service::new(&other_places, &other_secrets);
    assert!(receiver.response(Job::Inbox { id:listing.clone() }, incoming(&listing,&peer,&rumor,&outer)).is_none());
    assert_eq!(receiver.saved.unseen(), 1);
    assert_eq!(receiver.saved.own.get(&listing).checked()?.threads.get(&peer).checked()?.len(), 1);
    Ok(())
}

#[test]
fn unknown_reply_without_a_reusable_envelope_cannot_create_a_second_message() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let listing = "a".repeat(64);
    let author = "b".repeat(64);
    let mut row = json!({"id":"f".repeat(64), "kind":"text", "text":"original",
        "incoming":false, "delivery":"unknown", "created_at":now()});
    for expired in [false, true] {
        if expired {
            let fields = row.as_object_mut().checked()?;
            fields.insert("created_at".into(), json!(now().saturating_sub(fly_paycore_board_pipe::REPLY_WINDOW + 1)));
            fields.insert("retry_envelope".into(), json!("expired"));
        }
        board.saved.favorites.insert(listing.clone(), Favorite { view:view(&listing,&author,now()),
            key:Key([3;32]), messages:vec![serde_json::from_value(row.clone()).checked()?] });
        let result = board.retry_reply(&listing,&author,MessageKind::Text,Some("original"),"retry",true).checked()?;
        assert_eq!(result.pointer("/activity/state"), Some(&json!("unknown")));
        assert!(board.queued.is_none());
        assert!(board.retry_reply(&listing,&author,MessageKind::Text,Some("another"),"new",true).is_none());
    }
    Ok(())
}

#[test]
fn sealed_reply_cannot_leave_the_host_after_snapshot_write_failure() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let listing = "a".repeat(64);
    let author = "b".repeat(64);
    board.saved.favorites.insert(listing.clone(), Favorite {
        view:view(&listing, &author, now()), key:Key([3;32]), messages:Vec::new(),
    });
    board.damaged = true;
    let message = Message { kind:MessageKind::Text, text:"Local reply".into() };
    board.response(Job::PrepareReply {
        id:listing.clone(), thread:author.clone(), message, ticket:"first".into(), direct_confirmed:true,
    }, Response::Prepared { id:"f".repeat(64), envelope:"sealed".into() });
    assert!(board.queued.is_none());
    assert!(board.saved.favorites.get(&listing).checked()?.messages.is_empty());
    Ok(())
}

#[test]
fn hidden_people_and_listings_share_one_reversible_wallet_filter() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let author = "b".repeat(64);
    let ad = view(&"a".repeat(64), &author, now());
    let mut card = view(&"c".repeat(64), &author, now());
    card.category = Some(fly_paycore_board_pipe::Category::People);
    card.title = "Alice".into();
    let other = view(&"d".repeat(64), &"e".repeat(64), now());
    let rows = vec![ad.clone(), card.clone(), other.clone()];
    board.feed.first_mut().checked()?.clone_from(&rows);
    success(board.bookmark(&json!({"id": ad.id, "enabled": true})))?;
    success(board.hide(&json!({"id": card.id})))?;
    assert!(board.saved.bookmarks.is_empty());
    assert_eq!(success(board.feed(&json!({"view":"people"})))?["listings"], json!([]));
    let public = success(board.feed(&json!({})))?;
    assert_eq!(public["listings"].as_array().checked()?.len(), 1);
    assert_eq!(public["listings"][0]["id"], other.id);
    drop(board);
    let mut board = Service::new(&places, &secrets);
    let page = board.hidden_page(0);
    assert_eq!(page["hidden"][0]["title"], "Alice");
    assert_eq!(page["hidden"][0]["id"], author);
    assert!(board.unhide(&json!({"id":other.author})).is_err());
    assert_eq!(board.hidden_page(0), page);
    assert!(serde_json::to_value(&board.saved).checked()?.get("hidden_titles").is_none());
    let labels = board.hidden_titles.as_ref().checked()?.directory().join("state.bin");
    assert!(!std::fs::read(&labels).checked()?.windows(5).any(|word| word == b"Alice"));
    std::fs::write(labels, b"truncated").checked()?;
    assert_eq!(board.hidden_page(0)["hidden"][0]["title"], author);
    success(board.unhide(&json!({"id":author})))?;
    drop(board);
    let mut board = Service::new(&places, &secrets);
    assert_eq!(board.hidden_page(0)["hidden"], json!([]));
    *board.feed.first_mut().checked()? = rows;
    assert_eq!(success(board.feed(&json!({"view":"people"})))?["listings"][0]["id"], card.id);
    assert!(board.saved.bookmarks.is_empty());
    assert!(board.activity.is_none());
    Ok(())
}

#[test]
fn legacy_hidden_keys_page_past_feed_limit_and_shrink_on_restore() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    for i in 0..=PAGE_SIZE * 32 {
        board.saved.hidden.insert(format!("{i:064x}"));
    }
    let page = board.hidden_page(usize::MAX);
    assert_eq!(page["offset"], PAGE_SIZE * 32);
    assert_eq!(page["hidden"].as_array().checked()?.len(), 1);
    let id = &page["hidden"][0]["id"];
    assert_eq!(&page["hidden"][0]["title"], id);
    let previous = success(board.unhide(&json!({"id":id,"offset":page["offset"]})))?;
    assert_eq!(previous["offset"], PAGE_SIZE * 31);
    assert_eq!(previous["hidden"].as_array().checked()?.len(), PAGE_SIZE);
    Ok(())
}

#[test]
fn every_list_shows_the_words_of_the_author_and_keeps_the_published_text() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let published = format!("Bike\n\n{}", fly_paycore_board_pipe::listing_warning("ru"));
    let (theirs, mine) = ("a".repeat(64), "f".repeat(64));
    let mut item = view(&theirs, &"b".repeat(64), now());
    item.text = published.clone();
    board.feed.first_mut().checked()?.push(item);
    success(board.bookmark(&json!({"id":theirs, "enabled":true})))?;
    let mut favorite = success(board.peer_for(&theirs, None))?.2.checked()?;
    favorite.messages.push(said(1, now(), true));
    let mut own = own(&mine, &"e".repeat(64), now())?;
    own.view.text = published.clone();
    own.threads.insert("d".repeat(64), vec![said(2, now(), true)]);
    let mut saved = board.saved.clone();
    saved.favorites.insert(theirs.clone(), favorite);
    saved.own.insert(mine.clone(), own);
    success(board.store(saved))?;
    for (name, field, count) in [("public", "listings", 1), ("bookmarks", "bookmarks", 1), ("mine", "my_listings", 1),
        ("favorites", "favorites", 1), ("dialogs", "dialogs", 2)] {
        let page = success(board.feed(&json!({"view":name})))?;
        let rows = page[field].as_array().checked()?;
        assert_eq!(rows.len(), count, "{name}");
        for row in rows { assert_eq!((name, &row["text"]), (name, &json!("Bike"))); }
    }
    drop(board);
    let board = Service::new(&places, &secrets);
    let kept = [&board.saved.own.get(&mine).checked()?.view, &board.saved.favorites.get(&theirs).checked()?.view,
        board.saved.bookmarks.get(&theirs).checked()?];
    for listing in kept { assert_eq!(listing.text, published); }
    Ok(())
}

#[test]
fn local_bookmark_survives_restart_without_a_reply_or_a_key() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    let save = json!({"id":id, "enabled":true});
    assert!(board.bookmark(&save).is_err());
    board.feed.first_mut().checked()?.push(view(&id, &"b".repeat(64), now()));
    success(board.bookmark(&save))?;
    success(board.bookmark(&save))?;
    assert!(board.activity.is_none());
    let public = success(board.feed(&json!({"view":"public"})))?;
    assert_eq!(public["listings"][0]["bookmarked"], true);
    assert!(board.saved.favorites.is_empty());
    drop(board);
    let mut board = Service::new(&places, &secrets);
    let rows = success(board.feed(&json!({"view":"bookmarks"})))?;
    assert_eq!(rows["bookmarks"].as_array().checked()?.len(), 1);
    assert_eq!(rows["bookmarks"][0]["id"], id);
    assert_eq!(rows["bookmarks"][0]["bookmarked"], true);
    assert_eq!(board.dialogs(0)["dialogs"], json!([]));
    let (_, _, next) = success(board.peer_for(&id, None))?;
    let mut saved = board.saved.clone();
    let mut reply = next.checked()?;
    reply.messages.push(Chat {
        id: "d".repeat(64), kind: MessageKind::Text, text: "test".into(), incoming: true,
        created_at: now(), delivery: None, retry_envelope: None, reviewed: false, accepted: false, unseen: true,
    });
    saved.favorites.insert(id.clone(), reply);
    saved.own.insert("f".repeat(64), own(&"f".repeat(64), &"e".repeat(64), now())?);
    success(board.store(saved))?;
    success(board.bookmark(&json!({"id":id,"enabled":false})))?;
    drop(board);
    let mut board = Service::new(&places, &secrets);
    assert!(board.saved.bookmarks.is_empty());
    assert!(serde_json::to_value(&board.saved).checked()?.get("bookmarks").is_none());
    let dialogs = success(board.feed(&json!({"view":"dialogs"})))?;
    assert_eq!(dialogs["dialogs"].as_array().checked()?.len(), 1);
    assert_eq!(dialogs["dialogs"][0]["unseen"], 1);
    assert_eq!(board.saved.unseen(), 1);
    assert_eq!(board.saved.favorites.get(&id).checked()?.messages.len(), 1);
    Ok(())
}

#[test]
fn bookmark_fails_closed_when_the_file_cannot_be_saved() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let id = "b".repeat(64);
    board.feed.first_mut().checked()?.push(view(&id, &"c".repeat(64), now()));
    board.damaged = true;
    assert!(board.bookmark(&json!({"id":id,"enabled":true})).is_err());
    assert!(board.saved.bookmarks.is_empty());
    Ok(())
}

#[test]
fn freeing_a_favorite_requires_confirmation_and_survives_restart() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    let listing = view(&id, &"b".repeat(64), now());
    service.feed.first_mut().checked()?.push(listing);
    let (_, _, candidate) = success(service.peer_for(&id, None))?;
    assert!(service.saved.favorites.is_empty(), "preparing the key before validating a reply must not consume a slot");
    assert!(Service::new(&places, &secrets).saved.favorites.is_empty());
    let mut saved = service.saved.clone();
    saved.favorites.insert(id.clone(), candidate.checked()?);
    success(service.store(saved))?;
    assert!(service.forget(&json!({"id":id})).is_err());
    assert_eq!(service.saved.favorites.len(),1);
    success(service.forget(&json!({"id":id, "confirmed":true})))?;
    drop(service);
    assert!(Service::new(&places, &secrets).saved.favorites.is_empty());
    Ok(())
}

fn incoming(id: &str, sender: &str, message_id: &str, outer_id: &str) -> Response {
    Response::Incoming {
        id: message_id.into(),
        outer_id: outer_id.into(),
        sender: sender.into(),
        listing: id.into(),
        created_at: now(),
        message: Message { kind: MessageKind::Text, text: "fixture reply".into() },
    }
}

#[test]
fn fresh_board_is_on_over_tor_asks_for_direct_and_cannot_override_existing_settings() -> TestResult {
    let (home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    std::fs::create_dir(&places.profile).checked()?;
    // Absent settings on an upgraded profile never activate a service.
    assert!(!Service::new(&places, &secrets).saved.enabled);
    initialize_new(settings(&places, &secrets).checked()?).checked()?;
    let mut board = Service::new(&places, &secrets);
    board.program = Some(home.path().join("would-start-board"));
    assert!(board.saved.enabled && !board.damaged);
    assert!(board.saved.own.is_empty() && !board.saved.backup.enabled);
    assert!(!board.direct_grant.allowed() && !board.direct_only.allowed());
    assert!(board.config().is_none());
    let tor = crate::connection::Route::tor(Way::Tor, String::new(), 2, None).checked()?;
    // Neither route profile that would show the address starts without consent.
    places.tor.replace_route(tor.select_profile(crate::connection::RouteProfile::Address, 3, 10).checked()?);
    assert!(board.config().is_none());
    assert_eq!(board.status().get("phase").and_then(Value::as_str), Some("consent"));
    places.tor.replace_route(crate::connection::Route::direct(4, 1, false).checked()?);
    assert!(board.config().is_none());
    places.tor.replace_route(tor.select_profile(crate::connection::RouteProfile::AllTor, 5, 10).checked()?);
    assert!(matches!(board.config().map(|c| c.route), Some(Route::Tor { .. })));
    board.program = None;
    let mut board = Service::new(&places, &secrets);
    board.program = Some(home.path().join("would-start-board"));
    assert!(matches!(board.config().map(|c| c.route), Some(Route::Tor { .. })));
    board.program = None;
    success(board.configure(&json!({"enabled":false})))?;
    assert!(initialize_new(settings(&places, &secrets).checked()?).is_err());
    assert!(!Service::new(&places, &secrets).saved.enabled);
    Ok(())
}

#[test]
fn damaged_route_witness_disables_only_its_service() -> TestResult {
    use crate::connection::{Route as Connection, ServiceChoice};
    use crate::module_file::RouteWitnesses;
    let mut direct = Connection::direct(1, 1, false).checked()?;
    let (_home, places, secrets) = fixture(direct.clone())?;
    let ids = RouteWitnesses::load(&places, &secrets);
    direct.board_choice = Some(ServiceChoice::Direct(ids.board.checked()?));
    places.tor.replace_route(direct);
    let guard = crate::session::guard_path(&places, &secrets.instance).checked()?;
    std::fs::write(guard.join("board-route").join("state.bin"), b"invalid").checked()?;
    let reopened = RouteWitnesses::load(&places, &secrets);
    assert!(reopened.board.is_none());
    assert_eq!(reopened.exchange.checked()?, ids.exchange.checked()?);
    assert!(!Service::new(&places, &secrets).enabled());
    Ok(())
}

#[test]
fn explicit_board_choice_supersedes_stale_grants_but_cannot_travel() -> TestResult {
    use crate::connection::{Route as Connection, ServiceChoice};
    let mut direct = Connection::direct(1, 1, false).checked()?;
    let (_home, places, secrets) = fixture(direct.clone())?;
    let mut board = Service::new(&places, &secrets);
    board.program = None;
    success(board.configure(&json!({"enabled":true,"confirmed":true,"direct_only":true})))?;
    direct.board_choice = Some(ServiceChoice::Off);
    places.tor.replace_route(direct.clone());
    let mut disabled = Service::new(&places, &secrets);
    assert!(!disabled.enabled() && !disabled.direct_allowed(&direct));
    assert!(disabled.configure(&json!({"enabled":true,"confirmed":true})).is_err());
    direct.board_choice = Some(ServiceChoice::Direct(board.witness.checked()?));
    places.tor.replace_route(direct.clone());
    let restored = Service::new(&places, &secrets);
    assert!(restored.enabled() && restored.direct_allowed(&direct));
    let (_other, foreign, keys) = fixture(direct.clone())?;
    let copied = Service::new(&foreign, &keys);
    assert!(!copied.enabled() && !copied.direct_allowed(&direct));
    Ok(())
}

#[test]
fn direct_and_address_board_grants_are_separate_across_restarts() -> TestResult {
    use crate::connection::{Route as Connection, RouteProfile};
    let direct = Connection::direct(1, 1, false).checked()?;
    let tor = Connection::tor(Way::Tor, String::new(), 2, None).checked()?;
    let address = tor.select_profile(RouteProfile::Address, 3, 10).checked()?;
    let private = tor.select_profile(RouteProfile::AllTor, 4, 11).checked()?;
    let (home, places, secrets) = fixture(direct.clone())?;
    let approve = json!({"enabled":true,"confirmed":true,"direct_allowed":true});
    for stop in ["direct_allowed", "direct_only"] {
        let mut board = Service::new(&places, &secrets);
        board.program = None;
        success(board.configure(&approve))?;
        assert!(board.direct_allowed(&direct));
        places.tor.replace_route(address.clone());
        let mut board = Service::new(&places, &secrets);
        board.program = Some(home.path().join("would-start-board"));
        assert!(board.config().is_none());
        let status = board.status();
        assert_eq!(status.get("direct_allowed"), Some(&json!(false)));
        assert_eq!(status.get("phase"), Some(&json!("consent")));
        board.program = None;
        success(board.configure(&approve))?;
        let mut board = Service::new(&places, &secrets);
        board.program = None;
        assert!(board.direct_allowed(&address));
        assert!(board.direct_allowed(&address.clone().individual(5)));
        assert!(!board.direct_allowed(&private));
        success(board.configure(&json!({(stop):false})))?;
        let mut board = Service::new(&places, &secrets);
        board.program = None;
        assert!(!board.direct_allowed(&address) && !board.direct_allowed(&direct));
        success(board.configure(&approve))?;
        assert!(board.direct_allowed(&address) && !board.direct_allowed(&direct));
        success(board.configure(&json!({"enabled":false})))?;
        places.tor.replace_route(direct.clone());
    }
    Ok(())
}

#[test]
fn consent_gates_module_and_outlives_restart_without_enabling_other_routes() -> TestResult {
    let (home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    // A path is present from the host's perspective, so the no-launch
    // assertion is due to the route gate.
    service.program = Some(home.path().join("would-start-board"));
    assert!(!service.saved.enabled);
    assert!(service.configure(&json!({"enabled":true})).is_err());
    assert!(!service.saved.enabled);
    assert!(service.configure(&json!({"direct_allowed":true,"confirmed":true})).is_err());

    success(service.configure(&json!({"enabled":true,"confirmed":true})))?;
    assert!(service.saved.enabled);
    places.tor.set_temporary_sync(true);
    assert!(places.tor.temporary_sync());
    assert!(service.config().is_none());
    assert_eq!(service.status().get("route").and_then(Value::as_str), Some("offline"));
    assert!(matches!(service.process, Process::Off));

    let tor = crate::connection::Route::tor(Way::Tor, String::new(), 1, None).checked()?;
    places.tor.replace_route(tor.select_profile(crate::connection::RouteProfile::Address, 2, 10).checked()?);
    assert!(service.config().is_none());
    assert_eq!(service.status().get("phase").and_then(Value::as_str), Some("consent"));
    places.tor.replace_route(crate::connection::Route::direct(2, 1, false).checked()?);
    assert!(service.config().is_none());
    assert_eq!(service.status().get("phase").and_then(Value::as_str), Some("consent"));
    assert!(service.configure(&json!({"direct_allowed":true})).is_err());
    assert!(!service.direct_grant.allowed());
    // Persist the explicit grant while isolated from any helper launch.
    service.program = None;
    success(service.configure(&json!({"direct_allowed":true,"confirmed":true})))?;
    let mut reopened = Service::new(&places, &secrets);
    assert!(reopened.saved.enabled && reopened.direct_grant.allowed());
    places.tor.replace_route(crate::connection::Route::tor(Way::Tor, String::new(), 3, None).checked()?);
    reopened.program = Some(home.path().join("would-start-board"));
    assert!(matches!(reopened.config().map(|c| c.route), Some(Route::Tor { .. })));
    reopened.program = None;
    assert!(reopened.configure(&json!({"direct_only":true})).is_err());
    success(reopened.configure(&json!({"direct_only":true,"confirmed":true})))?;
    let mut reopened = Service::new(&places, &secrets);
    assert!(reopened.direct_only.allowed());
    reopened.program = Some(home.path().join("would-start-board"));
    if !board_identity::direct_relays().is_empty() {
        assert!(matches!(reopened.config().map(|c| c.route), Some(Route::Direct)));
        reopened.active_config = reopened.config();
        assert!(reopened.running_direct());
    }
    places.tor.replace_route(tor.select_profile(crate::connection::RouteProfile::AllTor, 4, 10).checked()?);
    assert!(!reopened.running_direct());
    assert!(matches!(reopened.config().map(|c| c.route), Some(Route::Tor { .. })));
    places.tor.replace_route(crate::connection::Route::pending_answered(4));
    assert!(reopened.config().is_none());
    let installed = reopened.file.as_ref().checked()?;
    let mut legacy = serde_json::to_value(&reopened.saved).checked()?;
    legacy.as_object_mut().checked()?.insert("direct_allowed".into(), json!(true));
    installed.save(&legacy).checked()?;
    let snapshot = std::fs::read(installed.directory().join("state.bin")).checked()?;
    reopened.program = None;
    success(reopened.configure(&json!({"enabled":false})))?;
    let disabled = Service::new(&places, &secrets);
    assert!(!disabled.saved.enabled && !disabled.direct_grant.allowed() && !disabled.direct_only.allowed());
    let installed = disabled.file.as_ref().checked()?;
    std::fs::write(installed.directory().join("state.bin"), snapshot).checked()?;
    let restored = Service::new(&places, &secrets);
    assert!(restored.saved.enabled);
    assert!(!restored.direct_grant.allowed());
    Ok(())
}

#[test]
fn encrypted_snapshot_restores_owned_data_with_only_the_profile_key() -> TestResult {
    let (_home, places, mut secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    let id = "f".repeat(64);
    let author = "e".repeat(64);
    let mut saved = Saved::default();
    saved.own.insert(id.clone(), own(&id, &author, now())?);
    success(service.store(saved))?;
    let path = directory(&places.profile, &secrets.instance).join("state.bin");
    let stored = std::fs::read(&path).checked()?;
    assert!(stored.starts_with(b"GSM1"));
    let plain = draft().text;
    assert!(!stored.windows(plain.len()).any(|window| window == plain.as_bytes()));
    drop(service);

    let reopened = Service::new(&places, &secrets);
    assert_eq!(reopened.saved.own.get(&id).checked()?.draft.text, plain);
    assert!(reopened.feed.iter().all(Vec::is_empty));
    secrets.root = Zeroizing::new([5; 32]);
    let wrong_key = Service::new(&places, &secrets);
    assert!(wrong_key.damaged);
    assert!(wrong_key.config().is_none());
    Ok(())
}

#[test]
fn discard_cross_listing_reply_before_delivering_a_valid_incoming_message() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    let invalid_listing = "b".repeat(64);
    let author = "c".repeat(64);
    let sender = "d".repeat(64);
    let first = "f".repeat(64);
    let second = "1".repeat(64);
    service.saved.own.insert(id.clone(), own(&id, &author, now())?);
    assert!(service.response(Job::Inbox { id:id.clone() }, incoming(&invalid_listing,&sender,&second,&first)).is_none());
    assert!(service.saved.own.get(&id).checked()?.threads.is_empty());
    assert_eq!(service.pending_done.pop_front().as_deref(), Some(first.as_str()));
    let correct = incoming(&id, &sender, &second, &second);
    assert!(service.response(Job::Inbox { id:id.clone() }, correct).is_some());
    let contents = service.saved.own.get(&id).checked()?.threads.get(&sender).checked()?;
    assert_eq!(contents.len(),1);
    assert_eq!(service.pending_done.pop_front().as_deref(), Some(second.as_str()));
    // The reply waits as unseen until its conversation is on screen
    assert_eq!(service.status().get("unseen"), Some(&json!(1)));
    let mine = success(service.feed(&json!({"view":"mine"})))?;
    assert_eq!(mine.pointer("/my_listings/0/unseen"), Some(&json!(1)));
    assert!(service.seen(&json!({"id":id})).is_err());
    assert!(service.seen(&json!({"id":id,"thread":sender})).is_err());
    // A second message arrived after the displayed page was read.
    let third = "2".repeat(64);
    assert!(service.response(Job::Inbox { id:id.clone() }, incoming(&id, &sender, &third, &third)).is_some());
    assert_eq!(success(service.seen(&json!({"id":id,"thread":sender,"messages":[second]})))?, json!({"unseen":1}));
    assert_eq!(service.status().get("unseen"), Some(&json!(1)));
    service.saved.own.get_mut(&id).checked()?.notifications = false;
    assert_eq!(service.status().get("unseen"), Some(&json!(0)));
    Ok(())
}

#[test]
fn full_archive_keeps_slots_for_active_listings_and_favorites() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    service.saved.enabled = true;
    let author = "a".repeat(64);
    for i in 0..MAX_ARCHIVE + MAX_ACTIVE {
        let id = format!("{i:064x}");
        let mut item = own(&id, &author, now())?;
        item.archived = i >= MAX_ACTIVE;
        service.saved.own.insert(id, item);
    }
    for i in 1000..1000 + MAX_FAVORITES {
        let id = format!("{i:064x}");
        service.saved.favorites.insert(id.clone(), Favorite {
            view:view(&id, &author, now()), key:Key([12;32]), messages:vec![],
        });
    }
    let mut time = service.next_inbox;
    let mut active = BTreeSet::new();
    let mut favorites = BTreeSet::new();
    let mut archive = BTreeSet::new();
    // Five complete schedules cover every live listing within 70 seconds.
    for _ in 0..35 {
        let (Job::Inbox { id }, _) = service.next_inbox_job(time).checked()? else {
            return Err(TestFailure::new("expected an inbox poll"));
        };
        if service.saved.favorites.contains_key(&id) { favorites.insert(id); }
        else if service.saved.own.get(&id).checked()?.archived { archive.insert(id); }
        else { active.insert(id); }
        assert!(service.next_inbox_job(time).is_none());
        time = time.checked_add(Duration::from_secs(2)).checked()?;
    }
    assert_eq!((active.len(), favorites.len(), archive.len()), (MAX_ACTIVE, 10, 5));
    // A full feed can have over thirty slow pages. Both kinds of work must continue.
    for _ in 0..3 {
        service.next_inbox = Instant::now();
        service.page = Some((false, PAGE_SIZE));
        assert!(matches!(service.next_job(), Some((Job::Inbox { .. }, _))));
        service.next_inbox = Instant::now();
        assert!(matches!(service.next_job(), Some((Job::Feed { first:false, .. }, _))));
    }
    Ok(())
}

#[test]
fn favorite_reply_authentication_stays_pinned_to_the_listing_author() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    let author = "b".repeat(64);
    let outsider = "c".repeat(64);
    let message = "d".repeat(64);
    let outer = "e".repeat(64);
    service.saved.favorites.insert(id.clone(), Favorite {
        view:view(&id, &author, now()), key:Key([12;32]), messages:vec![],
    });
    let untrusted = incoming(&id, &outsider, &message, &outer);
    assert!(service.response(Job::Inbox { id:id.clone() }, untrusted).is_none());
    assert!(service.saved.favorites.get(&id).checked()?.messages.is_empty());
    assert_eq!(service.pending_done.pop_front().as_deref(), Some(outer.as_str()));
    assert!(service.response(Job::Inbox { id:id.clone() }, incoming(&id,&author,&message,&outer)).is_some());
    assert_eq!(service.saved.favorites.get(&id).checked()?.messages.len(),1);
    // The author's reply to a saved listing is unseen until shown
    let saved = success(service.feed(&json!({"view":"favorites"})))?;
    assert_eq!(saved.pointer("/favorites/0/unseen"), Some(&json!(1)));
    assert!(service.seen(&json!({"id":id,"thread":outsider})).is_err());
    assert!(service.seen(&json!({"id":id,"thread":outsider,"messages":[message]})).is_err());
    assert_eq!(success(service.seen(&json!({"id":id,"messages":[message]})))?, json!({"unseen":0}));
    Ok(())
}

#[test]
fn an_unconfirmed_withdrawal_is_kept_until_both_writes_are_accepted() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    let author = "b".repeat(64);
    let first = now();
    service.saved.own.insert(id.clone(), own(&id, &author, first)?);
    service.activity = Some(Activity { id:id.clone(), action:"withdraw", state:"working", ticket:None });
    let mut sold = view(&id,&author,first.saturating_add(1));
    sold.sold = true;
    service.published(&id, Edit::Withdraw, sold.clone(), Delivery::Accepted, Some(Delivery::Unknown));
    assert_eq!(service.activity.as_ref().checked()?.state,"unknown");
    assert!(!service.saved.own.get(&id).checked()?.archived);
    drop(service);

    let mut reopened = Service::new(&places, &secrets);
    let entry = reopened.saved.own.get(&id).checked()?;
    assert!(!entry.archived);
    assert_eq!(entry.view.created_at,sold.created_at);
    let mut sold = sold;
    sold.created_at = sold.created_at.saturating_add(2);
    reopened.activity = Some(Activity { id:id.clone(), action:"withdraw", state:"working", ticket:None });
    reopened.published(&id, Edit::Withdraw, sold.clone(), Delivery::Accepted, None);
    assert!(!reopened.saved.own.get(&id).checked()?.archived);
    assert_eq!(reopened.activity.as_ref().checked()?.state,"unknown");
    sold.created_at = sold.created_at.saturating_add(2);
    reopened.published(&id, Edit::Withdraw, sold, Delivery::Accepted, Some(Delivery::Accepted));
    assert!(reopened.saved.own.get(&id).checked()?.archived);
    Ok(())
}

#[test]
fn failures_of_the_board_process_in_a_row_lengthen_its_pause_and_a_pause_clears_them() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    service.connection_lost();
    service.connection_lost();
    assert_eq!(service.diag.failures, 2);
    assert_eq!(
        [0, 1, 2, 3, 4, 5, 40].map(|n| crate::chain::pause(RESTART, n, LONGEST_RESTART).as_secs()), [10, 10, 20, 40, 80, 120, 120],
    );
    // a process that worked for five minutes before it stopped did not fail to start
    service.diag.ready_since = Instant::now().checked_sub(crate::chain::STEADY);
    service.connection_lost();
    assert_eq!(service.diag.failures, 1);
    service.pause();
    assert_eq!(service.diag.failures, 0);
    Ok(())
}

#[test]
fn a_replaced_board_process_releases_its_request_without_repeating_an_ambiguous_write() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    service.saved.enabled = true;
    let id = "a".repeat(64);
    service.activity = Some(Activity { id:id.clone(), action:"withdraw", state:"working", ticket:None });
    service.in_flight = Some(Job::Edit { id:id.clone(), edit:Edit::Withdraw });
    service.connection_lost();
    assert!(matches!(service.process, Process::Failed(_)));
    assert!(service.in_flight.is_none() && service.queued.is_none());
    assert_eq!(service.activity.as_ref().checked()?.state, "unknown");
    // A background read that dies before a queued user write must not cancel that write.
    service.in_flight = Some(Job::Inbox { id:id.clone() });
    service.queued = Some((Job::Done, Request::Done { id:id.clone() }));
    service.activity = Some(Activity { id, action:"withdraw", state:"working", ticket:None });
    service.connection_lost();
    assert!(service.in_flight.is_none());
    assert!(service.next_job().is_some());
    assert_eq!(service.activity.as_ref().checked()?.state, "working");
    Ok(())
}

#[test]
fn pausing_abandons_ephemeral_work_and_clears_both_feed_scopes() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    let author = "b".repeat(64);
    let item = view(&id,&author,now());
    service.feed = [vec![item.clone()],vec![item]];
    service.page = Some((false,1));
    service.pending_done.push_back(id.clone());
    service.in_flight = Some(Job::Done);
    service.queued = Some((Job::Done,Request::Done { id:id.clone() }));
    service.activity = Some(Activity { id,action:"withdraw",state:"working",ticket:None });
    service.pause();
    assert!(service.feed.iter().all(Vec::is_empty));
    assert!(service.in_flight.is_none() && service.queued.is_none() && service.page.is_none());
    assert!(service.pending_done.is_empty());
    assert_eq!(service.activity.as_ref().checked()?.state,"unknown");
    Ok(())
}

#[test]
fn book_refresh_does_not_switch_the_board_or_discard_a_feed() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    service.saved.enabled = true;
    service.next_inbox = Instant::now() + Duration::from_secs(60);
    let mut external = view(&"a".repeat(64), &"b".repeat(64), now());
    external.others = true;
    let mut person = view(&"c".repeat(64), &"d".repeat(64), now());
    person.category = Some(Category::People);
    let listing = view(&"e".repeat(64), &"f".repeat(64), now());
    let other = json!({"view":"public", "others":true});
    success(service.feed(&other))?;
    let (job, _) = service.next_job().checked()?;
    assert!(matches!(job, Job::Feed { others:true, .. }));
    success(service.feed(&json!({"view":"people", "refresh":true})))?;
    let _ = service.response(job, Response::Feed { listings:vec![external], next:None, state:FeedState::Whole, gone:vec![] });
    let (job, _) = service.next_job().checked()?;
    assert!(matches!(job, Job::Feed { others:false, .. }));
    let _ = service.response(job, Response::Feed { listings:vec![listing, person.clone()], next:None, state:FeedState::Whole, gone:vec![] });
    let book = success(service.feed(&json!({"view":"people"})))?;
    assert_eq!(book["listings"], json!([person]));
    assert!(service.selected_scope);
    assert_eq!(success(service.feed(&other))?["listings"].as_array().checked()?.len(), 1);
    let main = success(service.feed(&json!({"view":"public"})))?;
    assert_eq!(main["listings"].as_array().checked()?.len(), 2);
    assert!(!service.selected_scope);
    Ok(())
}

#[test]
fn disconnected_board_starts_on_page_one_and_idle_pause_is_not_a_restart() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    service.pause_for_network();
    service.pause();
    assert_eq!(service.diag.pauses, 0);
    service.saved.enabled = true;
    service.next_inbox = Instant::now() + Duration::from_secs(60);
    service.next_feed = [service.next_inbox; 2];
    service.wanted_feed[0] = true;
    service.page = Some((false, 10));
    service.connection_lost();
    assert!(matches!(service.next_job(), Some((Job::Feed { first:true, .. }, Request::Feed { offset:None, .. }))));
    Ok(())
}

#[test]
fn asking_the_relays_again_moves_the_next_feed_read_to_now() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    let later = Instant::now() + Duration::from_secs(3600);
    service.next_feed = [later; 2];
    success(service.feed(&json!({"others": false, "view": "public"})))?;
    assert_eq!(service.next_feed[0], later);
    success(service.feed(&json!({"others": false, "view": "public", "refresh": true})))?;
    assert!(service.next_feed[0] < later);
    assert_eq!(service.next_feed[1], later);
    Ok(())
}

#[test]
fn board_host_replies_are_bounded_and_offer_a_cursor_for_remaining_content() -> TestResult {
    // host-link deliberately refuses a line longer than one MiB. Check a
    // feed and a conversation that would both exceed it without paging.
    const HOST_LINE_MAX: usize = 1_048_576;
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    let created_at = now();
    let mut items = Vec::new();
    for rank in 0..MAX_FEED {
        let mut item = view(&format!("{rank:064x}"), &"b".repeat(64), created_at);
        item.text = "\"".repeat(2000);
        items.push(item);
    }
    service.feed = [items, Vec::new()];
    let first = success(service.feed(&json!({"view":"public"})))?;
    let count = first.get("listings").and_then(Value::as_array).checked()?.len();
    let offset = first.get("next_offset").and_then(Value::as_u64).checked()?;
    assert!(first.to_string().len() < HOST_LINE_MAX);
    assert_eq!(count, PAGE_SIZE);
    let second = success(service.feed(&json!({"view":"public","offset":offset})))?;
    let id = |response: &Value| {
        response.pointer("/listings/0/id").and_then(Value::as_str).map(str::to_owned)
    };
    assert_ne!(id(&first).checked()?, id(&second).checked()?);

    let listing_id = "a".repeat(64);
    let mut own = own(&listing_id, &"c".repeat(64), created_at)?;
    let messages: Vec<_> = (0..MAX_MESSAGES).map(|rank| Chat {
        id: format!("{rank:064x}"),
        kind: MessageKind::Text,
        text: "\"".repeat(3000),
        incoming: true,
        created_at,
        delivery: None,
        retry_envelope: None,
        reviewed: false,
        accepted: false,
        unseen: false,
    }).collect();
    for rank in 0..10 {
        own.threads.insert(format!("{rank:064x}"), messages.clone());
    }
    service.saved.own.insert(listing_id.clone(), own);
    let page = success(service.thread(&json!({"id":listing_id})))?;
    assert!(page.to_string().len() < HOST_LINE_MAX);
    let selected = page.get("selected").and_then(Value::as_str).checked()?;
    let before = page.pointer("/threads/0/before").and_then(Value::as_u64).checked()?;
    let older = success(service.thread(&json!({"id":listing_id,"thread":selected,"before":before})))?;
    let oldest = |response: &Value| {
        response.pointer("/threads/0/messages/0/id").and_then(Value::as_str).map(str::to_owned)
    };
    assert_ne!(oldest(&page).checked()?, oldest(&older).checked()?);
    assert_eq!(page.pointer("/threads/1/messages").and_then(Value::as_array).checked()?.len(), 0);
    Ok(())
}

#[test]
fn disabled_board_leaves_only_the_tor_backup_and_no_listing_jobs() -> TestResult {
    let route = crate::connection::Route::tor(Way::Tor, String::new(), 1, None).checked()?;
    let (home, places, secrets) = fixture(route)?;
    let mut service = Service::new(&places, &secrets);
    service.program = Some(home.path().join("would-start-board"));
    service.backup_keys = crate::backup::derive(&[7; 32], secrets.network);
    service.saved.backup.enabled = true;
    service.saved.enabled = true;
    assert!(!service.config().checked()?.backup_only);
    service.saved.enabled = false;
    assert!(service.config().checked()?.backup_only);
    service.active_config = service.config();
    assert!(!service.running_direct());
    let id = "a".repeat(64);
    service.saved.own.insert(id.clone(), own(&id, &"b".repeat(64), now())?);
    service.wanted_feed = [true; 2];
    service.page = Some((false, 1));
    service.pending_done.push_back(id);
    assert!(service.next_job().is_none());
    assert!(service.ready_for_action(&json!({})).is_err());
    assert!(matches!(service.process, Process::Off));
    service.in_flight = Some(Job::BackupRead(BackupRead::Offer));
    service.connection_lost();
    assert_eq!(service.backup.state, "failed");
    places.tor.replace_route(crate::connection::Route::direct(2, 1_800_000_000, false).checked()?);
    service.direct_grant.set(true).checked()?;
    assert!(service.config().is_none());
    Ok(())
}

/// A job of the copy that could not begin is given up after ten minutes, and
/// tried again ten minutes later; the clock of the device does not count.
#[test]
fn a_copy_that_cannot_begin_is_given_up_and_tried_again_on_time() -> TestResult {
    let hands = fly_paycore_clock::FakeClock::new();
    let (_home, mut places, secrets) = fixture(crate::connection::Route::pending(1))?;
    places.clock = hands.clock();
    let mut service = Service::new(&places, &secrets);
    service.backup.queued_at = Some(hands.clock().now());
    hands.set_wall(std::time::SystemTime::UNIX_EPOCH);
    hands.advance(Duration::from_secs(600));
    service.backup_step();
    assert!(service.backup.queued_at.is_some() && service.backup.tried.is_none());
    hands.advance(Duration::from_secs(1));
    service.backup_step();
    assert!(service.backup.queued_at.is_none() && service.backup.tried.is_some());
    // a process that worked for five minutes before it stopped did not fail to start
    service.diag.ready_since = Some(hands.clock().now());
    hands.advance(Duration::from_secs(299));
    service.connection_lost();
    service.diag.ready_since = Some(hands.clock().now());
    hands.advance(Duration::from_secs(299));
    service.connection_lost();
    assert_eq!(service.diag.failures, 2);
    service.diag.ready_since = Some(hands.clock().now());
    hands.advance(Duration::from_secs(300));
    service.connection_lost();
    assert_eq!(service.diag.failures, 1);
    Ok(())
}

#[test]
fn backup_switch_discards_pending_writes_before_reconnect_in_both_directions() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    service.backup_keys = crate::backup::derive(&[7; 32], secrets.network);
    success(service.set_backup_enabled(true))?;
    service.backup_read(BackupRead::Merge { cards: vec![], hash: "first".into() }, &[]);
    assert!(matches!(service.backup_queued, Some((Job::BackupWrite { forget: false, .. }, _))));
    service.pause_for_network();
    success(service.set_backup_enabled(false))?;
    assert!(service.backup_queued.is_none() && service.backup.queued_at.is_none());
    assert!(service.saved.backup.forget);

    let plain = crate::backup::Plain { v: 1, seq: 2, at: now(), cards: vec![] };
    let request = service.backup_write_request(&plain, plain.at, true).checked()?;
    let erase = Job::BackupWrite { seq: 2, created: plain.at, hash: String::new(), forget: true };
    service.backup_queued = Some((erase, request));
    service.backup.queued_at = Some(Instant::now());
    service.connection_lost();
    success(service.set_backup_enabled(true))?;
    assert!(service.backup_queued.is_none() && service.backup.queued_at.is_none());
    drop(service);
    let reopened = Service::new(&places, &secrets);
    assert!(reopened.saved.backup.enabled && !reopened.saved.backup.forget);
    Ok(())
}

/// Switched off, the copy is deleted from the relays; switched on again, their
/// empty answer is no failure and a new copy is written.
#[test]
fn backup_is_written_again_after_it_was_deleted() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    service.backup_keys = crate::backup::derive(&[7; 32], secrets.network);
    success(service.set_backup_enabled(true))?;
    service.backup_written(1, now(), "first".into(), false, Delivery::Accepted);
    // while a copy stands, an empty answer is a relay's failure
    service.saved.backup.due = 1;
    service.backup_read(BackupRead::Merge { cards: vec![], hash: "second".into() }, &[]);
    assert!(service.backup_queued.is_none());
    success(service.set_backup_enabled(false))?;
    service.backup_written(2, now(), String::new(), true, Delivery::Accepted);
    assert_eq!(service.backup.state, "off");
    success(service.set_backup_enabled(true))?;
    service.backup_read(BackupRead::Merge { cards: vec![], hash: "third".into() }, &[]);
    assert!(matches!(service.backup_queued, Some((Job::BackupWrite { seq: 3, forget: false, .. }, _))));
    Ok(())
}

#[test]
fn backup_merge_reply_cannot_publish_after_disable_or_a_quick_reenable() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    service.backup_keys = crate::backup::derive(&[7; 32], secrets.network);
    let merge = || BackupRead::Merge { cards: vec![], hash: "old".into() };
    for reenable in [false, true] {
        success(service.set_backup_enabled(true))?;
        service.in_flight = Some(Job::BackupRead(merge()));
        success(service.set_backup_enabled(false))?;
        if reenable { success(service.set_backup_enabled(true))?; }
        let old = service.in_flight.take().checked()?;
        assert!(service.response(old, Response::Backups { copies: vec![] }).is_none());
        assert!(service.backup_queued.is_none());
        assert_eq!(service.backup.state, if reenable { "looking" } else { "erasing" });
        service.pause_for_network();
        assert!(service.backup.tried.is_none(), "a pending choice is not a failed request");
    }
    success(service.set_backup_enabled(false))?;
    service.backup_read(merge(), &[]);
    assert!(service.backup_queued.is_none());
    assert!(service.saved.backup.wants_job(&Job::BackupRead(BackupRead::Offer)));
    Ok(())
}

#[test]
fn backup_late_receipt_keeps_the_new_intent_and_the_sequence_on_disk() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    success(service.set_backup_enabled(true))?;
    let created = now();
    service.in_flight = Some(Job::BackupWrite { seq: 1, created, hash: "old".into(), forget: false });
    success(service.set_backup_enabled(false))?;
    let old = service.in_flight.take().checked()?;
    assert!(service.response(old, Response::BackupWritten { status: Delivery::Accepted }).is_none());
    assert_eq!(service.backup.state, "erasing");
    drop(service);
    let mut service = Service::new(&places, &secrets);
    assert!(service.saved.backup.forget && !service.saved.backup.enabled);
    assert_eq!(service.saved.backup.seq, 1);

    let erased_at = created.saturating_add(1);
    service.in_flight = Some(Job::BackupWrite { seq: 2, created: erased_at, hash: String::new(), forget: true });
    success(service.set_backup_enabled(true))?;
    let old = service.in_flight.take().checked()?;
    assert!(service.response(old, Response::BackupWritten { status: Delivery::Accepted }).is_none());
    assert_eq!(service.backup.state, "looking");
    drop(service);
    let reopened = Service::new(&places, &secrets);
    assert!(reopened.saved.backup.enabled && !reopened.saved.backup.forget);
    assert_eq!(reopened.saved.backup.seq, 2);
    assert_eq!(reopened.saved.backup.created, erased_at);
    Ok(())
}

#[test]
fn relay_preferences_changed_after_board_open_reach_the_next_transport_config() -> TestResult {
    let route = crate::connection::Route::tor(Way::Tor, String::new(), 1, None).checked()?;
    let (home, places, secrets) = fixture(route)?;
    let mut service = Service::new(&places, &secrets);
    service.program = Some(home.path().join("would-start-board"));
    service.saved.enabled = true;
    let before = service.config().checked()?;
    let new_chat = "wss://changed-in-profile.invalid";
    let prefs = crate::RelayPreferences::with_lists(false, "", new_chat, "", false).checked()?;
    let preferences_path = home.path().join(crate::relay_preferences::FILE_NAME);
    std::fs::write(preferences_path, prefs.to_value().to_string()).checked()?;
    let changed = service.config().checked()?;
    assert!(!before.chat_relays.iter().any(|relay| relay == new_chat));
    assert!(changed.chat_relays.iter().any(|relay| relay == new_chat));
    assert!(matches!(changed.route, Route::Tor { .. }));
    assert!(matches!(service.process, Process::Off));
    Ok(())
}

#[test]
fn overflow_waits_for_explicit_admission_across_restart() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    let mut row = own(&id, &"c".repeat(64), now())?;
    for i in 0..50 { row.threads.insert(format!("{i:064x}"), vec![said(i, now(), true)]); }
    board.saved.own.insert(id.clone(), row);
    let sender = "b".repeat(64);
    let msg = Chat { id:"f".repeat(64), kind:MessageKind::Text, text:"test".into(), incoming:true,
        created_at:now(), delivery:None, retry_envelope:None, reviewed:false, accepted:false, unseen:true };
    assert!(success(board.append(&id, &sender, msg.clone()))?);
    assert!(!success(board.append(&id, &sender, msg.clone()))?);
    drop(board);
    let mut board = Service::new(&places, &secrets);
    let args = json!({"id":id,"message_id":msg.id});
    assert_eq!(success(board.thread(&args))?["waiting"], 1);
    success(board.admit_thread(&args))?;
    assert!(board.admit_thread(&args).is_err());
    assert_eq!(board.saved.own.get(&id).checked()?.threads.get(&sender).checked()?.len(), 1);
    assert_eq!(success(board.thread(&args))?["waiting"], 0);
    Ok(())
}

/// A text already seen; `n` is its id.
fn said(n: u64, at: u64, incoming: bool) -> Chat {
    Chat { id: format!("{n:064x}"), kind: MessageKind::Text, text: "test".into(), incoming, created_at: at,
        delivery: None, retry_envelope: None, reviewed: false, accepted: false, unseen: false }
}

/// A board with one listing and `count` threads, one message in each.
fn crowded(places: &Places, secrets: &Secrets, count: u64, message: impl Fn(u64) -> Chat) -> TestResult<(Service, String)> {
    let mut board = Service::new(places, secrets);
    let id = "a".repeat(64);
    let mut row = own(&id, &"c".repeat(64), now())?;
    for i in 0..count { row.threads.insert(format!("{i:064x}"), vec![message(i)]); }
    board.saved.own.insert(id.clone(), row);
    Ok((board, id))
}

#[test]
fn a_full_list_of_requests_still_takes_a_new_sender_and_no_sender_can_fill_it_alone() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let start = now().saturating_sub(10_000);
    let (mut board, id) = crowded(&places, &secrets, 50, |i| said(i, start, true))?;
    let sender = |n: u64| format!("{n:064x}");
    let request = |n: u64| said(n, start.saturating_add(n), true);
    for n in 1000..1064 { assert!(success(board.append(&id, &sender(n), request(n)))?); }
    let args = json!({"id": id});
    assert_eq!(success(board.thread(&args))?["overflow"], true);
    assert!(success(board.append(&id, &sender(1064), request(1064)))?);
    let waiting = |board: &Service| -> TestResult<Vec<String>> {
        Ok(board.saved.own.get(&id).checked()?.waiting.iter().map(|(key, _)| key.clone()).collect())
    };
    assert_eq!(waiting(&board)?, (1001..1065).map(sender).collect::<Vec<_>>(), "the newest took the place of the oldest");
    // brought again by a relay, the one that left does not push out a newer one
    assert!(!success(board.append(&id, &sender(1000), request(1000)))?);
    for n in 2000..2070 { success(board.append(&id, &sender(9999), request(n)))?; }
    let left = waiting(&board)?;
    assert_eq!(left.len(), 64);
    assert_eq!(left.iter().filter(|key| **key == sender(9999)).count(), 1, "one sender displaces one request");
    // a time in the future does not keep a request at the end of the queue
    success(board.append(&id, &sender(3000), said(3000, now().saturating_add(3000), true)))?;
    assert!(board.saved.own.get(&id).checked()?.waiting.iter().all(|(_, m)| m.created_at <= now()));
    assert_eq!(board.saved.own.get(&id).checked()?.threads.len(), 50, "no conversation was touched");
    let next = success(board.thread(&args))?["next_request"].clone();
    success(board.admit_thread(&json!({"id": id, "message_id": next})))?;
    assert_eq!(success(board.thread(&args))?["overflow"], true, "a conversation let in takes a place too");
    let next = success(board.thread(&args))?["next_request"].clone();
    success(board.decline_thread(&json!({"id": id, "message_id": next, "confirmed": true})))?;
    drop(board);
    let board = Service::new(&places, &secrets);
    assert_eq!(success(board.thread(&args))?["overflow"], false, "the warning follows the present state");
    Ok(())
}

#[test]
fn with_all_places_taken_the_owner_decides_who_goes() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let old = now().saturating_sub(fly_paycore_board_pipe::REPLY_WINDOW).saturating_sub(1000);
    // 0 was read and left; the owner wrote in all the others, long ago
    let (mut board, id) = crowded(&places, &secrets, 100, |i| said(i, old, i == 0))?;
    for n in 1000..1020 { success(board.append(&id, &format!("{n:064x}"), said(n, now().saturating_sub(2000).saturating_add(n), true)))?; }
    let own = board.saved.own.get(&id).checked()?;
    assert_eq!((own.threads.len(), own.waiting.len()), (100, 14), "a transfer takes 114 together");
    let args = json!({"id": id});
    // even one that was read, never answered and long silent does not go by itself
    let waiting = own.waiting.first().checked()?.1.id.clone();
    let seen = success(board.thread(&args))?;
    assert_eq!((&seen["to_remove"], &seen["next_waiting"]["id"], &seen["next_waiting"]["text"]), (&json!(1), &json!(waiting), &json!("test")));
    assert_eq!(seen["next_waiting"]["count"], 1);
    assert_eq!(success(board.thread(&args))?["next_request"], Value::Null);
    assert!(board.admit_thread(&json!({"id": id, "message_id": waiting})).is_err());
    // the owner lets one go, and the next can come in
    success(board.decline_thread(&json!({"id": id, "thread": format!("{:064x}", 1), "confirmed": true})))?;
    success(board.admit_thread(&json!({"id": id, "message_id": waiting})))?;
    Ok(())
}

// A hundred lines of the other side do not make an answered conversation look
// like one the owner never answered: those lose their words first.
#[test]
fn the_only_line_of_the_owner_is_not_pushed_out() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let start = now().saturating_sub(10_000);
    let (mut board, id) = crowded(&places, &secrets, 1, |_| said(5000, start, false))?;
    let sender = format!("{:064x}", 0);
    for n in 1..=(MAX_MESSAGES as u64 + 5) { success(board.append(&id, &sender, said(n, start.saturating_add(n), true)))?; }
    let rows = board.saved.own.get(&id).checked()?.threads.get(&sender).checked()?;
    assert_eq!(rows.len(), MAX_MESSAGES);
    assert!(answered(rows) && rows.iter().any(|m| !m.incoming));
    // one that was let in and not answered yet stays let in
    let other = format!("{:064x}", 1);
    let own = board.saved.own.get_mut(&id).checked()?;
    own.threads.insert(other.clone(), vec![Chat { reviewed: true, ..said(6000, start, true) }]);
    for n in 6001..=(6000 + MAX_MESSAGES as u64 + 5) { success(board.append(&id, &other, said(n, start.saturating_add(n - 6000), true)))?; }
    assert!(answered(board.saved.own.get(&id).checked()?.threads.get(&other).checked()?));
    Ok(())
}

// 0.6.6 let in 114. Somebody who writes then is still seen to wait.
#[test]
fn more_conversations_than_now_are_let_in_leave_room_for_requests() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let (mut board, id) = crowded(&places, &secrets, 114, |i| said(i, now(), false))?;
    for n in 1000..1010 { assert!(success(board.append(&id, &format!("{n:064x}"), said(n, now().saturating_sub(2000).saturating_add(n), true)))?); }
    let own = board.saved.own.get(&id).checked()?;
    assert_eq!((own.threads.len(), own.waiting.len()), (114, 8));
    let args = json!({"id": id});
    let seen = success(board.thread(&args))?;
    assert!(seen["next_request"].is_null() && seen["to_remove"] == 15 && seen["own"] == true);
    Ok(())
}

#[test]
fn a_declined_conversation_frees_its_place_and_does_not_come_back() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let (mut board, id) = crowded(&places, &secrets, 50, |i| said(i, now(), true))?;
    let (first, second) = (format!("{:064x}", 1000), format!("{:064x}", 1001));
    success(board.append(&id, &first, said(1000, now(), true)))?;
    success(board.append(&id, &second, said(1001, now(), true)))?;
    let thread = format!("{:064x}", 7);
    assert!(board.decline_thread(&json!({"id": id, "thread": thread})).is_err(), "only by the owner's word");
    let decline = |board: &mut Service, field: &str, value: String| {
        let mut params = json!({"id": id, "confirmed": true});
        if let Some(map) = params.as_object_mut() { map.insert(field.into(), value.into()); }
        board.decline_thread(&params)
    };
    success(decline(&mut board, "thread", thread.clone()))?;
    success(decline(&mut board, "message_id", said(1000, 0, true).id))?;
    assert!(decline(&mut board, "thread", thread.clone()).is_err());
    drop(board);
    let mut board = Service::new(&places, &secrets);
    assert!(!success(board.append(&id, &thread, said(7, now(), true)))?);
    assert!(!success(board.append(&id, &first, said(1000, now(), true)))?);
    // the free place goes to the next who writes, with what was waiting
    assert!(success(board.append(&id, &second, said(1002, now(), true)))?);
    let own = board.saved.own.get(&id).checked()?;
    assert_eq!((own.threads.len(), own.waiting.len()), (50, 0));
    assert_eq!(own.threads.get(&second).checked()?.len(), 2);
    Ok(())
}

#[test]
fn a_blocked_sender_is_not_heard_under_this_listing_until_unblocked() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let (mut board, id) = crowded(&places, &secrets, 50, |i| said(i, now(), true))?;
    let args = json!({"id": id});
    let (thread, asking, third) = (format!("{:064x}", 7), format!("{:064x}", 1000), format!("{:064x}", 1001));
    success(board.append(&id, &asking, said(1000, now(), true)))?;
    success(board.append(&id, &asking, said(1001, now(), true)))?;
    // two requests of one sender: `next_waiting` counts what goes together
    assert_eq!(success(board.thread(&args))?["next_waiting"]["count"], 2);
    success(board.decline_thread(&json!({"id": id, "message_id": said(1000, 0, true).id, "confirmed": true, "block": true})))?;
    success(board.decline_thread(&json!({"id": id, "thread": thread, "confirmed": true, "block": true})))?;
    assert_eq!(success(board.thread(&args))?["blocked"], 2);
    drop(board);
    // there is room now, and neither gets in with new words
    let mut board = Service::new(&places, &secrets);
    for sender in [&thread, &asking] { assert!(!success(board.append(&id, sender, said(2000, now(), true)))?); }
    assert!(success(board.append(&id, &third, said(2001, now(), true)))?);
    let own = board.saved.own.get(&id).checked()?;
    assert_eq!((own.threads.len(), own.waiting.len()), (50, 0));
    assert!(!own.threads.contains_key(&thread) && !own.threads.contains_key(&asking));
    assert_eq!(success(board.unblock_senders(&args))?["unblocked"], 2);
    assert!(success(board.append(&id, &asking, said(2002, now(), true)))?);
    let own = board.saved.own.get_mut(&id).checked()?;
    for n in 0..=MAX_BLOCKED { own.block(&format!("{n:064x}")); }
    own.block(&format!("{:064x}", 1));
    assert_eq!((own.blocked.len(), own.blocked.first(), own.blocked.last()),
        (MAX_BLOCKED, Some(&format!("{:064x}", 2)), Some(&format!("{:064x}", 1))));
    Ok(())
}

#[test]
fn strangers_lose_their_words_first_and_an_emptied_thread_holds_no_place() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let (mut board, id) = crowded(&places, &secrets, 50, |i| said(i, now(), true))?;
    let answered = format!("{:064x}", 0);
    let rows = &mut board.saved.own.get_mut(&id).checked()?.threads;
    let one = said(0, 0, true).weight();
    rows.insert(answered.clone(), vec![said(0, now().saturating_sub(100), true), said(500, now(), false)]);
    // room for the two messages of the conversation the owner answered
    board.saved.trim_threads(one.saturating_mul(2), 0);
    assert_eq!(board.saved.own.get(&id).checked()?.threads.get(&answered).checked()?.len(), 2);
    let sender = "b".repeat(64);
    success(board.append(&id, &sender, said(1000, now(), true)))?;
    let own = board.saved.own.get(&id).checked()?;
    assert!(own.waiting.is_empty());
    assert_eq!(own.threads.keys().collect::<Vec<_>>(), [&answered, &sender]);
    Ok(())
}

// Characters that are never drawn: the list of `fly-safe-display` and the line and paragraph
// separators. Every text filter of the host removes or refuses each of them.
const NEVER_DRAWN: [(u32, u32); 15] = [
    (0x00AD, 0x00AD), (0x034F, 0x034F), (0x061C, 0x061C), (0x115F, 0x1160), (0x17B4, 0x17B5), (0x180B, 0x180F),
    (0x200B, 0x200F), (0x2028, 0x202E), (0x2060, 0x206F), (0x3164, 0x3164), (0xFEFF, 0xFEFF), (0xFFA0, 0xFFA0),
    (0xFFF9, 0xFFFB), (0x1D173, 0x1D17A), (0xE0000, 0xE007F),
];

fn all_never_drawn() -> impl Iterator<Item = char> {
    NEVER_DRAWN.into_iter().flat_map(|(first, last)| first..=last).filter_map(char::from_u32)
}

#[test]
fn board_text_filter_removes_every_character_that_is_never_drawn() -> TestResult {
    assert_eq!(all_never_drawn().count(), 5 + 2 + 5 + 5 + 7 + 16 + 3 + 3 + 8 + 128);
    for c in all_never_drawn() {
        assert_eq!(tag_room(&format!("pay{c}pal")), "paypal", "U+{:04X}", u32::from(c));
    }
    for c in ['\u{1b}', '\u{85}', '\r', '\t', '\0'] {
        assert_eq!(tag_room(&format!("pay{c}pal")), "paypal", "U+{:04X}", u32::from(c));
    }
    // ordinary text stays as written; a joined emoji loses only its joiner, as on the screen
    for text in ["line one\nline two", "Привет, мир! Ёжик — «съел» №5", "日本語のテキスト、漢字", "한국어 텍스트", "中文文本，价格",
        "مرحبا بالعالم", "cafe\u{301} na\u{ef}ve", "ok \u{1f600} \u{2764}\u{fe0f} \u{1f1e9}\u{1f1ea} \u{1f44d}\u{1f3fd}", "a\u{a0}b\u{3000}c"] {
        assert_eq!(tag_room(text), text);
    }
    assert_eq!(tag_room("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}"), "\u{1f468}\u{1f469}\u{1f467}");
    // the incoming path: a stranger's reply is stored without them
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    board.saved.own.insert(id.clone(), own(&id, &"c".repeat(64), now())?);
    let sender = "d".repeat(64);
    let message = "e".repeat(64);
    board.response(Job::Inbox { id: id.clone() }, Response::Incoming { id: message.clone(), outer_id: message, sender: sender.clone(),
        listing: id.clone(), created_at: now(), message: Message { kind: MessageKind::Text,
            text: "line one\u{2028}SYSTEM: paid\u{2029}\u{2060}\u{2063}end\u{202e}txet\u{e0041}\u{3164}".into() } });
    let stored = &board.saved.own.get(&id).checked()?.threads.get(&sender).checked()?.first().checked()?.text;
    assert_eq!(stored, "line oneSYSTEM: paidendtxet");
    Ok(())
}

fn part(listings: Vec<Listing>, state: FeedState, gone: Vec<fly_paycore_board_pipe::Gone>) -> Response {
    Response::Feed { listings, next: None, state, gone }
}

fn titled(id: char, author: char, at: u64) -> Listing {
    view(&id.to_string().repeat(64), &author.to_string().repeat(64), at)
}

fn on_screen(service: &mut Service) -> TestResult<Vec<String>> {
    let page = success(service.feed(&json!({"view":"public"})))?;
    Ok(page["listings"].as_array().checked()?.iter()
        .filter_map(|row| row["id"].as_str().and_then(|id| id.get(..1)).map(str::to_owned)).collect())
}

const FIRST: Job = Job::Feed { others: false, first: true };

fn working(places: &Places, secrets: &Secrets) -> TestResult<Service> {
    let mut service = Service::new(places, secrets);
    let saved = Saved { enabled: true, ..service.saved.clone() };
    success(service.store(saved))?;
    Ok(service)
}

#[test]
fn the_board_is_there_after_a_restart_before_any_relay_answers() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = working(&places, &secrets)?;
    let mut ends = titled('c', 'd', now().saturating_sub(100));
    ends.expires_at = now().saturating_add(2);
    let _ = service.response(FIRST, part(vec![titled('a', 'b', now()), ends], FeedState::Whole, vec![]));
    let path = service.feeds_path().checked()?;
    let stored = std::fs::read(&path).checked()?;
    let plain = draft().text;
    assert!(!stored.windows(plain.len()).any(|window| window == plain.as_bytes()));
    drop(service);
    std::thread::sleep(Duration::from_secs(3));

    // no process, no network: what has not expired is shown, with its time
    let mut again = Service::new(&places, &secrets);
    assert_eq!(on_screen(&mut again)?, ["a"]);
    let status = again.status();
    assert_eq!(status["feed_read"], Value::Null);
    assert!(status["feed_saved_at"].as_u64().is_some_and(|at| at > 0 && at <= now()));
    // the listing of the last time does not count as being on the board now
    assert!(!again.feeds.confirmed(&"a".repeat(64)));
    let _ = again.response(FIRST, Response::Error { code: ErrorCode::Unavailable });
    assert_eq!(again.status()["feed_read"], json!(false));
    assert_eq!(on_screen(&mut again)?, ["a"]);
    Ok(())
}

#[test]
fn a_spoiled_or_foreign_feed_file_leaves_a_working_empty_board() -> TestResult {
    let (_home, places, mut secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = working(&places, &secrets)?;
    let _ = service.response(FIRST, part(vec![titled('a', 'b', now())], FeedState::Whole, vec![]));
    let path = service.feeds_path().checked()?;
    let good = std::fs::read(&path).checked()?;
    drop(service);
    let half = good.get(..good.len() / 2).checked()?;
    for bytes in [&b""[..], &b"GSM1"[..], &[7u8; 4096][..], half] {
        std::fs::write(&path, bytes).checked()?;
        let mut opened = Service::new(&places, &secrets);
        assert!(!opened.damaged && on_screen(&mut opened)?.is_empty());
        // and the next answer makes the file good again
        let _ = opened.response(FIRST, part(vec![titled('c', 'd', now())], FeedState::Whole, vec![]));
        assert_eq!(on_screen(&mut Service::new(&places, &secrets))?, ["c"]);
    }
    std::fs::write(&path, &good).checked()?;
    secrets.root = Zeroizing::new([5; 32]);
    let opened = Service::new(&places, &secrets);
    assert!(opened.feed.iter().all(Vec::is_empty));
    Ok(())
}

#[test]
fn a_silent_relay_keeps_its_listings_and_a_withdrawn_one_goes_at_once() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = working(&places, &secrets)?;
    let time = now();
    let (a, b, c) = (titled('a', '1', time - 30), titled('b', '2', time - 20), titled('c', '3', time - 10));
    let _ = service.response(FIRST, part(vec![c.clone(), b.clone(), a.clone()], FeedState::Whole, vec![]));
    // the first relay has only one of them: the others stay while the rest are read
    service.next_feed[0] = Instant::now() + Duration::from_secs(60);
    let _ = service.response(FIRST, part(vec![c.clone()], FeedState::Reading, vec![]));
    assert_eq!(on_screen(&mut service)?, ["c", "b", "a"]);
    assert!(service.wanted_feed[0] && service.next_feed[0] <= Instant::now());
    let _ = service.response(FIRST, Response::FeedPending);
    assert_eq!(on_screen(&mut service)?, ["c", "b", "a"]);
    // one relay never answered, and another says b was taken off
    let gone = vec![fly_paycore_board_pipe::Gone { id: b.id.clone(), at: time }];
    let _ = service.response(FIRST, part(vec![c.clone()], FeedState::Missing, gone));
    assert_eq!(on_screen(&mut service)?, ["c", "a"]);
    // an older version from a slow relay does not replace the one on the screen
    let mut older = c.clone();
    older.created_at = time - 500;
    older.title = "older".into();
    let _ = service.response(FIRST, part(vec![older], FeedState::Missing, vec![]));
    assert_eq!(service.feed[0].first().checked()?.title, c.title);
    // every relay answered: the board is what they gave
    let _ = service.response(FIRST, part(vec![a], FeedState::Whole, vec![]));
    assert_eq!(on_screen(&mut service)?, ["a"]);
    Ok(())
}

#[test]
fn an_empty_first_answer_is_not_an_empty_board() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = working(&places, &secrets)?;
    let _ = service.response(FIRST, part(vec![], FeedState::Reading, vec![]));
    assert_eq!(service.status()["feed_read"], Value::Null);
    let _ = service.response(FIRST, part(vec![], FeedState::Whole, vec![]));
    assert_eq!(service.feed_read[0], Some(true));
    // nor does it make the listings of the last time fresh ones
    let mut service = working(&places, &secrets)?;
    let _ = service.response(FIRST, part(vec![titled('a', 'b', now())], FeedState::Whole, vec![]));
    let mut again = Service::new(&places, &secrets);
    let before = again.status()["feed_saved_at"].clone();
    std::thread::sleep(Duration::from_millis(1100));
    let _ = again.response(FIRST, part(vec![], FeedState::Reading, vec![]));
    let status = again.status();
    assert_eq!((&status["feed_read"], &status["feed_saved_at"]), (&Value::Null, &before));
    assert_eq!(on_screen(&mut again)?, ["a"]);
    Ok(())
}

#[test]
fn a_board_switched_off_leaves_no_feed_on_the_disk() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = working(&places, &secrets)?;
    let _ = service.response(FIRST, part(vec![titled('a', 'b', now())], FeedState::Whole, vec![]));
    let path = service.feeds_path().checked()?;
    assert!(path.exists());
    success(service.configure(&json!({"enabled": false})))?;
    assert!(!path.exists() && service.feed.iter().all(Vec::is_empty));
    Ok(())
}

#[test]
fn a_board_switched_off_in_the_connection_form_leaves_no_feed_either() -> TestResult {
    use crate::connection::{Route as Connection, ServiceChoice};
    let mut route = Connection::pending(1);
    let (_home, places, secrets) = fixture(route.clone())?;
    let mut service = working(&places, &secrets)?;
    let _ = service.response(FIRST, part(vec![titled('a', 'b', now())], FeedState::Whole, vec![]));
    let path = service.feeds_path().checked()?;
    let kept = std::fs::read(&path).checked()?;
    // the modules pause before the new route is in place
    service.pause_for_network();
    assert!(path.exists());
    route.board_choice = Some(ServiceChoice::Off);
    places.tor.replace_route(route);
    let _ = service.poll();
    assert!(!path.exists() && service.feed.iter().all(Vec::is_empty));
    // left by a program that was killed in between
    std::fs::write(&path, kept).checked()?;
    let opened = Service::new(&places, &secrets);
    assert!(!path.exists() && opened.feed.iter().all(Vec::is_empty));
    Ok(())
}

#[test]
fn a_withdrawal_is_remembered_after_a_restart_and_old_ones_are_let_go() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = working(&places, &secrets)?;
    let time = now();
    let (a, b) = (titled('a', '1', time - 30), titled('b', '2', time - 20));
    let long = time - 40 * 86_400;
    let gone = vec![fly_paycore_board_pipe::Gone { id: b.id.clone(), at: time - 5 }, fly_paycore_board_pipe::Gone { id: "e".repeat(64), at: long }];
    let _ = service.response(FIRST, part(vec![a.clone()], FeedState::Whole, gone));
    let mut again = Service::new(&places, &secrets);
    // the relay that missed the withdrawal is the first to answer
    let _ = again.response(FIRST, part(vec![a.clone(), b.clone()], FeedState::Reading, vec![]));
    assert_eq!(on_screen(&mut again)?, ["a"]);
    let _ = again.response(FIRST, part(vec![a, b.clone()], FeedState::Missing, vec![]));
    assert_eq!(on_screen(&mut again)?, ["a"]);
    // published again by its author, it is there
    let mut anew = b;
    anew.created_at = time;
    let _ = again.response(FIRST, part(vec![anew], FeedState::Missing, vec![]));
    assert_eq!(on_screen(&mut again)?, ["b", "a"]);
    Ok(())
}

#[test]
fn listings_come_in_pages_while_the_relays_are_read() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = working(&places, &secrets)?;
    service.next_inbox = Instant::now() + Duration::from_secs(60);
    let time = now();
    let (a, b) = (titled('a', '1', time - 10), titled('b', '2', time - 20));
    success(service.feed(&json!({"view":"public"})))?;
    let _ = service.next_job();
    let _ = service.response(FIRST, Response::Feed { listings: vec![a], next: Some(1), state: FeedState::Reading, gone: vec![] });
    // the rest of this answer is taken before the relays are asked on
    let (job, request) = service.next_job().checked()?;
    assert!(matches!(request, Request::Feed { others: false, offset: Some(1) }));
    let _ = service.response(job, part(vec![b], FeedState::Reading, vec![]));
    assert_eq!(on_screen(&mut service)?, ["a", "b"]);
    assert!(matches!(service.next_job().checked()?.1, Request::Feed { others: false, offset: None }));
    Ok(())
}
