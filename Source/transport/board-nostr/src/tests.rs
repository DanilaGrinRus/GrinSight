use super::*;
use fly_paycore_board_pipe::{BoardIdentity, Category, Draft, LISTING_SECS};
use std::net::SocketAddr;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::{accept_async, tungstenite::Message as Frame};

const BOARD: &str = "30078:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798:grinsight-board-test";
const NOW: u64 = 1_700_000_000;

fn err() -> std::io::Error { std::io::Error::other("board fixture") }

#[tokio::test]
async fn escaped_reply_is_checked_before_wrapping() {
    let recipient = Keys::generate().public_key().to_hex();
    for (size, accepted) in [(1985, true), (1986, false), (2000, false)] {
        let message = Message { kind: MessageKind::Text, text: "\"".repeat(size) };
        let response = Board::prepare_reply(Key([3; 32]), recipient.clone(), "a".repeat(64), message, "c".repeat(32)).await;
        assert_eq!(matches!(response, Response::Prepared { .. }), accepted);
    }
}

#[test]
fn photo_overflow_preserves_signed_text() -> Result<(), Box<dyn std::error::Error>> {
    use fly_paycore_board_pipe::{MAX_PHOTOS, PROOF_BITS};
    let key = Keys::generate();
    let mut tags = vec![
        Tag::parse(["d","overflow"] )?, Tag::parse(["title","Six photos"])?,
        Tag::parse(["a", BOARD])?, Tag::parse(["t","grin"])?,
        Tag::parse(["expiration", &(NOW + LISTING_SECS).to_string()])?,
    ];
    for i in 0..=MAX_PHOTOS {
        tags.push(Tag::parse(["image", &format!("https://example.invalid/{i}.jpg")])?);
    }
    let event = EventBuilder::new(listing::KIND, "Keep this text").tags(tags)
        .custom_created_at(Timestamp::from_secs(NOW)).finalize_unsigned(key.public_key())
        .mine(&SingleThreadPow, std::num::NonZeroU8::try_from(u8::try_from(PROOF_BITS)?)?)?.finalize(&key)?;
    let item = listing::read(&event, BOARD, NOW).ok_or_else(err)?;
    assert_eq!(item.text, "Keep this text");
    assert!(item.photos.is_empty());
    assert_eq!(item.icon, "other");
    Ok(())
}

#[test]
fn icon_listing_fits_previous_tag_limit() -> Result<(), Box<dyn std::error::Error>> {
    let key = Keys::generate();
    let mut ad = draft();
    ad.icon = "camera".into();
    ad.tags = (0..5).map(|i| format!("topic{i}")).collect();
    let build = |draft: &Draft| listing::build(listing::Publication {
        key: &key, identifier: "compat", coordinate: BOARD, draft, locale: "ru",
        created_at: NOW, published_at: NOW, sold: false,
    }, &AtomicBool::new(false));
    assert_eq!(fly_paycore_board_pipe::hashtag_limit(true, true, false, 1), 4);
    assert!(build(&ad).is_none());
    ad.tags.pop();
    let event = build(&ad).ok_or_else(err)?;
    assert_eq!(event.tags.len(), 16);
    assert_eq!(listing::read(&event, BOARD, NOW).ok_or_else(err)?.icon, ad.icon);
    Ok(())
}

#[test]
fn optional_place_accepts_empty_absent_and_filled_values() -> Result<(), Box<dyn std::error::Error>> {
    let key = Keys::generate();
    for place in [Some(""), None, Some("Berlin")] {
        let mut payload = serde_json::json!({"title":"Fixture","text":"Synthetic fixture","category":"sell","price":null,"tags":[]});
        if let Some(place) = place {
            payload.as_object_mut().ok_or_else(err)?.insert("location".into(), place.into());
        }
        let input: Draft = serde_json::from_value(payload)?;
        let built = listing::build(listing::Publication {
             key: &key, identifier: "audit", coordinate: BOARD, draft:&input, locale:"en",
             created_at: NOW, published_at: NOW, sold:false,
        }, &std::sync::atomic::AtomicBool::new(false));

        assert!(built.is_some());
    }
    Ok(())
}

#[tokio::test]
async fn unavailable_relay_cannot_report_an_empty_feed() -> Result<(), Box<dyn std::error::Error>> {
    let mut board = local_board().await?;
    let (reply, calls) = read_to_end(&mut board).await?;
    assert!(matches!(reply, Response::Error { code:ErrorCode::Unavailable }));
    // each call came back in time to let something else through
    assert!(calls > 1);
    assert!(board.rounds.is_empty());
    Ok(())
}

/// Asks for the feed as the host does until the reading is over.
async fn read_to_end(board: &mut Board) -> Result<(Response, usize), std::io::Error> {
    for calls in 1..30 {
        let began = Instant::now();
        let reply = board.feed(false, None).await;
        assert!(began.elapsed() < FEED_WAIT.saturating_mul(2));
        if !matches!(reply, Response::FeedPending | Response::Feed { state: FeedState::Reading, .. }) {
            return Ok((reply, calls));
        }
    }
    Err(err())
}

/// A relay that gives these events to every question, or never answers.
async fn relay_with(events: Option<Vec<Event>>) -> Result<String, std::io::Error> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("ws://{}", listener.local_addr()?);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let events = events.clone();
            tokio::spawn(async move {
                let Ok(mut ws) = accept_async(stream).await else { return };
                while let Some(Ok(frame)) = ws.next().await {
                    let Frame::Text(raw) = frame else { continue };
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else { return };
                    if value.get(0).and_then(serde_json::Value::as_str) != Some("REQ") { continue; }
                    let Some(events) = &events else { continue };
                    for event in events {
                        let _ = ws.send(Frame::Text(serde_json::json!(["EVENT", value.get(1), event]).to_string().into())).await;
                    }
                    let _ = ws.send(Frame::Text(serde_json::json!(["EOSE", value.get(1)]).to_string().into())).await;
                }
            });
        }
    });
    Ok(url)
}

async fn board_with(relays: &[String]) -> Result<Board, Box<dyn std::error::Error + Send + Sync>> {
    let mut board = local_board().await?;
    board.coordinate = BOARD.to_owned();
    board.read = client(None);
    for url in relays { board.read.add_relay(url.as_str()).await?; }
    board.read.connect().await;
    Ok(board)
}

#[tokio::test]
async fn a_silent_relay_does_not_hold_back_the_listings_of_another() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let now = Timestamp::now().as_secs();
    let there = read_listing(&Keys::generate(), "there", now.saturating_sub(60), false)?;
    let author = Keys::generate();
    let sold = read_listing(&author, "sold", now.saturating_sub(30), true)?;
    let quick = relay_with(Some(vec![there.clone(), sold.clone()])).await?;
    let silent = relay_with(None).await?;
    let mut board = board_with(&[quick, silent]).await?;
    let began = Instant::now();
    let Response::Feed { listings, state, gone, .. } = board.feed(false, None).await else { return Err(err().into()) };
    assert!(began.elapsed() < FEED_WAIT.saturating_mul(2));
    assert_eq!(state, FeedState::Reading);
    assert_eq!(listings.iter().map(|view| view.event_id.clone()).collect::<Vec<_>>(), [there.id.to_hex()]);
    assert_eq!(gone.iter().map(|mark| mark.at).collect::<Vec<_>>(), [sold.created_at.as_secs()]);
    // nothing new from the silent one: the same listings are not sent again
    assert!(matches!(board.feed(false, None).await, Response::FeedPending));
    let (Response::Feed { listings, state, .. }, _) = read_to_end(&mut board).await? else { return Err(err().into()) };
    assert_eq!((listings.len(), state), (1, FeedState::Missing));
    Ok(())
}

