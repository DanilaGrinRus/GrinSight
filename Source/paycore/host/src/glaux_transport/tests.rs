use crate::checked::{Checked, CheckedError, TestFailure, TestResult};

use super::*;
use tempfile::tempdir;

#[path = "../../tests/host/sam_fixture.rs"]
mod sam_fixture;

#[test]
fn contact_v2_encrypted_data_requires_both_layers_and_an_accepted_sender() -> TestResult {
    use crate::contact_v2::{
        tests::{channels, profile},
        Audience, GlauxData, Identity,
    };
    use bech32::FromBase32;
    let (a, b) = (identity(33)?, identity(34)?);
    let mut sender = profile(7);
    sender.root = zeroize::Zeroizing::new([33; 32]);
    let mut receiver = profile(8);
    receiver.root = zeroize::Zeroizing::new([34; 32]);
    let from = Identity::from_profile(&sender).checked()?;
    let to = Identity::from_profile(&receiver).checked()?;
    let card = |id: &Identity, channel: &GlauxIdentity| -> TestResult<crate::contact_v2::Card> {
        let mut c = channels().checked()?;
        c.signing = channel.key();
        let (_, words, _) = bech32::decode(&channel.recipient()).checked()?;
        c.encryption = Vec::<u8>::from_base32(&words)
            .checked()?
            .try_into()
            .ok()
            .checked()?;
        c.i2p = None;
        Ok(id
            .issue(c, Audience::Personal, 10, 0, |_| Ok(()))
            .checked()?)
    };
    let (alice, bob) = (card(&from, &a)?, card(&to, &b)?);
    let addr = "127.0.0.1:12345".parse().checked()?;
    let recipient = checked_contact(&a, &peer(&b, addr)).checked()?;
    let peers = Contacts::from([(a.key(), checked_contact(&b, &peer(&a, addr)).checked()?)]);
    let body = GlauxData::seal(&a, 1, from.id(), bob.id(), [2; 16], b"hello").checked()?;
    let wire = a.data_at(&recipient, 1000, &body).checked()?;
    assert!(b.open_at(&Contacts::new(), &wire, false, 900).is_err());
    assert!(b.open_at(&peers, &wire, false, 1000).is_err());
    assert!(b.open_at(&peers, &wire, false, 900).is_err());
    let mut damaged = body;
    *damaged.last_mut().checked()? ^= 1;
    let outer = a.data_at(&recipient, 1000, &damaged).checked()?;
    let bind = |owner, card: &crate::contact_v2::Card| {
        let mut routes = fly_paycore_bridge::PersonRoutes::default();
        assert!(routes.bind(card.channels().signing, fly_paycore_bridge::ContactChannel {
            owner, id: card.id(), glaux: true, active: true, moved: false, checked: false,
            network: 1, encryption: card.channels().encryption, destination: None, i2p_only: false, address: None,
        }));
        routes
    };
    let legacy = a.data_at(&recipient, 1000, b"prior").checked()?;
    let reader = b.clone();
    b.set_person_routes(&bind(to.id(), &alice));
    assert!(reader.open_at(&peers, &legacy, false, 900).is_err());
    assert_eq!(reader.authenticate(&legacy, false).checked()?.body.as_slice(), b"prior");
    assert!(reader.open_at(&peers, &outer, false, 900).is_err());
    assert_eq!(reader.open_at(&peers, &wire, false, 900).checked()?.body.as_slice(), b"hello");
    a.set_person_routes(&bind(from.id(), &bob));
    let for_a = contacts(&a, vec![peer(&b, addr)]).checked()?;
    for (sender, receiver, incoming, outgoing) in [(&a, &b, &peers, &for_a), (&b, &a, &for_a, &peers)] {
        let envelope = sender.data(outgoing.get(&receiver.key()).checked()?, "hello").checked()?;
        let (_, cipher) = destination(&envelope).checked()?;
        let opened = receiver.open(incoming, cipher, false).checked()?;
        assert_eq!(opened.body.as_slice(), b"hello");
        assert_eq!(receiver.authenticate(cipher, false).checked()?.body.as_slice(), b"hello");
    }
    b.set_person_routes(&bind([22; 32], &alice));
    assert!(reader.open_at(&peers, &wire, false, 900).is_err());
    // another person's card that claims the same channel does not get the message
    let other = Identity::from_profile(&profile(9)).checked()?;
    b.set_person_routes(&bind(to.id(), &card(&other, &a)?));
    assert!(reader.open_at(&peers, &wire, false, 900).is_err());
    let bind_i2p = |owner, card: &crate::contact_v2::Card| -> TestResult<_> {
        let mut routes = bind(owner, card);
        let key = card.channels().signing;
        let mut channel = routes.get(&key).checked()?.clone();
        channel.i2p_only = true;
        channel.destination = Some([9; 32]);
        assert!(routes.bind(key, channel));
        Ok(routes)
    };
    a.set_person_routes(&bind_i2p(from.id(), &bob)?);
    b.set_person_routes(&bind_i2p(to.id(), &alice)?);
    assert!(a.data(&recipient, "cannot downgrade").is_err());
    let to_b = a.person_i2p(&b.key()).checked()?;
    assert!(to_b.endpoint.is_none() && to_b.signal.is_none() && to_b.also.is_empty());
    let outgoing = checked_contact(&a, &to_b).checked()?;
    let incoming = contacts(&b, vec![b.person_i2p(&a.key()).checked()?]).checked()?;
    let sealed = a.data(&outgoing, "via I2P").checked()?;
    let (_, cipher) = destination(&sealed).checked()?;
    assert_eq!(b.open(&incoming, cipher, false).checked()?.body.as_slice(), b"via I2P");
    b.set_person_routes(&Default::default());
    assert!(b.person_i2p(&a.key()).is_none());
    assert!(b.open(&incoming, cipher, false).is_err());
    Ok(())
}

