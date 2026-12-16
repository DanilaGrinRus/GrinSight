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
    let check = |event: &Listing, t| renewal_due(&cards, std::slice::from_ref(event), t);
    assert!(renewal_due(&cards, &[], time).is_none());
    assert_eq!(check(&record, time).as_deref(), Some("card"));
    assert!(check(&record, time + 1).is_none());
    record.others = true;
    assert!(check(&record, time).is_none());
    record.others = false;
    record.event_id = "b".repeat(64);
    assert!(check(&record, time).is_none());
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
        created_at: at.saturating_add(i), delivery: None, retry_envelope: None, reviewed: false, unseen: false,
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
            delivery: Some(Delivery::Unknown), retry_envelope: Some("saved".into()), reviewed: false, unseen: false,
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
fn fresh_board_waits_for_its_route_and_cannot_override_an_existing_choice() -> TestResult {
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
    places.tor.replace_route(tor.select_profile(crate::connection::RouteProfile::Address, 3, 10).checked()?);
    assert!(board.config().is_none());
    assert_eq!(board.status().get("phase").and_then(Value::as_str), Some("consent"));
    places.tor.replace_route(crate::connection::Route::direct(4, 1, false).checked()?);
    assert!(board.config().is_none());
    places.tor.replace_route(tor.select_profile(crate::connection::RouteProfile::AllTor, 5, 10).checked()?);
    assert!(matches!(board.config().map(|c| c.route), Some(Route::Tor { .. })));
    board.program = None;
    success(board.configure(&json!({"enabled":false})))?;
    assert!(initialize_new(settings(&places, &secrets).checked()?).is_err());
    assert!(!Service::new(&places, &secrets).saved.enabled);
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
    }
    places.tor.replace_route(tor.select_profile(crate::connection::RouteProfile::AllTor, 4, 10).checked()?);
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
    // 0.5.0: the reply waits as unseen until its conversation is on screen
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
    // 0.5.0: the author's reply to a saved listing is unseen until shown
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
    let _ = service.response(job, Response::Feed { listings:vec![external], next:None });
    let (job, _) = service.next_job().checked()?;
    assert!(matches!(job, Job::Feed { others:false, .. }));
    let _ = service.response(job, Response::Feed { listings:vec![listing, person.clone()], next:None });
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
    for i in 0..50 { row.threads.insert(format!("{i:064x}"), Vec::new()); }
    board.saved.own.insert(id.clone(), row);
    let sender = "b".repeat(64);
    let msg = Chat { id:"f".repeat(64), kind:MessageKind::Text, text:"test".into(), incoming:true,
        created_at:now(), delivery:None, retry_envelope:None, reviewed:false, unseen:true };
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

fn sec_probe_chat(id: String, text: String) -> Chat {
    Chat { id, kind: MessageKind::Text, text, incoming: true, created_at: now(), delivery: None,
        retry_envelope: None, reviewed: false, unseen: true }
}