/// However slowly the host takes the listings, the reading comes to its end.
#[tokio::test]
async fn a_finished_reading_is_not_begun_again() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let now = Timestamp::now().as_secs();
    let one = read_listing(&Keys::generate(), "one", now.saturating_sub(60), false)?;
    let mut board = board_with(&[relay_with(Some(vec![one])).await?]).await?;
    // a published event waits for its turn: the listings go first
    let waiting = read_listing(&Keys::generate(), "mine", now, false)?;
    board.resend.push(Resend { event: waiting, person: false, taken: BTreeSet::new(), tries: 0, next: Instant::now() });
    let Response::Feed { state, .. } = board.feed(false, None).await else { return Err(err().into()) };
    assert_eq!(state, FeedState::Reading);
    let long_ago = Instant::now().checked_sub(FEED_BUDGET_TOR.saturating_mul(3)).ok_or_else(err)?;
    board.rounds.get_mut(&false).ok_or_else(err)?.touched = long_ago;
    assert!(matches!(board.feed(false, None).await, Response::FeedPending));
    assert_eq!(board.resend.first().ok_or_else(err)?.tries, 1);
    // it did not go through, and does not hold the reading any longer
    board.resend.iter_mut().for_each(|item| item.next = Instant::now());
    let Response::Feed { state, .. } = board.feed(false, None).await else { return Err(err().into()) };
    assert_eq!(state, FeedState::Whole);
    // one left behind for long is not taken for the board of today
    let old = Instant::now().checked_sub(ROUND_KEPT).ok_or_else(err)?;
    let count = Count { answered: 1, whole: 1 };
    board.rounds.insert(false, Round { touched: old, asked: 1, resent: true, count, reads: tokio::task::JoinSet::new() });
    board.answers.clear();
    board.resend.clear();
    let (Response::Feed { listings, .. }, _) = read_to_end(&mut board).await? else { return Err(err().into()) };
    assert_eq!(listings.len(), 1);
    Ok(())
}

#[tokio::test]
async fn long_listings_go_in_pages_that_fit_the_pipe() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut board = local_board().await?;
    let now = Timestamp::now().as_secs();
    let event = read_listing(&Keys::generate(), "long", now, false)?;
    let mut view = listing::read(&event, BOARD, now).ok_or_else(err)?;
    view.text = "\"я".repeat(1_000);
    board.pages = (0..MAX_FEED).map(|n| Listing { id: format!("{n:064x}"), ..view.clone() }).collect();
    let (mut from, mut pages) = (Some(0), 0);
    while let Some(offset) = from {
        let reply = board.feed(false, Some(offset)).await;
        assert!(serde_json::to_vec(&reply)?.len() < fly_paycore_board_pipe::MAX_FRAME - 64 * 1024);
        let Response::Feed { listings, next, .. } = reply else { return Err(err().into()) };
        assert_eq!(listings.first().ok_or_else(err)?.id, format!("{offset:064x}"));
        assert_eq!(next.unwrap_or(MAX_FEED), offset + listings.len());
        (from, pages) = (next, pages + 1);
    }
    assert!((5..20).contains(&pages), "{pages}");
    Ok(())
}

#[tokio::test]
async fn a_whole_reading_says_so() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let now = Timestamp::now().as_secs();
    let one = read_listing(&Keys::generate(), "one", now.saturating_sub(60), false)?;
    let two = read_listing(&Keys::generate(), "two", now.saturating_sub(50), false)?;
    let relays = [relay_with(Some(vec![one])).await?, relay_with(Some(vec![two])).await?, relay_with(Some(Vec::new())).await?];
    let mut board = board_with(&relays).await?;
    let (Response::Feed { listings, state, gone, .. }, _) = read_to_end(&mut board).await? else { return Err(err().into()) };
    assert_eq!((listings.len(), state, gone.len()), (2, FeedState::Whole, 0));
    Ok(())
}

async fn local_board() -> Result<Board, std::io::Error> {
    let reserved = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = reserved.local_addr()?.port();
    drop(reserved);
    let key = Keys::generate();
    let record = EventBuilder::new(RECORD_KIND, r#"{"name":"Local","rules":"Synthetic","relays":[]}"#)
        .tag(Tag::identifier("grinsight-board-test")).finalize(&key).map_err(|_| err())?;
    let config = Config {
        backup_only: false, route: Route::Direct,
        data_dir: std::env::temp_dir().to_string_lossy().into_owned(),
        tor_relays: Vec::new(), chat_relays: Vec::new(),
        direct_relays: vec![format!("wss://localhost:{port}")], book_relays: Vec::new(),
        identity: BoardIdentity {
            public_key: key.public_key().to_hex(), record: record.as_json(),
            revoked: vec![], identifier: "grinsight-board-test".into(),
        },
    };
    Board::start(config).await.map_err(std::io::Error::other)
}

#[tokio::test]
async fn inbox_keeps_cursor_on_refusal_and_resets_after_eose() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut board = local_board().await?;
    let reader = keys(&Key([3; 32])).ok_or_else(err)?.public_key();
    let page = (Timestamp::now().as_secs(), 64);
    board.inbox_before.insert(reader, page);
    for refuse in [true, false] {
        let (listener, _, client) = open().await?;
        board.interact = client;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let mut ws = accept_async(stream).await?;
            while let Some(frame) = ws.next().await {
                let Frame::Text(raw) = frame? else { continue; };
                let value: serde_json::Value = serde_json::from_str(&raw)?;
                if value.get(0).and_then(serde_json::Value::as_str) != Some("REQ") { continue; }
                let id = value.get(1).ok_or_else(err)?;
                let answer = if refuse {
                    serde_json::json!(["CLOSED", id, "restricted: test"])
                } else {
                    serde_json::json!(["EOSE", id])
                };
                ws.send(Frame::Text(answer.to_string().into())).await?;
                return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(());
            }
            Err(err().into())
        });
        let result = board.next(Key([3; 32]), &"a".repeat(64), 0).await;
        tokio::time::timeout(LOOK_BUDGET, server).await???;
        if refuse {
            assert!(matches!(result, Response::Error { code: ErrorCode::Unavailable }));
            assert_eq!(board.inbox_before.get(&reader), Some(&page));
        } else {
            assert!(matches!(result, Response::Empty));
            assert!(!board.inbox_before.contains_key(&reader));
        }
    }
    Ok(())
}

#[tokio::test]
async fn changed_directory_invalidates_only_the_obsolete_backup_pool() -> Result<(), std::io::Error> {
    let mut board = local_board().await?;
    board.backup = Some(backup_client(None));
    board.update_backup_relays(board.relays.clone()).await;
    assert!(board.backup.is_some());
    let fresh = vec!["wss://new.invalid".to_string()];
    board.update_backup_relays(fresh.clone()).await;
    assert!(board.backup.is_none());
    assert_eq!(board.relays, fresh);
    Ok(())
}

