//! Photos are transient. A signed listing contains only ordered Blossom URLs.
//! No user file is handed to the host or uploaded during selection or preview.
use super::{
    board_call, client, direct_confirmation, field, flag, json, model, spawn, App, CallError,
    Client, ComponentHandle, Listing, Marketplace, SharedString, Value, QUICK,
};
use crate::board_photo::{self, Photo as Local};
use crate::ui::PostFields;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use fly_paycore_board_pipe::{
    valid_photo_host, valid_photos, Photo, MAX_PHOTOS, MAX_PHOTO_BYTES, PHOTO_HOSTS,
};
use slint::{Image, Model};
use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Photos {
    draft: Vec<Local>,
    gallery: Vec<Photo>,
    cache: VecDeque<(String, Image)>,
    attempted: BTreeSet<String>,
    upload: Option<Arc<AtomicBool>>,
    fetching: Option<Arc<AtomicBool>>,
    picking: Option<Arc<AtomicBool>>,
}

thread_local! { static PHOTOS: RefCell<Photos> = RefCell::new(Photos::default()); }

fn cancel(job: &mut Option<Arc<AtomicBool>>) {
    if let Some(job) = job.take() {
        job.store(true, Ordering::Release);
    }
}

fn stop_upload(m: &Marketplace<'_>) {
    PHOTOS.with_borrow_mut(|s| cancel(&mut s.upload));
    m.set_photo_progress(0);
}

fn sync_strip(m: &Marketplace<'_>) {
    m.set_post_photos(model(
        PHOTOS.with_borrow(|s| s.draft.iter().map(|p| p.image.clone()).collect()),
    ));
}

fn discard(m: &Marketplace<'_>) {
    stop_upload(m);
    PHOTOS.with_borrow_mut(|s| {
        cancel(&mut s.picking);
        s.draft.clear();
    });
    m.set_photo_picking(false);
    m.set_resume_post(Default::default());
    m.set_photo_error("".into());
    sync_strip(m);
}

fn close(m: &Marketplace<'_>) {
    PHOTOS.with_borrow_mut(|s| {
        cancel(&mut s.fetching);
        s.gallery.clear();
    });
    m.set_gallery_image(Image::default());
    m.set_gallery_host("".into());
    m.set_gallery_count(0);
    m.set_gallery_index(0);
    m.set_gallery_loading(false);
    m.set_photo_panel("".into());
    m.set_photo_error("".into());
}

pub(super) fn clear(m: &Marketplace<'_>) {
    close(m);
    discard(m);
    PHOTOS.with_borrow_mut(|s| *s = Photos::default());
    m.set_photo_version(m.get_photo_version().wrapping_add(1));
    m.set_photo_saving(false);
    m.set_auto_photos(false);
    let [default, _] = PHOTO_HOSTS;
    m.set_photo_host(default.into());
    m.set_photo_servers(model(
        PHOTO_HOSTS.into_iter().map(SharedString::from).collect(),
    ));
    m.set_camera_available(cfg!(target_os = "android"));
}

pub(super) fn status(m: &Marketplace<'_>, value: &Value, route: &str) {
    let host = field(value, "photo_host");
    let auto = flag(value, "auto_photos");
    if m.get_board_route() != route
        || !flag(value, "enabled")
        || (valid_photo_host(host) && m.get_photo_host() != host)
    {
        if m.get_photo_progress() > 0 {
            stop_upload(m);
            m.set_photo_error("changed".into());
        }
        PHOTOS.with_borrow_mut(|s| cancel(&mut s.fetching));
        m.set_gallery_loading(false);
    }
    if valid_photo_host(host) {
        m.set_photo_host(host.into());
    }
    m.set_auto_photos(auto);
}

fn permitted(m: &Marketplace<'_>, photo: &Photo) -> bool {
    photo.valid()
        && (PHOTO_HOSTS.contains(&photo.host.as_str()) || m.get_photo_host() == photo.host.as_str())
}

