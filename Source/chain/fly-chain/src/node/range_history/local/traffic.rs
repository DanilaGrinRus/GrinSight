//! Bounded anonymous counters. No addresses, completed segments or profile
//! data are written to the diagnostic report.
use super::*;
use crate::schedule::Piece;
use std::collections::BTreeSet;
#[derive(Default)]
struct Count {
    sent: u64,
    received: u64,
    bytes: u64,
    requested: BTreeSet<(u8, u64)>,
    seen: BTreeSet<(u8, u64)>,
    peers: BTreeSet<usize>,
}
#[derive(Default)]
pub(in crate::node) struct Traffic {
    peers: BTreeMap<SocketAddr, usize>,
    by_kind: BTreeMap<&'static str, Count>,
    archive: Option<Hash>,
    changes: u64,
}
impl Traffic {
    fn entry(&mut self, hash: Hash, kind: &'static str, peer: SocketAddr) -> &mut Count {
        if matches!(kind, "bitmap" | "output")
            && self.archive.replace(hash).is_some_and(|h| h != hash)
        {
            self.changes = self.changes.saturating_add(1)
        }
        let n = self.peers.len();
        if n < 128 {
            self.peers.entry(peer).or_insert(n);
        }
        let count = self.by_kind.entry(kind).or_default();
        if let Some(index) = self.peers.get(&peer) {
            count.peers.insert(*index);
        }
        count
    }
    pub(in crate::node) fn sent(
        &mut self,
        hash: Hash,
        kind: &'static str,
        id: Id,
        peer: SocketAddr,
    ) {
        let c = self.entry(hash, kind, peer);
        c.sent = c.sent.saturating_add(1);
        if c.requested.len() < 65536 {
            c.requested.insert((id.height, id.idx));
        }
    }
    pub(in crate::node) fn received(
        &mut self,
        hash: Hash,
        kind: &'static str,
        id: Id,
        peer: SocketAddr,
        size: usize,
    ) {
        let c = self.entry(hash, kind, peer);
        c.received = c.received.saturating_add(1);
        c.bytes = c.bytes.saturating_add(size as u64);
        if c.seen.len() < 65536 {
            c.seen.insert((id.height, id.idx));
        }
    }
    pub(in crate::node) fn piece(
        &mut self,
        hash: Hash,
        piece: Piece,
        peer: SocketAddr,
        bytes: Option<usize>,
    ) {
        let (name, id) = match piece {
            Piece::Bitmap(id) => ("bitmap", id),
            Piece::Output(id) => ("output", id),
            Piece::RangeproofTail(id) => ("proof", id),
            Piece::KernelTail(id) => ("kernel", id),
        };
        if let Some(size) = bytes {
            self.received(hash, name, id, peer, size)
        } else {
            self.sent(hash, name, id, peer)
        }
    }
    pub(in crate::node) fn report(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("target_changes".into(), json!(self.changes));
        obj.insert("peers".into(), json!(self.peers.len()));
        for (name, c) in &self.by_kind {
            obj.insert(
                (*name).into(),
                json!({
                    "sent":c.sent, "unique_requests":c.requested.len(),
                    "retries":c.sent.saturating_sub(c.requested.len() as u64),
                    "replies":c.received, "distinct":c.seen.len(),
                    "payload_bytes":c.bytes, "peers":c.peers
                }),
            );
        }
        Value::Object(obj)
    }
}