#[tokio::test]
async fn backup_mode_rejects_direct_start_and_classifieds_requests() -> Result<(), std::io::Error> {
    let mut board = local_board().await?;
    board.config.backup_only = true;
    assert!(matches!(Board::start(board.config.clone()).await, Err("board_backup_route")));
    assert!(matches!(board.handle(Request::Done { id: "1".repeat(64) }).await, Response::Error { code: ErrorCode::Unavailable }));
    assert!(board.delivered.is_empty());
    Ok(())
}

#[tokio::test]
async fn silent_and_refusing_relays_keep_a_bounded_retry() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    for refuse in [true, false] {
        let mut board = local_board().await?;
        let (listener, _, writer) = open().await?;
        board.interact = writer;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let mut ws = accept_async(stream).await?;
            let mut attempts = Vec::new();
            while let Some(frame) = ws.next().await {
                // The SDK can send a WebSocket ping before the first EVENT.
                let Frame::Text(raw) = frame? else { continue };
                let value: serde_json::Value = serde_json::from_str(&raw)?;
                if value.get(0).and_then(serde_json::Value::as_str) != Some("EVENT") { continue; }
                attempts.push(Instant::now());
                if !refuse { break; }
                let id = value.get(1).and_then(|v| v.get("id")).ok_or("missing event id")?;
                let no = serde_json::json!(["OK", id, false, "error: try later"]);
                ws.send(Frame::Text(no.to_string().into())).await?;
                if attempts.len() == 2 { break; }
            }
            if !refuse { tokio::time::sleep(Duration::from_secs(2)).await; }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(attempts)
        });
        board.interact.connect().and_wait(LOOK_BUDGET).await;
        let event = read_listing(&Keys::generate(), "retry", Timestamp::now().as_secs(), false)?;
        let budget = if refuse { Duration::from_secs(11) } else { Duration::from_millis(500) };
        let result = tokio::time::timeout(budget + Duration::from_secs(1),
            board.send_everywhere(event, false, Instant::now().checked_add(budget))).await?;
        assert!(result == Delivery::Unknown);
        assert_eq!(board.resend.len(), 1);
        let attempts = tokio::time::timeout(Duration::from_secs(4), server).await???;
        if refuse {
            let [first, second] = attempts.as_slice() else { return Err("expected two attempts".into()); };
            assert!(second.duration_since(*first) >= Duration::from_millis(1900));
        } else { assert_eq!(attempts.len(), 1); }
    }
    Ok(())
}

/// A relay that takes every event and remembers its kind and whether it was asked anything.
async fn taking_relay() -> Result<(String, std::sync::Arc<std::sync::Mutex<Vec<String>>>), std::io::Error> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("ws://{}", listener.local_addr()?);
    let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let told = std::sync::Arc::clone(&heard);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let told = std::sync::Arc::clone(&told);
            tokio::spawn(async move {
                let Ok(mut ws) = accept_async(stream).await else { return };
                while let Some(Ok(frame)) = ws.next().await {
                    let Frame::Text(raw) = frame else { continue };
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else { return };
                    let what = value.get(0).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
                    let kind = value.pointer("/1/kind").map(ToString::to_string).unwrap_or_default();
                    if let Ok(mut told) = told.lock() { told.push(format!("{what}{kind}")); }
                    if what == "EVENT" {
                        let _ = ws.send(Frame::Text(serde_json::json!(["OK", value.pointer("/1/id"), true, ""]).to_string().into())).await;
                    }
                }
            });
        }
    });
    Ok((url, heard))
}

/// The relays of the book get published contacts and nothing else.
#[tokio::test]
async fn only_a_contact_goes_to_the_relays_of_the_book() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut board = local_board().await?;
    let ((common, on_board), (book, in_book)) = (taking_relay().await?, taking_relay().await?);
    board.interact = client(None);
    board.interact.add_relay(common.as_str()).await?;
    board.book = client(None);
    board.book.add_relay(book.as_str()).await?;
    board.book_urls = board.book.relays().await.into_keys().collect();
    let edit = |edit, person: bool| ListingEdit {
        edit, key: Key([5; 32]), identifier: "contact".into(), locale: "en".into(),
        draft: Draft { category: if person { Category::People } else { Category::Sell }, price: None, ..draft() },
        published_at: None, previous: (edit != Edit::Publish).then(|| Timestamp::now().as_secs()),
    };
    let heard = |what: &std::sync::Mutex<Vec<String>>| what.lock().map(|all| all.clone()).unwrap_or_default();
    assert!(matches!(board.publish(edit(Edit::Publish, false)).await, Response::Published { status: Delivery::Accepted, .. }));
    assert_eq!((heard(&on_board), heard(&in_book)), (vec!["EVENT30402".to_owned()], vec![]));
    assert!(matches!(board.publish(edit(Edit::Publish, true)).await, Response::Published { status: Delivery::Accepted, .. }));
    assert_eq!(heard(&in_book), ["EVENT30402"]);
    // taking it off reaches the book too, and nothing is left to send again
    assert!(matches!(board.publish(edit(Edit::Withdraw, true)).await, Response::Published { status: Delivery::Accepted, .. }));
    assert_eq!(heard(&in_book), ["EVENT30402", "EVENT5", "EVENT30402"]);
    assert_eq!(heard(&on_board).len(), 4);
    assert!(board.resend.is_empty());
    // a book that was silent gets the contact later, on its own
    board.resend.push(Resend { event: read_listing(&Keys::generate(), "late", Timestamp::now().as_secs(), false)?, person: true,
        taken: board.interact.relays().await.into_keys().collect(), tries: 0, next: Instant::now() });
    board.resend_due().await;
    assert_eq!((heard(&on_board).len(), heard(&in_book).len(), board.resend.len()), (4, 4, 0));
    Ok(())
}

