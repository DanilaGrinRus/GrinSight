//! Private GSQ records share the authenticated Nostr invitation transport,
//! admission limits, replay protection, block list and durable delivery receipts.
use super::*;
use crate::contact_v2::Introduction;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

#[test]
fn contact_v2_requests_stay_in_private_inbox_until_a_decision() -> crate::contact_v2::Result<()> {
    use crate::contact_v2::{Audience, Channels, Identity};
    use zeroize::Zeroizing;
    let net = Network::Test;
    let alice = hex::decode("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")
        .map_err(|_| "key")?
        .try_into()
        .map_err(|_| "key")?;
    let bob = hex::decode("c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5")
        .map_err(|_| "key")?
        .try_into()
        .map_err(|_| "key")?;
    let identity = |n| {
        Identity::from_profile(&Secrets {
            network: net,
            seed: Zeroizing::new(vec![n; 32]),
            root: Zeroizing::new([22; 32]),
            guard_wrap: Zeroizing::new([11; 32]),
            instance: [1; 16],
            account: 0,
            backup_pending: false,
        })
    };
    let (a, b) = (identity(1)?, identity(2)?);
    let card = |owner: &Identity, nostr| {
        owner.issue(
            Channels {
                name: "Test".into(),
                relays: vec!["wss://relay.test".into()],
                nostr,
                signing: identity(9)?.id(),
                encryption: [9; 32],
                i2p: None,
                grin: None,
            },
            Audience::Personal,
            1,
            0,
            |_| Ok(()),
        )
    };
    let target = card(&b, bob)?;
    let q = Introduction::request(card(&a, alice)?, &target)?;
    let mut sender = Saved {
        owner: alice,
        mode: Mode::Any,
        ..Saved::default()
    };
    let mut receiver = Saved {
        owner: bob,
        mode: Mode::Any,
        ..Saved::default()
    };
    let args =
        json!({"npub":npub(&bob).map_err(|_|"npub")?,"body":URL_SAFE_NO_PAD.encode(q.encode()?)});
    sender.submit(net, &args, 100).map_err(|_| "submit")?;
    let request = sender.items.first().ok_or("request")?.packet.clone();
    let wire = request.encode().map_err(|_| "wire")?;
    let mut invited = Saved {
        owner: bob,
        mode: Mode::Card,
        epoch: random_id().map_err(|_| "epoch")?,
        ..Saved::default()
    };
    let issued = invited
        .issue(&json!({"epoch":invited.epoch,"limit":1}))
        .map_err(|_| "code")?;
    let code = field(&issued, "code");
    let mut packet = request.clone();
    packet
        .prepare(net, code, alice, bob)
        .map_err(|_| "prepare")?;
    let coded = packet.encode().map_err(|_| "coded request")?;
    assert!(!coded.contains(code));
    assert!(invited.receive(net, (alice, wire.clone()), 100).is_none());
    let mut foreign = invited.clone();
    foreign.separate.first_mut().ok_or("separate")?.code = random_id().map_err(|_| "foreign")?;
    assert!(foreign.receive(net, (alice, coded.clone()), 100).is_none());
    let mut revoked = invited.clone();
    revoked.change_mode(Mode::Card, 100).map_err(|_| "rotate")?;
    assert!(revoked.receive(net, (alice, coded.clone()), 100).is_none());
    let mut off = invited.clone();
    off.change_mode(Mode::Off, 100).map_err(|_| "off")?;
    assert!(off.receive(net, (alice, coded.clone()), 100).is_none());
    assert!(off.receive(net, (alice, wire.clone()), 100).is_none());
    invited
        .receive(net, (alice, coded.clone()), 100)
        .ok_or("valid invitation")?;
    assert_eq!(invited.separate.first().ok_or("used")?.used, 1);
    invited.items.clear();
    assert!(invited.receive(net, (alice, coded), 100).is_none());
    assert!(receiver
        .receive(net, ([5; 32], wire.clone()), 100)
        .is_none());
    receiver
        .receive(net, (alice, wire.clone()), 100)
        .ok_or("receive")?;
    assert!(receiver.receive(net, (alice, wire), 100).is_none());
    let id = receiver.items.first().ok_or("handle")?.handle.clone();
    assert!(receiver.decide(&id, "accept").is_err());
    assert!(sender
        .receive(
            net,
            (bob, request.receipt().encode().map_err(|_| "downgrade")?),
            100
        )
        .is_none());
    let reply = Introduction::received(&q.encode()?, &b, alice, None)?.accept(target)?;
    let args = json!({"npub":npub(&alice).map_err(|_|"npub")?,"body":URL_SAFE_NO_PAD.encode(reply.encode()?),"id":id});
    receiver.submit(net, &args, 100).map_err(|_| "reply")?;
    let wire = receiver
        .items
        .first()
        .ok_or("reply")?
        .packet
        .encode()
        .map_err(|_| "reply")?;
    // The request went twice, with one link and then with another. The answer to
    // the first is an answer as well.
    let mut twice = sender.clone();
    twice.items.first_mut().ok_or("again")?.packet.at = 105;
    twice.receive(net, (bob, wire.clone()), 110).ok_or("accept the first")?;
    sender.receive(net, (bob, wire), 100).ok_or("accept")?;
    // While a request waits, a later one of the same person takes its place: the
    // card has changed. The earlier does not come back with the relay's copy.
    let goal = card(&b, bob)?;
    let later = |at: u64, card: &crate::contact_v2::Card| -> crate::contact_v2::Result<(String, String)> {
        let q = Introduction::request(card.clone(), &goal)?;
        let mut s = Saved { owner: alice, mode: Mode::Any, ..Saved::default() };
        s.submit(net, &json!({"npub":npub(&bob).map_err(|_| "npub")?,"body":URL_SAFE_NO_PAD.encode(q.encode()?)}), at).map_err(|_| "submit")?;
        let p = &s.items.first().ok_or("later")?.packet;
        Ok((p.id.clone(), p.encode().map_err(|_| "wire")?))
    };
    let own = card(&a, alice)?;
    let (old, new) = (later(100, &own)?, later(101, &own)?);
    let mut waiting = Saved { owner: bob, mode: Mode::Any, ..Saved::default() };
    for (wire, taken) in [(&old, true), (&new, true), (&old, false), (&new, false)] {
        assert_eq!(waiting.receive(net, (alice, wire.1.clone()), 110).is_some(), taken);
    }
    let open: Vec<_> = waiting.items.iter().filter(|i| i.phase == Phase::Incoming).map(|i| i.packet.id.clone()).collect();
    assert_eq!((open, waiting.items.len()), (vec![new.0], 2));
    for n in 0..20 { let _ = waiting.receive(net, (alice, later(102 + n, &own)?.1), 130); }
    assert_eq!(waiting.items.len(), MAX_RECORDS);
    let restarted: Saved =
        serde_json::from_slice(&serde_json::to_vec(&sender).map_err(|_| "save")?)
            .map_err(|_| "open")?;
    let item = restarted.items.first().ok_or("pending")?;
    assert!(
        item.phase == Phase::Incoming && item.packet.intro(net, bob).is_some_and(|i| i.is_reply())
    );
    Ok(())
}

