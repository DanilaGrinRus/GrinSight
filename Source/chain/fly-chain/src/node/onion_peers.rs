//! A Grin peer record is IP-only. Keep owner-supplied v3 names in memory
//! and use an unspecified IPv6 address with a unique, local scope ID as a
//! connection key. The scope is never serialized on the Grin wire.
use super::*;
use std::net::{Ipv6Addr, SocketAddrV6};
use std::sync::atomic::AtomicU32;

const LIMIT: usize = 8;
const LIVE: usize = 2;
static NEXT: AtomicU32 = AtomicU32::new(1);

fn parse(raw: &str, default_port: u16, tor: bool) -> Result<Vec<(String, u16)>, &'static str> {
    if raw.len() > 1024 || !tor || default_port == 0 {
        return Err("onion peers require Tor");
    }
    let mut list = Vec::new();
    for token in raw.split_whitespace() {
        let (host, port) = match token.split_once(':') {
            Some((host, value)) => (
                host,
                value
                    .parse::<u16>()
                    .ok()
                    .filter(|p| *p != 0)
                    .ok_or("invalid port")?,
            ),
            None => (token, default_port),
        };
        let host = fly_chain_tor::onion_name(host).ok_or("invalid onion address")?;
        if list.iter().any(|(known, _)| known == &host) {
            continue;
        }
        if list.len() >= LIMIT {
            return Err("too many onion addresses");
        }
        list.push((host, port));
    }
    Ok(list)
}

fn key(port: u16) -> Result<SocketAddr, &'static str> {
    let id = NEXT
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| "peer slots exhausted")?;
    Ok(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, port, 0, id).into())
}

// Only take explicitly configured v3 names, never relay or wallet addresses.
pub(super) fn initial(peers: &[String], net: Net, tor: bool) -> Vec<Candidate> {
    if !tor {
        return Vec::new();
    }
    let port = seed_names(net, &[]).1.unwrap_or_default();
    let mut result = Vec::new();
    for entry in peers.iter().filter(|s| crate::net::is_onion(s)) {
        let Ok(items) = parse(entry, port, true) else {
            continue;
        };
        let [(name, port)] = items.as_slice() else {
            continue;
        };
        if result
            .iter()
            .any(|c: &Candidate| c.onion.as_ref() == Some(name))
        {
            continue;
        }
        let Ok(addr) = key(*port) else { break };
        let mut c = Candidate::new(addr, true, Instant::now());
        c.onion = Some(name.clone());
        result.push(c);
        if result.len() == LIMIT {
            break;
        }
    }
    result
}

impl Node {
    pub(super) fn onion(&self, addr: SocketAddr) -> Option<&str> {
        self.candidates
            .iter()
            .find(|c| c.addr == addr)?
            .onion
            .as_deref()
    }

    pub(super) fn configure_onions(&mut self, raw: &str, now: Instant) -> Result<(), &'static str> {
        let port = seed_names(self.chain.net(), &[]).1.unwrap_or(0);
        let list = parse(raw, port, self.route.is_tor())?;
        let mut add = Vec::new();
        for (name, port) in &list {
            if self
                .candidates
                .iter()
                .any(|c| c.addr.port() == *port && c.onion.as_ref() == Some(name))
            {
                continue;
            }
            let mut c = Candidate::new(key(*port)?, true, now);
            c.onion = Some(name.clone());
            add.push(c);
        }
        let removed: Vec<_> = self
            .candidates
            .iter()
            .filter_map(|c| {
                let name = c.onion.as_ref()?;
                (!list
                    .iter()
                    .any(|(other, port)| other == name && *port == c.addr.port()))
                .then_some(c.addr)
            })
            .collect();
        for addr in removed {
            self.leave(addr, false, "onion peer removed");
            self.candidates.retain(|c| c.addr != addr);
        }
        self.candidates.extend(add);
        Ok(())
    }

    pub(super) fn dial_onions(&mut self, now: Instant) {
        if !self.route.is_tor() {
            return;
        }
        let active = self
            .candidates
            .iter()
            .filter(|c| c.onion.is_some() && c.state != Try::Idle)
            .count();
        let mut ready: Vec<_> = self
            .candidates
            .iter()
            .filter(|c| {
                c.onion.is_some() && !c.dropped && c.state == Try::Idle && c.next_try <= now
            })
            .map(|c| (c.next_try, c.addr))
            .collect();
        ready.sort_by_key(|p| p.0);
        // Removing and re-adding an address cannot start unbounded workers.
        // Only the owner creates these references. Workers can only drop them.
        let dialing = Arc::strong_count(&self.onion_dials).saturating_sub(1);
        for (_, addr) in ready
            .into_iter()
            .take(LIVE.saturating_sub(active.max(dialing)))
        {
            self.connect(addr);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Public Tor test address for parsing only. No test contacts it.
    const HOST: &str = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";

    #[test]
    fn addresses_are_tor_only_and_deduplicated_by_identity() {
        let raw = format!("{HOST}\n{}:1234", HOST.to_uppercase());
        assert_eq!(
            parse(&raw, 3414, true).unwrap(),
            vec![(HOST.to_owned(), 3414)]
        );
        assert_eq!(parse(HOST, 13414, true).unwrap()[0].1, 13414);
        assert!(parse(&raw, 3414, false).is_err());
        assert_eq!(
            parse(&format!("{HOST}:9999"), 3414, true).unwrap()[0].1,
            9999
        );
        for bad in [
            "peer.onion",
            "localhost",
            "127.0.0.1",
            &HOST.replacen('d', "e", 1),
            &format!("{HOST}:0"),
            &format!("http://{HOST}"),
            &format!("{HOST} invalid"),
        ] {
            assert!(parse(bad, 3414, true).is_err());
        }
        assert!(parse("", 3414, true).unwrap().is_empty());
    }

    #[test]
    fn configured_onion_is_only_a_tor_data_supplier() {
        let peers = vec!["127.0.0.1".to_owned(), HOST.to_owned(), HOST.to_uppercase()];
        assert!(initial(&peers, Net::Main, false).is_empty());
        assert!(initial(&peers, Net::Automated, true).is_empty());
        let mut pool = initial(&peers, Net::Test, true);
        assert_eq!(pool.len(), 1);
        let addr = pool[0].addr;
        assert_eq!(addr.port(), 13414);
        let now = Instant::now();
        let mut names = Names::new(vec![], None, now);
        names.answered(&names.origin.clone(), vec![addr], &mut pool, now);
        assert!(pool[0].bulk_only);
        assert_eq!(initial(&peers, Net::Main, true)[0].addr.port(), 3414);
    }

    #[test]
    fn no_alias_reuse_or_native_dial() {
        let a = key(3414).unwrap();
        assert_ne!(a, key(3414).unwrap());
        assert!(crate::net::Route::Native
            .connect(&a, Duration::from_millis(1))
            .is_err());
        assert!(crate::net::Route::Native
            .lookup(&format!("{HOST}:3414"), None)
            .is_empty());
    }
}