// SECURITY PROBE (audit 16.12.2026): report-12 A1 — replies of strangers to an own listing fill the
// 16 MiB board snapshot; afterwards nothing that grows the snapshot is saved. The bulk of the spam
// is placed in memory (the same state the real path builds), the last messages go the real way
// through `response(Job::Inbox, Response::Incoming)`.
#[test]
fn sec_probe_board_store_fills_from_stranger_replies() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    board.saved.enabled = true;
    board.saved.own.insert(id.clone(), own(&id, &"c".repeat(64), now())?);
    let body = "x".repeat(4096);
    let mut counter = 0u64;
    let mut next_id = || { counter += 1; format!("{counter:064x}") };
    // 37 strangers x 100 messages of 4096 bytes, set directly
    for sender in 0..37u32 {
        let key = format!("{:064x}", 0x1000 + sender);
        let rows = (0..MAX_MESSAGES).map(|_| sec_probe_chat(next_id(), body.clone())).collect();
        board.saved.own.get_mut(&id).checked()?.threads.insert(key, rows);
    }
    // then one more stranger at a time, until six more messages would not fit (a debug build
    // seals 16 MiB slowly, so only the last messages take the real path)
    let filled = serde_json::to_vec(&board.saved).checked()?.len();
    let per_message = filled / 3700 + 1;
    let room = (MAX_STORE - 44).saturating_sub(filled) / per_message;
    let direct = room.saturating_sub(6);
    for n in 0..direct {
        let key = format!("{:064x}", 0x1100 + n / MAX_MESSAGES);
        board.saved.own.get_mut(&id).checked()?.threads.entry(key).or_default().push(sec_probe_chat(next_id(), body.clone()));
    }
    let plain = serde_json::to_vec(&board.saved).checked()?.len();
    println!("PROBE board_store prefilled threads={} messages={} bytes_per_message={per_message} snapshot_json_bytes={plain} max_store={MAX_STORE}",
        board.saved.own.get(&id).checked()?.threads.len(), 3700 + direct);
    // the real path from here on: one stranger key per 100 messages
    let mut accepted = 0u32;
    let mut failed_at = None;
    for n in 0..40u32 {
        let sender = format!("{:064x}", 0x2000 + n / 100);
        let message = next_id();
        let before = board.pending_done.len();
        let _ = board.response(Job::Inbox { id: id.clone() }, Response::Incoming {
            id: message.clone(), outer_id: message.clone(), sender, listing: id.clone(), created_at: now(),
            message: Message { kind: MessageKind::Text, text: body.clone() },
        });
        if board.pending_done.len() == before { failed_at = Some(n); break; }
        accepted += 1;
    }
    let own_row = board.saved.own.get(&id).checked()?;
    let total: usize = own_row.threads.values().map(Vec::len).sum();
    let plain = serde_json::to_vec(&board.saved).checked()?.len();
    println!("PROBE board_store real_path_accepted={accepted} first_refused_at={failed_at:?} threads={} messages={total} snapshot_json_bytes={plain}",
        own_row.threads.len());
    // The sender chooses the length of a reply, so the rest can be filled to the byte: one short
    // reply measures what a message costs beside its text, the next one takes all that is left.
    let spammer = format!("{:064x}", 0x2000);
    let limit = MAX_STORE - 44;
    let mut send = |board: &mut Service, text: String| -> TestResult<(bool, usize)> {
        let message = next_id();
        let before = board.pending_done.len();
        let _ = board.response(Job::Inbox { id: id.clone() }, Response::Incoming {
            id: message.clone(), outer_id: message, sender: spammer.clone(), listing: id.clone(), created_at: now(),
            message: Message { kind: MessageKind::Text, text },
        });
        Ok((board.pending_done.len() > before, serde_json::to_vec(&board.saved).checked()?.len()))
    };
    let (short_kept, after_short) = send(&mut board, "y".into())?;
    let cost = after_short - plain - 1;
    let left = limit - after_short;
    let (exact_kept, after_exact) = send(&mut board, "y".repeat(left.saturating_sub(cost)))?;
    println!("PROBE board_store exact_fill short_kept={short_kept} cost_beside_text={cost} left_before={left} exact_kept={exact_kept} snapshot_json_bytes={after_exact} limit={limit} bytes_left={}",
        limit - after_exact);
    // an honest short reply from a new buyer
    let honest = "e".repeat(64);
    let before = board.pending_done.len();
    let event = board.response(Job::Inbox { id: id.clone() }, incoming(&id, &"d".repeat(64), &honest, &honest));
    let kept = board.saved.own.get(&id).checked()?.threads.contains_key(&"d".repeat(64));
    println!("PROBE board_store honest_reply event={} stored={kept} marked_done={} (not marked done: the relay helper offers it again)",
        event.is_some(), board.pending_done.len() > before);
    // what the owner can still do
    let first_thread = board.saved.own.get(&id).checked()?.threads.keys().next().cloned().checked()?;
    let off = board.configure(&json!({"enabled":false}));
    println!("PROBE board_store owner_configure_enabled_false={:?}", off.as_ref().map(|_| "ok").map_err(|e| e.kind));
    let mut small = board.saved.clone();
    small.hidden.insert("f".repeat(64));
    println!("PROBE board_store store_with_one_more_hidden_id={:?}", board.store(small).map_err(|e| e.kind));
    let out = Chat { incoming: false, unseen: false, ..sec_probe_chat("9".repeat(64), "ok".into()) };
    println!("PROBE board_store owner_own_reply_in_a_short_thread={:?}", board.append(&id, &spammer, out).map_err(|e| e.kind));
    let mut notify = board.saved.clone();
    notify.own.get_mut(&id).checked()?.notifications = false;
    println!("PROBE board_store store_with_notifications_off={:?}", board.store(notify).map_err(|e| e.kind));
    // changes that make the snapshot smaller still pass: one message read...
    let first_message = board.saved.own.get(&id).checked()?.threads.get(&first_thread).checked()?[0].id.clone();
    let seen = board.seen(&json!({"id":id,"thread":first_thread,"messages":[first_message]}));
    let after_seen = serde_json::to_vec(&board.saved).checked()?.len();
    println!("PROBE board_store owner_seen_one_message={:?} bytes_left_after={}", seen.as_ref().map(|_| "ok").map_err(|e| e.kind), limit - after_seen);
    // ...and the owner's reply in a thread of 100 messages, which puts out the oldest one
    let out = Chat { incoming: false, unseen: false, ..sec_probe_chat("8".repeat(64), "ok".into()) };
    let full = board.append(&id, &first_thread, out).map_err(|e| e.kind);
    let after_full = serde_json::to_vec(&board.saved).checked()?.len();
    println!("PROBE board_store owner_own_reply_in_a_full_thread={full:?} bytes_left_after={}", limit - after_full);
    drop(board);
    let reopened = Service::new(&places, &secrets);
    let total: usize = reopened.saved.own.get(&id).map(|own| own.threads.values().map(Vec::len).sum()).unwrap_or(0);
    println!("PROBE board_store after_restart damaged={} enabled={} messages_on_disk={total}", reopened.damaged, reopened.saved.enabled);
    Ok(())
}

