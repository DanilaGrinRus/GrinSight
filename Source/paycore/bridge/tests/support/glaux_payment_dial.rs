use super::*;
use fly_paycore_bridge::ports::GlauxControl;

#[derive(Default)]
struct DialState {
    started: bool,
    ready: bool,
    wrote: bool,
    publishing: Option<Published>,
    receipt: Option<Published>,
    publishes: usize,
    polls: usize,
    expired_reply: Option<Incoming>,
}
struct ControlledDial(Rc<RefCell<DialState>>);

impl Mailbox for ControlledDial {
    fn seal(&mut self, _: &[u8; 32], _: &str) -> Result<Envelope, String> {
        Ok(Envelope {
            event_id: [11; 32],
            bytes: fly_paycore_mailbox::GLAUX_ENVELOPE_MAGIC.to_vec(),
            expires_at: WINDOW_END,
        })
    }
    fn publish(&mut self, _: &Envelope) -> Published {
        let mut state = self.0.borrow_mut();
        state.publishes += 1;
        if let Some(outcome) = state.publishing {
            return outcome;
        }
        if state.started && state.ready {
            state.wrote = true;
            state.started = false;
            Published::Accepted
        } else {
            state.started = true;
            Published::Busy
        }
    }
    fn next_incoming(&mut self) -> Option<Incoming> {
        self.0.borrow().expired_reply.as_ref().map(|message| Incoming {
            id: message.id,
            from: message.from,
            text: message.text.clone(),
        })
    }
    fn resend_reply(&mut self, id: &[u8; 32]) -> Option<Published> {
        self.0.borrow().expired_reply.as_ref()
            .filter(|message| message.id == *id)
            .map(|_| Published::Expired)
    }
    fn reply(&mut self, _: &[u8; 32], _: &str) -> Published {
        Published::Busy
    }
    fn done(&mut self, id: &[u8; 32]) {
        let mut state = self.0.borrow_mut();
        if state.expired_reply.as_ref().is_some_and(|message| message.id == *id) {
            state.expired_reply = None;
        }
    }
}
impl GlauxControl for ControlledDial {
    fn poll_receipt(&mut self, event: &[u8; 32]) -> Option<Published> {
        assert_eq!(event, &[11; 32]);
        let mut state = self.0.borrow_mut();
        state.polls += 1;
        state.receipt
    }
    fn payment_dial(&self, _: &[u8; 32]) -> Option<bool> {
        let state = self.0.borrow();
        state.started.then_some(state.ready)
    }
    fn discard_ready_dial(&mut self, _: &[u8; 32]) {
        self.0.borrow_mut().started = false;
    }
    fn active(&self) -> bool {
        true
    }
    fn configure(&mut self, _: bool, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn status(&self) -> Value {
        Value::Null
    }
    fn inspect_invite(&self, _: &str) -> Result<([u8; 32], Option<[u8; 32]>, String), String> {
        Err("unused".into())
    }
    fn update_contacts(&mut self, _: &[([u8; 32], String)]) {}
}

impl GlauxControl for Post {
    fn active(&self) -> bool { true }
    fn status(&self) -> Value { Value::Null }
    fn configure(&mut self, _: bool, _: &str, _: &str) -> Result<(), String> { Ok(()) }
    fn inspect_invite(&self, _: &str) -> Result<([u8; 32], Option<[u8; 32]>, String), String> {
        Err("unused".into())
    }
    fn update_contacts(&mut self, _: &[([u8; 32], String)]) {}
}

#[test]
fn both_mailboxes_share_the_new_reply_budget_and_keep_deferred_requests() -> TestResult {
    let World { relay, mut a, mut b, .. } = world(true)?;
    let now = Instant::now();
    b.monotonic.set(Some(now));
    let send = prepare(&mut a, 2, GRIN)?;
    let s1 = (*send.get("slate").checked()?).as_str().checked()?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    relay.borrow_mut().mode = Mode::Down;
    assert_eq!(b.kinds()?, vec!["reply_pending"]);
    let (cached_id, cached_reply) = {
        let post = b.post.0.borrow();
        let (id, reply) = post.replies.first_key_value().checked()?;
        (*id, reply.clone())
    };

    let glaux_relay = Relay::new();
    glaux_relay.borrow_mut().next_id = 100;
    let glaux = Post(Rc::new(RefCell::new(PostState {
        me: contact(2)?, relay: glaux_relay.clone(), done: BTreeSet::new(),
        reply_store_full: false, answered_until: None, stopped: vec![],
        round: BTreeSet::new(), replies: BTreeMap::new(), seals: 0,
    })));
    for seed in [70, 71] {
        let key = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]).verifying_key().to_bytes();
        b.b()?.core_mut().contact_set_glaux(key, "Local", "glaux2:test", None).checked()?;
        for _ in 0..3 {
            glaux_relay.borrow_mut().inject(key, contact(2)?, s1)?;
        }
    }
    b.b()?.set_glaux_mailbox(Box::new(glaux.clone()));
    for seed in [3, 4] {
        b.b()?.core_mut().contact_set(contact(seed)?, "Relay contact", None).checked()?;
        for _ in 0..3 {
            relay.borrow_mut().inject(contact(seed)?, contact(2)?, s1)?;
        }
    }
    {
        let mut relay = relay.borrow_mut();
        let original = relay.stored.remove(0);
        assert_eq!(original.0, cached_id);
        relay.stored.push(original);
        let chat = format!("{}hello", fly_paycore_wallet::MESSAGE_PREFIX);
        relay.inject(contact(1)?, contact(2)?, &chat)?;
        relay.mode = Mode::Up;
    }

    let result = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    let events = (*result.get("events").checked()?).as_array().checked()?;
    let busy: BTreeSet<_> = events.iter()
        .filter(|event| event["reason"] == "auto_receive_busy")
        .map(|event| event.get("id").and_then(Value::as_str).checked())
        .collect::<TestResult<BTreeSet<_>>>()?;
    assert_eq!(busy.len(), 5, "the two routes must spend one shared budget");
    assert!(events.iter().any(|event| event["id"] == hex(&cached_id) && event["kind"] == "payment_answered"));
    assert!(events.iter().any(|event| event["kind"] == "message"));
    {
        let post = b.post.0.borrow();
        let saved = post.replies.get(&cached_id).checked()?;
        assert_eq!((&saved.event_id, &saved.bytes), (&cached_reply.event_id, &cached_reply.bytes));
    }

    let done = |b: &Wallet| (b.post.0.borrow().done.len(), glaux.0.borrow().done.len());
    let (nostr_done, glaux_done) = done(&b);
    assert_eq!(nostr_done + glaux_done, 9);
    assert!(b.kinds()?.iter().any(|kind| kind == "deferred"));
    assert_eq!(done(&b), (nostr_done, glaux_done));
    b.monotonic.set(Some(now + Duration::from_millis(250)));
    assert_eq!(b.kinds()?.iter().filter(|kind| kind.as_str() == "payment_answered").count(), 1);
    b.monotonic.set(Some(now + Duration::from_secs(2)));
    b.kinds()?;
    assert_eq!(done(&b), (8, 6));
    assert_eq!(b.post.0.borrow().seals, 7);
    assert_eq!(glaux.0.borrow().seals, 6);
    Ok(())
}