fn listening(m: &GlauxMailbox, state: &Arc<Mutex<sam_fixture::Router>>) -> TestResult<String> {
    let start = Instant::now();
    loop {
        let (status, address) = m.i2p_status();
        if status == "ready" {
            let id = sam_fixture::NAMES.iter().position(|&s| s == address).checked()?;
            if state.lock().checked()?.pending.contains_key(&id) { return Ok(address); }
        }
        assert!(start.elapsed() < Duration::from_secs(8), "SAM did not accept streams: {status}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn queued_i2p_envelopes_do_not_count_bootstrap_as_a_failed_dial() -> TestResult {
    let stalled = TcpListener::bind("127.0.0.1:0").checked()?;
    let home = tempdir().checked()?;
    let (a, b) = (identity(109)?, identity(110)?);
    let mut remote = peer(&b, reserve()?);
    remote.endpoint = None;
    remote.i2p = Some(sam_fixture::NAMES[1].into());
    let mut m = GlauxMailbox::start_routed(
        a.clone(), &[], vec![remote], home.path(), None, None,
        Some(stalled.local_addr().checked()?.port()),
    ).checked()?;
    let peers = m.peers().checked()?;
    let queued = a.data(peers.get(&b.key()).checked()?, "GSTEXT1\nrestored").checked()?;
    for _ in 0..3 {
        assert_eq!(m.publish_chat(&queued), Published::Busy);
        assert_eq!(m.publish(&queued), Published::Busy);
        assert!(m.sending.is_empty() && m.dialing.is_empty());
    }
    Ok(())
}

#[test]
fn i2p_reconnects_with_the_same_destination_after_listener_loss() -> TestResult {
    let (port, state) = sam_fixture::router()?;
    let home = tempdir().checked()?;
    let mailbox = GlauxMailbox::start_routed(
        identity(105)?, &[], vec![], home.path(), None, None, Some(port),
    ).checked()?;
    let original = listening(&mailbox, &state)?;
    let session_id = state.lock().checked()?.sessions.keys().next().cloned().checked()?;
    drop(state.lock().checked()?.pending.remove(&0).checked()?);
    let start = Instant::now();
    while mailbox.i2p_status().0 == "ready" {
        assert!(start.elapsed() < Duration::from_secs(4));
        thread::sleep(Duration::from_millis(10));
    }
    assert!(mailbox.i2p_status().1.is_empty());
    assert_eq!(listening(&mailbox, &state)?, original);
    assert!(state.lock().checked()?.sessions.contains_key(&session_id));
    assert_eq!(state.lock().checked()?.generated, 1);
    Ok(())
}

#[test]
fn i2p_first_mixed_fallback_and_no_direct_retry_after_stream_accepted() -> TestResult {
    let (port, state) = sam_fixture::router()?;
    let (a, b) = (identity(103)?, identity(104)?);
    let (ad, bd) = (tempdir().checked()?, tempdir().checked()?);
    let ax = reserve()?;
    let mut sender = GlauxMailbox::start_routed(
        a.clone(), &[ax], vec![], ad.path(), None, None, Some(port),
    ).checked()?;
    let mut alice = peer(&a, ax);
    alice.i2p = Some(listening(&sender, &state)?);
    let bx = reserve()?;
    let mut receiver = GlauxMailbox::start_routed(
        b.clone(), &[bx], vec![alice], bd.path(), None, None, Some(port),
    ).checked()?;
    let mut bob = peer(&b, bx);
    bob.i2p = Some(listening(&receiver, &state)?);
    sender.update_peers(vec![bob.clone()]).checked()?;
    let first = sender.seal(&b.key(), "first").checked()?;
    assert_eq!(receipt(|| Ok(sender.publish_chat(&first)))?, Published::Accepted);
    assert_eq!(state.lock().checked()?.connected, 1);
    assert_eq!(receiver.next_incoming().checked()?.id, first.event_id);
    receiver.finish_incoming(&first.event_id).checked()?;
    // End the current ordered scan. The next envelope can have a lower
    // hash and will be seen only in the next scan.
    assert!(receiver.next_incoming().is_none());

    // Failure before STREAM STATUS OK allows an explicitly shared IP.
    state.lock().checked()?.refuse = true;
    let second = sender.seal(&b.key(), "second").checked()?;
    assert_eq!(receipt(|| Ok(sender.publish_chat(&second)))?, Published::Accepted);
    assert_eq!(state.lock().checked()?.attempts, 2);
    assert_eq!(receiver.next_incoming().checked()?.id, second.event_id);
    receiver.finish_incoming(&second.event_id).checked()?;
    assert!(receiver.next_incoming().is_none());

    // A card without an IP must keep waiting for SAM even in mixed mode.
    bob.endpoint = None;
    sender.update_peers(vec![bob.clone()]).checked()?;
    let private = sender.seal(&b.key(), "private").checked()?;
    assert_eq!(receipt(|| Ok(sender.publish_chat(&private)))?, Published::Unknown);
    assert!(receiver.next_incoming().is_none());
    bob.endpoint = Some(bx);
    sender.update_peers(vec![bob.clone()]).checked()?;
    state.lock().checked()?.refuse = false;
    state.lock().checked()?.drop_receipt = true;
    let lost = sender.seal(&b.key(), "lost").checked()?;
    assert_eq!(receipt(|| Ok(sender.publish_chat(&lost)))?, Published::Unknown);
    assert!(receiver.next_incoming().is_none());
    drop(sender);

    // Reopen with strict local policy and a dual contact. The signed IP
    // remains available in the book but must never be dialled here.
    state.lock().checked()?.refuse = true;
    state.lock().checked()?.drop_receipt = false;
    let mut strict = GlauxMailbox::start_routed(
        a, &[], vec![bob], ad.path(), None, None, Some(port),
    ).checked()?;
    listening(&strict, &state)?;
    assert_eq!(receipt(|| Ok(strict.publish_chat(&lost)))?, Published::Unknown);
    assert!(receiver.next_incoming().is_none());
    assert_eq!(state.lock().checked()?.generated, 2);
    strict.update_peers(vec![peer(&b, bx)]).checked()?;
    assert!(strict.seal(&b.key(), "no route").is_err());
    Ok(())
}

fn identity(n: u8) -> TestResult<GlauxIdentity> {
    GlauxIdentity::from_profile_root(&[n; 32]).checked()
}
fn reserve() -> TestResult<SocketAddr> {
    Ok(TcpListener::bind("127.0.0.1:0")
        .checked()?
        .local_addr()
        .checked()?)
}
/// An address that answers nobody. A port that was reserved and let go can be taken
/// by a listener of another test; the system never gives port 1 out by itself.
fn silent() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 1))
}
fn peer(i: &GlauxIdentity, endpoint: SocketAddr) -> GlauxPeer {
    GlauxPeer {
        key: i.key(),
        recipient: i.recipient(),
        endpoint: Some(endpoint),
        i2p: None,
        also: Vec::new(),
        signal: None,
    }
}
fn receipt(mut attempt: impl FnMut() -> TestResult<Published>) -> TestResult<Published> {
    let started = Instant::now();
    let limit = IO_BUDGET.checked_add(Duration::from_secs(2)).checked()?;
    loop {
        let result = attempt()?;
        if result != Published::Busy {
            return Ok(result);
        }
        assert!(
            started.elapsed() < limit,
            "no transport result within the local test budget"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn wrong_sender_recipient_type_and_damaged_ciphertext_are_refused() -> TestResult {
    let (a, b, c) = (identity(1)?, identity(2)?, identity(3)?);
    assert_eq!(a.public(), identity(1)?.public());
    assert_eq!(a.recipient(), identity(1)?.recipient());
    assert_ne!(a.public(), b.public());
    let addr = reserve()?;
    let for_b = contacts(&a, vec![peer(&b, addr)]).checked()?;
    let allowed = contacts(&b, vec![peer(&a, addr)]).checked()?;
    use bech32::{ToBase32, Variant};
    let mut weak = peer(&b, addr);
    weak.recipient = bech32::encode("age", [0u8; 32].to_base32(), Variant::Bech32).checked()?;
    assert!(contacts(&a, vec![weak]).is_err());
    let plain = "GSTEXT1\nprivate message";
    let sealed = a.data(for_b.get(&b.key()).checked()?, plain).checked()?;
    let (_, cipher) = destination(&sealed).checked()?;
    assert!(cipher.starts_with(b"age-encryption.org/v1"));
    assert!(!cipher.windows(plain.len()).any(|w| w == plain.as_bytes()));
    assert_eq!(
        b.open(&allowed, cipher, false).checked()?.body.as_slice(),
        plain.as_bytes()
    );
    assert!(c.open(&allowed, cipher, false).is_err());
    assert!(b.open(&Contacts::new(), cipher, false).is_err());
    assert!(b.open(&allowed, cipher, true).is_err());
    let mut changed = cipher.to_vec();
    *changed.last_mut().checked()? ^= 1;
    assert!(b.open(&allowed, &changed, false).is_err());
    assert!(destination(&Envelope {
        bytes: changed,
        ..sealed
    })
    .is_err());
    Ok(())
}

#[test]
fn receipt_requires_remote_durable_storage_and_binds_both_contact_and_event() -> TestResult {
    let (a, b, c) = (identity(7)?, identity(8)?, identity(9)?);
    let (ad, bd) = (tempdir().checked()?, tempdir().checked()?);
    let (ax, bx) = (reserve()?, reserve()?);
    let mut sender =
        GlauxMailbox::start(a.clone(), ax, vec![peer(&b, bx), peer(&c, bx)], ad.path()).checked()?;
    let body = "GSTEXT1\nsecret text";
    let e = sender.seal(&b.key(), body).checked()?;
    // No write to the destination until publish. A different contact cannot acknowledge for it.
    let fake = TcpListener::bind(bx).checked()?;
    let c2 = c.clone();
    let a2 = a.clone();
    let e2 = e.clone();
    let fake_server = thread::spawn(move || -> TestResult {
        let contacts = contacts(&c2, vec![peer(&a2, ax)]).checked()?;
        for wrong_sender in [true, false] {
            let mut net = Connection {
                link: Link::Tcp(fake.accept().checked()?.0),
                deadline: Instant::now() + IO_BUDGET,
            };
            let ciphertext = net.frame().checked()?;
            assert_eq!(hash(&ciphertext), e2.event_id);
            assert!(!ciphertext.windows(body.len()).any(|w| w == body.as_bytes()));
            let (sign, id) = if wrong_sender {
                (&c2, e2.event_id)
            } else {
                (&b, [99; 32])
            };
            net.send(&sign.ack(contacts.get(&a2.key()).checked()?, &id, e2.expires_at).checked()?)
                .checked()?;
        }
        Ok(())
    });
    assert_eq!(receipt(|| Ok(sender.publish_chat(&e)))?, Published::Unknown);
    assert_eq!(receipt(|| Ok(sender.publish_chat(&e)))?, Published::Unknown);
    fake_server.join().checked()??;

    let b = identity(8)?;
    let receiver = GlauxMailbox::start(b.clone(), bx, vec![peer(&a, ax)], bd.path()).checked()?;
    // A collision with a directory simulates an unwritable final inbox entry.
    let pending = bd
        .path()
        .join("glaux-mail-v1/inbox")
        .join(hex(&e.event_id))
        .with_extension("pending");
    std::fs::create_dir(&pending).checked()?;
    assert_eq!(receipt(|| Ok(sender.publish_chat(&e)))?, Published::Unknown);
    std::fs::remove_dir(&pending).checked()?;
    assert_eq!(receipt(|| Ok(sender.publish_chat(&e)))?, Published::Accepted);
    drop(receiver);
    let mut receiver = GlauxMailbox::start(b.clone(), bx, vec![peer(&a, ax)], bd.path()).checked()?;
    let got = receiver.next_incoming().checked()?;
    assert_eq!(
        (got.id, got.from, got.text.as_str()),
        (e.event_id, a.key(), body)
    );
    receiver.done(&got.id);
    assert_eq!(receipt(|| Ok(sender.publish_chat(&e)))?, Published::Accepted);
    assert!(receiver.next_incoming().is_none());
    Ok(())
}

#[test]
fn reply_is_saved_before_dial_and_replayed_byte_for_byte_after_restart() -> TestResult {
    let (a, b) = (identity(4)?, identity(5)?);
    let (ad, bd) = (tempdir().checked()?, tempdir().checked()?);
    let (ax, bx) = (reserve()?, reserve()?);
    let mut sender = GlauxMailbox::start(a.clone(), ax, Vec::new(), ad.path()).checked()?;
    let mut receiver = GlauxMailbox::start(b.clone(), bx, vec![peer(&a, ax)], bd.path()).checked()?;
    assert!(sender.seal(&b.key(), "S1").is_err());
    sender.update_peers(vec![peer(&b, bx)]).checked()?;
    assert!(sender.update_peers(vec![peer(&a, ax)]).is_err());
    let original = sender.seal(&b.key(), "S1").checked()?;
    assert!(original
        .bytes
        .starts_with(fly_paycore_mailbox::GLAUX_ENVELOPE_MAGIC));
    assert_eq!(receipt(|| Ok(sender.publish(&original)))?, Published::Accepted);
    let req = receiver.next_incoming().checked()?;
    assert_eq!(req.text, "S1");
    drop(sender);
    assert_eq!(
        receipt(|| Ok(receiver.reply(&req.id, "S2")))?,
        Published::Unknown
    );
    let first = receiver
        .shared
        .store
        .lock()
        .checked()?
        .reply(&req.id)
        .checked()?
        .checked()?;
    drop(receiver);
    let mut sender = GlauxMailbox::start(a.clone(), ax, vec![peer(&b, bx)], ad.path()).checked()?;
    let mut receiver = GlauxMailbox::start(b.clone(), bx, vec![peer(&a, ax)], bd.path()).checked()?;
    // A replacement text must never cause a second reply to be sealed.
    assert_eq!(
        receipt(|| Ok(receiver.reply(&req.id, "replacement")))?,
        Published::Accepted
    );
    let got = sender.next_incoming().checked()?;
    assert_eq!((got.id, got.text.as_str()), (first.event_id, "S2"));
    sender.done(&got.id);
    assert_eq!(
        receipt(|| receiver.resend_reply(&req.id).checked())?,
        Published::Accepted
    );
    assert_eq!(
        receiver
            .shared
            .store
            .lock()
            .checked()?
            .reply(&req.id)
            .checked()?,
        Some(first)
    );
    assert!(sender.next_incoming().is_none());

    let file = bd
        .path()
        .join("glaux-mail-v1/replies")
        .join(hex(&req.id))
        .with_extension("reply");
    std::fs::write(&file, b"truncated").checked()?;
    assert_eq!(receiver.reply(&req.id, "replacement"), Published::Busy);
    assert_eq!(std::fs::read(file).checked()?, b"truncated");
    Ok(())
}

#[test]
fn admitted_legacy_mail_survives_network_expiry_restart_and_damaged_neighbour() -> TestResult {
    let (sender, receiver) = (identity(10)?, identity(11)?);
    let dir = tempdir().checked()?;
    let addr = reserve()?;
    let sender_addr = reserve()?;
    let to = contacts(&sender, vec![peer(&receiver, addr)]).checked()?;
    let from = contacts(&receiver, vec![peer(&sender, sender_addr)]).checked()?;
    let cipher = sender
        .data_at(to.get(&receiver.key()).checked()?, 1000, b"original S1")
        .checked()?;
    let id = hash(&cipher);
    let admitted = receiver.open_at(&from, &cipher, false, 900).checked()?;
    assert!(receiver.open_at(&from, &cipher, false, 1000).is_err());
    {
        let store = Store::open(dir.path(), receiver.clone()).checked()?;
        store.accept(&id, admitted.deadline, &cipher).checked()?;
    }
    let inbox = dir.path().join("glaux-mail-v1/inbox");
    let damaged = inbox.join(hex(&[0; 32])).with_extension("pending");
    std::fs::write(&damaged, b"short").checked()?;
    let mut mailbox = GlauxMailbox::start(
        receiver.clone(),
        addr,
        vec![peer(&sender, sender_addr)],
        dir.path(),
    )
    .checked()?;
    mailbox.confirmed_time(2000);
    assert!(mailbox.owns_incoming(&id).checked()?); // Before any poll after restart.
    let message = mailbox.next_incoming().checked()?;
    assert_eq!((message.id, message.text.as_str()), (id, "original S1"));
    assert!(damaged.with_extension("bad").is_file());
    assert!(mailbox.current_problem().checked()?.contains("damaged"));
    let reply = mailbox.store_reply(&id, "chosen S2").checked()?;
    mailbox.confirmed_time(reply.expires_at);
    assert_eq!(mailbox.reply(&id, "replacement"), Published::Expired);
    assert_eq!(
        mailbox
            .shared
            .store
            .lock()
            .checked()?
            .reply(&id)
            .checked()?
            .checked()?
            .event_id,
        reply.event_id
    );
    mailbox.finish_incoming(&id).checked()?;
    assert!(mailbox.next_incoming().is_none());
    Ok(())
}

#[test]
fn only_confirmed_time_reclaims_done_and_persisted_floor_blocks_replay_after_restart() -> TestResult {
    let (a, b) = (identity(12)?, identity(13)?);
    let dir = tempdir().checked()?;
    let to = contacts(&a, vec![peer(&b, reserve()?)]).checked()?;
    let cipher = a.data_at(to.get(&b.key()).checked()?, 900, b"processed").checked()?;
    let id = hash(&cipher);
    let second = a.data_at(to.get(&b.key()).checked()?, 5000, b"still pending").checked()?;
    let inbox = dir.path().join("glaux-mail-v1/inbox");
    let mut store = Store::open(dir.path(), b.clone()).checked()?;
    store.accept(&id, 900, &cipher).checked()?;
    store.done(&id).checked()?;
    for n in 0..511 {
        std::fs::write(inbox.join(format!("{n:064x}.bad")), []).checked()?;
    }
    assert!(store.accept(&hash(&second), 5000, &second).is_err());
    let done = inbox.join(hex(&id)).with_extension("done");
    assert!(done.exists()); // Local wall clock is far beyond 900.
    store.note_time(901);
    store.accept(&hash(&second), 5000, &second).checked()?;
    assert!(!done.exists());
    drop(store);
    let mut store = Store::open(dir.path(), b).checked()?;
    store.note_time(100);
    assert!(store.confirmed_expiry(900));
    assert!(store.accept(&id, 900, &cipher).is_err());
    assert!(store.owns(&hash(&second)).checked()?);
    Ok(())
}

#[test]
fn missing_route_and_missing_receipt_have_distinct_status() -> TestResult {
    let (a, b) = (identity(21)?, identity(22)?);
    let dir = tempdir().checked()?;
    let listener = TcpListener::bind("127.0.0.1:0").checked()?;
    let addr = listener.local_addr().checked()?;
    let mut mailbox =
        GlauxMailbox::start(a.clone(), reserve()?, vec![peer(&b, addr)], dir.path()).checked()?;
    let e = mailbox.seal(&b.key(), "message").checked()?;
    mailbox.update_peers(Vec::new()).checked()?;
    assert_eq!(receipt(|| Ok(mailbox.publish_chat(&e)))?, Published::Unknown);
    assert_eq!(mailbox.current_problem(), Some("GlauxMail: could not connect to the contact"));

    mailbox.update_peers(vec![peer(&b, addr)]).checked()?;
    assert_eq!(mailbox.publish_chat(&e), Published::Busy);
    listener.set_nonblocking(true).checked()?;
    let started = Instant::now();
    let mut socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && started.elapsed() < IO_BUDGET =>
                thread::sleep(Duration::from_millis(5)),
            Err(error) => return Err(TestFailure::new(format_args!("accept: {error}"))),
        }
    };
    socket.set_nonblocking(false).checked()?;
    socket.set_read_timeout(Some(IO_BUDGET)).checked()?;
    socket.read_exact(&mut [0; 1]).checked()?;
    drop(socket);
    assert_eq!(receipt(|| Ok(mailbox.publish_chat(&e)))?, Published::Unknown);
    assert_eq!(mailbox.current_problem(), Some("GlauxMail: no authenticated receipt from the contact"));
    Ok(())
}

#[test]
fn an_outbound_chat_socket_wait_does_not_block_mailbox_calls_or_duplicate_the_attempt() -> TestResult {
    let (a, b) = (identity(21)?, identity(22)?);
    let dir = tempdir().checked()?;
    let slow = TcpListener::bind("127.0.0.1:0").checked()?;
    let addr = slow.local_addr().checked()?;
    let mut mailbox =
        GlauxMailbox::start(a.clone(), reserve()?, vec![peer(&b, addr)], dir.path()).checked()?;
    let e = mailbox.seal(&b.key(), "message").checked()?;
    let started = Instant::now();
    assert_eq!(mailbox.publish_chat(&e), Published::Busy);
    assert!(mailbox.next_incoming().is_none());
    assert_eq!(mailbox.publish_chat(&e), Published::Busy);
    assert_eq!(mailbox.sending.len(), 1);
    assert!(started.elapsed() < IO_BUDGET / 2);
    drop(slow);
    assert_eq!(receipt(|| Ok(mailbox.publish_chat(&e)))?, Published::Unknown);
    Ok(())
}

#[test]
fn connected_payment_socket_has_no_payload_until_a_fresh_authorization() -> TestResult {
    let (a, b) = (identity(26)?, identity(27)?);
    let dir = tempdir().checked()?;
    let listener = TcpListener::bind("127.0.0.1:0").checked()?;
    let address = listener.local_addr().checked()?;
    let mut m =
        GlauxMailbox::start(a.clone(), reserve()?, vec![peer(&b, address)], dir.path()).checked()?;
    let payment = m.seal(&b.key(), "S1").checked()?;
    assert_eq!(m.publish(&payment), Published::Busy);
    let stop = Instant::now() + IO_BUDGET;
    while m.payment_dial(&payment.event_id) != Some(true) {
        assert!(Instant::now() < stop);
        thread::sleep(Duration::from_millis(1));
    }
    listener.set_nonblocking(true).checked()?;
    let (stream, _) = listener.accept().checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "the connection worker completed")))?;
    stream.set_nonblocking(true).checked()?;
    let mut first = [0u8; 1];
    assert_eq!(
        stream.peek(&mut first).checked_error()?.kind(),
        io::ErrorKind::WouldBlock
    );
    // This is the second serialized call after rechecking the wallet.
    assert_eq!(m.publish(&payment), Published::Busy);
    stream.set_nonblocking(false).checked()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .checked()?;
    let mut data = vec![0; 4 + destination(&payment).checked()?.1.len()];
    (&stream)
        .read_exact(&mut data)
        .checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "the complete small loopback frame is already written")))?;
    assert_eq!(data.get(4..).checked()?, destination(&payment).checked()?.1);
    drop(stream); // Lose the ACK. Without another authorized call there is no further transmission.
    let stop = Instant::now() + IO_BUDGET + Duration::from_secs(1);
    while !m.sending.get(&payment.event_id).checked()?.1.is_finished() {
        assert!(Instant::now() < stop);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        listener.accept().checked_error()?.kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(m.publish(&payment), Published::Unknown);
    Ok(())
}

