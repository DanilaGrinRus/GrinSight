//! Recover outputs created before the archive header.
//!
//! A seed restoration needs range proofs for every live output in that
//! history. Check each segment against the verified archive header and
//! its bitmap, then deliver only outputs still unspent at the applied tip.
//! Cache proofs until the wallet commits the last piece.
//!
//! Empty stretches follow from public chain state. A returning wallet
//! can also skip proofs for complete pieces it already scanned on this
//! branch. In both cases the local state supplies the unspent positions.
pub(crate) mod cache;
pub mod heads;
#[cfg(test)]
#[path = "../../../paycore/wallet/tests/support/v1_archive.rs"]
mod v1_archive;
use crate::schedule::Schedule;
use fly_chain_headers::hash_bytes;
use fly_chain_state::advance::Live;
use fly_chain_state::archive::{rangeproof_segments, rangeproofs_of, Refused};
use fly_chain_state::Bitmap;
use fly_paycore_chain_port::{OldOutputs, OutputFact, Tip, Unknown};
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::{pmmr, BlockHeader, Segment, SegmentIdentifier};
use grin_core::ser::{ser_vec, ProtocolVersion};
use grin_util::secp::pedersen::RangeProof;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

/// Pieces fetched ahead of the one the wallet asked for last.
pub const WINDOW: u64 = 32;
/// How long after the wallet's last question pieces are still fetched and
/// held. A wallet that reads asks every few seconds.
pub const ASKED_WITHIN: Duration = Duration::from_secs(if cfg!(feature = "test-net") { 5 } else { 60 });
/// Wallet cursors always count single pieces, even when a peer sends a pair.
const SEGMENT_HEIGHT: u8 = 11;
const DOUBLE_HEIGHT: u8 = 12;

/// The network and disk cache use the same two IDs for a wallet piece.
fn proof_segments(piece: u64) -> [SegmentIdentifier; 2] {
    [
        SegmentIdentifier { height: SEGMENT_HEIGHT, idx: piece },
        SegmentIdentifier { height: DOUBLE_HEIGHT, idx: piece / 2 },
    ]
}

/// Default delay before requesting a second copy of the blocking proof.
pub const HEDGE_AFTER: Duration = Duration::from_secs(if cfg!(feature = "test-net") { 1 } else { 10 });

/// Reserve a backup for the blocking piece before assigning the rest.
fn asks<K: Copy + PartialEq>(schedule: &mut Schedule<K>, now: Instant, first: Option<K>, wanted: &[K], peers: &[SocketAddr]) -> Vec<(SocketAddr, K)> {
    let mut asks = Vec::new();
    let pool = schedule.output_pool_for(now, wanted, peers);
    // A surviving copy must finish or expire before a fresh attempt.
    if let Some(first) = first.filter(|id| !schedule.has_hedged(*id)) {
        let early = pool.as_ref().and_then(|p| p.early_backup(schedule, now, first, HEDGE_AFTER));
        if let Some(addr) = early.or_else(|| schedule.hedge(now, first, HEDGE_AFTER, peers)) {
            asks.push((addr, first));
        }
    }
    if let Some(pool) = pool {
        asks.extend(pool.plan(schedule, now, wanted));
    } else {
        asks.extend(schedule.plan(now, wanted, peers));
    }
    asks
}

/// What became of a segment that arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Came {
    /// It passed the check and is held for the wallet.
    Taken,
    /// Nobody had asked this peer for it, or not at this header.
    Unasked,
    /// The same, and this peer has now sent too many of these in a row.
    Pushy,
    /// It does not pass the check against the header.
    Invalid,
}

/// One output of a piece: position, commitment, coinbase, range proof.
struct Kept {
    pos: u64,
    commit: [u8; 33],
    coinbase: bool,
    proof: Vec<u8>,
}

/// A piece that passed the check: what was unspent in its stretch after the
/// last block applied when it came, complete up to the height `before`.
struct Piece {
    before: u64,
    outputs: Vec<Kept>,
}

/// The archive header pieces are asked at.
struct At {
    header: BlockHeader,
    hash: Hash,
    bitmap: Bitmap,
    pieces: u64,
    /// For each piece, whether an output there by the archive header was
    /// still unspent when the header was taken up: only those pieces have
    /// range proofs to try. Blocks applied since only spend such outputs,
    /// so a piece marked empty stays empty until blocks are taken back.
    needed: Vec<bool>,
}

impl At {
    fn needs(&self, piece: u64) -> bool {
        usize::try_from(piece).ok().and_then(|i| self.needed.get(i)).copied().unwrap_or(true)
    }

    /// A checked segment and a valid frame do not in themselves prove the
    /// join was complete. Each answer must enumerate exactly the live
    /// leaves inside this piece of the archive. Later spends are absent
    /// from the current bitmap, later creations are beyond the upper bound.
    fn covers(&self, piece: u64, live: &Live, outputs: &[OutputFact]) -> bool {
        let capacity = 1u64 << SEGMENT_HEIGHT;
        let first = piece.saturating_mul(capacity);
        let end = first.saturating_add(capacity).min(self.header.output_mmr_count());
        let (Ok(first), Ok(end)) = (u32::try_from(first), u32::try_from(end)) else {
            return false;
        };
        if first >= end || u64::try_from(outputs.len()).ok() != Some(live.bitmap().range_cardinality(first..end)) {
            return false;
        }
        let mut previous = None;
        for output in outputs {
            let Some(index) = pmmr::pmmr_leaf_to_insertion_index(output.pos).and_then(|i| u32::try_from(i).ok()) else {
                return false;
            };
            if !(first..end).contains(&index) || previous.is_some_and(|p| p >= index)
                || !self.bitmap.contains(index) || !live.bitmap().contains(index)
                || !live.unspent(&output.commit).is_some_and(|u| {
                    u.pos == output.pos && (u.features == grin_core::core::OutputFeatures::Coinbase) == output.coinbase
                })
            {
                return false;
            }
            previous = Some(index);
        }
        true
    }
}