/// The whole way of a contact over a running relay of the book, on the public
/// test board: GRINSIGHT_BOOK_TEST is its address, GRINSIGHT_BOOK_TOR=1 goes through Tor.
/// No other relay is asked: the board's own one has a name that does not exist.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "speaks to a relay on the network"]
async fn a_contact_lives_on_a_running_relay_of_the_book() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let relay = std::env::var("GRINSIGHT_BOOK_TEST")?;
    let mut secret = [0; 32];
    secret[31] = 1;
    let owner = keys(&Key(secret)).ok_or_else(err)?;
    let record = EventBuilder::new(RECORD_KIND, r#"{"name":"Local","rules":"Synthetic","relays":[]}"#)
        .tag(Tag::identifier("grinsight-board-test")).finalize(&owner).map_err(|_| err())?;
    let nowhere = vec!["wss://nowhere.invalid".to_owned()];
    let place = std::env::temp_dir().join(format!("book-{}", Keys::generate().public_key().to_hex()));
    std::fs::create_dir_all(&place)?;
    let route = if std::env::var_os("GRINSIGHT_BOOK_TOR").is_some() { Route::Tor { bridges: String::new() } } else { Route::Direct };
    let began = Instant::now();
    let mut board = Board::start(Config {
        backup_only: false, route, data_dir: place.to_string_lossy().into_owned(),
        tor_relays: nowhere.clone(), chat_relays: Vec::new(), direct_relays: nowhere, book_relays: vec![relay],
        identity: BoardIdentity {
            public_key: owner.public_key().to_hex(), record: record.as_json(), revoked: vec![], identifier: "grinsight-board-test".into(),
        },
    }).await.map_err(std::io::Error::other)?;
    println!("started in {:?}", began.elapsed());
    let author = Keys::generate();
    let key = Key(author.secret_key().to_secret_bytes());
    let mut last = None;
    for (edit, words) in [(Edit::Publish, "First"), (Edit::Extend, "Second"), (Edit::Withdraw, "Second")] {
        let began = Instant::now();
        let update = ListingEdit {
            edit, key: key.clone(), identifier: "contact".into(), locale: "en".into(), published_at: None, previous: last,
            draft: Draft { title: "Synthetic contact".into(), text: words.into(), category: Category::People, price: None,
                location: None, tags: Vec::new(), photos: Vec::new(), icon: String::new() },
        };
        let Response::Published { status, listing, .. } = board.publish(update).await else { return Err("not published".into()) };
        assert!(status == Delivery::Accepted, "{words}: the relay did not take it");
        last = Some(listing.created_at);
        let sent = began.elapsed();
        board.answers.clear();
        board.rounds.clear();
        let mut mine: Vec<Listing>;
        loop {
            match board.feed(false, None).await {
                Response::FeedPending => continue,
                Response::Feed { listings, state, .. } => {
                    mine = listings.into_iter().filter(|row| row.author == author.public_key().to_hex()).collect();
                    if !mine.is_empty() || state != FeedState::Reading { break; }
                }
                _ => return Err("the feed is not read".into()),
            }
        }
        println!("{words}: sent in {sent:?}, read back {} in {:?}", mine.len(), began.elapsed().saturating_sub(sent));
        if edit == Edit::Withdraw { assert!(mine.is_empty()); } else { assert_eq!(mine.len(), 1); }
    }
    Ok(())
}

/// One relay takes the event, one is gone, one comes up later: the owner waits for
/// the first only, and the late one gets the event without being asked again.
#[tokio::test]
async fn a_dead_relay_delays_nobody_and_a_late_one_is_served() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut board = local_board().await?;
    let (good, heard) = taking_relay().await?;
    let reserved = std::net::TcpListener::bind("127.0.0.1:0")?;
    let late = reserved.local_addr()?;
    drop(reserved);
    board.interact = client(None);
    for url in [good, "ws://127.0.0.1:9".to_owned(), format!("ws://{late}")] { board.interact.add_relay(url).await?; }
    let began = Instant::now();
    let event = read_listing(&Keys::generate(), "one", Timestamp::now().as_secs(), false)?;
    let budget = Instant::now().checked_add(PUBLISH_BUDGET);
    assert!(board.send_everywhere(event.clone(), false, budget).await == Delivery::Accepted);
    // whoever waits for the dead one waits the whole budget; a busy computer needs room
    assert!(began.elapsed() < PUBLISH_BUDGET / 2, "waited {:?}", began.elapsed());
    assert_eq!(heard.lock().map_err(|_| err())?.as_slice(), ["EVENT30402"]);
    assert_eq!(board.resend.first().map(|item| item.taken.len()), Some(1));
    let listener = tokio::net::TcpListener::bind(late).await?;
    let got = tokio::time::timeout(OFFER_LIFE, async {
        let (stream, _) = listener.accept().await?;
        let mut ws = accept_async(stream).await?;
        while let Some(frame) = ws.next().await {
            let Frame::Text(raw) = frame? else { continue };
            let value: serde_json::Value = serde_json::from_str(&raw)?;
            if value.get(0).and_then(serde_json::Value::as_str) == Some("EVENT") { return Ok(value.pointer("/1/id").cloned()); }
        }
        Err::<_, Box<dyn std::error::Error + Send + Sync>>("closed".into())
    }).await??;
    assert_eq!(got, Some(serde_json::json!(event.id.to_hex())));
    // letters are looked for where somebody is, not where nobody answers
    let began = Instant::now();
    let _ = tokio::time::timeout(LOOK_BUDGET, board.next(Key([3; 32]), &"a".repeat(64), 0)).await;
    assert!(heard.lock().map_err(|_| err())?.iter().any(|what| what == "REQ"), "{:?}", began.elapsed());
    Ok(())
}

/// Which relays take a listing of the test board, and how soon the owner is
/// answered: GRINSIGHT_BOARD_TRY names them, GRINSIGHT_BOOK_TOR=1 goes through Tor.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "speaks to relays on the network"]
async fn relays_of_the_board_are_measured() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let relays: Vec<String> = std::env::var("GRINSIGHT_BOARD_TRY")?.split_whitespace().map(|name| format!("wss://{name}")).collect();
    let mut secret = [0; 32];
    secret[31] = 1;
    let owner = keys(&Key(secret)).ok_or_else(err)?;
    let record = EventBuilder::new(RECORD_KIND, r#"{"name":"Local","rules":"Synthetic","relays":[]}"#)
        .tag(Tag::identifier("grinsight-board-test")).finalize(&owner).map_err(|_| err())?;
    let place = std::env::temp_dir().join(format!("try-{}", Keys::generate().public_key().to_hex()));
    std::fs::create_dir_all(&place)?;
    let route = if std::env::var_os("GRINSIGHT_BOOK_TOR").is_some() { Route::Tor { bridges: String::new() } } else { Route::Direct };
    let mut board = Board::start(Config {
        backup_only: false, route, data_dir: place.to_string_lossy().into_owned(),
        tor_relays: relays.clone(), chat_relays: Vec::new(), direct_relays: relays, book_relays: Vec::new(),
        identity: BoardIdentity {
            public_key: owner.public_key().to_hex(), record: record.as_json(), revoked: vec![], identifier: "grinsight-board-test".into(),
        },
    }).await.map_err(std::io::Error::other)?;
    let mut last = None;
    for edit in [Edit::Publish, Edit::Extend, Edit::Withdraw] {
        let update = ListingEdit { edit, key: Key([secret[31]; 32]), identifier: Keys::generate().public_key().to_hex(), locale: "en".into(),
            draft: draft(), published_at: None, previous: last };
        let began = Instant::now();
        let Response::Published { status, listing, .. } = board.publish(update).await else { return Err("not published".into()) };
        last = Some(listing.created_at);
        println!("answered in {:?}, taken {}", began.elapsed(), status == Delivery::Accepted);
    }
    tokio::time::sleep(Duration::from_secs(25)).await;
    let event = read_listing(&Keys::generate(), "each", Timestamp::now().as_secs(), false)?;
    for relay in all_relays(&board.interact).await {
        let began = Instant::now();
        let taken = tokio::time::timeout(LOOK_BUDGET, offer(&relay, &event, 1)).await.unwrap_or(false);
        println!("relay {} taken {taken} in {:?}", relay.url(), began.elapsed());
    }
    Ok(())
}

