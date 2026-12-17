//! Drive the host queue and helper response boundary without a network or a wallet.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use fly_paycore_board_pipe::{Photo, MAX_FRAME, MAX_PHOTOS, MAX_PHOTO_BYTES, PHOTO_HOSTS};

#[test]
fn photo_preflight_counts_json_bytes_and_all_image_tags() {
    let [host, _] = PHOTO_HOSTS;
    let mut item = draft();
    item.text = "📷".repeat(1800);
    assert!(super::super::photos::fits_event(&item, "en", 0, host));
    assert!(!super::super::photos::fits_event(&item, "en", 5, host));
    item.text = "я".repeat(1800);
    assert!(super::super::photos::fits_event(&item, "ru", 5, host));
}

fn sample(host: &str) -> (Photo, String) {
    let data = [0xff, 0xd8, 0xff, 1, 2, 3, 0xff, 0xd9];
    (
        Photo {
            host: host.to_owned(),
            sha256: hex(&Sha256::digest(data)),
        },
        STANDARD.encode(data),
    )
}

fn ticket(answer: Result<Value, HostFail>) -> TestResult<String> {
    Ok(success(answer)?
        .get("ticket")
        .and_then(Value::as_str)
        .checked()?
        .to_owned())
}

// Use the same config as the helper, without ever entering Process::Ready.
fn tor_board() -> TestResult<(tempfile::TempDir, Service)> {
    let route = crate::connection::Route::tor(Way::Tor, String::new(), 2, None).checked()?;
    let (home, places, secrets) = fixture(route)?;
    let mut board = Service::new(&places, &secrets);
    board.saved.enabled = true;
    board.program = Some(home.path().join("absent"));
    board.active_config = Some(board.config().checked()?);
    assert!(matches!(
        board.active_config.as_ref().map(|c| &c.route),
        Some(Route::Tor { .. })
    ));
    Ok((home, board))
}

#[test]
fn stopping_a_post_drops_queued_transfers_and_ignores_late_results() -> TestResult {
    let (_home, mut board) = tor_board()?;
    let [host, _] = PHOTO_HOSTS;
    let (photo, data) = sample(host);
    let put = json!({"host":host, "data":data});
    let first = ticket(board.queue_photo("photo_upload", put.clone(), false))?;
    board.cancel_photo("wrong");
    assert_eq!(board.photo_result(&first), json!({"state":"pending"}));
    board.cancel_photo(&first);
    assert!(board.next_photo().is_none());
    let second = ticket(board.queue_photo("photo_upload", put.clone(), false))?;
    board.in_flight = Some(board.next_photo().checked()?.0);
    board.cancel_photo(&second);
    let work = board.in_flight.take().checked()?;
    board.response(
        work,
        Response::UploadedPhoto {
            photo: photo.clone(),
        },
    );
    assert_eq!(board.photo_result(&second), json!({"state":"failed"}));
    let third = ticket(board.queue_photo("photo_upload", put, false))?;
    let (work, _) = board.next_photo().checked()?;
    board.response(work, Response::UploadedPhoto { photo });
    board.cancel_photo(&third);
    assert_eq!(board.photo_result(&third), json!({"state":"failed"}));
    Ok(())
}

#[test]
fn photo_settings_are_opt_in_and_preserve_existing_board_state() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let [default, _] = PHOTO_HOSTS;
    let before = serde_json::to_value(&board.saved).checked()?;
    assert!(before.get("photo_host").is_none() && before.get("auto_photos").is_none());
    assert_eq!(board.status().get("photo_host"), Some(&json!(default)));
    assert_eq!(board.status().get("auto_photos"), Some(&json!(false)));
    assert!(board
        .configure(&json!({"photo_host":"localhost","auto_photos":true}))
        .is_err());
    assert!(board
        .configure(&json!({"photo_host":"images.example.org","auto_photos":"yes"}))
        .is_err());
    assert!(!board.saved.auto_photos);
    assert_eq!(board.saved.photo_host(), default);
    let status =
        success(board.configure(&json!({"photo_host":"images.example.org","auto_photos":true})))?;
    assert_eq!(status.get("enabled"), Some(&json!(false)));
    assert_eq!(status.get("auto_photos"), Some(&json!(true)));
    drop(board);
    let mut restored = Service::new(&places, &secrets);
    assert_eq!(restored.saved.photo_host(), "images.example.org");
    assert!(restored.saved.auto_photos && !restored.saved.enabled);
    success(restored.configure(&json!({"photo_host":default, "auto_photos":false})))?;
    assert_eq!(serde_json::to_value(&restored.saved).checked()?, before);
    Ok(())
}