/// Which pieces of `pieces` at `header` hold an output that `live` has
/// unspent and that was there by the header. `unspent` is in the order of
/// the output MMR.
fn needed_pieces(header: &BlockHeader, pieces: u64, unspent: &[(u64, [u8; 33], bool)]) -> Vec<bool> {
    let size = header.output_mmr_size;
    (0..pieces)
        .map(|idx| {
            let (first, last) = SegmentIdentifier { height: SEGMENT_HEIGHT, idx }.segment_pos_range(size);
            let from = unspent.partition_point(|(pos, _, _)| *pos < first);
            unspent.get(from).is_some_and(|(pos, _, _)| *pos <= last)
        })
        .collect()
}

/// Everything unspent after one block, in the order of the output MMR.
struct Unspent {
    /// Hash of the header of that block.
    at: Hash,
    /// Position, commitment, coinbase.
    all: Vec<(u64, [u8; 33], bool)>,
}

impl Unspent {
    /// Those between the positions `first` and `last`, both included.
    fn between(&self, first: u64, last: u64) -> Vec<(u64, [u8; 33], bool)> {
        let from = self.all.partition_point(|(pos, _, _)| *pos < first);
        self.all.get(from..).unwrap_or_default().iter().take_while(|(pos, _, _)| *pos <= last).copied().collect()
    }
}

/// The pieces held for the wallet and the requests for more.
#[derive(Default)]
pub struct Old {
    at: Option<At>,
    schedule: Schedule<SegmentIdentifier>,
    cache: Option<cache::Cache>,
    large: bool,
    completed: bool,
    held: BTreeMap<u64, Piece>,
    /// The piece the wallet asked for last, and when.
    asked: Option<(u64, Instant)>,
    /// How many pieces, from the first, the wallet that asked last needs
    /// no range proofs for: they are not fetched.
    bare: u64,
    /// What bare pieces are cut from, kept while a wallet reads them.
    unspent: Option<Unspent>,
    /// The peers that have answered at this archive header.
    answered: Vec<SocketAddr>,
}

/// Return the previous output count only if the wallet's cursor matches
/// both the applied chain and the header read at that height. Otherwise
/// require a full scan, including after a reorganisation.
pub fn leaves_after(since: Tip, on_chain: Option<[u8; 32]>, applied: u64, header: impl FnOnce() -> Option<BlockHeader>) -> Option<u64> {
    if on_chain? != since.hash || applied < since.height {
        return None;
    }
    let header = header()?;
    if header.height != since.height || hash_bytes(&header) != since.hash {
        return None;
    }
    Some(pmmr::n_leaves(header.output_mmr_size))
}

/// How many pieces, from the first, were full when the output MMR had
/// `leaves` leaves: a wallet that knew its outputs up to then has nothing
/// to find in them.
pub fn full_pieces(leaves: u64) -> u64 {
    leaves >> SEGMENT_HEIGHT
}

/// Missing pieces in the current window. Held pieces occupy a slot.
/// Empty pieces extend the window without consuming a slot.
fn ask_ahead(piece: u64, pieces: u64, held: impl Fn(u64) -> bool, skip: impl Fn(u64) -> bool) -> Vec<u64> {
    let mut limit = piece.saturating_add(WINDOW).saturating_add(1).min(pieces);
    let mut out = Vec::new();
    let mut idx = piece;
    while idx < limit.min(pieces) {
        if skip(idx) {
            limit = limit.saturating_add(1);
        } else if !held(idx) {
            out.push(idx);
        }
        idx = idx.saturating_add(1);
    }
    out
}

impl Old {
    /// Nothing held, nothing asked.
    pub fn new() -> Old {
        Old::default()
    }

    pub(crate) fn cached_proof(&self, block: Hash, id: SegmentIdentifier) -> Option<Segment<RangeProof>> {
        self.cache.as_ref()?.load(block, id)
    }

    pub(crate) fn offer_proof(&mut self, block: Hash, id: SegmentIdentifier, bytes: &[u8]) {
        if !self.completed && self.at.as_ref().is_some_and(|at| at.hash == block) {
            if let Some(cache) = &mut self.cache {
                let _ = cache.save(block, id, bytes);
            }
        }
    }

    /// Persistent search in the profile's chain directory.
    pub fn for_profile(root: &Path) -> Self {
        Self {
            cache: Some(cache::Cache::new(root)),
            large: true,
            schedule: Schedule::counted(&crate::schedule::OLD),
            ..Self::new()
        }
    }

    /// Called only once the wallet has durably committed the final piece.
    pub fn completed(&mut self) -> std::io::Result<()> {
        self.asked = None;
        self.completed = true;
        self.schedule.withdraw(|_| true);
        self.held.clear();
        self.unspent = None;
        if let Some(cache) = &mut self.cache {
            cache.clear_except(None)?;
        }
        Ok(())
    }

    /// In-flight rangeproof requests already charged to this peer.
    pub(crate) fn outstanding(&self, addr: SocketAddr) -> usize {
        self.schedule.out_to(addr)
    }

    /// Rangeproof requests that are out now, to all peers.
    pub(crate) fn in_flight(&self) -> usize {
        self.schedule.out()
    }