// SECURITY PROBE (audit 16.12.2026): report-12 A5 — with 50 threads and 64 waiting requests the
// next reply of a new sender is acknowledged to the relay helper and kept nowhere.
#[test]
fn sec_probe_board_request_queue_overflow_drops_acknowledged_replies() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    let mut row = own(&id, &"c".repeat(64), now())?;
    for i in 0..MAX_THREADS { row.threads.insert(format!("{i:064x}"), Vec::new()); }
    board.saved.own.insert(id.clone(), row);
    let mut results = Vec::new();
    for n in 0..(MAX_REQUESTS + 3) {
        let sender = format!("{:064x}", 0x5000 + n);
        let message = format!("{:064x}", 0x9000 + n);
        let before = board.pending_done.len();
        let event = board.response(Job::Inbox { id: id.clone() }, incoming(&id, &sender, &message, &message));
        let own_row = board.saved.own.get(&id).checked()?;
        let kept = own_row.waiting.iter().any(|(_, m)| m.id == message) || own_row.threads.contains_key(&sender);
        if n + 1 >= MAX_REQUESTS {
            results.push(format!("n={} event={} kept={kept} acknowledged={} waiting={} overflow={}", n + 1,
                event.is_some(), board.pending_done.len() > before, own_row.waiting.len(), own_row.overflow));
        }
    }
    for line in results { println!("PROBE board_overflow {line}"); }
    // the owner frees a place; the lost reply does not come back by itself
    let first = board.saved.own.get(&id).checked()?.waiting[0].1.id.clone();
    success(board.admit_thread(&json!({"id":id,"message_id":first})))?;
    let lost = format!("{:064x}", 0x9000 + MAX_REQUESTS + 2);
    let own_row = board.saved.own.get(&id).checked()?;
    let anywhere = own_row.waiting.iter().any(|(_, m)| m.id == lost) || own_row.threads.values().flatten().any(|m| m.id == lost);
    println!("PROBE board_overflow after_admit waiting={} overflow_flag={} lost_reply_present={anywhere} acknowledged_total={}",
        own_row.waiting.len(), own_row.overflow, board.pending_done.len());
    Ok(())
}

// SECURITY PROBE (audit 16.12.2026): report-12 A3 — on a profile that never wrote or saw a copy,
// an empty relay answer followed by a merge read queues a write of copy 1 holding only the fresh book.
#[test]
fn sec_probe_board_backup_fresh_copy_is_written_after_empty_answer() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut service = Service::new(&places, &secrets);
    service.backup_keys = crate::backup::derive(&[7; 32], secrets.network);
    let keys = crate::backup::derive(&[7; 32], secrets.network).checked()?;
    // what lies on the relays from the old device: copy 9 with three contacts
    let card = |n: &str, k: char| crate::backup::Card { n: n.into(), k: k.to_string().repeat(64), a: String::new() };
    let old = crate::backup::Plain { v: 1, seq: 9, at: now() - 86400, cards: vec![card("Alice", '1'), card("Bob", '2'), card("Carol", '3')] };
    let old_sealed = crate::backup::seal(&keys, &old).checked()?;
    success(service.set_backup_enabled(true))?;
    // first look: only the relay without the copy answered
    service.backup_read(BackupRead::Offer, &[]);
    println!("PROBE backup offer_with_empty_answer state={} looked={} seen_seq={} saved_seq={}",
        service.backup.state, service.backup.looked, service.backup.seen_seq, service.saved.backup.seq);
    // the restored wallet has one new contact; the merge read is again answered empty
    service.backup_read(BackupRead::Merge { cards: vec![card("New", '4')], hash: "h".into() }, &[]);
    match &service.backup_queued {
        Some((Job::BackupWrite { seq, created, forget, .. }, Request::BackupWrite { content, created_at, .. })) => {
            let written = crate::backup::open(&keys, content).checked()?;
            println!("PROBE backup merge_with_empty_answer state={} queued_write seq={seq} forget={forget} created_at={created_at} job_created={created} cards={:?}",
                service.backup.state, written.cards.iter().map(|c| c.n.as_str()).collect::<Vec<_>>());
            println!("PROBE backup old_copy seq={} created_at={} cards=3; new copy created_at is later: {} (replaceable event: the later one wins on a relay)",
                old.seq, old.at, *created_at > old.at);
        }
        _ => println!("PROBE backup merge_with_empty_answer state={} queued_write=none", service.backup.state),
    }
    // control: the same merge when the old copy is in the answer
    let mut control = Service::new(&places, &secrets);
    control.backup_keys = crate::backup::derive(&[7; 32], secrets.network);
    control.backup_read(BackupRead::Merge { cards: vec![card("New", '4')], hash: "h".into() },
        &[fly_paycore_board_pipe::BackupCopy { content: old_sealed.clone(), created_at: old.at }]);
    if let Some((_, Request::BackupWrite { content, .. })) = &control.backup_queued {
        let written = crate::backup::open(&keys, content).checked()?;
        println!("PROBE backup control_with_old_copy_in_answer seq={} cards={}", written.seq, written.cards.len());
    }
    // control: the copy was seen once in this session, then an empty answer
    let mut seen = Service::new(&places, &secrets);
    seen.backup_keys = crate::backup::derive(&[7; 32], secrets.network);
    seen.backup_read(BackupRead::Offer, &[fly_paycore_board_pipe::BackupCopy { content: old_sealed, created_at: old.at }]);
    seen.backup_read(BackupRead::Merge { cards: vec![card("New", '4')], hash: "h".into() }, &[]);
    println!("PROBE backup control_seen_then_empty state={} queued_write={}", seen.backup.state, seen.backup_queued.is_some());
    Ok(())
}