/// What kind of code it is, the maker of the link says. That is enough for "by
/// a link", and never for "met in person".
fn proof(code: &str) -> Option<(String, Mark)> {
    Mark::of(code).map(|_| (String::new(), Mark::Link))
}

impl Packet {
    pub(super) fn intro(&self, net: Network, signer: Key) -> Option<Introduction> {
        let bytes = URL_SAFE_NO_PAD
            .decode(self.text.strip_prefix("GSQ2.")?)
            .ok()?;
        let event = Introduction::envelope(&bytes, net, signer).ok()?;
        (self.id == hex::encode(event.request_id()) && self.accept == event.is_reply())
            .then_some(event)
    }
}

impl Saved {
    pub(super) fn submit(&mut self, net: Network, args: &Value, now: u64) -> Result<(), HostFail> {
        let to = peer_key(field(args, "npub"))?;
        if to == self.owner || self.blocked.contains(&to) {
            return Err(bad_params("recipient"));
        }
        let body = field(args, "body");
        let bytes = URL_SAFE_NO_PAD
            .decode(body)
            .map_err(|_| bad_params("encoding"))?;
        let event = Introduction::envelope(&bytes, net, self.owner).map_err(bad_params)?;
        let text = format!("GSQ2.{body}");
        let id = hex::encode(event.request_id());
        if event.is_reply() {
            let item = self
                .items
                .iter_mut()
                .find(|i| {
                    i.handle == field(args, "id")
                        && i.phase == Phase::Incoming
                        && i.peer == to
                        && i.packet.id == id
                        && !i.packet.accept
                })
                .ok_or_else(|| bad_params("no request"))?;
            let received = item
                .packet
                .intro(net, to)
                .ok_or_else(|| bad_params("request"))?;
            if received.sender().id() != event.recipient()
                || received.recipient() != event.sender().id()
            {
                return Err(bad_params("reply"));
            }
            let mut receipt = item.packet.receipt();
            receipt.text = text;
            receipt.encode()?;
            item.packet = receipt;
            item.phase = Phase::Receipt;
            return Ok(());
        }
        let owner = self.owner;
        let code = field(args, "code");
        if let Some(previous) = self
            .items
            .iter_mut()
            .find(|i| i.peer == to && i.packet.id == id)
        {
            if previous.packet.text != text
                || !matches!(previous.phase, Phase::Queued | Phase::Sent)
            {
                return Err(bad_params("duplicate request"));
            }
            // The person gave another link: the same request goes again with it.
            if !code.is_empty() {
                let mut packet = previous.packet.clone();
                packet.at = now;
                packet.prepare(net, code, owner, to)?;
                if packet.tag != previous.packet.tag {
                    previous.packet = packet;
                    previous.phase = Phase::Queued;
                    previous.proof = proof(code);
                }
            }
            return Ok(());
        }
        // The owner's card has changed since the last request to this person,
        // so the book signed a new one: the earlier can not be answered any more.
        self.items.retain(|i| !(i.peer == to && i.packet.v2() && matches!(i.phase, Phase::Queued | Phase::Sent)));
        if self.items.len() >= 544
            || self.items.iter().filter(|i| i.outbound()).count() >= 32
            || self.items.iter().any(|i| i.peer == to && i.outbound())
        {
            return Err(bad_params("recipient"));
        }
        let mut packet = Packet {
            network: net.name().into(),
            id,
            at: now,
            accept: false,
            name: "GrinSight".into(),
            address: String::new(),
            text,
            tag: String::new(),
            work: 0,
        };
        packet.prepare(net, code, self.owner, to)?;
        self.items.push(Item {
            peer: to,
            handle: random_id()?,
            packet,
            name: String::new(),
            address: String::new(),
            phase: Phase::Queued,
            proof: proof(code),
            friend: false,
        });
        Ok(())
    }
}