    /// How many pieces are held.
    pub fn held(&self) -> usize {
        self.held.len()
    }

    /// Whether a wallet is reading: it asked not long ago.
    pub fn wanted(&self, now: Instant) -> bool {
        self.asked.is_some_and(|(_, at)| now.saturating_duration_since(at) <= ASKED_WITHIN)
    }

    /// The archive header the nodes serve now is `header`, from the
    /// verified header chain, and `live` is the state the blocks have led
    /// to. Requests that are out were made at another header: no node will
    /// answer them, and nobody is blamed for that. What is held stays: a
    /// proof is the proof of its output at any later header as well.
    pub fn serve_at(&mut self, header: &BlockHeader, live: &Live) {
        let hash = header.hash();
        if self.at.as_ref().is_some_and(|at| at.hash == hash) {
            return;
        }
        // the blocks have not led there yet, and nothing is under way
        if self.at.is_none() && header.height > live.header().height { return; }
        self.schedule = Schedule::counted(&crate::schedule::OLD);
        self.answered.clear();
        self.large = self.cache.is_some();
        if let Some(cache) = &mut self.cache {
            let _ = cache.clear_except(Some(hash));
        }
        self.at = live.bitmap_at(header.height).map(|bitmap| {
            let pieces = rangeproof_segments(header);
            At {
                needed: needed_pieces(header, pieces, &live.unspent_between(0, header.output_mmr_size)),
                pieces,
                header: header.clone(),
                hash,
                bitmap,
            }
        });
    }

    /// Blocks were taken back. A piece says what was unspent after the
    /// last block applied when it came; an output spent on the branch that
    /// is gone is not in it and may be alive on the other. Everything is
    /// fetched again.
    pub fn taken_back(&mut self) {
        // Follow the existing rollback rule even if the old archive is still on
        // the new branch. A restart alone keeps the verified segment cache.
        if let Some(cache) = &mut self.cache {
            let _ = cache.clear_except(None);
        }
        self.held.clear();
        self.at = None;
        self.unspent = None;
        self.schedule = Schedule::counted(&crate::schedule::OLD);
    }

    /// The requests to send now: `(peer, hash of the archive header,
    /// segment)`. Nothing is asked for unless a wallet is reading.
    pub fn plan(&mut self, now: Instant, peers: &[SocketAddr]) -> Vec<(SocketAddr, Hash, SegmentIdentifier)> {
        if !self.wanted(now) {
            // nobody reads: what is held is let go of
            self.held.clear();
            self.asked = None;
            self.unspent = None;
            return Vec::new();
        }
        let (Some(at), Some((piece, _))) = (&self.at, self.asked) else {
            return Vec::new();
        };
        let start = piece.max(self.bare);
        let hash = at.hash;
        let mut wanted = Vec::new();
        for idx in ask_ahead(start, at.pieces, |idx| self.held.contains_key(&idx), |idx| !at.needs(idx)) {
            let [single, double] = proof_segments(idx);
            if idx != start && self.cache.as_ref().is_some_and(|c| c.has(single) || c.has(double)) {
                continue;
            }
            let first = idx & !1;
            let second = first.saturating_add(1);
            let id = if self.large && first >= start && second < at.pieces && at.needs(first) && at.needs(second) {
                double
            } else {
                single
            };
            if wanted.last() != Some(&id) {
                wanted.push(id);
            }
        }
        // A peer may need to build the archive on first use. Limit it to
        // one request until it delivers a valid segment at this header.
        let ready: Vec<SocketAddr> = peers
            .iter()
            .filter(|addr| self.answered.contains(addr) || self.schedule.out_to(**addr) == 0)
            .copied()
            .collect();
        // Only a segment covering the current cursor can block the wallet.
        let first = wanted
            .first()
            .copied()
            .filter(|id| !self.held.contains_key(&start) && proof_segments(start).contains(id));
        asks(&mut self.schedule, now, first, &wanted, &ready)
            .into_iter()
            .map(|(addr, id)| (addr, hash, id))
            .collect()
    }

    pub(crate) fn renew_deadlines(&mut self, now: Instant) {
        self.schedule.restart_waits(now);
    }

    fn fall_back_to_single_pieces(&mut self) {
        self.large = false;
        self.schedule.withdraw(|id| id.height == DOUBLE_HEIGHT);
    }

    /// Give up on requests that have waited too long. Returns the peers
    /// that have left too many unanswered.
    pub fn expire(&mut self, now: Instant) -> Vec<SocketAddr> {
        if self.large && self.schedule.overdue(now, |id| id.height == DOUBLE_HEIGHT) {
            self.fall_back_to_single_pieces();
        }
        self.schedule.expire(now)
    }

    /// A peer is gone.
    pub fn forget(&mut self, addr: SocketAddr) {
        if self.large && self.schedule.needed_from(addr, |id| id.height == DOUBLE_HEIGHT) {
            self.fall_back_to_single_pieces();
        }
        self.schedule.forget(addr);
        self.answered.retain(|known| *known != addr);
    }

    /// A segment of the rangeproof MMR from `from`, for the header `block`.
    pub fn arrived(&mut self, from: SocketAddr, block: Hash, segment: Segment<RangeProof>, live: &Live) -> Came {
        if self.completed {
            return Came::Unasked;
        }
        if self.at.as_ref().is_some_and(|at| at.hash == block)
            && self.schedule.consume_duplicate(from, segment.id())
        {
            return Came::Unasked;
        }
        match self.arrived_inner(from, block, segment, live) {
            Came::Unasked if self.schedule.stray(from) => Came::Pushy,
            came => came,
        }
    }

