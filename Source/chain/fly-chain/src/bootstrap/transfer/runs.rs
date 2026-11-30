//! Standard GetHeaders for the sample runs. The committed index is the
//! source of all positions and work. An untrusted reply can only supply
//! full headers already named by that index.
use super::super::{export, index::Index, invalid};
use crate::adapter::Event;
use fly_chain_headers::Net;
use grin_core::core::{
    hash::{Hash, Hashed},
    BlockHeader,
};
use std::io;
use std::net::SocketAddr;
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::sync::{atomic::AtomicU64, Arc};
use std::time::{Duration, Instant};

pub(super) const NO_PROVIDERS: &str = "no_historical_headers";
const PEERS_PER_RUN: usize = 8;
const WAIT: Duration = Duration::from_secs(26);

#[derive(Default)]
pub(super) struct Traffic {
    pub(super) bytes: Arc<AtomicU64>,
    pub(super) rows: Arc<AtomicU64>,
}

pub(super) struct Runs<'a> {
    index: &'a Index,
    net: Net,
    events: &'a SyncSender<Event>,
    traffic: &'a Traffic,
    cached: Vec<BlockHeader>,
    refused: Vec<SocketAddr>,
}

impl<'a> Runs<'a> {
    pub(super) fn new(
        index: &'a Index,
        net: Net,
        events: &'a SyncSender<Event>,
        traffic: &'a Traffic,
    ) -> Self {
        Self {
            index,
            net,
            events,
            traffic,
            cached: Vec::new(),
            refused: Vec::new(),
        }
    }

    pub(super) fn read(
        &mut self,
        first: u64,
        last: u64,
        cancelled: &impl Fn() -> bool,
    ) -> io::Result<Vec<BlockHeader>> {
        if let Some(headers) = within(&self.cached, first, last) {
            if fly_chain_headers::proof::verify_sample_run(&headers).is_ok() {
                return Ok(headers);
            }
            self.cached.clear();
        }
        let genesis = if first == 0 {
            let header = match self.net {
                Net::Main => grin_core::genesis::genesis_main(),
                Net::Test => grin_core::genesis::genesis_test(),
                Net::Automated => grin_core::genesis::genesis_dev(),
            }
            .header;
            if !export::indexed(self.index.at(0)?).matches(0, &header) {
                return Err(invalid("genesis header differs from the verified index"));
            }
            Some(header)
        } else {
            None
        };
        if last == 0 {
            return genesis
                .map(|h| vec![h])
                .ok_or_else(|| invalid("invalid historical range"));
        }
        let requested = first.max(1);
        let before = self.index.at(requested.saturating_sub(1))?;
        let locator = Hash::from_vec(&before.hash);
        let mut avoid = self.refused.clone();
        for _ in 0..PEERS_PER_RUN {
            let Some((from, reply)) = ask(self.events, self.traffic, locator, &avoid, cancelled)?
            else {
                break;
            };
            let Some(verified) = self.verified(requested, last, locator, reply)? else {
                avoid.push(from);
                if self.refused.len() < PEERS_PER_RUN {
                    self.refused.push(from);
                }
                continue;
            };
            let mut offered: Vec<_> = genesis.clone().into_iter().collect();
            offered.extend(verified);
            if let Some(result) = within(&offered, first, last) {
                if fly_chain_headers::proof::verify_sample_run(&result).is_ok() {
                    self.cached = offered;
                    return Ok(result);
                }
                if self.refused.len() < PEERS_PER_RUN {
                    self.refused.push(from);
                }
            }
            avoid.push(from);
        }
        Err(io::Error::new(io::ErrorKind::NotFound, NO_PROVIDERS))
    }

