//! Ephemeral, passive observations. No peer identity goes over the wallet IPC.
use super::{excesses, Duration, Hashed, Instant, Outbox, SocketAddr, Transaction};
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
}

impl Window {
    pub(super) fn sent(&mut self, now: Instant) {
        self.started.get_or_insert(now);
    }
    pub(super) fn reset(&mut self, now: Instant) {
        *self = Self {
            reorg: Some(now),
            ..Self::default()
        };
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
    use crate::post::{Route, Sent, Stage};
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