    fn arrived_inner(&mut self, from: SocketAddr, block: Hash, segment: Segment<RangeProof>, live: &Live) -> Came {
        let Some(_) = self.at.as_ref().filter(|at| at.hash == block) else {
            return Came::Unasked;
        };
        let id = segment.id();
        if !matches!(id.height, SEGMENT_HEIGHT | DOUBLE_HEIGHT) {
            return Came::Unasked;
        }
        let Some(sent) = self.schedule.take_reply(from, id) else { return Came::Unasked };
        let received = Instant::now();
        let encoded = self.cache.as_ref().and_then(|_| ser_vec(&segment, ProtocolVersion::local()).ok());
        let bytes = encoded.as_ref().map_or_else(|| crate::schedule::payload_bytes(&segment), Vec::len);
        let result = self.accept(segment, live);
        if result == Came::Taken {
            self.schedule.verified(from, id, sent, bytes, received);
            if let (Some(cache), Some(bytes)) = (&mut self.cache, encoded) {
                let _ = cache.save(block, id, &bytes);
            }
            if !self.answered.contains(&from) {
                self.answered.push(from);
            }
        } else if result == Came::Invalid {
            self.schedule.invalid(from, id, received);
        }
        result
    }

    fn accept(&mut self, segment: Segment<RangeProof>, live: &Live) -> Came {
        let Some(at) = &self.at else { return Came::Unasked };
        let id = segment.id();
        let proofs = match rangeproofs_of(segment, &at.header, &at.bitmap) {
            Ok(proofs) => proofs,
            Err(Refused::NotWanted) => return Came::Unasked,
            Err(Refused::Invalid | Refused::Unreadable | Refused::OutputAssembly) => return Came::Invalid,
        };
        // Each proof with the output it belongs to. An output that has
        // been spent since the archive header is not among the unspent
        // any more, and its proof is dropped.
        let (first, last) = id.segment_pos_range(at.header.output_mmr_size);
        let pieces = at.pieces;
        let size = at.header.output_mmr_size;
        let before = at.header.height;
        // Reuse the sorted UTXO snapshot until the applied tip changes.
        let unspent = self.sorted_unspent(live).between(first, last);
        if !proofs.iter().zip(proofs.iter().skip(1)).all(|(a, b)| a.0 < b.0) {
            return Came::Invalid;
        }
        let mut proofs = proofs.into_iter().peekable();
        let mut outputs = Vec::new();
        for (pos, commit, coinbase) in unspent {
            while proofs.next_if(|(proof_pos, _)| *proof_pos < pos).is_some() {}
            // [first, last] was cut at the archive header. Even its last
            // partial piece cannot contain a younger output.
            let Some((_, proof)) = proofs.next_if(|(proof_pos, _)| *proof_pos == pos) else {
                self.unspent = None;
                return Came::Invalid;
            };
            if proof.plen != grin_util::secp::constants::SINGLE_BULLET_PROOF_SIZE {
                return Came::Invalid;
            }
            let Some(bytes) = proof.proof.get(..proof.plen) else {
                return Came::Invalid;
            };
            outputs.push(Kept { pos, commit, coinbase, proof: bytes.to_vec() });
        }
        let (first_piece, count) = if id.height == DOUBLE_HEIGHT { (id.idx.saturating_mul(2), 2) } else { (id.idx, 1) };
        let mut outputs = outputs.into_iter().peekable();
        for piece in (first_piece..first_piece.saturating_add(count)).take_while(|p| *p < pieces) {
            let single = SegmentIdentifier {
                height: SEGMENT_HEIGHT,
                idx: piece,
            };
            let (_, end) = single.segment_pos_range(size);
            let mut part = Vec::new();
            while let Some(item) = outputs.next_if(|item| item.pos <= end) {
                part.push(item);
            }
            self.held.insert(
                piece,
                Piece {
                    before,
                    outputs: part,
                },
            );
        }
        Came::Taken
    }

    /// Everything unspent in `live`, in the order of the output MMR: kept
    /// while no block is applied, worked out again after one.
    fn sorted_unspent(&mut self, live: &Live) -> &Unspent {
        let tip = live.header().hash();
        if self.unspent.as_ref().is_some_and(|unspent| unspent.at != tip) {
            self.unspent = None;
        }
        self.unspent.get_or_insert_with(|| Unspent { at: tip, all: live.unspent_between(0, u64::MAX) })
    }