#[test]
fn cancellation_or_confirmed_expiry_between_connect_and_admission_prevents_payment_write() -> TestResult {
    for expired in [false, true] {
        let World { mut a, .. } = world(false)?;
        let contact = ed25519_dalek::SigningKey::from_bytes(&[70; 32])
            .verifying_key()
            .to_bytes();
        let state = Rc::new(RefCell::new(DialState::default()));
        a.b()?
            .core_mut()
            .contact_set_glaux(contact, "Local", "glaux2:test", None)
            .checked()?;
        a.b()?
            .set_glaux_mailbox(Box::new(ControlledDial(Rc::clone(&state))));
        let p = a
            .rpc(
                "paycore.send.prepare",
                json!({"deliver_to":hex(&contact),"amount":GRIN.to_string()}),
            )?
            .checked()?;
        a.rpc("paycore.delivery.pump", json!({"now":true}))?.checked()?;
        assert!(state.borrow().started);
        if expired {
            a.clock.set(Some(WINDOW_END));
        } else {
            a.rpc("paycore.send.cancel", json!({"op":(*p.get("op").checked()?)}))?.checked()?;
        }
        state.borrow_mut().ready = true;
        fly_paycore_bridge::runner::round(a.b()?);
        assert!(!state.borrow().wrote);
        assert!(!state.borrow().started);
    }
    Ok(())
}

#[test]
fn expired_glaux_reply_finishes_the_incoming_record_once() -> TestResult {
    for auto_receive in [false, true] {
        let World { mut a, mut b, .. } = world(auto_receive)?;
        let send = a.rpc("paycore.send.prepare", json!({"amount":GRIN.to_string()}))?.checked()?;
        let state = Rc::new(RefCell::new(DialState {
            expired_reply: Some(Incoming {
                id: [42; 32],
                from: contact(1)?,
                text: (*send.get("slate").checked()?).as_str().checked()?.to_owned(),
            }),
            ..DialState::default()
        }));
        b.b()?.set_glaux_mailbox(Box::new(ControlledDial(Rc::clone(&state))));
        assert_eq!(b.kinds()?, vec!["reply_window_expired"]);
        assert!(state.borrow().expired_reply.is_none());
        assert!(b.kinds()?.is_empty());
    }
    Ok(())
}