fn pick(app: &App, camera: bool, fields: PostFields) {
    let m = app.global::<Marketplace>();
    if !m.get_compose()
        || m.get_photo_picking()
        || m.get_photo_progress() != 0
        || fields.category == "people"
    {
        return;
    }
    let previous = PHOTOS.with_borrow(|s| s.draft.clone());
    if previous.len() >= MAX_PHOTOS {
        return;
    }
    let token = Arc::new(AtomicBool::new(false));
    PHOTOS.with_borrow_mut(|s| s.picking = Some(token.clone()));
    m.set_photo_picking(true);
    m.set_photo_error("".into());
    let weak = app.as_weak();
    board_photo::pick(camera, move |result| {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        // Android locks the wallet while the system picker is open. The Android
        // picker delivers only after the same profile, network and address return.
        if cfg!(target_os = "android") && !m.get_compose() {
            m.set_resume_post(fields);
            m.set_compose_kind("".into());
            m.set_publication_token("".into());
            m.set_publish_state("".into());
            PHOTOS.with_borrow_mut(|s| s.draft = previous);
            m.set_compose(true);
        } else if token.load(Ordering::Acquire) || !m.get_compose() {
            return;
        }
        m.set_photo_picking(false);
        let message = PHOTOS.with_borrow_mut(|s| {
            s.picking = None;
            match result {
                Ok(Some(image)) if s.draft.iter().any(|p| p.jpeg == image.jpeg) => "duplicate",
                Ok(Some(image)) if s.draft.len() < MAX_PHOTOS => {
                    s.draft.push(image);
                    ""
                }
                Ok(None) => "",
                Err(board_photo::Error::TooLarge) => "limit",
                Err(board_photo::Error::Format) => "format",
                Err(board_photo::Error::Busy) => "busy",
                _ => "read",
            }
        });
        m.set_photo_error(message.into());
        sync_strip(&m);
    });
}

// One bounded frame per image. Poll only a ticket, never resubmit a
// request whose completion is uncertain. The caller is a worker thread.
fn transfer(c: &Client, method: &'static str, params: Value, stop: &AtomicBool) -> Option<Value> {
    let start = Instant::now();
    let mut waits = 0u32;
    let reply = loop {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        match c.call(method, params.clone(), QUICK) {
            Ok(reply) => break reply,
            Err(CallError::Rpc { name, .. })
                if name == "board_busy" && start.elapsed() < Duration::from_secs(45) =>
            {
                std::thread::sleep(Duration::from_millis(600));
            }
            _ => return None,
        }
    };
    let ticket = reply.get("ticket")?.as_str()?;
    let queued = Instant::now();
    while queued.elapsed() < Duration::from_secs(95) && !stop.load(Ordering::Acquire) {
        waits = waits.saturating_add(1);
        std::thread::sleep(Duration::from_millis(if waits <= 3 { 240 } else { 750 }));
        if stop.load(Ordering::Acquire) {
            break;
        }
        let Ok(result) = c.call("host.board.photo_result", json!({"ticket":ticket}), QUICK) else {
            break;
        };
        match field(&result, "state") {
            "pending" => continue,
            "ready" => return Some(result),
            _ => return None,
        }
    }
    let _ = c.call("host.board.photo_cancel", json!({"ticket":ticket}), QUICK);
    None
}

pub(super) fn publish(app: &App, params: Value) {
    let m = app.global::<Marketplace>();
    let count = PHOTOS.with_borrow(|s| s.draft.len());
    if field(&params, "category") == "people" || count == 0 {
        board_call(app, "host.board.publish", params, true);
        return;
    }
    if m.get_photo_picking() || m.get_board_busy() || count > MAX_PHOTOS {
        return;
    }
    let host = m.get_photo_host().to_string();
    if !valid_photo_host(&host) {
        m.set_photo_error("host".into());
        return;
    }
    let Some(c) = client() else { return };
    let token = Arc::new(AtomicBool::new(false));
    PHOTOS.with_borrow_mut(|s| {
        cancel(&mut s.fetching);
        s.upload = Some(token.clone());
    });
    m.set_board_error("".into());
    m.set_photo_error("".into());
    m.set_photo_progress(1);
    let mut check = params.clone();
    check["photo_count"] = json!(count);
    spawn(
        app,
        move || c.call("host.board.check_listing", check, QUICK),
        move |app, reply| {
            if token.load(Ordering::Acquire) {
                return;
            }
            let m = app.global::<Marketplace>();
            match reply {
                Ok(value) if field(&value, "photo_host") == host => {
                    upload_next(app, params, host, token, Vec::new());
                }
                Ok(_) => {
                    stop_upload(&m);
                    m.set_photo_error("changed".into());
                }
                Err(err) => {
                    stop_upload(&m);
                    m.set_board_error(super::status_code(&err).into());
                }
            }
        },
    );
}