    fn verified(
        &self,
        first: u64,
        last: u64,
        mut previous: Hash,
        headers: Vec<BlockHeader>,
    ) -> io::Result<Option<Vec<BlockHeader>>> {
        let mut expected = first;
        let mut verified = Vec::new();
        for header in headers {
            // The peer can answer past the committed index. Those headers
            // belong to the ordinary chain follower, not to this proof.
            if expected >= self.index.len() {
                break;
            }
            if header.prev_hash != previous
                || !export::indexed(self.index.at(expected)?).matches(expected, &header)
            {
                // An honest peer may be on a different branch above the
                // sample. Only the additional cache ends at that divergence.
                if expected > last {
                    break;
                }
                return Ok(None);
            }
            expected = expected.saturating_add(1);
            previous = header.hash();
            verified.push(header);
        }
        Ok(Some(verified))
    }
}

fn within(headers: &[BlockHeader], first: u64, last: u64) -> Option<Vec<BlockHeader>> {
    let start = headers.first()?.height;
    let begin = usize::try_from(first.checked_sub(start)?).ok()?;
    let end = usize::try_from(last.checked_sub(start)?).ok()?;
    let run = headers.get(begin..=end)?;
    (!run.is_empty()).then(|| run.to_vec())
}

fn ask(
    events: &SyncSender<Event>,
    traffic: &Traffic,
    locator: Hash,
    avoid: &[SocketAddr],
    cancelled: &impl Fn() -> bool,
) -> io::Result<Option<(SocketAddr, Vec<BlockHeader>)>> {
    let (reply, answer) = sync_channel(1);
    if cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    events
        .try_send(Event::HistoricalRun {
            locator,
            avoid: avoid.to_vec(),
            bytes: traffic.bytes.clone(),
            rows: traffic.rows.clone(),
            reply,
        })
        .map_err(|_| io::Error::new(io::ErrorKind::NotFound, NO_PROVIDERS))?;
    let started = Instant::now();
    while started.elapsed() < WAIT {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match answer.recv_timeout(Duration::from_millis(100)) {
            Ok(reply) => return Ok(reply),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, NO_PROVIDERS))
}

#[cfg(all(test, feature = "test-net"))]
mod tests {
    use super::*;
    use crate::bootstrap::{
        checked::{Checked, TestResult},
        migrate_legacy,
    };
    use fly_chain_state::testkit::Source;
    use std::fs::File;
    use std::sync::{atomic::AtomicBool, Arc, Mutex};

    #[test]
    fn a_different_hash_cannot_be_kept_in_a_historical_reply() -> TestResult {
        Net::Automated.enter();
        let headers = Source::thin(40).headers();
        let temp = tempfile::tempdir().checked()?;
        let mut journal = File::create(temp.path().join(super::super::super::LOG)).checked()?;
        for header in &headers {
            super::super::super::write_frame(&mut journal, header).checked()?;
        }
        drop(journal);
        let view = Arc::new(Mutex::new(crate::node::View::default()));
        migrate_legacy(
            temp.path(),
            Net::Automated,
            &view,
            &AtomicBool::new(false),
            None,
        )
        .checked()?;
        let (index, _) = super::super::super::open_prefix(temp.path(), Net::Automated)
            .checked()?
            .checked()?;
        let (events, _) = sync_channel(1);
        let traffic = Traffic::default();
        let reader = Runs::new(&index, Net::Automated, &events, &traffic);
        let exact = headers.get(20).checked()?;
        let previous = exact.prev_hash;
        assert_eq!(
            reader
                .verified(20, 20, previous, vec![exact.clone()])
                .checked()?,
            Some(vec![exact.clone()])
        );
        let mut other = exact.clone();
        other.pow.proof.nonces.reverse();
        assert_ne!(other.hash(), exact.hash());
        assert!(reader
            .verified(20, 20, previous, vec![other])
            .checked()?
            .is_none());
        let mut extra = headers.get(21).checked()?.clone();
        extra.pow.proof.nonces.reverse();
        assert_eq!(
            reader
                .verified(20, 20, previous, vec![exact.clone(), extra])
                .checked()?,
            Some(vec![exact.clone()])
        );
        Ok(())
    }
}