// One synthetic Glaux worker per wallet. The test drives its state and
// monotonic clock independently of the confirmed time on the chain.
fn queued(chat: bool) -> TestResult<(Wallet, Rc<RefCell<DialState>>)> {
    let World { mut a, .. } = world(false)?;
    let key = ed25519_dalek::SigningKey::from_bytes(&[70; 32]).verifying_key().to_bytes();
    let state = Rc::new(RefCell::new(DialState {
        publishing: Some(Published::Busy),
        ..DialState::default()
    }));
    a.b()?.core_mut().contact_set_glaux(key, "Local", "glaux2:test", None).checked()?;
    a.b()?.set_glaux_mailbox(Box::new(ControlledDial(Rc::clone(&state))));
    a.b()?.set_publish_retry(Duration::from_secs(2), Duration::from_secs(300));
    if chat {
        a.rpc("paycore.messages.send", json!({"key":hex(&key), "text":"test"}))?.checked()?;
    } else {
        a.rpc("paycore.send.prepare", json!({"deliver_to":hex(&key),"amount":GRIN.to_string()}))?.checked()?;
    }
    Ok((a, state))
}

fn pump(a: &mut Wallet, at: Instant, now: bool) -> TestResult<Option<String>> {
    a.monotonic.set(Some(at));
    let response = a.rpc("paycore.delivery.pump", json!({"now":now}))?.checked()?;
    let published = response.get("published").and_then(Value::as_array).checked()?;
    assert!(published.len() <= 1);
    let Some(event) = published.first() else { return Ok(None) };
    let result = event.get("delivery").or_else(|| event.get("state"));
    Ok(Some(result.and_then(Value::as_str).checked()?.to_owned()))
}

#[test]
fn a_slow_relay_does_not_stop_glaux_and_cancellation_or_expiry_stops_its_own_offer() -> TestResult {
    struct SlowRelay(Post, Rc<Cell<Option<[u8; 32]>>>);
    impl Mailbox for SlowRelay {
        fn seal(&mut self, to: &[u8; 32], text: &str) -> Result<Envelope, String> {
            self.0.seal(to, text)
        }
        fn publish(&mut self, envelope: &Envelope) -> Published {
            self.1.set(Some(envelope.event_id));
            Published::Busy
        }
        fn publishing_payment(&self) -> Option<[u8; 32]> { self.1.get() }
        fn stop_payment(&mut self, id: &[u8; 32]) -> Option<Published> {
            assert_eq!(self.1.take(), Some(*id));
            None
        }
        fn next_incoming(&mut self) -> Option<Incoming> { None }
        fn resend_reply(&mut self, _: &[u8; 32]) -> Option<Published> { Some(Published::Busy) }
        fn reply(&mut self, _: &[u8; 32], _: &str) -> Published { Published::Busy }
        fn done(&mut self, _: &[u8; 32]) {}
    }
    for expired in [false, true] {
        let (mut a, worker) = queued(false)?;
        let pending = Rc::new(Cell::new(None));
        let post = a.post.clone();
        let seen = pending.clone();
        a.b()?.set_mailbox_factory(Box::new(move |_| Ok(Box::new(SlowRelay(post.clone(), seen.clone())))));
        let send = prepare(&mut a, 2, GRIN + 1)?;
        let op = json!({"op":send.get("op").checked()?});
        worker.borrow_mut().publishing = Some(Published::Accepted);
        a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
        assert!(pending.get().is_some());
        assert_eq!(worker.borrow().publishes, 1);
        if expired {
            a.clock.set(Some(WINDOW_END));
            a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
            assert_eq!(a.rpc("paycore.send.status", op)?.checked()?.get("delivery"), Some(&json!("expired")));
        } else {
            a.rpc("paycore.send.cancel", op)?.checked()?;
        }
        assert!(pending.get().is_none());
        a.rpc("paycore.delivery.pump", json!({"now":true}))?.checked()?;
        assert!(pending.get().is_none());
        assert_eq!(worker.borrow().publishes, 1);
    }
    Ok(())
}