fn upload_next(
    app: &App,
    mut params: Value,
    host: String,
    stop: Arc<AtomicBool>,
    mut uploaded: Vec<Photo>,
) {
    if stop.load(Ordering::Acquire) {
        return;
    }
    let m = app.global::<Marketplace>();
    let direct = flag(&params, "direct_confirmed");
    if !m.get_compose()
        || !m.get_board_enabled()
        || !direct_confirmation(&m, direct)
        || m.get_photo_host() != host.as_str()
        || m.get_board_phase() != "ready"
    {
        stop_upload(&m);
        m.set_photo_error("changed".into());
        return;
    }
    let jpeg = PHOTOS.with_borrow(|s| s.draft.get(uploaded.len()).map(|p| p.jpeg.clone()));
    let Some(jpeg) = jpeg else {
        stop_upload(&m);
        if uploaded.is_empty() || !valid_photos(&uploaded) || m.get_board_busy() {
            m.set_photo_error("upload".into());
            return;
        }
        PHOTOS.with_borrow_mut(|s| {
            for (photo, local) in uploaded.iter().zip(&s.draft) {
                remember(&mut s.cache, photo.url(), local.image.clone());
            }
        });
        m.set_photo_version(m.get_photo_version().wrapping_add(1));
        params["photos"] = json!(uploaded);
        board_call(app, "host.board.publish", params, true);
        return;
    };
    let Some(c) = client() else {
        stop_upload(&m);
        m.set_photo_error("upload".into());
        return;
    };
    m.set_photo_progress(i32::try_from(uploaded.len().saturating_add(1)).unwrap_or(1));
    let token = stop.clone();
    let server = host.clone();
    spawn(
        app,
        move || {
            let result = transfer(
                &c,
                "host.board.photo_upload",
                json!({
                    "host":server,"data":STANDARD.encode(jpeg),"direct_confirmed":direct
                }),
                &token,
            )?;
            serde_json::from_value::<Photo>(result.get("photo")?.clone())
                .ok()
                .filter(|p| p.valid() && p.host == server)
        },
        move |app, result| {
            if stop.load(Ordering::Acquire) {
                return;
            }
            if let Some(photo) = result {
                uploaded.push(photo);
                upload_next(app, params, host, stop, uploaded);
            } else {
                let m = app.global::<Marketplace>();
                stop_upload(&m);
                m.set_photo_error("upload".into());
            }
        },
    );
}

fn remember(cache: &mut VecDeque<(String, Image)>, url: String, image: Image) {
    cache.retain(|(key, _)| key != &url);
    if cache.len() >= 6 {
        cache.pop_front();
    }
    cache.push_back((url, image));
}

fn cached(url: &str) -> Option<Image> {
    PHOTOS.with_borrow(|s| {
        s.cache
            .iter()
            .find(|(key, _)| key == url)
            .map(|(_, image)| image.clone())
    })
}

fn receive(app: &App, photo: Photo, automatic: bool, direct: bool) {
    let m = app.global::<Marketplace>();
    if !permitted(&m, &photo)
        || !direct_confirmation(&m, direct)
        || m.get_board_phase() != "ready"
        || m.get_photo_progress() > 0
        || (automatic && (direct || !m.get_auto_photos()))
    {
        return;
    }
    let Some(c) = client() else { return };
    let url = photo.url();
    let job = Arc::new(AtomicBool::new(false));
    PHOTOS.with_borrow_mut(|s| {
        cancel(&mut s.fetching);
        s.fetching = Some(job.clone());
        if automatic {
            s.attempted.insert(url.clone());
        }
    });
    if !automatic {
        m.set_photo_error("".into());
        m.set_gallery_loading(true);
    }
    let token = job.clone();
    spawn(
        app,
        move || {
            let reply = transfer(
                &c,
                "host.board.photo_download",
                json!({
                    "photo":photo,"automatic":automatic,"direct_confirmed":direct
                }),
                &token,
            )?;
            let data = STANDARD.decode(field(&reply, "data")).ok()?;
            (data.len() <= MAX_PHOTO_BYTES).then_some(data)
        },
        move |app, bytes| {
            if job.load(Ordering::Acquire) {
                return;
            }
            let weak = app.as_weak();
            let show = move |result: Result<Image, board_photo::Error>| {
                if job.load(Ordering::Acquire) {
                    return;
                }
                let Some(app) = weak.upgrade() else { return };
                let m = app.global::<Marketplace>();
                PHOTOS.with_borrow_mut(|s| s.fetching = None);
                if !automatic {
                    m.set_gallery_loading(false);
                }
                if !m.get_board_enabled()
                    || !direct_confirmation(&m, direct)
                    || (automatic && !m.get_auto_photos())
                {
                    return;
                }
                match result {
                    Ok(image) => {
                        PHOTOS.with_borrow_mut(|s| remember(&mut s.cache, url, image.clone()));
                        m.set_photo_version(m.get_photo_version().wrapping_add(1));
                        if !automatic {
                            m.set_gallery_image(image);
                        }
                    }
                    Err(_) if !automatic => m.set_photo_error("load".into()),
                    Err(_) => {}
                }
            };
            if let Some(bytes) = bytes {
                board_photo::decode(bytes, show);
            } else {
                show(Err(board_photo::Error::Read));
            }
        },
    );
}

