use super::*;
use fly_paycore_board_pipe::{BoardIdentity, Category, Draft, LISTING_SECS};
use nostr_sdk::pool::RelayPoolNotification;
use std::net::SocketAddr;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::{accept_async, tungstenite::Message as Frame};

const BOARD: &str = "30078:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798:grinsight-board-test";
const NOW: u64 = 1_700_000_000;

fn err() -> std::io::Error { std::io::Error::other("board fixture") }

fn draft() -> Draft {
    Draft {
        title: "Synthetic listing".into(), text: "Test text".into(), category: Category::Sell,
        price: Some("0.35".into()), location: Some("Берлин".into()),
        tags: vec!["furniture".into()],
    }
}

fn read_listing(keys: &Keys, d: &str, created_at: u64, sold: bool) -> Result<Event, std::io::Error> {
    listing::build(listing::Publication {
        key:keys,identifier:d,coordinate:BOARD,draft:&draft(),locale:"ru",
        created_at,published_at:NOW,sold,
    }, &AtomicBool::new(false)).ok_or_else(err)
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
    let list = collect_listings(events.into_iter(),BOARD,false,now);
    assert_eq!(list.len(),5);
    assert_eq!(list.first().map(|listing| &listing.event_id), Some(&recent.id.to_hex()));
    assert!(listing::read(&recent,BOARD,NOW.saturating_add(3).saturating_add(LISTING_SECS)).is_none());
    let sold = read_listing(&key,"same",NOW.saturating_add(5),true)?;
    assert!(collect_listings([sold,recent].into_iter(),BOARD,false,now).is_empty());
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
    for bad in ["NPUB1Example","plain grin1synthetic","glaux3:test","grinsight:contact?v=1"] {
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
        .tag(Tag::identifier("grinsight-board-test")).sign_with_keys(&keys)?;
    let mut config = Config {
        route:Route::Direct, data_dir: String::new(),
        identity:BoardIdentity { public_key:keys.public_key().to_hex(), record:record.as_json(), revoked:vec![],
            identifier:"grinsight-board-test".into() },
        tor_relays:vec![],chat_relays:vec!["wss://same.invalid/".into()],
        direct_relays:vec!["wss://SAME.invalid.:443/another".into(),"wss://direct.invalid/".into()],
    };
    assert!(check_record(&config,&record).is_some());
    assert_eq!(configured_relays(&config), vec!["wss://direct.invalid/"]);
    config.identity.revoked.push(keys.public_key().to_hex());
    assert!(check_record(&config,&record).is_none());
    let wrong = EventBuilder::new(RECORD_KIND,record.content).tag(Tag::identifier("foreign"))
        .sign_with_keys(&keys)?;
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
    reader.connect().await;
    reader.wait_for_connection(LOOK_BUDGET).await;
    // Exercise the actual SDK on a relay that challenges for authentication.
    let mut notices = reader.notifications();
    let query = feed_filter(&Route::Direct,BOARD,false,NOW);
    let _ = reader.fetch_events(query,LOOK_BUDGET).await?;
    let sent = reading.await??;
    assert_eq!(sent.get(0).and_then(serde_json::Value::as_str),Some("REQ"));
    let filter = sent.get(2).and_then(serde_json::Value::as_object).ok_or_else(err)?;
    assert_eq!(filter.len(),3);
    assert!(filter.contains_key("kinds") && filter.contains_key("since") && filter.contains_key("limit"));
    while let Ok(notice) = notices.try_recv() {
        assert!(!matches!(notice, RelayPoolNotification::Event { .. }));
    }
    let (listener,_,writer) = open().await?;
    let event = read_listing(&Keys::generate(),"write",Timestamp::now().as_secs(),false)?;
    let writes = tokio::spawn(handshake(listener,Some(event.id.to_hex())));
    writer.connect().await;
    writer.wait_for_connection(LOOK_BUDGET).await;
    assert!(send(&writer,&event).await == Delivery::Accepted);
    let sent = writes.await??;
    assert_eq!(sent.get(0).and_then(serde_json::Value::as_str),Some("EVENT"));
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
    let rumor = EventBuilder::private_msg_rumor(recipient.public_key(),body).build(sender.public_key());
    let wrap = EventBuilder::gift_wrap(&sender,&recipient.public_key(),rumor,[]).await?;
    assert_eq!(wrap.tags.len(),1);
    assert_ne!(wrap.pubkey,sender.public_key());
    let opened = unwrap_verified_sender(&recipient,&wrap).await?;
    assert_eq!(opened.sender,sender.public_key());
    let payload: PrivateReply = serde_json::from_str(&opened.rumor.content)?;
    assert_eq!(payload.listing,"a".repeat(64));
    assert!(unwrap_verified_sender(&Keys::generate(),&wrap).await.is_err());
    Ok(())
}