#[test]
fn own_photos_keep_the_cover_on_restart_retry_and_extend() -> TestResult {
    let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
    let mut board = Service::new(&places, &secrets);
    let [first, second] = PHOTO_HOSTS;
    let mut item = draft();
    item.photos = vec![
        sample(first).0,
        Photo {
            host: second.into(),
            sha256: "a3".repeat(32),
        },
    ];
    let sent = success(board.publish_draft(item.clone(), "en".into(), None, true, false))?;
    let id = sent.get("id").and_then(Value::as_str).checked()?.to_owned();
    drop(board);
    let mut restored = Service::new(&places, &secrets);
    let mine = success(restored.feed(&json!({"view":"mine"})))?;
    assert_eq!(
        mine.pointer("/my_listings/0/photos"),
        Some(&json!(item.photos))
    );
    for action in ["retry", "extend"] {
        success(restored.queue_edit(action, id.clone(), false))?;
        let (_, request) = restored.queued.take().checked()?;
        assert!(matches!(request, Request::Publish { draft, .. } if draft.photos == item.photos));
    }
    let mut unexpected = restored.saved.own.get(&id).checked()?.view.clone();
    unexpected.photos.reverse();
    restored.published(&id, Edit::Extend, unexpected, Delivery::Accepted, None);
    assert_eq!(restored.activity.as_ref().checked()?.state, "unknown");
    assert_eq!(
        restored.saved.own.get(&id).checked()?.view.photos,
        item.photos
    );
    Ok(())
}

#[test]
fn uploads_are_size_limited_and_match_the_original_bytes() -> TestResult {
    let (_home, mut board) = tor_board()?;
    let [host, other] = PHOTO_HOSTS;
    let (photo, data) = sample(host);
    let mut item = draft();
    item.photos = vec![photo.clone(); MAX_PHOTOS.saturating_add(1)];
    assert!(board.saved.validate_photos(&item).is_err());
    item.photos = vec![photo.clone()];
    item.category = Category::People;
    assert!(board.saved.validate_photos(&item).is_err());
    let mut max = vec![0xff, 0xd8, 0xff];
    max.resize(MAX_PHOTO_BYTES.saturating_sub(2), 1);
    max.extend_from_slice(&[0xff, 0xd9]);
    let largest = json!({"host":host,"data":STANDARD.encode(&max)});
    assert!(largest.to_string().len() < crate::MAX_REQUEST_LEN);
    max.insert(4, 1);
    for bad in [
        "bad=".into(),
        STANDARD.encode([1, 2, 3]),
        STANDARD.encode(max),
    ] {
        assert!(board
            .queue_photo("photo_upload", json!({"host":host,"data":bad}), false)
            .is_err());
    }
    let id = ticket(board.queue_photo("photo_upload", largest, false))?;
    let (work, request) = board.next_job().checked()?;
    assert!(serde_json::to_vec(&request).checked()?.len() < MAX_FRAME);
    board.response(
        work,
        Response::UploadedPhoto {
            photo: photo.clone(),
        },
    );
    assert_eq!(board.photo_result(&id), json!({"state":"failed"}));
    let id = ticket(board.queue_photo("photo_upload", json!({"host":host,"data":data}), false))?;
    let (work, _) = board.next_job().checked()?;
    board.response(
        work,
        Response::UploadedPhoto {
            photo: sample(other).0,
        },
    );
    assert_eq!(board.photo_result(&id), json!({"state":"failed"}));
    let id = ticket(board.queue_photo("photo_upload", json!({"host":host,"data":data}), false))?;
    assert_eq!(board.photo_result(&id), json!({"state":"pending"}));
    let (work, request) = board.next_job().checked()?;
    assert!(matches!(
        request,
        Request::UploadPhoto {
            direct_confirmed: false,
            ..
        }
    ));
    board.response(
        work,
        Response::UploadedPhoto {
            photo: photo.clone(),
        },
    );
    assert_eq!(
        board.photo_result("someone-else"),
        json!({"state":"failed"})
    );
    assert_eq!(
        board.photo_result(&id),
        json!({"state":"ready","photo":photo})
    );
    assert_eq!(board.photo_result(&id), json!({"state":"failed"}));
    assert!(!serde_json::to_string(&board.saved)
        .checked()?
        .contains(&data));
    Ok(())
}