#[test]
fn a_finished_dial_drops_without_sending_when_authorization_is_withdrawn_or_expired() -> TestResult {
    let (a, b) = (identity(32)?, identity(33)?);
    let dir = tempdir().checked()?;
    let listener = TcpListener::bind("127.0.0.1:0").checked()?;
    let address = listener.local_addr().checked()?;
    let mut m = GlauxMailbox::start(a, reserve()?, vec![peer(&b, address)], dir.path()).checked()?;
    for expired in [false, true] {
        let message = m.seal(&b.key(), "S1").checked()?;
        assert_eq!(m.publish(&message), Published::Busy);
        let stop = Instant::now() + IO_BUDGET;
        while m.payment_dial(&message.event_id) != Some(true) {
            assert!(Instant::now() < stop);
            thread::sleep(Duration::from_millis(1));
        }
        let (mut stream, _) = listener.accept().checked()?;
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .checked()?;
        if expired {
            m.confirmed_time(message.expires_at);
            assert_eq!(m.publish(&message), Published::Expired);
        } else {
            m.discard_ready_dial(&message.event_id);
        }
        assert_eq!(stream.read(&mut [0]).checked()?, 0);
    }
    Ok(())
}

#[test]
fn device_clock_spike_is_reversible_but_a_confirmed_expiration_survives_reopen() -> TestResult {
    let dir = tempdir().checked()?;
    let addr = reserve()?;
    let mut m = GlauxMailbox::start(identity(23)?, addr, vec![], dir.path()).checked()?;
    assert_eq!(m.delivery_window(1000, 2000), Some(Published::Busy));
    assert_eq!(m.delivery_window(1000, 950), None);
    m.confirmed_time(1001);
    assert_eq!(m.delivery_window(1000, 950), Some(Published::Expired));
    drop(m);
    let mut m = GlauxMailbox::start(identity(23)?, addr, vec![], dir.path()).checked()?;
    assert_eq!(m.delivery_window(1000, 900), Some(Published::Expired));
    Ok(())
}

