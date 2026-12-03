//! Local checks for the board service without spawning a network helper.
use super::*;
use crate::checked::{Checked, TestFailure, TestResult};
use fly_paycore_board_pipe::Category;
use zeroize::Zeroizing;

fn fixture(route: crate::connection::Route) -> TestResult<(tempfile::TempDir, Places, Secrets)> {
    let home = tempfile::tempdir().checked()?;
    let places = Places {
        profile: home.path().join("profile"),
        guard_root: home.path().join("guard"),
        previous_guard_root: None,
        nostr: None,
        chain: None,
        onion: None,
        device_key: None,
        tor: crate::chain::TorSet::managed(route),
    };
    let secrets = Secrets {
        network: crate::profile::Network::Automated,
        seed: Zeroizing::new(Vec::new()),
        root: Zeroizing::new([7; 32]),
        guard_wrap: Zeroizing::new([8; 32]),
        instance: [9; 16],
        account: 0,
        backup_pending: false,
    };
    Ok((home, places, secrets))
}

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

    places.tor.replace_route(crate::connection::Route::direct(2, 1, false).checked()?);
    assert!(service.config().is_none());
    assert_eq!(service.status().get("phase").and_then(Value::as_str), Some("consent"));
    assert!(service.configure(&json!({"direct_allowed":true})).is_err());
    assert!(!service.saved.direct_allowed);
    // Persist the explicit grant while isolated from any helper launch.
    service.program = None;
    success(service.configure(&json!({"direct_allowed":true,"confirmed":true})))?;
    let mut reopened = Service::new(&places, &secrets);
    assert!(reopened.saved.enabled && reopened.saved.direct_allowed);
    reopened.program = None;
    success(reopened.configure(&json!({"enabled":false})))?;
    let disabled = Service::new(&places, &secrets);
    assert!(!disabled.saved.enabled && !disabled.saved.direct_allowed);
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
    assert_eq!(success(service.seen(&json!({"id":id,"thread":sender})))?, json!({"unseen":0}));
    assert_eq!(service.status().get("unseen"), Some(&json!(0)));
    // a listing whose owner does not want to hear of replies counts none
    let third = "2".repeat(64);
    assert!(service.response(Job::Inbox { id:id.clone() }, incoming(&id, &sender, &third, &third)).is_some());
    assert_eq!(service.status().get("unseen"), Some(&json!(1)));
    service.saved.own.get_mut(&id).checked()?.notifications = false;
    assert_eq!(service.status().get("unseen"), Some(&json!(0)));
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
    assert_eq!(success(service.seen(&json!({"id":id})))?, json!({"unseen":0}));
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
    service.activity = Some(Activity { id:id.clone(), action:"withdraw", state:"working" });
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
    reopened.activity = Some(Activity { id:id.clone(), action:"withdraw", state:"working" });
    reopened.published(&id, Edit::Withdraw, sold.clone(), Delivery::Accepted, None);
    assert!(!reopened.saved.own.get(&id).checked()?.archived);
    assert_eq!(reopened.activity.as_ref().checked()?.state,"unknown");
    sold.created_at = sold.created_at.saturating_add(2);
    reopened.published(&id, Edit::Withdraw, sold, Delivery::Accepted, Some(Delivery::Accepted));
    assert!(reopened.saved.own.get(&id).checked()?.archived);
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
    service.activity = Some(Activity { id,action:"withdraw",state:"working" });
    service.pause();
    assert!(service.feed.iter().all(Vec::is_empty));
    assert!(service.in_flight.is_none() && service.queued.is_none() && service.page.is_none());
    assert!(service.pending_done.is_empty());
    assert_eq!(service.activity.as_ref().checked()?.state,"unknown");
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