#[test]
fn only_known_visible_photos_on_an_allowed_host_can_be_requested() -> TestResult {
    let (_home, mut board) = tor_board()?;
    let (photo, data) = sample("store.example.org");
    let get = json!({"photo":photo});
    assert!(board
        .queue_photo("photo_download", get.clone(), false)
        .is_err());
    let mut ad = view("id", "owner", now());
    ad.photos.push(photo.clone());
    board.feed.first_mut().checked()?.push(ad);
    assert!(board
        .queue_photo("photo_download", get.clone(), false)
        .is_err());
    success(
        board
            .saved
            .configure_photos(&json!({"photo_host":photo.host})),
    )?;
    let id = ticket(board.queue_photo("photo_download", get.clone(), false))?;
    board.saved.hidden.insert("owner".into());
    assert!(board.next_photo().is_none());
    assert_eq!(board.photo_result(&id), json!({"state":"failed"}));
    board.saved.hidden.clear();
    board.feed.first_mut().checked()?.clear();
    assert!(board
        .queue_photo("photo_download", get.clone(), false)
        .is_err());
    let mut own = own("id", "owner", now())?;
    own.view.photos.push(photo.clone());
    board.saved.own.insert("id".into(), own);
    let id = ticket(board.queue_photo("photo_download", get.clone(), false))?;
    let (work, _) = board.next_job().checked()?;
    board.response(
        work,
        Response::DownloadedPhoto {
            data: STANDARD.encode([0xff, 0xd8, 0xff, 0xd9]),
        },
    );
    assert_eq!(board.photo_result(&id), json!({"state":"failed"}));
    let id = ticket(board.queue_photo("photo_download", get, false))?;
    let (work, _) = board.next_job().checked()?;
    board.response(work, Response::DownloadedPhoto { data: data.clone() });
    assert_eq!(
        board.photo_result(&id),
        json!({"state":"ready","data":data})
    );
    assert_eq!(board.photo_result(&id), json!({"state":"failed"}));
    Ok(())
}

#[test]
fn tor_listing_photo_and_direct_inbox_need_separate_confirmation() -> TestResult {
    let (_home, mut board) = tor_board()?;
    let (photo, _) = sample(PHOTO_HOSTS[0]);
    let mut item = draft();
    item.photos.push(photo.clone());
    let sent = success(board.publish_draft(item, "en".into(), None, true, false))?;
    let id = sent.get("id").and_then(Value::as_str).checked()?.to_owned();
    board.queued = None;
    board.activity = None;
    board.active_config.as_mut().checked()?.route = Route::Direct;
    let get = json!({"photo":photo});
    assert!(board.queue_photo("photo_download", get.clone(), false).is_err());
    assert!(board.next_photo().is_none());
    let _ = ticket(board.queue_photo("photo_download", get, true))?;
    let (_, request) = board.next_photo().checked()?;
    assert!(matches!(request, Request::DownloadPhoto { direct_confirmed: true, .. }));
    let now = Instant::now();
    board.next_inbox = now;
    assert!(board.next_inbox_job(now).is_none());
    success(board.queue_edit("retry", id.clone(), true))?;
    board.next_inbox = now;
    let (_, request) = board.next_inbox_job(now).checked()?;
    assert!(matches!(request, Request::NextIncoming { listing, .. } if listing == id));
    Ok(())
}

#[test]
fn changes_to_route_or_auto_download_invalidate_queued_work() -> TestResult {
    let (_home, mut board) = tor_board()?;
    let [host, _] = PHOTO_HOSTS;
    let (photo, data) = sample(host);
    let mut ad = view("id", "owner", now());
    ad.photos.push(photo.clone());
    board.feed.first_mut().checked()?.push(ad);
    let get = json!({"photo":photo,"automatic":true});
    assert!(board
        .queue_photo("photo_download", get.clone(), false)
        .is_err());
    board.saved.auto_photos = true;
    let id = ticket(board.queue_photo("photo_download", get.clone(), false))?;
    board.saved.auto_photos = false;
    assert!(board.next_photo().is_none());
    assert_eq!(board.photo_result(&id), json!({"state":"failed"}));
    board.saved.auto_photos = true;
    let put = json!({"host":host,"data":data});
    let id = ticket(board.queue_photo("photo_upload", put.clone(), false))?;
    board.active_config.as_mut().checked()?.route = Route::Direct;
    assert!(board.next_photo().is_none());
    assert_eq!(board.photo_result(&id), json!({"state":"failed"}));
    assert!(board.queue_photo("photo_download", get, true).is_err());
    assert!(board
        .queue_photo("photo_upload", put.clone(), false)
        .is_err());
    let id = ticket(board.queue_photo("photo_upload", put.clone(), true))?;
    let (work, request) = board.next_job().checked()?;
    assert!(matches!(
        request,
        Request::UploadPhoto {
            direct_confirmed: true,
            ..
        }
    ));
    board.in_flight = Some(work);
    assert_eq!(board.photo_result(&id), json!({"state":"pending"}));
    board.pause_for_network();
    assert_eq!(board.photo_result(&id), json!({"state":"failed"}));
    Ok(())
}