#[test]
fn switching_nostr_leaves_glaux_retries_alone_for_both_payment_and_chat() -> TestResult {
    for chat in [false, true] {
        let (mut a, worker) = queued(chat)?;
        let now = Instant::now();
        worker.borrow_mut().publishing = Some(Published::Unknown);
        assert!(pump(&mut a, now, false)?.is_some());
        a.b()?.replace_nostr(None, None, || true);
        let later = now + Duration::from_secs(1);
        assert!(pump(&mut a, later, false)?.is_none());
        assert_eq!(worker.borrow().publishes, 1);
        // Restarting GlauxMail itself should wake its pending traffic.
        let kept = fly_paycore_bridge::ports::Kept {
            nostr: true, onion: true, chain: true, ..Default::default()
        };
        a.b()?.reconfigure_network(kept, || Ok(())).checked()?;
        worker.borrow_mut().publishing = Some(Published::Accepted);
        assert_eq!(pump(&mut a, later, false)?.as_deref(), Some("relay_accepted"));
        assert_eq!(worker.borrow().publishes, 2);
    }
    Ok(())
}

#[test]
fn glaux_busy_polls_preserve_refusal_backoff_for_payments_and_chat() -> TestResult {
    for chat in [false, true] {
        let (mut a, worker) = queued(chat)?;
        let mut now = Instant::now();
        let mut writes = None;
        for seconds in [2, 4, 8, 16, 32, 64, 128, 256, 300, 300] {
            worker.borrow_mut().publishing = Some(Published::Busy);
            assert!(pump(&mut a, now, false)?.is_some());
            assert!(pump(&mut a, now + Duration::from_secs(1), false)?.is_none());
            now += Duration::from_secs(2);
            worker.borrow_mut().publishing = Some(Published::Unknown);
            let waiting = if chat { "waiting" } else { "waiting_relay" };
            assert_eq!(pump(&mut a, now, false)?.as_deref(), Some(waiting));
            assert_eq!(*writes.get_or_insert(a.sim.ops()), a.sim.ops());
            now += Duration::from_secs(seconds);
            assert!(pump(&mut a, now - Duration::from_millis(1), false)?.is_none());
        }
        // The owner can retry during backoff. Success ends all retries.
        worker.borrow_mut().publishing = Some(Published::Accepted);
        assert_eq!(pump(&mut a, now - Duration::from_millis(1), true)?.as_deref(), Some("relay_accepted"));
        assert!(pump(&mut a, now, true)?.is_none());
        assert_eq!(worker.borrow().publishes, 21);
    }
    Ok(())
}

#[test]
fn glaux_expiry_collects_a_verified_receipt_without_sending_again() -> TestResult {
    for chat in [false, true] {
        for receipt in [Some(Published::Accepted), Some(Published::Unknown), None] {
            let (mut a, worker) = queued(chat)?;
            let now = Instant::now();
            assert!(pump(&mut a, now, false)?.is_some());
            worker.borrow_mut().receipt = receipt;
            a.clock.set(Some(WINDOW_END));
            let expected = if receipt == Some(Published::Accepted) { "relay_accepted" } else { "expired" };
            assert_eq!(pump(&mut a, now + Duration::from_secs(2), false)?.as_deref(), Some(expected));
            assert!(pump(&mut a, now + Duration::from_secs(3), true)?.is_none());
            assert_eq!(worker.borrow().publishes, 1);
            assert_eq!(worker.borrow().polls, 1);
        }
    }
    Ok(())
}

#[test]
fn glaux_expiry_bounds_the_final_poll_even_if_confirmed_time_disappears() -> TestResult {
    for chat in [false, true] {
        for finished in [true, false] {
            let (mut a, worker) = queued(chat)?;
            let now = Instant::now();
            assert!(pump(&mut a, now, false)?.is_some());
            worker.borrow_mut().receipt = Some(Published::Busy);
            a.clock.set(Some(WINDOW_END));
            let waiting = if chat { "waiting" } else { "queue_busy" };
            assert_eq!(pump(&mut a, now, true)?.as_deref(), Some(waiting));
            a.b()?.reconfigure_network(Default::default(), || Ok(())).checked()?;
            a.clock.set(None);
            assert_eq!(pump(&mut a, now + Duration::from_secs(44), true)?.as_deref(), Some(waiting));
            if finished {
                worker.borrow_mut().receipt = Some(Published::Accepted);
            }
            let expected = if finished { "relay_accepted" } else { "expired" };
            assert_eq!(pump(&mut a, now + Duration::from_secs(45), true)?.as_deref(), Some(expected));
            assert!(pump(&mut a, now + Duration::from_secs(46), true)?.is_none());
            assert_eq!(worker.borrow().publishes, 1);
            assert_eq!(worker.borrow().polls, 3);
        }
    }
    Ok(())
}