#[test]
fn first_frame_deadline_is_measured_from_accept_even_when_a_worker_starts_late() -> TestResult {
    let dir = tempdir().checked()?;
    let a = identity(44)?;
    let b = identity(45)?;
    let mut receiver =
        GlauxMailbox::start(b.clone(), reserve()?, vec![peer(&a, reserve()?)], dir.path()).checked()?;
    let listener = TcpListener::bind("127.0.0.1:0").checked()?;
    let addr = listener.local_addr().checked()?;
    let contacts = contacts(&a, vec![peer(&b, addr)]).checked()?;
    let mail = a.data(contacts.get(&b.key()).checked()?, "ordinary text").checked()?;
    let mut caller = Connection {
        link: Link::Tcp(TcpStream::connect(addr).checked()?),
        deadline: Instant::now() + IO_BUDGET,
    };
    let (socket, _) = listener.accept().checked()?;
    caller.send(destination(&mail).checked()?.1).checked()?;
    let accepted = Instant::now().checked_sub(FIRST_FRAME_BUDGET).checked()?;
    let mut authenticated = None;
    let error = receiver.shared.receive(socket, accepted, |key| authenticated = Some(key)).checked_error()?;
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(authenticated, None);
    assert!(!receiver.owns_incoming(&mail.event_id).checked()?);
    Ok(())
}

