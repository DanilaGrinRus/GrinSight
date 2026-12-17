//! Download a historical header run on the regular P2P connections.
//! Historical replies never enter chain selection. For repair we check a
//! disposable chain against the retained start. The export worker binds
//! every header it uses to its already-verified index.
use super::{later, Node, MAX_BATCH, REPLY_IDLE};
use grin_core::core::{hash::Hash, BlockHeader};
use std::net::SocketAddr;
use std::sync::mpsc::SyncSender;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

mod overlap;
pub(super) use overlap::Overlap;

const DEADLINE: Duration = Duration::from_secs(12);
pub(super) const P2P_HEADERS_PER_CHUNK: usize = 32;

type Answer = Option<(SocketAddr, Vec<BlockHeader>)>;

pub(super) struct TransferRun {
    locator: Hash,
    avoid: Vec<SocketAddr>,
    bytes: Arc<AtomicU64>,
    rows: Arc<AtomicU64>,
    reply: SyncSender<Answer>,
    queued: Instant,
    deadline: Instant,
    receiving: Option<Receiving>,
}

struct Receiving {
    addr: SocketAddr,
    sent: Instant,
    last: Option<Instant>,
    headers: Vec<BlockHeader>,
}

impl TransferRun {
    // Native history uses the ordinary quota and chunk accounting, but
    // has no dependency on an autonomous checkpoint export being active.
    pub(super) fn native(
        locator: Hash, avoid: Vec<SocketAddr>, reply: SyncSender<Answer>, now: Instant,
    ) -> Self {
        Self {
            locator, avoid, reply, bytes: Default::default(), rows: Default::default(),
            queued: now, deadline: later(now, DEADLINE), receiving: None,
        }
    }

    pub(super) fn uses(&self, address: SocketAddr) -> bool {
        self.receiving
            .as_ref()
            .is_some_and(|run| run.addr == address)
    }
}

impl Node {
    pub(super) fn request_history(
        &mut self,
        locator: Hash,
        avoid: Vec<SocketAddr>,
        bytes: Arc<AtomicU64>,
        rows: Arc<AtomicU64>,
        reply: SyncSender<Answer>,
    ) {
        if !self.point.autonomous() || self.transfer_run.is_some() {
            let _ = reply.try_send(None);
            return;
        }
        let now = Instant::now();
        self.transfer_run = Some(TransferRun {
            locator,
            avoid,
            bytes,
            rows,
            reply,
            queued: now,
            deadline: later(now, DEADLINE),
            receiving: None,
        });
    }

    /// Give the export one turn after regular downloads have had the quota
    /// to themselves for a while. A succession of fast exports cannot keep
    /// the state and body pipelines from receiving their normal turns.
    pub(super) fn transfer_waited(&self, now: Instant) -> bool {
        self.transfer_run.as_ref().is_some_and(|run| {
            run.receiving.is_none() && now.saturating_duration_since(run.queued) >= REPLY_IDLE
        })
    }

    pub(super) fn history_link_lost(&mut self, address: SocketAddr) {
        if self
            .transfer_run
            .as_ref()
            .is_some_and(|run| run.uses(address))
        {
            self.finish_history(false);
        }
    }

    fn finish_history(&mut self, complete: bool) {
        let Some(run) = self.transfer_run.take() else {
            return;
        };
        let answer = run.receiving.map(|got| {
            if complete {
                if let Some(last) = got.last {
                    self.history_rates.retain(|addr| self.links.iter().any(|link| link.addr == *addr));
                    self.history_rates.observe(
                        got.addr, got.headers.len(), last.saturating_duration_since(got.sent),
                    );
                }
            }
            // Even an empty answer identifies the peer for the next attempt.
            (got.addr, if complete { got.headers } else { Vec::new() })
        });
        let _ = run.reply.try_send(answer);
    }

    /// True when this chunk was reserved for export, including empty replies.
    pub(super) fn historical_chunk(
        &mut self,
        from: SocketAddr,
        headers: Vec<BlockHeader>,
    ) -> Result<(), Vec<BlockHeader>> {
        let now = Instant::now();
        if let Some(run) = self.transfer_run.as_ref().filter(|run| run.uses(from)) {
            let bytes = headers
                .iter()
                .filter_map(fly_chain_headers::write_header)
                .map(|header| u64::try_from(header.len()).unwrap_or(u64::MAX))
                .fold(0u64, u64::saturating_add);
            run.bytes.fetch_add(bytes, Ordering::Relaxed);
            run.rows.fetch_add(
                u64::try_from(headers.len()).unwrap_or(u64::MAX),
                Ordering::Relaxed,
            );
        }
        if self
            .transfer_run
            .as_ref()
            .is_some_and(|run| run.uses(from) && now >= run.deadline)
        {
            self.finish_history(false);
            self.leave(
                from,
                false,
                "historical headers arrived after their deadline",
            );
            return Ok(());
        }
        let Some(run) = self
            .transfer_run
            .as_mut()
            .and_then(|run| run.receiving.as_mut())
            .filter(|active| active.addr == from)
        else {
            return Err(headers);
        };
        let size = headers.len();
        let used = run.headers.len().saturating_add(size);
        if size > P2P_HEADERS_PER_CHUNK || used > MAX_BATCH {
            self.finish_history(false);
            self.leave(from, false, "oversized historical header reply");
            return Ok(());
        }
        run.headers.extend(headers);
        run.last = Some(now);
        if size < P2P_HEADERS_PER_CHUNK || used == MAX_BATCH {
            self.finish_history(true);
        }
        Ok(())
    }

    pub(super) fn tend_history_transfer(&mut self, now: Instant) {
        let Some(run) = &self.transfer_run else {
            return;
        };
        if let Some(active) = &run.receiving {
            // The adapter gets chunks of 32 without an end marker. A short
            // reply whose length is a multiple of 32 ends by silence.
            if active
                .last
                .is_some_and(|last| now.saturating_duration_since(last) >= REPLY_IDLE)
            {
                let addr = active.addr;
                self.finish_history(true);
                self.leave(
                    addr,
                    false,
                    "historical header response ended without a final short chunk",
                );
            } else if now >= run.deadline {
                let addr = active.addr;
                self.finish_history(false);
                // Close the wire session so a delayed response cannot bind to
                // a later GetHeaders on the same connection.
                self.leave(addr, false, "historical headers timed out");
            }
            return;
        }
        if now >= run.deadline {
            self.finish_history(false);
            return;
        }
        let peer = self
            .links
            .iter()
            .filter(|link| {
                !run.avoid.contains(&link.addr)
                    && !self.requested_headers(link.addr)
                    && !self.peer_survey.busy(link.addr)
                    && self.bulk_available(link.addr, now)
            })
            .min_by_key(|link| self.history_rates.rank(link.addr))
            .map(|link| {
                (
                    link.addr,
                    link.peer.send_header_request(vec![run.locator]).is_ok(),
                )
            });
        if let Some((address, sent)) = peer {
            if !sent {
                self.leave(
                    address,
                    false,
                    "historical header request could not be sent",
                );
                return;
            }
            self.note_header_request(address);
            if let Some(run) = &mut self.transfer_run {
                run.deadline = later(now, DEADLINE);
                run.receiving = Some(Receiving {
                    addr: address,
                    sent: now,
                    last: None,
                    headers: Vec::new(),
                });
            }
        }
    }
}