    /// The wallet asks for `piece`. It is given if it is held: of its
    /// outputs, those unspent in `live` now. Otherwise the answer is "I
    /// cannot say", and the piece is fetched for the next time.
    ///
    /// `known_leaves` is how many leaves the output MMR had after the
    /// block the wallet says it knew its outputs up to - given only when
    /// that block is of the chain followed here. A piece that was full by
    /// then is answered from `live`, without range proofs.
    pub fn ask(&mut self, piece: u64, known_leaves: Option<u64>, now: Instant, live: &Live) -> Result<OldOutputs, Unknown> {
        self.completed = false;
        self.asked = Some((piece, now));
        // the wallet does not go back, except after blocks were taken
        // back, and then nothing is held
        self.held.retain(|idx, _| *idx >= piece);
        let pieces = self.at.as_ref().map(|at| at.pieces).ok_or(Unknown)?;
        self.bare = known_leaves.map_or(0, full_pieces).min(pieces);
        if piece < self.bare {
            return self.cut_piece(piece, None, live);
        }
        if piece >= pieces {
            return Err(Unknown);
        }
        // nothing there by the archive header is unspent: nothing to find
        if let Some(at) = self.at.as_ref().filter(|at| !at.needs(piece) && !self.held.contains_key(&piece)) {
            let before = at.header.height;
            self.held.insert(piece, Piece { before, outputs: Vec::new() });
        }
        if !self.held.contains_key(&piece) {
            let hash = self.at.as_ref().ok_or(Unknown)?.hash;
            for id in proof_segments(piece) {
                if !self.cache.as_ref().is_some_and(|c| c.has(id)) {
                    continue;
                }
                if let Some(segment) = self.cache.as_ref().and_then(|c| c.load(hash, id)) {
                    if self.accept(segment, live) == Came::Taken {
                        break;
                    }
                }
                if let Some(c) = &mut self.cache {
                    c.discard(hash, id);
                }
            }
        }
        let held = self.held.get(&piece).ok_or(Unknown)?;
        let outputs = held
            .outputs
            .iter()
            .filter(|kept| live.unspent(&kept.commit).is_some_and(|unspent| unspent.pos == kept.pos))
            .map(|kept| OutputFact {
                commit: kept.commit,
                proof: kept.proof.clone(),
                pos: kept.pos,
                coinbase: kept.coinbase,
            })
            .collect();
        let old = OldOutputs {
            outputs,
            bare: false,
            at: Tip {
                height: live.header().height,
                hash: hash_bytes(live.header()),
            },
            before: held.before,
            next: piece.checked_add(1).filter(|next| *next < pieces),
            pieces,
        };
        // a piece that is not an answer in the terms of the port is not handed over
        if !old.answers(piece) || !self.at.as_ref().is_some_and(|at| at.covers(piece, live, &old.outputs)) {
            // A stale partial piece or an incorrect empty hint must not
            // make recovery finish, nor prevent retrying this same piece.
            self.held.remove(&piece);
            self.unspent = None;
            if let (Some(at), Ok(index)) = (&mut self.at, usize::try_from(piece)) {
                if let Some(needed) = at.needed.get_mut(index) {
                    *needed = true;
                }
            }
            return Err(Unknown);
        }
        Ok(old)
    }

    /// Piece `piece` with 64 bytes for every output in place of its range proof
    /// (ADR-094). `leaves` were in the output MMR at the block `heads` are of, a
    /// block of the chain followed here. Nothing if the stretch was not full by
    /// then or an output unspent now has no record: then it is read by proofs.
    pub(crate) fn quick_piece(&mut self, piece: u64, leaves: u64, heads: Vec<heads::Head>, now: Instant, live: &Live) -> Option<OldOutputs> {
        let pieces = self.at.as_ref()?.pieces;
        let full = full_pieces(leaves).min(pieces);
        if piece >= full { return None; }
        let old = self.cut_piece(piece, Some(heads), live).ok()?;
        // what follows the file is on its way before it is asked for
        self.completed = false;
        self.asked = Some((piece, now));
        self.bare = full;
        Some(old)
    }