#[test]
fn replacing_an_invitation_revokes_the_old_plan_even_if_the_key_returns() -> TestResult {
    let (a, b) = (identity(111)?, identity(112)?);
    let dir = tempdir().checked()?;
    let trap = TcpListener::bind("127.0.0.1:0").checked()?;
    trap.set_nonblocking(true).checked()?;
    let contact = peer(&b, trap.local_addr().checked()?);
    let mut sender = GlauxMailbox::start(a, reserve()?, vec![contact.clone()], dir.path()).checked()?;
    let e = sender.seal(&b.key(), "old route").checked()?;
    let plan = GlauxMailbox::peer_route(&sender.shared, &e).checked()?;
    sender.update_peers(vec![contact.clone()]).checked()?;
    assert!(!plan.revoked.load(Ordering::Acquire));
    sender.update_peers(vec![]).checked()?;
    sender.update_peers(vec![contact]).checked()?;
    assert!(GlauxMailbox::connect(None, plan).is_err());
    assert_eq!(trap.accept().checked_error()?.kind(), io::ErrorKind::WouldBlock);
    Ok(())
}

#[test]
fn a_stopped_reply_is_marked_and_another_one_is_not() -> TestResult {
    let (a, b) = (identity(116)?, identity(117)?);
    let (ad, bd) = (tempdir().checked()?, tempdir().checked()?);
    let (ax, bx) = (reserve()?, reserve()?);
    let mut sender = GlauxMailbox::start(a.clone(), ax, vec![peer(&b, bx)], ad.path()).checked()?;
    let mut receiver = GlauxMailbox::start(b.clone(), bx, vec![peer(&a, ax)], bd.path()).checked()?;
    let original = sender.seal(&b.key(), "S1").checked()?;
    assert_eq!(receipt(|| Ok(sender.publish(&original)))?, Published::Accepted);
    let req = receiver.next_incoming().checked()?;
    let reply = receiver.store_reply(&req.id, "S2").checked()?;
    let stop = Arc::new(AtomicBool::new(false));
    receiver.sending.insert(reply.event_id, (Instant::now(), thread::spawn(|| Ok(())), stop.clone()));
    receiver.stop_reply(&[9; 32]);
    assert!(!stop.load(Ordering::Acquire));
    receiver.stop_reply(&req.id);
    assert!(stop.load(Ordering::Acquire));
    Ok(())
}

#[test]
fn expiry_while_dialing_stops_both_chat_and_reply_before_the_first_byte() -> TestResult {
    let (a, b) = (identity(113)?, identity(114)?);
    let dir = tempdir().checked()?;
    let trap = TcpListener::bind("127.0.0.1:0").checked()?;
    let contact = peer(&b, trap.local_addr().checked()?);
    let mut sender = GlauxMailbox::start(a, reserve()?, vec![contact], dir.path()).checked()?;
    let e = sender.seal(&b.key(), "expired").checked()?;
    for payment in [false, true] {
        let plan = GlauxMailbox::peer_route(&sender.shared, &e).checked()?;
        let ready = GlauxMailbox::connect(None, plan).checked()?;
        let (mut sink, _) = trap.accept().checked()?;
        sink.set_read_timeout(Some(Duration::from_secs(1))).checked()?;
        sender.confirmed_time(e.expires_at);
        let failure = GlauxMailbox::write_frame(&sender.shared, &e, ready, payment).err().checked()?;
        assert_eq!(failure.kind(), io::ErrorKind::TimedOut);
        assert_eq!(sink.read(&mut [0u8; 1]).checked()?, 0);
    }
    Ok(())
}