fn select(app: &App, index: i32, direct: bool) {
    let m = app.global::<Marketplace>();
    if m.get_photo_panel() != "viewer" {
        return;
    }
    let Some(photo) = PHOTOS.with_borrow(|s| s.gallery.get(usize::try_from(index).ok()?).cloned())
    else {
        return;
    };
    PHOTOS.with_borrow_mut(|s| cancel(&mut s.fetching));
    m.set_gallery_loading(false);
    m.set_gallery_index(index);
    m.set_gallery_host(photo.host.clone().into());
    m.set_photo_error("".into());
    if let Some(image) = cached(&photo.url()) {
        m.set_gallery_image(image);
        return;
    }
    m.set_gallery_image(Image::default());
    if !permitted(&m, &photo) {
        m.set_photo_error("blocked".into());
        return;
    }
    // A tap on a gallery item is never consent for a direct connection.
    if direct || m.get_board_route() == "tor" {
        receive(app, photo, false, direct)
    }
}

fn open(app: &App, listing: Listing) {
    let m = app.global::<Marketplace>();
    if !m.get_board_enabled() || m.get_compose() {
        return;
    }
    let images = listing
        .photos
        .split_whitespace()
        .filter_map(Photo::parse)
        .collect::<Vec<_>>();
    if images.is_empty() || !valid_photos(&images) {
        return;
    }
    close(&m);
    m.set_gallery_count(i32::try_from(images.len()).unwrap_or_default());
    PHOTOS.with_borrow_mut(|s| s.gallery = images);
    m.set_photo_panel("viewer".into());
    select(app, 0, false);
}

// Fetch just one cover at a time. A profile never makes an automatic
// direct request. Do not continually retry a missing object on every tick.
pub(super) fn auto_cover(app: &App) {
    let m = app.global::<Marketplace>();
    if !m.get_auto_photos()
        || !m.get_board_enabled()
        || m.get_tab() != 1
        || m.get_people()
        || m.get_board_route() != "tor"
        || m.get_board_phase() != "ready"
        || m.get_board_busy()
        || m.get_compose()
        || !m.get_photo_panel().is_empty()
        || !m.get_thread_listing().is_empty()
        || (!m.get_apart_open() && app.get_page() != 1)
        || PHOTOS.with_borrow(|s| s.fetching.is_some() || s.attempted.len() >= 64)
    {
        return;
    }
    let feed = m.get_feed();
    let category = m.get_category();
    for row in feed
        .iter()
        .filter(|r| {
            !r.sold
                && !r.archived
                && !r.expired
                && r.photo_count > 0
                && r.external == m.get_others()
                && (category.is_empty() || r.category == category)
        })
        .take(5)
    {
        let Some(url) = row.photos.split_whitespace().next() else {
            continue;
        };
        if cached(url).is_some() || PHOTOS.with_borrow(|s| s.attempted.contains(url)) {
            continue;
        }
        if let Some(photo) = Photo::parse(url).filter(|p| permitted(&m, p)) {
            receive(app, photo, true, false);
            return;
        }
    }
}

fn save(app: &App, domain: &str, automatic: bool) {
    let m = app.global::<Marketplace>();
    if m.get_photo_saving() || m.get_photo_panel() != "settings" || m.get_photo_progress() != 0 {
        return;
    }
    let host = domain.trim().to_ascii_lowercase();
    if !valid_photo_host(&host) {
        m.set_photo_error("host".into());
        return;
    }
    let Some(c) = client() else {
        m.set_photo_error("retry".into());
        return;
    };
    m.set_photo_saving(true);
    spawn(
        app,
        move || {
            c.call(
                "host.board.configure",
                json!({"auto_photos":automatic,"photo_host":host}),
                QUICK,
            )
        },
        move |app, reply| {
            let m = app.global::<Marketplace>();
            m.set_photo_saving(false);
            if let Ok(reply) = reply {
                super::show_board_status(app, Ok(reply));
                close(&m);
            } else {
                m.set_photo_error("retry".into());
            }
        },
    );
}