/// Two contacts of one key, as another program could write them: the newest is shown.
#[test]
fn one_key_shows_one_contact() -> Result<(), Box<dyn std::error::Error>> {
    let (one, other) = (Keys::generate(), Keys::generate());
    let person = |key: &Keys, d: &str, at| listing::build(listing::Publication {
        key, identifier: d, coordinate: BOARD, draft: &Draft { category: Category::People, price: None, ..draft() },
        locale: "en", created_at: at, published_at: at, sold: false,
    }, &AtomicBool::new(false)).ok_or_else(err);
    let events = [person(&one, "a", NOW - 9)?, person(&one, "b", NOW - 5)?, person(&other, "a", NOW - 7)?, read_listing(&one, "sale", NOW - 8, false)?];
    let (shown, _) = collect_listings(events.into_iter(), BOARD, false, NOW);
    assert_eq!(shown.iter().map(|row| row.identifier.as_str()).collect::<Vec<_>>(), ["b", "a", "sale"]);
    Ok(())
}

fn draft() -> Draft {
    Draft {
        title: "Synthetic listing".into(), text: "Test text".into(), category: Category::Sell,
        price: Some("0.35".into()), location: Some("Берлин".into()),
        tags: vec!["furniture".into()], photos: Vec::new(), icon: String::new(),
    }
}

fn read_listing(keys: &Keys, d: &str, created_at: u64, sold: bool) -> Result<Event, std::io::Error> {
    listing::build(listing::Publication {
        key:keys,identifier:d,coordinate:BOARD,draft:&draft(),locale:"ru",
        created_at,published_at:NOW,sold,
    }, &AtomicBool::new(false)).ok_or_else(err)
}

#[test]
fn merged_page_is_bounded_deduplicated_and_newest_first() -> Result<(), Box<dyn std::error::Error>> {
    let keys = Keys::generate();
    let event = |at| EventBuilder::new(Kind::TextNote, "page")
        .custom_created_at(Timestamp::from_secs(at)).finalize(&keys);
    let recent = event(NOW)?;
    let middle = event(NOW - 1)?;
    let mut page = BTreeSet::new();
    let filter = Filter::new().limit(2);
    for e in [middle.clone(), recent.clone(), event(NOW - 2)?, recent.clone()] {
        insert_recent(&mut page, e, &filter);
    }
    assert_eq!(page.into_iter().collect::<Vec<_>>(), [recent, middle]);
    Ok(())
}

#[test]
fn unknown_icon_falls_back_and_disappears_on_withdrawal() -> Result<(), Box<dyn std::error::Error>> {
    let key = Keys::generate();
    let mut ad = draft();
    ad.tags.clear();
    ad.icon = "unknown".into();
    let build = |d: &Draft, sold: bool| listing::build(listing::Publication {
        key: &key, identifier: "gallery", coordinate: BOARD, draft: d, locale: "ru",
        created_at: NOW, published_at: NOW, sold,
    }, &AtomicBool::new(false));
    let event = build(&ad, false).ok_or_else(err)?;
    assert_eq!(event.tags.len(), 12);
    let view = listing::read(&event, BOARD, NOW).ok_or_else(err)?;
    assert_eq!(view.icon, "other");
    let sold = build(&ad, true).ok_or_else(err)?;
    assert!(listing::read(&sold, BOARD, NOW).ok_or_else(err)?.icon.is_empty());
    ad.category = Category::People;
    assert!(build(&ad, false).is_none());
    Ok(())
}

#[test]
fn replaces_by_key_and_identifier_applies_limits_and_expiry() -> Result<(), Box<dyn std::error::Error>> {
    let key = Keys::generate();
    let now = NOW.saturating_add(10);
    let old = read_listing(&key,"same",NOW,false)?;
    let recent = read_listing(&key,"same",NOW.saturating_add(3),false)?;
    let mut events = vec![old, recent.clone(), recent.clone()];
    for name in ["1","2","3","4","5","6"] {
        events.push(read_listing(&key,name,NOW,false)?);
    }
    let (list, _) = collect_listings(events.into_iter(),BOARD,false,now);
    assert_eq!(list.len(),5);
    assert_eq!(list.first().map(|listing| &listing.event_id), Some(&recent.id.to_hex()));
    assert!(listing::read(&recent,BOARD,NOW.saturating_add(3).saturating_add(LISTING_SECS)).is_none());
    let sold = read_listing(&key,"same",NOW.saturating_add(5),true)?;
    let (list, gone) = collect_listings([sold,recent].into_iter(),BOARD,false,now);
    assert!(list.is_empty());
    assert_eq!(gone.len(), 1);
    Ok(())
}

#[test]
fn proof_binds_content_and_wallet_requisites_are_refused() -> Result<(), Box<dyn std::error::Error>> {
    let keys = Keys::generate();
    let event = read_listing(&keys,"one",NOW,false)?;
    let accepted = listing::read(&event,BOARD,NOW).ok_or_else(err)?;
    assert_eq!(accepted.location.as_deref(), Some("Берлин"));
    assert!(accepted.tags.iter().any(|tag| tag == "berlin"));
    assert!(accepted.text.ends_with("Никто не проверял это объявление и автора."));
    let mut changed = event;
    changed.content.push('.');
    assert!(listing::read(&changed,BOARD,NOW).is_none());
    for bad in ["NPUB1Example","plain grin1synthetic","glaux3:test","GLAUX4:test","nsec1synthetic","grinsight:contact?v=1"] {
        let mut draft = draft();
        draft.title = bad.to_owned();
        assert!(listing::build(listing::Publication {
            key:&keys,identifier:"bad",coordinate:BOARD,draft:&draft,locale:"en",
            created_at:NOW,published_at:NOW,sold:false,
        }, &AtomicBool::new(false)).is_none());
    }
    Ok(())
}

