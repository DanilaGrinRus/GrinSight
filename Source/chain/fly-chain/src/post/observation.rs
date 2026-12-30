//! Ephemeral, passive observations. No peer identity goes over the wallet IPC.
use super::{excesses, Duration, Hashed, Instant, Outbox, SocketAddr, Transaction, SEEN_FOR};
use serde_json::{json, Value};
use std::hash::BuildHasher;

const WINDOW: Duration = Duration::from_secs(15 * 60);
const LIMIT: usize = 16;

#[derive(Default)]
pub(super) struct Window {
    started: Option<Instant>,
    reorg: Option<Instant>,
    sources: Vec<u64>,
    first: Option<u64>,
    last: Option<u64>,
    /// The nodes the stem was given to, as far as they can be told apart.
    /// Each try through Tor goes to another one.
    stem_to: Vec<u64>,
    /// When a node other than those last handed the transaction over.
    seen_at: Option<Instant>,
}

impl Window {
    pub(super) fn sent(&mut self, now: Instant) {
        self.started.get_or_insert(now);
    }
    pub(super) fn reset(&mut self, now: Instant) {
        *self = Self {
            reorg: Some(now),
            // who got the stem does not change with the chain
            stem_to: std::mem::take(&mut self.stem_to),
            ..Self::default()
        };
    }
    pub(super) fn echo(&self, source: Option<u64>) -> bool {
        source.is_some_and(|id| self.stem_to.contains(&id))
    }
    pub(super) fn seen(&mut self, now: Instant) {
        self.seen_at = Some(now);
    }
    pub(super) fn stale(&self, now: Instant) -> bool {
        self.seen_at
            .is_some_and(|t| now.saturating_duration_since(t) >= SEEN_FOR)
    }
    pub(super) fn active(&self, now: Instant) -> bool {
        self.started
            .is_some_and(|t| now.saturating_duration_since(t) < WINDOW)
    }
    pub(super) fn current(&self, when: Instant) -> bool {
        self.reorg.is_none_or(|cut| when >= cut)
    }
    pub(super) fn add(&mut self, source: Option<u64>, now: Instant, minute: u64) {
        self.sent(now);
        let Some(id) = source else { return };
        if !self.active(now) || self.sources.len() >= LIMIT || self.sources.contains(&id) {
            return;
        }
        self.sources.push(id);
        self.first.get_or_insert(minute);
        self.last = Some(minute);
    }
    fn details(&self, now: Instant, block: bool) -> Value {
        let phase = if block {
            "block"
        } else if self.started.is_none() {
            if self.reorg.is_some() {
                "reorg"
            } else {
                "unavailable"
            }
        } else if self.active(now) {
            "observing"
        } else {
            "ended"
        };
        json!({"phase":phase,"count":self.sources.len(),"saturated":self.sources.len()==LIMIT,
            "first_minute":self.first,"last_minute":self.last})
    }
}