#[test]
fn damaged_destination_stops_before_connecting_and_preserves_the_file() -> TestResult {
    let dir = tempdir().checked()?;
    let key = dir.path().join("i2p-destination-v1");
    std::fs::write(&key, b"broken").checked()?;
    let trap = TcpListener::bind("127.0.0.1:0").checked()?;
    trap.set_nonblocking(true).checked()?;
    let port = trap.local_addr().checked()?.port();
    let m = GlauxMailbox::start_routed(identity(115)?, &[], vec![], dir.path(), None, None, Some(port)).checked()?;
    let start = Instant::now();
    while m.i2p_status().0 != "key_error" {
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(trap.accept().checked_error()?.kind(), io::ErrorKind::WouldBlock);
    assert_eq!(std::fs::read(key).checked()?, b"broken");
    Ok(())
}

#[test]
fn removed_contact_cannot_send_a_first_frame_to_the_same_listener() -> TestResult {
    let (alice, bob, carol) = (identity(46)?, identity(47)?, identity(48)?);
    let (ad, bd, cd) = (tempdir().checked()?, tempdir().checked()?, tempdir().checked()?);
    let (ax, bx, cx) = (reserve()?, reserve()?, reserve()?);
    let mut a = GlauxMailbox::start(alice.clone(), ax, vec![peer(&bob, bx)], ad.path()).checked()?;
    let mut b = GlauxMailbox::start(bob.clone(), bx, vec![peer(&alice, ax), peer(&carol, cx)], bd.path()).checked()?;
    let mut c = GlauxMailbox::start(carol.clone(), cx, vec![peer(&bob, bx)], cd.path()).checked()?;

    let first = a.seal(&bob.key(), "GSTEXT1\nbefore revocation").checked()?;
    assert_eq!(receipt(|| Ok(a.publish_chat(&first)))?, Published::Accepted);
    assert!(b.owns_incoming(&first.event_id).checked()?);
    let listener = b.listener.as_ref().checked()?.thread().id();
    b.update_peers(vec![peer(&carol, cx)]).checked()?;
    assert_eq!(b.listener.as_ref().checked()?.thread().id(), listener);

    let refused = a.seal(&bob.key(), "GSTEXT1\nafter revocation").checked()?;
    assert_ne!(receipt(|| Ok(a.publish_chat(&refused)))?, Published::Accepted);
    assert!(!b.owns_incoming(&refused.event_id).checked()?);
    let permitted = c.seal(&bob.key(), "GSTEXT1\nunchanged contact").checked()?;
    assert_eq!(receipt(|| Ok(c.publish_chat(&permitted)))?, Published::Accepted);
    assert!(b.owns_incoming(&permitted.event_id).checked()?);
    Ok(())
}

#[test]
fn a_contact_is_reached_where_it_was_heard_then_at_every_signed_address() -> TestResult {
    let (a, b) = (identity(41)?, identity(42)?);
    let dir = tempdir().checked()?;
    let dead = silent();
    let live = TcpListener::bind("127.0.0.1:0").checked()?;
    let alive = live.local_addr().checked()?;
    let mut contact = peer(&b, dead);
    contact.also = vec![alive];
    let mailbox = GlauxMailbox::start(a.clone(), reserve()?, vec![contact.clone()], dir.path()).checked()?;
    let peers = mailbox.peers().checked()?;
    let known = peers.get(&b.key()).checked()?;
    assert_eq!(mailbox.shared.routes(&b.key(), known), vec![dead, alive]);
    // The first address is silent: the next one answers.
    let dialed = GlauxMailbox::connect(None, Plan {
        signalled: false,
        to: b.key(), routes: mailbox.shared.routes(&b.key(), known), recipient: b.recipient(),
        sam: None, closing: mailbox.shared.closing.clone(), revoked: known.revoked.clone(),
    }).checked()?;
    assert!(matches!(dialed.via, Via::Tcp(addr) if addr == alive));
    assert!(mailbox.shared.may_use(&b.key(), known, alive));
    let heard = SocketAddr::from(([192, 168, 7, 9], 4100));
    assert!(!mailbox.shared.may_use(&b.key(), known, heard));
    mailbox.shared.nearby.lock().checked()?.insert(b.key(), (heard, Instant::now()));
    assert_eq!(mailbox.shared.routes(&b.key(), known), vec![heard, dead, alive]);
    assert!(mailbox.shared.may_use(&b.key(), known, heard));
    // More than three extra addresses, or a repeated one, is not a contact.
    let mut crowded = contact.clone();
    crowded.also = (1..=4).map(|n| SocketAddr::from(([10, 0, 0, n], 4000))).collect();
    assert!(contacts(&a, vec![crowded]).is_err());
    let mut repeated = contact;
    repeated.also = vec![dead];
    assert!(contacts(&a, vec![repeated]).is_err());
    Ok(())
}

#[test]
fn a_message_goes_through_a_punched_path_when_no_tcp_address_answers() -> TestResult {
    let (a, b) = (identity(51)?, identity(52)?);
    let (ad, bd) = (tempdir().checked()?, tempdir().checked()?);
    // The TCP listener and UDP hub need the same port. A free TCP
    // port can already have a UDP owner, especially during parallel tests.
    fn dual_port() -> TestResult<SocketAddr> {
        for _ in 0..4096 {
            let tcp = TcpListener::bind("127.0.0.1:0").checked()?;
            let addr = tcp.local_addr().checked()?;
            match std::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, addr.port())) {
                Ok(_) => return Ok(addr),
                // Windows also keeps ranges of ports for itself (WSL, Hyper-V),
                // hundreds in a row, and hands free ones out in order
                Err(e) if matches!(e.kind(), std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied) => continue,
                Err(e) => return Err(TestFailure::new(e)),
            }
        }
        Err(TestFailure::new("no free TCP/UDP port for the local fixture"))
    }
    let dead = silent();
    let signalled = |i: &GlauxIdentity| GlauxPeer { signal: Some([7; 32]), ..peer(i, dead) };
    let ax = dual_port()?;
    let mut sender = GlauxMailbox::start_on(a.clone(), &[ax], vec![signalled(&b)], ad.path(), None, Some(Vec::new())).checked()?;
    let bx = dual_port()?;
    // A contact without a signal key is not waited for: it cannot be told.
    let mute = GlauxMailbox::connect(sender.punch(), Plan {
        to: b.key(), routes: vec![dead], recipient: b.recipient(), sam: None, signalled: false,
        closing: sender.shared.closing.clone(), revoked: Arc::default(),
    });
    assert!(mute.is_err() && sender.punch().checked()?.take_signals().is_empty());
    let mut receiver = GlauxMailbox::start_on(b.clone(), &[bx], vec![peer(&a, dead)], bd.path(), None, Some(Vec::new())).checked()?;
    let (to_a, to_b) = (sender.punch().checked()?, receiver.punch().checked()?);
    // Both "outside" addresses are this computer's loopback, UDP on the listener's port.
    to_a.set_outside(SocketAddr::from(([127, 0, 0, 1], ax.port())));
    to_b.set_outside(SocketAddr::from(([127, 0, 0, 1], bx.port())));
    to_a.set_ready(true);
    to_b.set_ready(true);
    let e = sender.seal(&b.key(), "over a punched path").checked()?;
    let limit = Instant::now().checked_add(Duration::from_secs(30)).checked()?;
    let mut result = Published::Busy;
    while Instant::now() < limit {
        // What the signal channel would carry over Nostr.
        for signal in to_a.take_signals() {
            if let Signal::Offer { to, session, outside } = signal {
                assert_eq!(to, b.key());
                assert!(receiver.accept_punch(&[a.key()], session, outside));
            }
        }
        for signal in to_b.take_signals() {
            if let Signal::Answer { to, session, outside } = signal {
                assert_eq!(to, a.key());
                to_a.answered(b.key(), session, outside);
            }
        }
        result = sender.publish_chat(&e);
        if result != Published::Busy {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(result, Published::Accepted);
    let got = receiver.next_incoming().checked()?;
    assert_eq!(got.text, "over a punched path");
    receiver.done(&got.id);
    // A payment takes the same way: the dial is punched, the frame written after.
    let payment = sender.seal(&b.key(), "S1 over a punched path").checked()?;
    let limit = Instant::now().checked_add(Duration::from_secs(30)).checked()?;
    let mut result = Published::Busy;
    while Instant::now() < limit {
        for signal in to_a.take_signals() {
            if let Signal::Offer { session, outside, .. } = signal {
                assert!(receiver.accept_punch(&[a.key()], session, outside));
            }
        }
        for signal in to_b.take_signals() {
            if let Signal::Answer { session, outside, .. } = signal {
                to_a.answered(b.key(), session, outside);
            }
        }
        result = sender.publish(&payment);
        if result != Published::Busy {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(result, Published::Accepted);
    // The inbox is read on the receiver's own pace: give it a moment.
    let until = Instant::now().checked_add(Duration::from_secs(3)).checked()?;
    let mut arrived = receiver.next_incoming();
    while arrived.is_none() && Instant::now() < until {
        thread::sleep(Duration::from_millis(20));
        arrived = receiver.next_incoming();
    }
    assert_eq!(arrived.checked()?.text, "S1 over a punched path");
    // One contact does not take every path, and none is taken for a stranger.
    let outside = SocketAddr::from(([127, 0, 0, 1], ax.port()));
    let taken = (10..20u8).filter(|n| receiver.accept_punch(&[a.key()], [*n; 16], outside)).count();
    assert!((1..=2).contains(&taken), "{taken}");
    assert!(!receiver.accept_punch(&[[9; 32]], [1; 16], SocketAddr::from(([127, 0, 0, 1], ax.port()))));
    Ok(())
}

#[test]
#[ignore = "run by funded_glaux_transfer_confirms_after_both_slates_cross_udp"]
fn exchange_funded_slatepacks_over_udp() -> TestResult {
    let fixture = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_AUDIT_GLAUX_FIXTURE").checked()?);
    let (a, b) = (identity(51)?, identity(52)?);
    let (ax, bx) = (reserve()?, reserve()?);
    // This port stays bound to UDP only. There is no listening TCP peer here.
    let dead_port = std::net::UdpSocket::bind("127.0.0.1:0").checked()?;
    let dead = dead_port.local_addr().checked()?;
    assert!(TcpStream::connect(dead).is_err());
    let mut sender = GlauxMailbox::start_on(a.clone(), &[ax], vec![GlauxPeer { signal: Some([7; 32]), ..peer(&b, dead) }], &fixture.join("sender-mail"), None, Some(vec![])).checked()?;
    let mut recipient = GlauxMailbox::start_on(b.clone(), &[bx], vec![peer(&a, dead)], &fixture.join("recipient-mail"), None, Some(vec![])).checked()?;
    let (pa, pb) = (sender.punch().checked()?, recipient.punch().checked()?);
    for (p, addr) in [(&pa, ax), (&pb, bx)] {
        p.set_outside(addr);
        p.set_ready(true);
    }
    let signal = |sender: &GlauxMailbox, recipient: &mut GlauxMailbox, from, to| -> TestResult {
        let (x, y) = (sender.punch().checked()?, recipient.punch().checked()?);
        for signal in x.take_signals() {
            if let Signal::Offer {to: peer, session, outside} = signal {
                assert_eq!(peer, to);
                assert!(recipient.accept_punch(&[[9; 32], from], session, outside));
            }
        }
        for signal in y.take_signals() {
            if let Signal::Answer {to: peer, session, outside} = signal {
                assert_eq!(peer, from);
                x.answered(to, session, outside);
            }
        }
        Ok(())
    };
    let report = |name: &str, text: &str| -> TestResult {
        std::fs::write(fixture.join("arrival.tmp"), text).checked()?;
        std::fs::rename(fixture.join("arrival.tmp"), fixture.join(name)).checked()
    };
    let s1 = std::fs::read_to_string(fixture.join("s1")).checked()?;
    let envelope = sender.seal(&b.key(), &s1).checked()?;
    assert_eq!(receipt(|| {
        signal(&sender, &mut recipient, a.key(), b.key())?;
        Ok(sender.publish(&envelope))
    })?, Published::Accepted);
    let received = recipient.next_incoming().checked()?;
    assert_eq!(received.from, a.key());
    assert_eq!(received.text, s1);
    report("s1.arrived", &received.text)?;
    let until = Instant::now() + Duration::from_secs(30);
    while !fixture.join("s2").is_file() {
        assert!(Instant::now() < until, "wallet did not supply the signed reply");
        thread::sleep(Duration::from_millis(20));
    }
    let s2 = std::fs::read_to_string(fixture.join("s2")).checked()?;
    assert_eq!(receipt(|| {
        signal(&recipient, &mut sender, b.key(), a.key())?;
        Ok(recipient.reply(&received.id, &s2))
    })?, Published::Accepted);
    let arrived = sender.next_incoming().checked()?;
    assert_eq!(arrived.from, b.key());
    assert_eq!(arrived.text, s2);
    report("s2.arrived", &arrived.text)?;
    recipient.done(&received.id);
    sender.done(&arrived.id);
    assert!(sender.next_incoming().is_none() && recipient.next_incoming().is_none());
    Ok(())
}

// One admitted contact sends more than anybody reads in a quarter of an hour. Its messages, read
// and marked done, stay until confirmed time passes their deadline. They may take that contact's
// share of the inbox and no more: another contact's message is still stored and acknowledged.
#[test]
fn one_contact_cannot_fill_the_inbox_for_the_others() -> TestResult {
    let (flooder, receiver, honest) = (identity(41)?, identity(42)?, identity(43)?);
    let (rd, hd) = (tempdir().checked()?, tempdir().checked()?);
    let (fx, rx, hx) = (reserve()?, reserve()?, reserve()?);
    let time = now();
    let deadline = time.saturating_add(600);
    {
        let to = contacts(&flooder, vec![peer(&receiver, rx)]).checked()?;
        let from = contacts(&receiver, vec![peer(&flooder, fx)]).checked()?;
        let mut store = Store::open(rd.path(), receiver.clone()).checked()?;
        let message = |n: u32, until: u64| flooder.data_at(to.get(&receiver.key()).checked()?, until, format!("GSTEXT1\n{n}").as_bytes()).checked();
        let mut refused_at = None;
        // the same calls the listener makes for a frame it has authenticated
        for n in 0..513u32 {
            let cipher = message(n, deadline)?;
            receiver.open_at(&from, &cipher, false, time).checked()?;
            let id = hash(&cipher);
            if store.accept(&id, deadline, &cipher).is_err() {
                refused_at = Some(n);
                break;
            }
            store.done(&id).checked()?;
        }
        assert!(refused_at.is_some_and(|n| n < 512), "one contact was given the whole inbox: first refusal at {refused_at:?}");
        // its own share comes back as confirmed time passes the deadline of what it sent
        store.note_time(deadline);
        let later = message(1000, deadline.saturating_add(300))?;
        store.accept(&hash(&later), deadline.saturating_add(300), &later).checked()?;
    }
    let mut inbox = GlauxMailbox::start(receiver.clone(), rx, vec![peer(&flooder, fx), peer(&honest, hx)], rd.path()).checked()?;
    let mut sender = GlauxMailbox::start(honest.clone(), hx, vec![peer(&receiver, rx)], hd.path()).checked()?;
    let payment = sender.seal(&receiver.key(), "GSTEXT1\nfrom another contact").checked()?;
    assert_eq!(receipt(|| Ok(sender.publish_chat(&payment)))?, Published::Accepted);
    let mut seen = false;
    while let Some(incoming) = inbox.next_incoming() {
        seen |= incoming.id == payment.event_id;
    }
    assert!(seen, "the other contact's message is in the inbox");
    Ok(())
}

// A damaged `admission-floor` file must not switch GlauxMail off until somebody repairs the file
// by hand, and must not be read as "no floor" either: the floor is what refuses a replay of mail
// whose record was already reclaimed. With the floor unknown the mailbox starts and admits
// nothing; the first confirmed chain time is the new floor, on disk again.
#[test]
fn a_damaged_admission_floor_admits_nothing_until_confirmed_time_returns() -> TestResult {
    let (a, b) = (identity(44)?, identity(45)?);
    let dir = tempdir().checked()?;
    let to = contacts(&a, vec![peer(&b, reserve()?)]).checked()?;
    let old = a.data_at(to.get(&b.key()).checked()?, 900, b"reclaimed long ago").checked()?;
    let fresh = a.data_at(to.get(&b.key()).checked()?, 5000, b"fresh").checked()?;
    let floor = dir.path().join("glaux-mail-v1/admission-floor");
    {
        let mut store = Store::open(dir.path(), b.clone()).checked()?;
        store.note_time(1001);
        assert!(store.terminal_expiry(900).checked()?);
    }
    let original = std::fs::read(&floor).checked()?;
    assert_eq!(original.len(), 40);
    let mut flipped = original.clone();
    *flipped.last_mut().checked()? ^= 1;
    let damages = [flipped, original.get(..10).checked()?.to_vec(), Vec::new(), [original.as_slice(), &[0]].concat()];
    for damaged in damages {
        std::fs::write(&floor, &damaged).checked()?;
        // the mailbox starts, and so does the repair of the inbox while locked
        drop(GlauxMailbox::start(b.clone(), reserve()?, vec![], dir.path()).checked()?);
        GlauxMailbox::offline_inbox(dir.path(), &b, true).checked()?;
        let mut store = Store::open(dir.path(), b.clone()).checked()?;
        assert!(store.accept(&hash(&old), 900, &old).is_err(), "what the lost floor refused is not admitted");
        assert!(store.accept(&hash(&fresh), 5000, &fresh).is_err(), "nothing is admitted while the floor is unknown");
        assert!(!store.owns(&hash(&fresh)).checked()? && !store.confirmed_expiry(900));
        assert_eq!(std::fs::read(&floor).checked()?, damaged, "no guess is written over the file");
        // confirmed time returns: it is the floor, and it is on disk again
        store.note_time(1001);
        assert!(store.accept(&hash(&old), 900, &old).is_err());
        drop(store);
        assert_eq!(std::fs::read(&floor).checked()?, original);
        let store = Store::open(dir.path(), b.clone()).checked()?;
        assert!(store.confirmed_expiry(900) && store.accept(&hash(&old), 900, &old).is_err());
    }
    let store = Store::open(dir.path(), b).checked()?;
    store.accept(&hash(&fresh), 5000, &fresh).checked()?;
    Ok(())
}

// Anybody who knows the I2P address can open streams to it and say nothing. Such streams may hold
// every general place for the fifteen seconds a first frame is given; the place kept for the
// addresses of current contacts stays free, and a contact's message arrives meanwhile.
#[test]
fn silent_i2p_streams_of_a_stranger_leave_a_place_for_a_contact() -> TestResult {
    let (port, state) = sam_fixture::router()?;
    let (a, b) = (identity(141)?, identity(142)?);
    let (ad, bd) = (tempdir().checked()?, tempdir().checked()?);
    let mut sender = GlauxMailbox::start_routed(a.clone(), &[], vec![], ad.path(), None, None, Some(port)).checked()?;
    let mut alice = peer(&a, reserve()?);
    alice.endpoint = None;
    alice.i2p = Some(listening(&sender, &state)?);
    let mut receiver = GlauxMailbox::start_routed(b.clone(), &[], vec![alice], bd.path(), None, None, Some(port)).checked()?;
    let mut bob = peer(&b, reserve()?);
    bob.endpoint = None;
    bob.i2p = Some(listening(&receiver, &state)?);
    let slot = sam_fixture::NAMES.iter().position(|name| Some(*name) == bob.i2p.as_deref()).checked()?;
    sender.update_peers(vec![bob]).checked()?;
    let wait_listening = |limit: Duration| -> TestResult<bool> {
        let start = Instant::now();
        loop {
            if state.lock().checked()?.pending.contains_key(&slot) { return Ok(true); }
            if start.elapsed() >= limit { return Ok(false); }
            thread::sleep(Duration::from_millis(10));
        }
    };
    // a destination no contact has
    let stranger = format!("{}BQAEAAcAAA==", "AAAD".repeat(128));
    let started = Instant::now();
    let mut held = Vec::new();
    for _ in 0..12 {
        if !wait_listening(Duration::from_secs(2))? { break; }
        let mut stream = state.lock().checked()?.pending.remove(&slot).checked()?;
        writeln!(stream, "{stranger}").checked()?;
        held.push(stream);
    }
    assert!(held.len() >= admission::MAX_ACTIVE, "the stranger opened {} streams", held.len());
    assert!(wait_listening(Duration::from_secs(2))?, "the receiver still asks for the next stream");
    let message = sender.seal(&b.key(), "GSTEXT1\nfrom a contact").checked()?;
    assert_eq!(receipt(|| Ok(sender.publish_chat(&message)))?, Published::Accepted);
    assert_eq!(receiver.next_incoming().checked()?.id, message.event_id);
    assert!(started.elapsed() < i2p::FIRST, "delivered while the silent streams were still held");
    drop(held);
    Ok(())
}

/// Two devices whose clocks are hours off, each in its own direction: what one
/// seals the other opens, by the time the chain confirmed to both (ADR-093).
#[test]
fn mail_between_two_wrong_clocks_is_not_past_its_deadline() -> TestResult {
    let (a, b) = (identity(35)?, identity(36)?);
    let addr = "127.0.0.1:12345".parse().checked()?;
    let recipient = checked_contact(&a, &peer(&b, addr)).checked()?;
    let peers = Contacts::from([(a.key(), checked_contact(&b, &peer(&a, addr)).checked()?)]);
    let right = now() + 3 * 3600;
    a.note_time(right);
    let sealed = a.data(&recipient, "hello").checked()?;
    assert!(sealed.expires_at.abs_diff(right + crypto::LIFETIME) < 60);
    let wire = sealed.bytes.get(fly_paycore_mailbox::GLAUX_ENVELOPE_MAGIC.len() + 32..).checked()?;
    // this device has not heard the time and takes it for one from the future
    assert!(b.open(&peers, wire, false).is_err());
    b.note_time(right);
    assert!(b.open(&peers, wire, false).is_ok());
    // the other way round
    b.note_time(right - 6 * 3600);
    assert!(b.open(&peers, wire, false).is_err());
    Ok(())
}