#[test]
fn expired_or_unbound_record_does_not_augment_fixed_relay_list() -> Result<(), Box<dyn std::error::Error>> {
    let keys = Keys::generate();
    let record = EventBuilder::new(RECORD_KIND,r#"{"name":"Example","rules":"Synthetic","relays":["wss://untrusted.invalid"]}"#)
        .tag(Tag::identifier("grinsight-board-test")).finalize(&keys)?;
    let mut config = Config {
        backup_only:false, route:Route::Direct, data_dir: String::new(),
        identity:BoardIdentity { public_key:keys.public_key().to_hex(), record:record.as_json(), revoked:vec![],
            identifier:"grinsight-board-test".into() },
        tor_relays:vec![],chat_relays:vec!["wss://same.invalid/".into()],
        direct_relays:vec!["wss://SAME.invalid.:443/another".into(),"wss://direct.invalid/".into()], book_relays: Vec::new(),
    };
    assert!(check_record(&config,&record).is_some());
    assert_eq!(configured_relays(&config), vec!["wss://direct.invalid/"]);
    config.identity.revoked.push(keys.public_key().to_hex());
    assert!(check_record(&config,&record).is_none());
    let wrong = EventBuilder::new(RECORD_KIND,record.content).tag(Tag::identifier("foreign"))
        .finalize(&keys)?;
    config.identity.revoked.clear();
    assert!(check_record(&config,&wrong).is_none());
    Ok(())
}

async fn handshake(
    listener: tokio::net::TcpListener, expected_event: Option<String>,
) -> Result<serde_json::Value, Box<dyn std::error::Error + Send + Sync>> {
    let (stream, _) = listener.accept().await?;
    let mut ws = accept_async(stream).await?;
    ws.send(Frame::Text(r#"["AUTH","synthetic-challenge"]"#.into())).await?;
    loop {
        let frame = ws.next().await.ok_or_else(err)??;
        let Frame::Text(raw) = frame else { continue; };
        let value: serde_json::Value = serde_json::from_str(&raw)?;
        match value.get(0).and_then(serde_json::Value::as_str) {
            Some("AUTH") => return Ok(value),
            Some("REQ") => {
                let response = serde_json::json!(["EOSE", value.get(1)]);
                ws.send(Frame::Text(response.to_string().into())).await?;
                return Ok(value);
            }
            Some("EVENT") => {
                let sent = value.get(1).and_then(|event| event.get("id")).and_then(serde_json::Value::as_str);
                assert_eq!(sent, expected_event.as_deref());
                let response = serde_json::json!(["OK", sent, true, ""]);
                ws.send(Frame::Text(response.to_string().into())).await?;
                return Ok(value);
            }
            _ => {}
        }
    }
}

async fn open() -> Result<(tokio::net::TcpListener, SocketAddr, Client), std::io::Error> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let client = client(None);
    client.add_relay(format!("ws://{addr}")).await.map_err(std::io::Error::other)?;
    Ok((listener,addr,client))
}

#[tokio::test]
async fn direct_reader_writes_no_auth_or_tags_and_positive_ok_is_needed_for_write() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (listener,_,reader) = open().await?;
    let reading = tokio::spawn(handshake(listener,None));
    reader.connect().and_wait(LOOK_BUDGET).await;
    // Exercise the actual SDK on a relay that challenges for authentication.
    let mut notices = reader.raw_notifications();
    let query = feed_filter(&Route::Direct,BOARD,false,NOW);
    let relay = reader.relays().await.into_values().next().ok_or_else(err)?;
    let page = read_relay_feed(relay, query, LOOK_BUDGET, MAX_EVENT).await.ok_or_else(err)?;
    assert!(page.events.is_empty() && page.seen == 0);
    let sent = reading.await??;
    assert_eq!(sent.get(0).and_then(serde_json::Value::as_str),Some("REQ"));
    let filter = sent.get(2).and_then(serde_json::Value::as_object).ok_or_else(err)?;
    assert_eq!(filter.len(),3);
    assert!(filter.contains_key("kinds") && filter.contains_key("since") && filter.contains_key("limit"));
    while let Ok(notice) = notices.try_recv() {
        assert!(!matches!(notice, ClientNotification::Event { .. }));
    }
    let (listener,_,writer) = open().await?;
    let event = read_listing(&Keys::generate(),"write",Timestamp::now().as_secs(),false)?;
    let writes = tokio::spawn(handshake(listener,Some(event.id.to_hex())));
    writer.connect().and_wait(LOOK_BUDGET).await;
    assert!(send(&writer,&event).await == Delivery::Accepted);
    let sent = writes.await??;
    assert_eq!(sent.get(0).and_then(serde_json::Value::as_str),Some("EVENT"));
    Ok(())
}

/// Envelopes too large for a reply are counted and not kept: a page of them
/// neither fills the memory nor hides the reply behind it.
#[tokio::test]
async fn large_envelopes_do_not_hide_an_older_reply() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (listener, _, reader) = open().await?;
    let to = Keys::generate().public_key();
    let wrap = |content: String, at: u64| EventBuilder::new(Kind::GiftWrap, content).tag(Tag::public_key(to))
        .custom_created_at(Timestamp::from_secs(at)).finalize(&Keys::generate());
    let real = wrap("reply".into(), NOW - 1_000)?;
    let large: Vec<Event> = (0..64u64).map(|n| wrap("x".repeat(100_000), NOW - n)).collect::<Result<_, _>>()?;
    let kept = real.clone();
    let relay = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        let mut asked = 0usize;
        while let Some(Ok(frame)) = ws.next().await {
            let Frame::Text(raw) = frame else { continue };
            let value: serde_json::Value = serde_json::from_str(&raw)?;
            if value.get(0).and_then(|v| v.as_str()) != Some("REQ") { continue; }
            asked += 1;
            let until = value.get(2).and_then(|f| f.get("until")).and_then(serde_json::Value::as_u64).unwrap_or(u64::MAX);
            for event in large.iter().chain([&kept]).filter(|event| event.created_at.as_secs() <= until).take(64) {
                ws.send(Frame::Text(serde_json::json!(["EVENT", value.get(1), event]).to_string().into())).await?;
            }
            ws.send(Frame::Text(serde_json::json!(["EOSE", value.get(1)]).to_string().into())).await?;
            if asked == 2 { break; }
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    });
    reader.connect().and_wait(LOOK_BUDGET).await;
    let asked = Filter::new().kind(Kind::GiftWrap).pubkey(to).limit(64);
    let first = completed_page(reader.relays().await.into_values().collect(), asked.clone(), FEED_BUDGET_TOR, MAX_WRAP).await.ok_or_else(err)?;
    assert!(first.events.is_empty());
    let (until, limit) = first.before.and_then(|t| next_page(None, t.as_secs(), NOW - 10_000)).ok_or_else(err)?;
    let second = completed_page(reader.relays().await.into_values().collect(), asked.until(Timestamp::from_secs(until)).limit(limit), FEED_BUDGET_TOR, MAX_WRAP).await.ok_or_else(err)?;
    assert_eq!(second.events.iter().map(|event| event.id).collect::<Vec<_>>(), [real.id]);
    assert!(second.before.is_none());
    relay.await??;
    Ok(())
}

/// One relay that answers everything with a page of fresh envelopes of
/// strangers does not push out the reply another relay holds.
#[tokio::test]
async fn a_page_of_one_relay_does_not_push_out_the_reply_of_another() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (noisy, _, reader) = open().await?;
    let honest = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    reader.add_relay(format!("ws://{}", honest.local_addr()?)).await?;
    let to = Keys::generate().public_key();
    let wrap = |at: u64| EventBuilder::new(Kind::GiftWrap, "envelope").tag(Tag::public_key(to))
        .custom_created_at(Timestamp::from_secs(at)).finalize(&Keys::generate());
    let real = wrap(NOW - 1_000)?;
    let junk: Vec<Event> = (0..64u64).map(|n| wrap(NOW - n)).collect::<Result<_, _>>()?;
    for (listener, events) in [(noisy, junk), (honest, vec![real.clone()])] {
        tokio::spawn(async move {
            let mut ws = accept_async(listener.accept().await?.0).await?;
            while let Some(Ok(frame)) = ws.next().await {
                let Frame::Text(raw) = frame else { continue };
                let value: serde_json::Value = serde_json::from_str(&raw)?;
                if value.get(0).and_then(|v| v.as_str()) != Some("REQ") { continue; }
                for event in &events { ws.send(Frame::Text(serde_json::json!(["EVENT", value.get(1), event]).to_string().into())).await?; }
                ws.send(Frame::Text(serde_json::json!(["EOSE", value.get(1)]).to_string().into())).await?;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        });
    }
    reader.connect().and_wait(LOOK_BUDGET).await;
    let asked = Filter::new().kind(Kind::GiftWrap).pubkey(to).limit(64);
    let page = completed_page(reader.relays().await.into_values().collect(), asked.clone(), FEED_BUDGET_TOR, MAX_WRAP).await.ok_or_else(err)?;
    assert!(page.events.iter().any(|event| event.id == real.id));
    // the noisy relay pays no heed to `until`: its events are not part of an older page
    let older = completed_page(reader.relays().await.into_values().collect(), asked.until(Timestamp::from_secs(NOW - 500)), FEED_BUDGET_TOR, MAX_WRAP).await.ok_or_else(err)?;
    assert_eq!(older.events.iter().map(|event| event.id).collect::<Vec<_>>(), [real.id]);
    assert!(older.before.is_none());
    Ok(())
}