impl Service {
    pub(super) fn valid_recipient(&self, packet: &Invitation, now: u64) -> bool {
        let Some(p) = Packet::read(&packet.1, self.net, now) else {
            return false;
        };
        !p.v2()
            || p.intro(self.net, packet.0)
                .is_some_and(|v| Some(v.recipient()) == self.identity)
    }

    pub(crate) fn contact_mail(
        &mut self,
        bridge: &HostBridge,
        args: Value,
        now: u64,
    ) -> Result<Value, HostFail> {
        if self.identity.is_none() || !self.refresh(bridge, now)? {
            return Err(bad_params("identity"));
        }
        let mut state = self.state()?.clone();
        match field(&args, "action") {
            "presentation" => return self.present(state, &args),
            "inbox" => {
                let mut incoming = Vec::new();
                for item in state
                    .items
                    .iter()
                    .filter(|i| i.phase == Phase::Incoming && i.packet.v2())
                {
                    let event = item
                        .packet
                        .intro(self.net, item.peer)
                        .ok_or_else(|| bad_params("damaged introduction"))?;
                    if Some(event.recipient()) != self.identity {
                        return Err(bad_params("wrong recipient"));
                    }
                    incoming.push(json!({"id":item.handle,"link":event.sender().link(),"reply":event.is_reply(),
                        "body":URL_SAFE_NO_PAD.encode(event.encode().map_err(bad_params)?),"sender":hex::encode(item.peer)}));
                }
                return Ok(json!({"incoming":incoming}));
            }
            "submit" => state.submit(self.net, &args, now)?,
            // The owner took a person by hand before the wallet could.
            "proved" => {
                let proof = state.items.iter().find(|i| i.handle == field(&args, "id")).and_then(|i| i.proof.clone());
                let card = crate::contact_v2::Card::parse(field(&args, "link"), self.net).map_err(bad_params)?;
                match proof {
                    Some(proof) => state.prove(&card, proof),
                    None => return Ok(json!({})),
                }
            }
            "close" => {
                let item = state
                    .items
                    .iter_mut()
                    .find(|i| {
                        i.handle == field(&args, "id")
                            && i.phase == Phase::Incoming
                            && i.packet.v2()
                    })
                    .ok_or_else(|| bad_params("unknown introduction"))?;
                item.close();
            }
            _ => return Err(bad_params("mail action")),
        }
        self.save(state)?;
        self.last = None;
        Ok(json!({}))
    }
}