fn action(app: &App, what: &str, index: i32) {
    let m = app.global::<Marketplace>();
    match what {
        "close" => close(&m),
        "resumed" => m.set_resume_post(Default::default()),
        "discard" => discard(&m),
        "stop" => stop_upload(&m),
        "step" => select(app, m.get_gallery_index().saturating_add(index), false),
        "direct" | "load" => select(app, m.get_gallery_index(), what == "direct"),
        "cover" | "remove"
            if m.get_compose() && !m.get_photo_picking() && m.get_photo_progress() == 0 =>
        {
            let Ok(i) = usize::try_from(index) else {
                return;
            };
            PHOTOS.with_borrow_mut(|s| {
                if i < s.draft.len() {
                    let photo = s.draft.remove(i);
                    if what == "cover" {
                        s.draft.insert(0, photo);
                    }
                }
            });
            m.set_photo_error("".into());
            sync_strip(&m);
        }
        _ => {}
    }
}

pub(in crate::live) fn cover(urls: SharedString, _: i32) -> Image {
    urls.split_whitespace()
        .next()
        .and_then(cached)
        .unwrap_or_default()
}

pub(super) fn wire(app: &App) {
    let m = app.global::<Marketplace>();
    m.on_cover(cover);
    let weak = app.as_weak();
    m.on_photo_action(move |what, index| {
        if let Some(app) = weak.upgrade() {
            action(&app, &what, index)
        }
    });
    let weak = app.as_weak();
    m.on_pick_photo(move |camera, form| {
        if let Some(app) = weak.upgrade() {
            pick(&app, camera, form)
        }
    });
    let weak = app.as_weak();
    m.on_save_photos(move |host, auto| {
        if let Some(app) = weak.upgrade() {
            save(&app, &host, auto)
        }
    });
    let weak = app.as_weak();
    m.on_open_photos(move |listing| {
        if let Some(app) = weak.upgrade() {
            open(&app, listing)
        }
    });
}

#[cfg(all(test, feature = "layout-audit"))]
#[test]
fn board_photo_draft_and_gallery() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    if !crate::package01_tests::in_layout_test_process(
        "live::marketplace::photos::board_photo_draft_and_gallery",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    let m = app.global::<Marketplace>();
    wire(&app);
    clear(&m);
    m.set_board_enabled(true);
    m.set_board_route("direct".into());
    m.set_direct_allowed(true);
    m.set_board_phase("ready".into());
    m.set_compose(true);
    PHOTOS.with_borrow_mut(|s| {
        for number in 1..=5 {
            s.draft.push(Local {
                jpeg: vec![number],
                image: Image::default(),
            });
        }
    });
    sync_strip(&m);
    assert_eq!(m.get_post_photos().row_count(), 5);
    m.invoke_photo_action("cover".into(), 4);
    m.invoke_photo_action("remove".into(), 2);
    let order = || {
        PHOTOS.with_borrow(|s| {
            s.draft
                .iter()
                .flat_map(|p| p.jpeg.iter().copied())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(order(), vec![5, 1, 3, 4]);
    let stop = Arc::new(AtomicBool::new(false));
    PHOTOS.with_borrow_mut(|s| s.upload = Some(stop.clone()));
    m.set_photo_progress(1);
    m.invoke_photo_action("remove".into(), 0);
    assert_eq!(order(), vec![5, 1, 3, 4]);
    status(&m, &json!({"enabled":true}), "tor");
    assert!(stop.load(Ordering::Acquire));
    assert_eq!(m.get_photo_progress(), 0);
    assert_eq!(m.get_photo_error(), "changed");
    m.invoke_photo_action("discard".into(), 0);
    m.set_compose(false);
    assert!(order().is_empty());
    let [default, _] = PHOTO_HOSTS;
    let first = Photo {
        host: default.into(),
        sha256: "01".repeat(32),
    };
    let other = Photo {
        host: "other.example.org".into(),
        sha256: "02".repeat(32),
    };
    m.invoke_open_photos(Listing {
        photos: format!("{} {}", first.url(), other.url()).into(),
        photo_count: 2,
        ..Default::default()
    });
    assert_eq!(m.get_gallery_host(), default);
    assert!(!m.get_gallery_loading());
    assert!(!m.get_auto_photos());
    assert_eq!(m.get_gallery_count(), 2);
    m.invoke_photo_action("step".into(), 1);
    assert_eq!(m.get_gallery_index(), 1);
    assert_eq!(m.get_photo_error(), "blocked");
    m.invoke_photo_action("step".into(), -1);
    assert!(m.get_photo_error().is_empty());
    clear(&m);
    assert_eq!(m.get_gallery_count(), 0);
    assert!(m.get_photo_panel().is_empty());
    assert!(m.get_gallery_host().is_empty());
    Ok(())
}