/// A stranger's flood without work fills whole pages; the listings behind it are still found.
#[tokio::test]
async fn a_flood_without_work_does_not_empty_the_board() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (listener, _, reader) = open().await?;
    let now = Timestamp::now().as_secs();
    let real = read_listing(&Keys::generate(), "real", now.saturating_sub(9_000), false)?;
    let author = Keys::generate();
    // some of it is larger than any listing: it is counted all the same
    let junk: Vec<Event> = (0..700u64).map(|n| EventBuilder::new(listing::KIND, if n % 50 == 3 { "junk".repeat(5_000) } else { "junk".into() }).custom_created_at(Timestamp::from_secs(now.saturating_sub(n)))
        .finalize(&author)).collect::<Result<_, _>>()?;
    let kept = real.clone();
    let relay = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        let mut asked = 0usize;
        while let Some(Ok(frame)) = ws.next().await {
            let Frame::Text(raw) = frame else { continue };
            let value: serde_json::Value = serde_json::from_str(&raw)?;
            if value.get(0).and_then(|v| v.as_str()) != Some("REQ") { continue; }
            asked += 1;
            let until = value.get(2).and_then(|f| f.get("until")).and_then(serde_json::Value::as_u64).unwrap_or(u64::MAX);
            for event in junk.iter().chain([&kept]).filter(|event| event.created_at.as_secs() <= until).take(MAX_FEED) {
                ws.send(Frame::Text(serde_json::json!(["EVENT", value.get(1), event]).to_string().into())).await?;
            }
            ws.send(Frame::Text(serde_json::json!(["EOSE", value.get(1)]).to_string().into())).await?;
            if asked == 2 { break; }
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(asked)
    });
    reader.connect().and_wait(LOOK_BUDGET).await;
    let relay_side = reader.relays().await.into_values().next().ok_or_else(err)?;
    let found = read_listings(relay_side, feed_filter(&Route::Direct, BOARD, false, now), BOARD, false, now, FEED_BUDGET_TOR).await.ok_or_else(err)?.events;
    assert_eq!(found.iter().map(|event| event.id).collect::<Vec<_>>(), [real.id]);
    assert_eq!(relay.await??, 2);
    Ok(())
}

/// Work alone does not make a listing: events of one author with it, and expired
/// ones, do not take the places of the others.
#[tokio::test]
async fn one_busy_author_does_not_fill_the_board() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (listener, _, reader) = open().await?;
    let now = Timestamp::now().as_secs();
    let real = read_listing(&Keys::generate(), "real", now.saturating_sub(9_000), false)?;
    let busy = Keys::generate();
    let mut sent = vec![real.clone()];
    for n in 0..30u64 { sent.push(read_listing(&busy, &format!("busy-{n}"), now.saturating_sub(100).saturating_add(n), false)?); }
    // one that has run out: made with the time of the tests' own clock, long ago
    let old = EventBuilder::new(listing::KIND, "old").custom_created_at(Timestamp::from_secs(now.saturating_sub(400 * 86_400))).finalize(&Keys::generate())?;
    sent.push(old.clone());
    let relay = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        while let Some(Ok(frame)) = ws.next().await {
            let Frame::Text(raw) = frame else { continue };
            let value: serde_json::Value = serde_json::from_str(&raw)?;
            if value.get(0).and_then(|v| v.as_str()) != Some("REQ") { continue; }
            for event in &sent { ws.send(Frame::Text(serde_json::json!(["EVENT", value.get(1), event]).to_string().into())).await?; }
            ws.send(Frame::Text(serde_json::json!(["EOSE", value.get(1)]).to_string().into())).await?;
            break;
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    });
    reader.connect().and_wait(LOOK_BUDGET).await;
    let relay_side = reader.relays().await.into_values().next().ok_or_else(err)?;
    let found = read_listings(relay_side, feed_filter(&Route::Direct, BOARD, false, now), BOARD, false, now, FEED_BUDGET_TOR).await.ok_or_else(err)?.events;
    assert_eq!(found.iter().filter(|event| event.pubkey == busy.public_key()).count(), AUTHOR_LISTINGS);
    assert!(found.iter().any(|event| event.id == real.id) && found.iter().all(|event| event.id != old.id));
    relay.await??;
    Ok(())
}

/// Work alone does not make an event count, and one author cannot fill the page.
#[test]
fn only_a_readable_listing_counts_and_an_author_has_a_limit() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let author = Keys::generate();
    let mut countable = Countable { coordinate: BOARD, others: false, now: NOW, authors: BTreeMap::new() };
    let expired = read_listing(&author, "expired", NOW - 400 * 86_400, false)?;
    assert!(!countable.take(&expired));
    for n in 0..AUTHOR_LISTINGS {
        assert!(countable.take(&read_listing(&author, &format!("own-{n}"), NOW, false)?));
    }
    assert!(!countable.take(&read_listing(&author, "own-more", NOW, false)?));
    assert!(countable.take(&read_listing(&author, "own-sold", NOW, true)?), "a mark of a sold one still comes through");
    assert!(countable.take(&read_listing(&Keys::generate(), "another", NOW, false)?));
    Ok(())
}