const SEC_PROBE_CHARS: &[(u32, &str)] = &[
    (0x2028, "line separator"), (0x2029, "paragraph separator"),
    (0x2060, "word joiner"), (0x2061, "function application"), (0x2062, "invisible times"), (0x2063, "invisible separator"),
    (0x2064, "invisible plus"), (0x2065, "unassigned format"),
    (0x202A, "LRE"), (0x202B, "RLE"), (0x202C, "PDF"), (0x202D, "LRO"), (0x202E, "RLO"),
    (0x2066, "LRI"), (0x2067, "RLI"), (0x2068, "FSI"), (0x2069, "PDI"),
    (0x200B, "zero width space"), (0x200E, "LRM"), (0x061C, "arabic letter mark"), (0xFEFF, "BOM"),
    (0x206A, "inhibit symmetric swapping"), (0x206F, "nominal digit shapes"),
    (0x00AD, "soft hyphen"), (0x034F, "combining grapheme joiner"), (0x115F, "hangul filler"), (0x180E, "mongolian vowel separator"),
    (0x3164, "hangul filler 3164"), (0xFFA0, "halfwidth hangul filler"), (0xFFF9, "interlinear anchor"),
    (0x1D173, "musical begin beam"), (0xE0001, "language tag"), (0xE0041, "tag latin A"),
    (0x0085, "NEL (Cc)"), (0x001B, "ESC (Cc)"), (0x000A, "LF (Cc)"),
];

// SECURITY PROBE (audit 16.12.2026): report-cross 1.3 — which invisible, line-breaking and
// direction characters pass the board's filter `tag_room` (titles, texts and incoming replies).
#[test]
fn sec_probe_board_tag_room_invisible_characters() -> TestResult {
    let mut passed = Vec::new();
    let mut removed = Vec::new();
    for (code, label) in SEC_PROBE_CHARS {
        let c = char::from_u32(*code).checked()?;
        let out = tag_room(&format!("pay{c}pal"));
        let through = out.contains(c);
        println!("PROBE filter tag_room U+{code:04X} {label}: {}", if through { "PASSES" } else { "removed" });
        if through { passed.push(format!("U+{code:04X}")) } else { removed.push(format!("U+{code:04X}")) }
    }
    println!("PROBE filter tag_room passes=[{}]", passed.join(" "));
    println!("PROBE filter tag_room removes=[{}]", removed.join(" "));
    // the incoming path: a stranger's reply is stored with these characters
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let id = "a".repeat(64);
    board.saved.own.insert(id.clone(), own(&id, &"c".repeat(64), now())?);
    let sender = "d".repeat(64);
    let message = "e".repeat(64);
    board.response(Job::Inbox { id: id.clone() }, Response::Incoming { id: message.clone(), outer_id: message, sender: sender.clone(),
        listing: id.clone(), created_at: now(), message: Message { kind: MessageKind::Text,
            text: "line one\u{2028}SYSTEM: paid\u{2029}\u{2060}\u{2063}end\u{202e}txet".into() } });
    let stored = &board.saved.own.get(&id).checked()?.threads.get(&sender).checked()?[0].text;
    println!("PROBE filter stored_incoming_reply escaped={}", stored.escape_unicode().to_string()
        .replace("\\u{", "<U+").replace('}', ">"));
    println!("PROBE filter stored_incoming_reply debug={stored:?}");
    Ok(())
}