    /// Piece `piece` without range proofs: everything in its stretch that
    /// is unspent in `live` now, each output with its record out of `heads` if
    /// they are given. It is complete up to the last block
    /// applied; it says "up to the archive header", as the pieces with
    /// range proofs do, so that the wallet reads all pieces alike.
    fn cut_piece(&mut self, piece: u64, heads: Option<Vec<heads::Head>>, live: &Live) -> Result<OldOutputs, Unknown> {
        let at = self.at.as_ref().ok_or(Unknown)?;
        let id = SegmentIdentifier {
            height: SEGMENT_HEIGHT,
            idx: piece,
        };
        let (first, last) = id.segment_pos_range(at.header.output_mmr_size);
        let (before, pieces) = (at.header.height, at.pieces);
        let bare = heads.is_none();
        let base = piece.checked_shl(u32::from(SEGMENT_HEIGHT)).ok_or(Unknown)?;
        let mut records = heads.unwrap_or_default().into_iter().peekable();
        let mut record = |pos: u64| -> Option<Vec<u8>> {
            let leaf = u16::try_from(pmmr::pmmr_leaf_to_insertion_index(pos)?.checked_sub(base)?).ok()?;
            while records.next_if(|head| head.leaf < leaf).is_some() {}
            records.next_if(|head| head.leaf == leaf).map(|head| head.proof.to_vec())
        };
        let outputs = self
            .sorted_unspent(live)
            .between(first, last)
            .into_iter()
            .map(|(pos, commit, coinbase)| Some(OutputFact {
                commit,
                proof: if bare { Vec::new() } else { record(pos)? },
                pos,
                coinbase,
            }))
            .collect::<Option<Vec<_>>>()
            .ok_or(Unknown)?;
        let old = OldOutputs {
            outputs,
            bare,
            at: Tip {
                height: live.header().height,
                hash: hash_bytes(live.header()),
            },
            before,
            next: piece.checked_add(1).filter(|next| *next < pieces),
            pieces,
        };
        if !(if bare { old.answers_since(piece) } else { old.answers_quick(piece) }) || !self.at.as_ref().is_some_and(|at| at.covers(piece, live, &old.outputs)) {
            self.unspent = None;
            return Err(Unknown);
        }
        Ok(old)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    // Three public pre-HF1 outputs with real proofs. Build Grin's PMMR and
    // bitmap directly, without mining a chain or reading any profile.
    fn archive_sample() -> (Live, Segment<RangeProof>) {
        use fly_chain_state::{archive::State, mmr::Builder};
        use grin_chain::txhashset::BitmapAccumulator;
        use grin_core::core::{pmmr::ReadablePMMR, OutputFeatures, OutputIdentifier};
        use grin_core::ser::PMMRIndexHashable;
        use grin_util::secp::pedersen::Commitment;
        grin_core::global::set_local_chain_type(grin_core::global::ChainTypes::AutomatedTesting);
        let mut backend = pmmr::VecBackend::new();
        let mut mmr = pmmr::PMMR::new(&mut backend);
        let mut outputs = Builder::new();
        let mut rangeproofs = Builder::new();
        let mut unspent = Vec::new();
        for (pos, coinbase, data) in v1_archive::OUTPUTS {
            let (commitment, bytes) = data.split_at(33);
            let commit = Commitment(commitment.try_into().unwrap());
            let features = if coinbase { OutputFeatures::Coinbase } else { OutputFeatures::Plain };
            let id = OutputIdentifier::new(features, &commit);
            let mut proof = RangeProof {
                proof: [0; grin_util::secp::constants::MAX_PROOF_SIZE],
                plen: bytes.len(),
            };
            proof.proof.get_mut(..proof.plen).unwrap().copy_from_slice(bytes);
            assert_eq!(outputs.push_leaf(&id).unwrap(), pos);
            assert_eq!(rangeproofs.push_leaf(&proof).unwrap(), pos);
            mmr.push(&proof).unwrap();
            unspent.push((pos, id));
        }
        let mut bitmap = BitmapAccumulator::new();
        bitmap.init(0..3, 3).unwrap();
        let header = BlockHeader {
            height: v1_archive::HEIGHT,
            output_mmr_size: mmr.unpruned_size(),
            range_proof_root: mmr.root().unwrap(),
            output_root: (outputs.root(), bitmap.root()).hash_with_index(outputs.size()),
            ..BlockHeader::default()
        };
        let live = Live::new(State {
            header, bitmap, unspent, outputs, rangeproofs, kernels: Builder::new(),
        }).unwrap();
        let id = SegmentIdentifier { height: SEGMENT_HEIGHT, idx: 0 };
        let segment = Segment::from_pmmr(id, &mmr.readonly_pmmr(), false).unwrap();
        (live, segment)
    }

    #[test]
    fn old_scan_only_rewards_accepted_proofs_and_discards_late_copies() {
        let (live, segment) = archive_sample();
        let mut old = Old::new();
        let (a, b) = (SocketAddr::from(([127,0,0,1], 1)), SocketAddr::from(([127,0,0,1], 2)));
        let now = Instant::now();
        old.serve_at(live.header(), &live);
        let hash = live.header().hash();
        let id = segment.id();
        assert!(old.ask(0, None, now, &live).is_err());
        assert_eq!(old.plan(now, &[a]), [(a, hash, id)]);
        let due = now.checked_add(HEDGE_AFTER).unwrap();
        assert_eq!(old.plan(due, &[b]), [(b, hash, id)]);
        assert_eq!(old.arrived(b, hash, segment.clone(), &live), Came::Taken);
        let held = old.held();
        assert_eq!(old.arrived(a, hash, segment.clone(), &live), Came::Unasked);
        assert_eq!(old.answered, [b]);
        assert_eq!(old.held(), held);
        assert_eq!(old.schedule.out(), 0);
        assert_eq!(old.ask(0, None, due, &live).unwrap().outputs.len(), 3);
        old.taken_back();
        old.serve_at(live.header(), &live);
        assert!(old.ask(0, None, now, &live).is_err());
        assert_eq!(old.plan(now, &[a]), [(a, hash, id)]);
        let mut all = live.unspent_between(0, u64::MAX);
        all.get_mut(1).unwrap().0 = 2;
        old.unspent = Some(Unspent { at: hash, all });
        assert_eq!(old.arrived(a, hash, segment, &live), Came::Invalid);
        assert!(old.answered.is_empty());
        assert!(old.schedule.retrying(id));
        assert_eq!(old.held(), 0);
    }

    /// The quick piece names the outputs the whole one does, and a record that
    /// is missing is not passed over in silence.
    #[test]
    fn a_quick_piece_has_every_output_or_is_none() {
        use heads::{of_piece, Head};
        let (live, segment) = archive_sample();
        let mut old = Old::new();
        let a = SocketAddr::from(([127,0,0,1], 1));
        let now = Instant::now();
        old.serve_at(live.header(), &live);
        assert!(old.ask(0, None, now, &live).is_err());
        old.plan(now, &[a]);
        assert_eq!(old.arrived(a, live.header().hash(), segment, &live), Came::Taken);
        let whole = old.ask(0, None, now, &live).unwrap();
        let heads = of_piece(0, &whole).unwrap();
        assert_eq!(heads.len(), 3);
        let full = u64::from(heads::LEAVES);
        let quick = old.quick_piece(0, full, heads.clone(), now, &live).unwrap();
        assert!(quick.answers_quick(0) && !quick.answers(0) && !whole.answers_since(1));
        let names = |old: &OldOutputs| old.outputs.iter().map(|o| (o.pos, o.commit, o.coinbase)).collect::<Vec<_>>();
        assert_eq!((names(&quick), quick.at, quick.before, quick.pieces), (names(&whole), whole.at, whole.before, whole.pieces));
        for (output, head) in quick.outputs.iter().zip(&heads) { assert_eq!(output.proof, head.proof); }
        // spent since the file was made: a record too many is no harm
        let more: Vec<Head> = heads.iter().cloned().chain([Head { leaf: 2_000, proof: [1; heads::HEAD] }]).collect();
        assert_eq!(old.quick_piece(0, full, more, now, &live), Some(quick));
        for gone in 0..3 {
            let mut fewer = heads.clone();
            fewer.remove(gone);
            assert_eq!(old.quick_piece(0, full, fewer, now, &live), None, "{gone}");
        }
        assert_eq!(old.quick_piece(0, full - 1, heads, now, &live), None, "the stretch was not full by that block");
    }

    #[test]
    fn scan_retries_can_have_one_backup_even_after_an_earlier_timeout() {
        use crate::schedule::SEGMENT_TIMEOUT;
        let (a, b, c) = (SocketAddr::from(([127,0,0,1], 1)), SocketAddr::from(([127,0,0,1], 2)),
            SocketAddr::from(([127,0,0,1], 3)));
        let mut q = Schedule::new();
        let start = Instant::now();
        let retry = start + SEGMENT_TIMEOUT + Duration::from_millis(1);
        assert_eq!(q.plan(start, &[1], &[a]), [(a, 1)]);
        q.expire(retry);
        assert!(q.retrying(1));
        assert_eq!(asks(&mut q, retry, Some(1), &[1], &[b]), [(b, 1)]);
        assert_eq!(asks(&mut q, retry + HEDGE_AFTER, Some(1), &[1], &[c]), [(c, 1)]);
    }

    #[test]
    fn surviving_large_proof_has_time_to_finish_but_cannot_extend_forever() {
        use crate::schedule::SEGMENT_TIMEOUT;
        let mut old = Old::new();
        let now = Instant::now();
        let (a, b) = (SocketAddr::from(([127,0,0,1], 1)), SocketAddr::from(([127,0,0,1], 2)));
        let id = SegmentIdentifier { height: 12, idx: 7 };
        for disconnect in [true, false] {
            old.large = true;
            assert_eq!(old.schedule.plan(now, &[id], &[a]), [(a, id)]);
            let backup = now + HEDGE_AFTER;
            assert_eq!(old.schedule.hedge(backup, id, HEDGE_AFTER, &[b]), Some(b));
            if disconnect {
                old.forget(a);
                // A lost original must not allow a third request to reset
                // the deadline of the surviving copy.
                let c = SocketAddr::from(([127,0,0,1], 3));
                assert!(asks(&mut old.schedule, backup + HEDGE_AFTER, Some(id), &[id], &[b,c]).is_empty());
            } else {
                let late = now + SEGMENT_TIMEOUT + Duration::from_millis(1);
                old.expire(late);
                assert!(asks(&mut old.schedule, late, Some(id), &[id], &[a,b]).is_empty());
            }
            assert!(old.large && old.schedule.asked(b, id));
            old.expire(backup + SEGMENT_TIMEOUT + Duration::from_millis(1));
            assert!(!old.large);
            old = Old::new();
        }
    }

    #[test]
    fn losing_a_redundant_request_does_not_shrink_the_whole_scan() {
        let mut old = Old::new();
        old.large = true;
        let now = Instant::now();
        let (a,b) = (SocketAddr::from(([127,0,0,1], 1)), SocketAddr::from(([127,0,0,1], 2)));
        let id = SegmentIdentifier { height: 12, idx: 7 };
        assert_eq!(old.schedule.plan(now, &[id], &[a]), [(a, id)]);
        assert_eq!(old.schedule.hedge(now, id, Duration::ZERO, &[b]), Some(b));
        let sent = old.schedule.take_reply(b, id).unwrap();
        old.schedule.verified(b, id, sent, 1024, now);
        old.forget(a);
        assert!(old.large);
        assert_eq!(old.schedule.plan(now, &[id], &[a]), [(a, id)]);
        old.forget(a);
        assert!(!old.large);
    }

    #[test]
    fn archive_handoff_requires_every_live_position_before_delivery() {
        use fly_paycore_chain_pipe::wire;
        let (live, segment) = archive_sample();
        let mut old = Old::new();
        let now = Instant::now();
        old.serve_at(live.header(), &live);
        assert_eq!(old.ask(0, None, now, &live), Err(Unknown));
        assert_eq!(old.accept(segment.clone(), &live), Came::Taken);
        let complete = old.ask(0, None, now, &live).unwrap();
        assert!(wire::encode_old(&complete, 0, false).unwrap() == v1_archive::frame());

        // Fault between verification and handoff. The successor remains
        // valid, but omitting its neighbour cannot give a complete answer.
        old.held.get_mut(&0).unwrap().outputs.retain(|o| o.pos != 1);
        assert!(old.ask(0, None, now, &live).is_err(), "missing live position was silently dropped");
        assert_eq!(old.held(), 0, "drop the incomplete piece so it can be requested again");
        assert_eq!(old.accept(segment, &live), Came::Taken);
        assert_eq!(old.ask(0, None, now, &live).unwrap(), complete);
    }

    #[test]
    fn archive_handoff_cannot_use_an_empty_hint_over_the_bitmap_and_live_state() {
        let (live, segment) = archive_sample();
        let mut old = Old::new();
        let now = Instant::now();
        old.serve_at(live.header(), &live);
        old.at.as_mut().unwrap().needed.fill(false);
        assert!(old.ask(0, None, now, &live).is_err(), "incomplete lookup advanced the search");
        let peer = "127.0.0.1:12345".parse().unwrap();
        assert_eq!(old.plan(now, &[peer]).len(), 1);
        assert_eq!(old.arrived(peer, live.header().hash(), segment, &live), Came::Taken);
        assert_eq!(old.ask(0, None, now, &live).unwrap().outputs.len(), 3);
    }

    #[test]
    fn archive_handoff_rejects_a_join_hole_before_caching() {
        let (live, segment) = archive_sample();
        let mut old = Old::new();
        old.serve_at(live.header(), &live);
        // Simulate an index mismatch during the position join. Neighbour
        // proofs and the header still verify.
        let mut all = live.unspent_between(0, u64::MAX);
        all.get_mut(1).unwrap().0 = 2;
        old.unspent = Some(Unspent { at: live.header().hash(), all });
        assert_eq!(old.accept(segment.clone(), &live), Came::Invalid);
        assert_eq!(old.held(), 0);
        assert_eq!(old.accept(segment, &live), Came::Taken);
    }

    /// Pieces are asked for from the one the wallet wants, a window ahead,
    /// never past the last, and not those already held.
    #[test]
    fn pieces_are_asked_for_a_window_ahead() {
        let none = |_| false;
        assert_eq!(ask_ahead(0, 1000, none, none), (0..=WINDOW).collect::<Vec<u64>>());
        assert_eq!(ask_ahead(500, 1000, none, none), (500..=500 + WINDOW).collect::<Vec<u64>>());
        assert_eq!(ask_ahead(995, 1000, none, none), (995..1000).collect::<Vec<u64>>(), "not past the last");
        assert_eq!(ask_ahead(1000, 1000, none, none), Vec::<u64>::new());
        assert_eq!(ask_ahead(u64::MAX, u64::MAX, none, none), Vec::<u64>::new());
        let held = |idx: u64| idx % 2 == 1;
        assert_eq!(ask_ahead(10, 1000, held, none), (10..=10 + WINDOW).filter(|idx| idx % 2 == 0).collect::<Vec<u64>>());
        let empty = |idx: u64| idx % 2 == 1;
        let asked = ask_ahead(10, 1000, none, empty);
        assert_eq!(asked.len() as u64, WINDOW + 1, "the window counts fetched pieces: {asked:?}");
        assert!(asked.iter().all(|idx| idx % 2 == 0));
        let asked = ask_ahead(0, 1000, none, |idx| idx < 900);
        assert_eq!(asked, (900..=900 + WINDOW).collect::<Vec<u64>>(), "a long empty stretch is skipped whole");
        assert_eq!(ask_ahead(0, 1000, none, |_| true), Vec::<u64>::new());
    }

    /// The piece the wallet waits for goes to a second node once the first
    /// has kept it for a while; nothing else does, and not before.
    #[test]
    fn the_piece_waited_for_is_asked_twice() {
        let (a, b): (SocketAddr, SocketAddr) = ("127.0.0.1:1".parse().unwrap(), "127.0.0.1:2".parse().unwrap());
        let mut schedule = Schedule::new();
        let t0 = Instant::now();
        assert_eq!(asks(&mut schedule, t0, Some(5), &[5, 6], &[a]), vec![(a, 5)]);
        let soon = t0 + HEDGE_AFTER / 2;
        let then = asks(&mut schedule, soon, Some(5), &[5, 6], &[a, b]);
        assert!(!then.iter().any(|(_, idx)| *idx == 5), "{then:?}");
        // once it is up, b is asked for 5 before anything else of the
        // window goes to it
        let later = t0 + HEDGE_AFTER + crate::schedule::ASK_GAP;
        let now = asks(&mut schedule, later, Some(5), &[5, 6, 7], &[b, a]);
        assert!(now.contains(&(b, 5)), "{now:?}");
        assert!(!asks(&mut schedule, later + HEDGE_AFTER * 10, Some(5), &[5, 6], &[a, b]).iter().any(|(_, idx)| *idx == 5));
        // nothing waited for: nothing asked twice
        let mut schedule = Schedule::new();
        assert_eq!(asks(&mut schedule, t0, None, &[5], &[a]), vec![(a, 5)]);
        assert!(!asks(&mut schedule, later, None, &[5], &[a, b]).iter().any(|(_, idx)| *idx == 5));
    }

    /// Outputs created after the archive cannot trigger a proof request.
    #[test]
    fn only_pieces_with_old_unspent_outputs_are_needed() {
        grin_core::global::set_local_chain_type(grin_core::global::ChainTypes::AutomatedTesting);
        let mut header = BlockHeader::default();
        // three full pieces and a begun fourth: 3 * 2048 + 10 leaves
        let leaves: u64 = 3 * 2048 + 10;
        header.output_mmr_size = pmmr::insertion_to_pmmr_index(leaves) + 1;
        let pieces = rangeproof_segments(&header);
        assert_eq!(pieces, 4);
        let pos_of = |piece: u64| SegmentIdentifier { height: SEGMENT_HEIGHT, idx: piece }.segment_pos_range(header.output_mmr_size);
        let (first_1, _) = pos_of(1);
        let (_, last_3) = pos_of(3);
        let unspent = vec![(first_1, [2; 33], false), (last_3, [3; 33], true)];
        assert_eq!(needed_pieces(&header, pieces, &unspent), vec![false, true, false, true]);
        assert_eq!(needed_pieces(&header, pieces, &[]), vec![false; 4]);
        let at = At { header: header.clone(), hash: Hash::default(), bitmap: Bitmap::new(), pieces, needed: vec![false, true] };
        assert!(!at.needs(0) && at.needs(1));
        assert!(at.needs(9), "a piece beyond what was worked out is fetched");
    }

    /// A piece needs no range proofs for a wallet only if its whole
    /// stretch was there by the block the wallet knew its outputs up to.
    #[test]
    fn only_stretches_that_were_full_come_bare() {
        assert_eq!(full_pieces(0), 0);
        assert_eq!(full_pieces(2047), 0);
        assert_eq!(full_pieces(2048), 1);
        assert_eq!(full_pieces(2049), 1, "the stretch that was begun is searched");
        assert_eq!(full_pieces(4592 * 2048 - 1), 4591);
        assert_eq!(full_pieces(u64::MAX), u64::MAX >> 11);
    }
}