impl Outbox {
    pub(crate) fn source_tag(&self, remote: SocketAddr, onion: Option<&str>) -> Option<u64> {
        if let Some(service) = onion {
            return (!service.is_empty())
                .then(|| self.salt.hash_one((1u8, service.to_ascii_lowercase())));
        }
        // Address is the dial target from the link table, never a SOCKS endpoint.
        let ip = remote.ip().to_canonical();
        if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
            return None;
        }
        Some(self.salt.hash_one((0u8, ip)))
    }
    /// The direct stem of `tx` was given to the node with this tag.
    pub(crate) fn stem_given(&mut self, tx: &Transaction, to: Option<u64>) {
        self.stem_goes(&excesses(tx), to);
    }
    /// The stem of the transaction with these kernels goes to the node with
    /// this tag, directly or through Tor.
    pub(crate) fn stem_goes(&mut self, key: &[[u8; 33]], to: Option<u64>) {
        let Some(id) = to else { return };
        let Some(s) = self.sent.iter_mut().find(|s| s.excesses == key) else { return };
        let given = &mut s.observation.stem_to;
        if !given.contains(&id) {
            if given.len() >= LIMIT {
                given.remove(0);
            }
            given.push(id);
        }
    }
    pub(crate) fn transmitted(&mut self, tx: &Transaction, now: Instant) {
        let key = excesses(tx);
        if let Some(s) = self
            .sent
            .iter_mut()
            .find(|s| s.excesses == key && s.mined.is_none())
        {
            s.observation.sent(now);
        }
    }
    pub(crate) fn passive(&self, now: Instant) -> Vec<([u8; 33], super::Hash)> {
        self.sent
            .iter()
            .filter(|s| {
                s.seen
                    && s.mined.is_none()
                    && s.observation.active(now)
                    && s.observation.sources.len() < LIMIT
            })
            .flat_map(|s| s.tx.kernels().iter().map(|k| (k.excess.0, k.hash())))
            .collect()
    }
    pub(crate) fn observation(&self, hex: &str, now: Instant) -> Value {
        let absent = || Window::default().details(now, false);
        if hex.len() != 66 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return absent();
        }
        let mut key = [0u8; 33];
        for (byte, chunk) in key.iter_mut().zip(hex.as_bytes().as_chunks::<2>().0.iter()) {
            let Some(v) = std::str::from_utf8(chunk)
                .ok()
                .and_then(|s| u8::from_str_radix(s, 16).ok())
            else {
                return absent();
            };
            *byte = v;
        }
        let mut matches = self.sent.iter().filter(|s| s.excesses.contains(&key));
        match (matches.next(), matches.next()) {
            (Some(s), None) => s.observation.details(now, s.mined.is_some()),
            _ => absent(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{Adapter, Event, OurTip, Watch};
    use crate::post::{Do, Route, Sent, Stage, STEM_FOR};
    use fly_chain_headers::Net;
    use fly_chain_state::testkit::Source;
    use grin_p2p::ChainAdapter;
    use std::sync::{mpsc, Arc, Mutex};

    fn payment(height: u64) -> Transaction {
        Net::Automated.enter();
        Source::spend_paid(height, 15_000_000)
    }
    fn tracking(txs: &[Transaction], now: Instant) -> Outbox {
        let mut out = Outbox::new(false);
        for tx in txs {
            out.sent.push(Sent {
                tx: tx.clone(),
                excesses: excesses(tx),
                stage: Stage::Stem { at: now },
                route: Route::Tor {
                    busy: false,
                    failed: None,
                    tries: 1,
                },
                seen: false,
                mined: None,
                direct: false,
                deferred_direct: false,
                not_tor: false,
                observation: Default::default(),
            });
        }
        out
    }
    fn id(tx: &Transaction) -> String {
        tx.kernels()[0]
            .excess
            .0
            .iter()
            .map(|v| format!("{v:02x}"))
            .collect()
    }

    #[test]
    fn observation_one_one_one_two_three_no_extra_send_and_reorg() {
        let tx = payment(41);
        let now = Instant::now();
        let mut out = tracking(std::slice::from_ref(&tx), now);
        let key = id(&tx);
        assert_eq!(out.observation(&key, now)["phase"], "unavailable");
        out.transmitted(&tx, now);
        let hashes = [tx.kernels()[0].hash()];
        for (ip, n) in [
            ("192.0.2.1:1", 1),
            ("192.0.2.1:2", 1),
            ("[::ffff:192.0.2.1]:3", 1),
            ("192.0.2.2:1", 2),
            ("192.0.2.3:1", 3),
        ] {
            let addr = ip.parse().unwrap();
            let source = out.source_tag(addr, None);
            out.observe(&hashes, source, now);
            assert_eq!(out.observation(&key, now)["count"], n);
            assert!(out.tend(now + WINDOW, &[addr]).is_empty());
            assert!(out.watched().is_empty());
            assert!(out.announced().is_empty());
            assert_eq!(out.passive(now).len(), 1);
        }
        let proxy = "127.0.0.1:9050".parse().unwrap();
        assert_eq!(out.source_tag(proxy, None), None);
        let service = out.source_tag(proxy, Some("a.onion"));
        assert_ne!(service, None);
        assert_eq!(service, out.source_tag(proxy, Some("A.onion")));
        assert_ne!(service, out.source_tag(proxy, Some("b.onion")));
        out.transmitted(&tx, now + WINDOW);
        out.observe(&hashes, service, now + WINDOW);
        assert!(out.passive(now + WINDOW).is_empty());
        let end = out.observation(&key, now + WINDOW);
        assert_eq!(end["phase"], "ended");
        assert_eq!(end["count"], 3);
        assert_eq!(end.as_object().unwrap().len(), 5);
        out.block(10, &excesses(&tx));
        assert_eq!(out.observation(&key, now)["phase"], "block");
        out.taken_back(Some(9));
        assert!(!out.observe(&hashes, service, now));
        assert_eq!(out.observation(&key, now)["phase"], "reorg");
        assert_eq!(out.observation(&key, now)["count"], 0);
        out.block(11, &excesses(&tx));
        assert_eq!(out.observation(&key, now)["phase"], "block");
        assert_eq!(
            Outbox::new(false).observation(&key, now)["phase"],
            "unavailable"
        );
    }

    /// One payment whose stem went directly to the node at 192.0.2.1.
    fn direct_stem(tx: &Transaction, now: Instant) -> Outbox {
        let mut out = tracking(std::slice::from_ref(tx), now);
        out.direct = true;
        out.sent[0].route = Route::Direct;
        let target = out.source_tag("192.0.2.1:3414".parse().unwrap(), None);
        out.stem_given(tx, target);
        out
    }

    #[test]
    fn an_echo_from_the_node_the_stem_went_to_does_not_stop_the_announcement() {
        let tx = payment(41);
        let now = Instant::now();
        let hashes = [tx.kernels()[0].hash()];
        let peers: [SocketAddr; 2] = ["192.0.2.1:3414".parse().unwrap(), "192.0.2.2:3414".parse().unwrap()];
        let mut out = direct_stem(&tx, now);
        // the same node over another connection is still that node
        let echo = out.source_tag("192.0.2.1:9".parse().unwrap(), None);
        let other = out.source_tag(peers[1], None);
        assert!(!out.observe(&hashes, echo, now));
        assert_eq!(out.observation(&id(&tx), now)["count"], 1, "it is counted all the same");
        assert_eq!(out.watched().len(), 1);
        let due = out.tend(now + STEM_FOR, &peers);
        assert!(matches!(&due[..], [Do::Announce { to, .. }] if *to == peers), "{due:?}");
        // another node holds it: that is news of the network
        assert!(out.observe(&hashes, other, now + STEM_FOR));
        assert!(out.watched().is_empty());
        assert!(out.tend(now + STEM_FOR * 2, &peers).is_empty());
        // a turn of the chain does not make the echo worth more
        out.block(10, &excesses(&tx));
        out.taken_back(Some(9));
        let later = Instant::now();
        assert!(!out.observe(&hashes, echo, later));
        assert!(out.observe(&hashes, other, later));
    }

    #[test]
    fn an_echo_from_a_node_the_stem_reached_through_tor_is_no_sighting() {
        let tx = payment(41);
        let now = Instant::now();
        let hashes = [tx.kernels()[0].hash()];
        let mut out = tracking(std::slice::from_ref(&tx), now);
        let tag = |out: &Outbox, ip: &str| out.source_tag(ip.parse().unwrap(), None);
        // two tries, each to another node
        let given = [tag(&out, "192.0.2.1:3414"), tag(&out, "192.0.2.2:3414")];
        for to in given {
            out.stem_goes(&excesses(&tx), to);
        }
        for echo in given {
            assert!(!out.observe(&hashes, echo, now));
        }
        assert_eq!(out.watched().len(), 1);
        let due = out.tend(now + STEM_FOR, &[]);
        assert!(matches!(&due[..], [Do::Send { fluff: true, .. }]), "{due:?}");
        let other = tag(&out, "192.0.2.3:3414");
        assert!(out.observe(&hashes, other, now + STEM_FOR));
        assert!(out.watched().is_empty());
    }

    #[test]
    fn a_direct_payment_seen_long_ago_and_not_mined_is_announced_again() {
        let tx = payment(41);
        let now = Instant::now();
        let hashes = [tx.kernels()[0].hash()];
        let peers: [SocketAddr; 1] = ["192.0.2.2:3414".parse().unwrap()];
        let seen = |route: Route, allowed: bool| {
            let mut out = direct_stem(&tx, now);
            out.sent[0].route = route;
            out.direct = allowed;
            let other = out.source_tag(peers[0], None);
            assert!(out.observe(&hashes, other, now));
            out
        };
        let mut out = seen(Route::Direct, true);
        let almost = SEEN_FOR.checked_sub(Duration::from_millis(1)).unwrap();
        assert!(out.tend(now + almost, &peers).is_empty());
        assert!(out.tend(now + SEEN_FOR, &[]).is_empty(), "nobody to tell");
        let due = out.tend(now + SEEN_FOR, &peers);
        assert!(matches!(&due[..], [Do::Announce { .. }]), "{due:?}");
        // without the owner's permission nothing is due
        assert!(seen(Route::Direct, false).tend(now + SEEN_FOR * 2, &peers).is_empty());
        // through Tor it is announced once more, and a refusal is no trouble
        let tor = Route::Tor { busy: false, failed: None, tries: 1 };
        let mut out = seen(tor, true);
        assert!(out.tend(now + almost, &peers).is_empty());
        let due = out.tend(now + SEEN_FOR, &peers);
        let [Do::Send { key, fluff: true, .. }] = &due[..] else { panic!("{due:?}") };
        assert!(out.tend(now + SEEN_FOR, &peers).is_empty(), "one try at a time");
        let refused = crate::send::Failed { cause: crate::send::Cause::Node, why: "already have it".into() };
        assert!(out.sent(&key.clone(), Err(refused), now + SEEN_FOR, &peers).is_none());
        assert!(out.trouble().is_none() && out.sent[0].seen);
        assert!(out.tend(now + SEEN_FOR + almost, &peers).is_empty());
        assert_eq!(out.tend(now + SEEN_FOR * 2, &peers).len(), 1);
    }

    #[test]
    fn observation_exact_set_and_bounded_window() {
        let (a, b, c) = (payment(41), payment(42), payment(43));
        let ab = grin_core::core::transaction::aggregate(&[a.clone(), b.clone()]).unwrap();
        let now = Instant::now();
        let mut out = tracking(&[ab.clone(), c.clone()], now);
        for part in [&a, &b] {
            assert!(!out.observe(&[part.kernels()[0].hash()], Some(1), now));
        }
        let all = grin_core::core::transaction::aggregate(&[ab.clone(), c.clone()]).unwrap();
        all.validate(grin_core::core::transaction::Weighting::AsTransaction)
            .unwrap();
        let hashes: Vec<_> = all.kernels().iter().map(|k| k.hash()).collect();
        for n in 0..20 {
            out.observe(&hashes, Some(n), now);
        }
        for tx in [ab, c] {
            let value = out.observation(&id(&tx), now);
            assert_eq!(value["count"], 16);
            assert_eq!(value["saturated"], true);
        }
        assert!(out.passive(now).is_empty());
    }

    #[test]
    fn observation_adapter_excludes_stem_bulk_unverified_and_limits_passive_flood() {
        let tx = payment(41);
        let mut aggregate =
            grin_core::core::transaction::aggregate(&[tx.clone(), payment(42)]).unwrap();
        let (sender, events) = mpsc::sync_channel(32);
        let passive = tracking(std::slice::from_ref(&tx), Instant::now()).watched();
        let watch = Arc::new(Mutex::new(Watch {
            passive,
            ..Default::default()
        }));
        let base = Adapter::new(
            Net::Automated,
            sender,
            Arc::new(OurTip::default()),
            Default::default(),
            watch,
        );
        let addr = "192.0.2.2:123".parse().unwrap();
        let ticket = Arc::default();
        let link = base.connection(addr, Arc::clone(&ticket), false, false);
        link.transaction_received(tx.clone(), true).unwrap();
        base.connection(addr, Arc::clone(&ticket), true, false)
            .transaction_received(tx.clone(), false)
            .unwrap();
        let mut fake = tx.clone();
        fake.body.kernels[0].excess_sig = payment(43).kernels()[0].excess_sig;
        link.transaction_received(fake, false).unwrap();
        aggregate
            .body
            .kernels
            .retain(|k| k.excess == tx.kernels()[0].excess);
        assert!(link.transaction_received(aggregate, false).is_err());
        assert!(events.try_recv().is_err());
        link.transaction_received(tx.clone(), false).unwrap();
        let Event::Heard {
            source: Some((from, generation)),
            ..
        } = events.try_recv().unwrap()
        else {
            panic!()
        };
        assert!(from == addr && Arc::ptr_eq(&ticket, &generation));
        assert!(!Arc::ptr_eq(&generation, &Arc::default()));
        for _ in 0..20 {
            link.transaction_received(tx.clone(), false).unwrap();
        }
        assert!(events.try_iter().count() <= 15);
    }
}
