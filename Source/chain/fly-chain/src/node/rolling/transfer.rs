//! Rolling traffic only. Canonical Grin frames including the message header.
//! Includes retries accepted by the scheduler. Transport overhead, fragments
//! rejected before decoding and unrelated traffic require an external meter.
use super::{Arrived, Instant, Piece};
use std::collections::BTreeSet;

#[derive(Default, Debug)]
struct Meter {
    sent: u64,
    request_bytes: u64,
    repeat: u64,
    received: u64,
    response_bytes: u64,
}

fn key(piece: Piece) -> (usize, u8, u64) {
    let (i, id) = match piece {
        Piece::Bitmap(id) => (0, id),
        Piece::Output(id) => (1, id),
        Piece::RangeproofTail(id) => (2, id),
        Piece::KernelTail(id) => (3, id),
    };
    (i, id.height, id.idx)
}
pub(super) struct Transfer {
    start: Instant,
    base: u64,
    target: u64,
    tip: u64,
    tail: Option<Instant>,
    sums: Option<Instant>,
    pub(super) carried: u64,
    pub(super) source: &'static str,
    meters: [Meter; 4],
    asked: BTreeSet<(usize, u8, u64)>,
}
impl Transfer {
    pub(super) fn new(base: u64, target: u64, tip: u64) -> Self {
        Self {
            start: Instant::now(),
            base,
            target,
            tip,
            tail: None,
            sums: None,
            carried: 0,
            source: "pibd",
            meters: Default::default(),
            asked: BTreeSet::new(),
        }
    }
    pub(super) fn sent(&mut self, piece: Piece) {
        let k = key(piece);
        let m = &mut self.meters[k.0];
        m.sent += 1;
        m.request_bytes += grin_p2p::msg::MsgHeader::LEN as u64 + 32 + 1 + 8;
        if !self.asked.insert(k) {
            m.repeat += 1
        }
    }
    pub(super) fn received(&mut self, piece: &Arrived) {
        let m = &mut self.meters[key(piece.key()).0];
        m.received += 1;
        let body = match piece {
            Arrived::Bitmap { segment, .. } => {
                // The peer sends a compressed bitmap, not the expanded chunks.
                let compressed = grin_chain::txhashset::BitmapSegment::from(segment.clone());
                64 + crate::schedule::payload_bytes(&compressed)
            }
            Arrived::Output(_) => 64 + piece.payload_bytes(),
            Arrived::Kernel(_) | Arrived::Rangeproof(_) => 32 + piece.payload_bytes(),
        };
        m.response_bytes += (grin_p2p::msg::MsgHeader::LEN + body) as u64;
    }
    pub(super) fn tail(&mut self) {
        self.tail = Some(Instant::now())
    }
    pub(super) fn sums(&mut self) {
        self.sums.get_or_insert_with(Instant::now);
    }
    pub(super) fn start(&self, reason: &str) {
        fly_debug_log::dlog!(
            Chain,
            Info,
            "GS11 base={} target={} tip={} source={} reason={reason}",
            self.base,
            self.target,
            self.tip,
            self.source
        );
    }
    pub(super) fn finish(&self, result: &str) {
        let end = Instant::now();
        let check = self.sums.unwrap_or(end);
        let tail = self.tail.unwrap_or(check);
        fly_debug_log::dlog!(Chain,Info,"GS11 {result} base={} target={} source={} blocks={} tail_rechecked={} prepare_ms={} carry_ms={} sums_commit_ms={} total_ms={} bitmap/output/range/kernel={:?}",
            self.base,self.target,self.source,self.target.saturating_sub(self.base),self.carried,
            tail.duration_since(self.start).as_millis(),check.duration_since(tail).as_millis(),end.duration_since(check).as_millis(),end.duration_since(self.start).as_millis(),self.meters);
    }
}