#[tokio::test]
async fn lost_relay_ack_and_retry_store_one_listing_and_one_sealed_reply() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (listener, address, first_writer) = open().await?;
    let relay = tokio::spawn(async move {
        let mut stored = BTreeMap::new();
        let mut writes = 0;
        while writes < 4 {
            let (socket, _) = listener.accept().await?;
            let Ok(mut ws) = accept_async(socket).await else { continue };
            while let Some(Ok(frame)) = ws.next().await {
                let Frame::Text(raw) = frame else { continue };
                let value: serde_json::Value = serde_json::from_str(&raw)?;
                if value.get(0).and_then(|v| v.as_str()) != Some("EVENT") { continue; }
                let event: Event = serde_json::from_value(value.get(1).ok_or_else(err)?.clone())?;
                event.verify()?;
                let id = event.id;
                writes += 1;
                if stored.insert(id, event).is_some() {
                    ws.send(Frame::Text(serde_json::json!(["OK", id, true, "duplicate: already stored"]).to_string().into())).await?;
                }
                // Drop the actual socket immediately after the write. The
                // first submitter never receives a WebSocket close or an OK.
                break;
            }
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(stored)
    });
    let new_writer = || async {
        let writer = client(None);
        writer.add_relay(format!("ws://{address}")).await?;
        writer.connect().and_wait(LOOK_BUDGET).await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(writer)
    };
    first_writer.connect().and_wait(LOOK_BUDGET).await;
    let author = Keys::generate();
    let at = Timestamp::now().as_secs();
    let publication = || listing::build(listing::Publication {
        key:&author, identifier:"ack-loss", coordinate:BOARD, draft:&draft(),
        locale:"en", created_at:at, published_at:at, sold:false,
    }, &AtomicBool::new(false)).ok_or_else(err);
    let first = publication()?;
    assert!(send(&first_writer, &first).await == Delivery::Unknown);
    first_writer.shutdown().await;
    let again = publication()?;
    assert_eq!(again.id, first.id);
    let second_writer = new_writer().await?;
    assert!(send(&second_writer, &again).await == Delivery::Accepted);
    second_writer.shutdown().await;
    let receiver = author.public_key().to_hex();
    let listing = listing::read(&first, BOARD, at).ok_or_else(err)?.id;
    let reply = Message { kind:MessageKind::Text, text:"Synthetic local reply".into() };
    let prepared = Board::prepare_reply(Key([33;32]), receiver.clone(), listing.clone(), reply.clone(), "1".repeat(32)).await;
    let Response::Prepared { id, envelope } = prepared else { return Err(err().into()) };
    let wrong = Board::deliver_reply(&first_writer, Keys::generate().public_key().to_hex(), id.clone(), envelope.clone()).await;
    assert!(matches!(wrong, Response::Error { code:ErrorCode::BadRequest }));
    for expected in [Delivery::Unknown, Delivery::Accepted] {
        let writer = new_writer().await?;
        let sent = Board::deliver_reply(&writer, receiver.clone(), id.clone(), envelope.clone()).await;
        assert!(matches!(sent, Response::Sent { status, id:sent } if status == expected && sent == id));
        writer.shutdown().await;
    }
    let stored = tokio::time::timeout(LOOK_BUDGET, relay).await???;
    assert_eq!(stored.len(), 2);
    let wrap = stored.values().find(|e| e.kind == Kind::GiftWrap).ok_or_else(err)?;
    let mut opened = unwrap_verified_sender(&author, wrap).await?;
    let body: PrivateReply = serde_json::from_str(&opened.rumor.content)?;
    assert_eq!(body.listing, listing);
    assert_eq!(body.message.text, "Synthetic local reply");
    let second = Board::prepare_reply(Key([33;32]), receiver.clone(), listing.clone(), reply, "2".repeat(32)).await;
    let Response::Prepared { envelope:another, .. } = second else { return Err(err().into()) };
    let mut fresh = unwrap_verified_sender(&author, &Event::from_json(&another)?).await?;
    assert_ne!(fresh.rumor.id(), opened.rumor.id());
    Ok(())
}

#[tokio::test]
async fn reply_wrap_exposes_only_recipient_and_binds_thread_and_sender() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let sender = Keys::generate();
    let recipient = Keys::generate();
    let body = serde_json::to_string(&PrivateReply {
        version:1,listing:"a".repeat(64),
        message:Message { kind:MessageKind::Text,text:"synthetic reply".into() },
    })?;
    let rumor = EventBuilder::new(Kind::PrivateDirectMessage, body).tag(Tag::public_key(recipient.public_key())).finalize_unsigned(sender.public_key());
    let wrap = GiftWrapBuilder::new(recipient.public_key(), rumor).finalize_async(&sender).await?;
    assert_eq!(wrap.tags.len(),1);
    assert_ne!(wrap.pubkey,sender.public_key());
    let opened = unwrap_verified_sender(&recipient,&wrap).await?;
    assert_eq!(opened.sender,sender.public_key());
    let payload: PrivateReply = serde_json::from_str(&opened.rumor.content)?;
    assert_eq!(payload.listing,"a".repeat(64));
    assert!(unwrap_verified_sender(&Keys::generate(),&wrap).await.is_err());
    Ok(())
}

#[test]
fn a_published_contact_carries_grinsight_and_its_own_tags() -> Result<(), Box<dyn std::error::Error>> {
    let key = Keys::generate();
    let person = Draft {
        title: "Anna".into(), text: "Synthetic person".into(), category: Category::People,
        price: None, location: Some("Berlin".into()), tags: vec!["design".into(), "tea".into()], photos: Vec::new(), icon: String::new(),
    };
    let event = listing::build(listing::Publication {
        key:&key,identifier:"person",coordinate:BOARD,draft:&person,locale:"en",
        created_at:NOW,published_at:NOW,sold:false,
    }, &AtomicBool::new(false)).ok_or_else(err)?;
    let tags: Vec<String> = event.tags.iter().map(Tag::as_slice)
        .filter_map(|parts| match parts { [name, value, ..] if name == "t" => Some(value.clone()), _ => None }).collect();
    for wanted in ["people", "grin", "grinsight", "design", "tea"] {
        assert!(tags.iter().any(|tag| tag == wanted), "{wanted} in {tags:?}");
    }
    let read = listing::read(&event, BOARD, NOW.saturating_add(1)).ok_or_else(err)?;
    assert!(!read.tags.iter().any(|tag| tag == "grinsight" || tag == "grin"));
    assert!(read.tags.iter().any(|tag| tag == "design"));
    // a listing is not a person: no #grinsight on it, and nobody may claim it by hand
    let sale = read_listing(&key, "sale", NOW, false)?;
    assert!(!sale.tags.iter().map(Tag::as_slice).any(|parts| parts.get(1).is_some_and(|v| v == "grinsight")));
    let mut claimed = draft();
    claimed.tags = vec!["grinsight".into()];
    assert!(listing::build(listing::Publication {
        key:&key,identifier:"claim",coordinate:BOARD,draft:&claimed,locale:"en",
        created_at:NOW,published_at:NOW,sold:false,
    }, &AtomicBool::new(false)).is_none());
    Ok(())
}

#[test]
fn a_copy_of_the_book_is_ours_only_with_its_author_and_d() -> Result<(), Box<dyn std::error::Error>> {
    let keys = Keys::generate();
    let other = Keys::generate();
    let d = "0123456789abcdef0123456789abcdef";
    let event = |by: &Keys, tags: Vec<Tag>, at: u64| EventBuilder::new(RECORD_KIND, "AQ==").tags(tags)
        .custom_created_at(Timestamp::from_secs(at)).finalize(by);
    let good = event(&keys, vec![Tag::parse(["d", d])?], NOW)?;
    assert!(backup_event(&good, &keys.public_key(), d, NOW));
    assert!(!backup_event(&event(&other, vec![Tag::parse(["d", d])?], NOW)?, &keys.public_key(), d, NOW));
    assert!(!backup_event(&event(&keys, vec![Tag::parse(["d", "ffff"])?], NOW)?, &keys.public_key(), d, NOW));
    assert!(!backup_event(&event(&keys, vec![Tag::parse(["d", d])?, Tag::parse(["t", "x"])?], NOW)?, &keys.public_key(), d, NOW));
    assert!(!backup_event(&event(&keys, vec![Tag::parse(["d", d])?], NOW.saturating_add(3600))?, &keys.public_key(), d, NOW));
    assert!(backup_d(d) && !backup_d("grinsight-book") && !backup_d(&d.to_uppercase()));
    Ok(())
}
