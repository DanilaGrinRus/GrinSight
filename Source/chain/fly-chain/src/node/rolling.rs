//! Rotating a verified archive while following blocks from the older one.
//!
//! The file of blocks holds every block applied since the archive header
//! the state was collected at, and all of them are applied again at each
//! start. Left alone, both grow for as long as the data directory lives.
//! So once the network's archive header is far enough ahead, the state is
//! prepared in an inactive slot from the local history when eligible, or
//! collected by standard PIBD with the original checks, while the wallet goes on
//! being served from the old one. The blocks above the new header are then
//! taken over from the old file and applied to the new state, each under
//! its verified header with its roots checked. Only when both states stand
//! at one header does the new one take the old one's place; the old files
//! are retained until slot reuse for local moves.
//!
//! A wallet that reads blocks below the new header keeps the old state in
//! place until it has read past them.
use super::donors::Request;
use super::{archive_height, later, maturity_floor, Node, STAGED_ARCHIVE};
use crate::follow::{BodyQueue, Follow};
use crate::schedule::Piece;
use crate::state::{Arrived, Fetch, Took};
use fly_chain_state::blocks::BlocksError;
use fly_chain_state::store::{Store, StoreError};
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::BlockHeader;
use grin_core::global;
use grin_util::ToHex;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod local;
pub(super) use local::KERNELS;
#[cfg(feature="gs11")]
pub(super) use local::pending;
pub(super) use local::{read_local, restore_local};
mod transfer;


/// Where a state collected anew goes when the one in use is not there.
pub(super) const ROLLED_ARCHIVE: &str = "rolled-archive-v1";
/// Written into a directory below the data directory once the state in it
/// is complete and its blocks are followed: a start looks there before it
/// looks at the data directory itself.
const LIVE_MARK: &str = "live-archive";
/// The state is collected anew once nodes give theirs out this many
/// archive intervals above it: a week on the main network.
const INTERVALS: u64 = 14;
/// Blocks taken over between two rounds of the program's other work.
const CARRY_AT_ONCE: usize = 32;
/// After a failure the next attempt waits.
const RETRY: Duration = Duration::from_secs(1800);
/// How long a state out of the reach of ordinary nodes waits for a node that
/// keeps every block, and for one that is there and gives nothing.
const NO_ARCHIVE_NODE: Duration = Duration::from_secs(if cfg!(feature = "test-net") { 6 } else { 180 });
const ARCHIVE_NODE_SILENT: Duration = Duration::from_secs(600);


/// The state being collected anew, and then the blocks that lead from it.
pub(super) struct Rolling {
    fetch: Fetch,
    follow: Option<Follow>,
    transfer: transfer::Transfer,
    #[cfg(feature = "gs11")]
    local: Option<local::Job>,
}

impl Rolling {
    pub(super) fn needs_segments(&self) -> bool {
        #[cfg(feature = "gs11")]
        if self.local.is_some() { return false; }
        !self.fetch.complete() && !self.fetch.fault() && !self.fetch.file_trouble()
    }

    fn new(fetch: Fetch, base: u64, tip: u64) -> Self {
        Self {
            transfer: transfer::Transfer::new(base, fetch.header().height, tip),
            fetch,
            follow: None,
            #[cfg(feature = "gs11")]
            local: None,
        }
    }

    pub(super) fn renew_deadlines(&mut self, now: Instant) {
        self.fetch.renew_deadlines(now);
    }

    pub(super) fn take_recovery(&mut self) -> Option<&'static str> {
        self.fetch.take_recovery()
    }

    pub(super) fn storage_wait(&self) -> bool {
        self.fetch.file_trouble()
    }

    pub(super) fn fault(&self) -> bool {
        self.fetch.fault()
    }

    pub(super) fn outstanding(&self, addr: SocketAddr) -> usize {
        self.fetch.outstanding(addr)
    }

    pub(super) fn forget(&mut self, addr: SocketAddr) {
        self.fetch.forget(addr);
    }

    /// Whether this segment was asked of `from` for the state collected anew.
    pub(super) fn awaits(&self, from: SocketAddr, block: Hash, piece: &Arrived) -> bool {
        self.fetch.awaits(from, block, piece)
    }

    pub(super) fn arrived(&mut self, from: SocketAddr, block: Hash, piece: Arrived) -> Took {
        self.transfer.received(&piece);
        self.fetch.arrived(from, block, piece)
    }
}

fn marker_record(header: &BlockHeader) -> String {
    let hash = fly_chain_headers::hash_bytes(header).to_hex();
    format!("{} {hash}\n", header.height)
}

fn mark_live(dir: &Path, header: &BlockHeader) -> std::io::Result<()> {
    // tempfile uses the raw Windows rename API, including for deep portable paths.
    #[cfg(windows)]
    let dir = dir.canonicalize()?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(marker_record(header).as_bytes())?;
    file.as_file().sync_all()?;
    let published = file.persist(dir.join(LIVE_MARK)).map_err(|error| error.error)?;
    // Flush the published handle too. Windows has no directory fsync in
    // sync_directory; a successful rename alone is insufficient here.
    published.sync_all()?;
    fly_chain_headers::chain::sync_directory(dir.as_ref())
}

impl Node {
    /// The directory a state collected anew goes to: never the one in use.
    fn roll_dir(&self, live: &Path) -> PathBuf {
        let rolled = self.data_dir.join(ROLLED_ARCHIVE);
        if live == rolled { self.data_dir.join(STAGED_ARCHIVE) } else { rolled }
    }

    /// How far above the state the network's archive header must be.
    fn roll_after(&self) -> u64 {
        self.roll_after.unwrap_or_else(|| INTERVALS.saturating_mul(global::txhashset_archive_interval().max(1)))
    }

    /// Neither the wallet nor the search for a sent transaction's kernels
    /// reads blocks below `base`.
    fn may_move_to(&self, base: u64) -> bool {
        self.wallet_at.is_none_or(|at| at >= base) && self.trail.at().is_none_or(|tip| tip.height >= base)
            && self.ranges.may_roll(&self.chain, self.follow.as_ref(), base)
    }

    fn drop_rolling(&mut self, now: Instant) {
        if let Some(r) = &self.rolling { r.transfer.finish("cancel"); }
        self.rolling = None;
        self.roll_retry = Some(later(now, RETRY));
    }

    /// A partial marker left by older versions does not give this slot
    /// priority. Its store can still be verified as a recovery candidate.
    pub(super) fn has_live_marker(dir: &Path, header: &BlockHeader) -> std::io::Result<bool> {
        let marker = dir.join(LIVE_MARK);
        match std::fs::metadata(&marker) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
            Ok(meta) if !meta.is_file() => return Ok(false),
            Ok(_) => {}
        }
        let expected = marker_record(header);
        let limit = expected.len().saturating_add(1);
        let mut bytes = Vec::with_capacity(limit);
        std::fs::File::open(marker)?.take(limit as u64).read_to_end(&mut bytes)?;
        Ok(bytes == expected.as_bytes())
    }

    /// Publish the complete archive and its directory entry before the
    /// in-memory switch or the removal of an older archive.
    pub(super) fn settled_in(&self, dir: &Path, header: &BlockHeader) -> std::io::Result<()> {
        if dir != self.data_dir {
            // An existing marker may be left over from another archive or a
            // failed sync. Commit the verified header before deleting anything.
            mark_live(dir, header)?;
        }
        fly_chain_headers::chain::sync_directory(&self.data_dir)
    }

    /// A marked state turned out not to be whole: until it is, a start
    /// must not prefer it to anything else.
    pub(super) fn unmark(dir: &Path) {
        let _ = std::fs::remove_file(dir.join(LIVE_MARK));
    }

    /// Remove the files of states this chain has passed: those collected
    /// at a lower header of the verified chain than the one in `live`.
    /// Anything else in those places was left there for a reason.
    pub(super) fn retire_superseded(&self, live: &Path) {
        let Ok(Some((height, _))) = Store::peek(live) else { return };
        for dir in [self.data_dir.clone(), self.data_dir.join(STAGED_ARCHIVE), self.data_dir.join(ROLLED_ARCHIVE)] {
            if dir == live {
                continue;
            }
            let Ok(Some((old, hash))) = Store::peek(&dir) else { continue };
            // below the first header kept nothing can be compared, or built on it
            let passed = old < height && (old < self.chain.start().height()
                || matches!(self.chain.header_at(old), Ok(Some(header)) if header.hash() == hash));
            if !passed {
                continue;
            }
            // the mark first: a directory half emptied is never taken for the one in use
            for name in [LIVE_MARK, fly_chain_state::blocks::FILE_NAME, fly_chain_state::store::FILE_NAME, local::FILE, local::KERNELS] {
                let _ = std::fs::remove_file(dir.join(name));
            }
        }
        // versions before 0.6.8 set a state aside here, where nobody looked for it
        for entry in std::fs::read_dir(&self.data_dir).into_iter().flatten().filter_map(Result::ok) {
            if entry.file_type().is_ok_and(|kind| kind.is_dir())
                && entry.file_name().to_str().is_some_and(|name| name.starts_with("retired-maturity-state-")) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// One round of collecting the state anew, taking the blocks over, and
    /// putting the new state in the old one's place.
    pub(super) fn tend_rolling(&mut self, now: Instant) {
        if self.rolling.is_none() {
            self.begin_rolling(now);
        }
        let Some(rolling) = self.rolling.as_mut() else { return };
        let header = rolling.fetch.header();
        let on_chain = self.chain.hash_at(header.height) == Some(fly_chain_headers::hash_bytes(header));
        let followed = self.maturity_failure.is_none()
            && self.follow.as_ref().is_some_and(|follow| follow.on_chain(&self.chain) && follow.base() < header.height);
        let newer = archive_height(self.chain.tip().height) > header.height;
        if !on_chain || !followed || (rolling.fault() && newer) {
            fly_debug_log::dlog!(Chain, Info, "GS11 discarded on_chain={on_chain} followed={followed} newer={newer} fault={}", rolling.fault());
            self.drop_rolling(now);
            return;
        }
        if rolling.fault() {
            rolling.fetch.retry_write(now);
            return;
        }
        #[cfg(feature = "gs11")]
        if self.poll_local(now) { return; }
        let Some(rolling) = self.rolling.as_mut() else { return };
        if rolling.follow.is_some() {
            self.carry_rolling(now);
        } else if rolling.fetch.complete() {
            self.open_rolled(now);
        } else {
            self.collect_rolling(now);
        }
    }

    /// Blocks older than the pruning horizon - a week on the main network - are
    /// only with nodes that keep every block, and those are few. A state left
    /// that far behind is not waited for: the present one is collected from
    /// ordinary nodes into the other slot, as at a first start. The files of
    /// the old one stay until the new one is complete.
    pub(super) fn leave_out_of_reach(&mut self, now: Instant) {
        let at = self.follow.as_ref().map(|follow| follow.header().height);
        let waits = self.caught_up() && self.block_request() == Request::HistoricalBlock
            && self.rolling.is_none() && self.maturity_failure.is_none() && !self.chain.switch_pending();
        let Some(at) = at.filter(|_| waits) else {
            self.out_of_reach = None;
            return;
        };
        let since = match self.out_of_reach {
            Some((stood, since)) if stood == at => since,
            _ => {
                self.out_of_reach = Some((at, now));
                now
            }
        };
        let donor = self.links.iter().any(|link| self.usable_donor(Request::HistoricalBlock, link));
        if now.saturating_duration_since(since) < if donor { ARCHIVE_NODE_SILENT } else { NO_ARCHIVE_NODE }
            || !self.links.iter().any(|link| Request::Segments.eligible(link)) {
            return;
        }
        let archive = archive_height(self.chain.tip().height);
        if archive <= at || self.chain.start().height() > maturity_floor(archive) { return; }
        let Ok(Some(header)) = self.chain.header_at(archive) else { return };
        let Some(dir) = self.fetch.as_ref().map(|fetch| self.roll_dir(fetch.directory())) else { return };
        self.out_of_reach = None;
        let Ok(fetch) = Self::open_roll(&dir, header) else { return };
        fly_debug_log::dlog!(Chain, Info, "the state at {at} is out of reach of the nodes at hand; collecting the one at {archive}");
        self.release_archive();
        // The trail stays: with it the blocks passed over are known to have
        // been looked at, and the payments in them are taken back.
        self.prefetched = Some(BodyQueue::with_events(&dir, self.chain.net(), self.events.clone()));
        self.fetch = Some(fetch);
    }

    fn begin_rolling(&mut self, now: Instant) {
        if self.roll_retry.is_some_and(|next| now < next) || !self.at_tip() {
            return;
        }
        let (Some(follow), Some(fetch)) = (self.follow.as_ref(), self.fetch.as_ref()) else { return };
        if !fetch.complete() || fetch.header().height != follow.base() {
            return;
        }
        let archive = archive_height(self.chain.tip().height);
        if archive <= follow.base() || !self.may_move_to(archive) {
            return;
        }
        let saved = self.resume_archive.as_ref().filter(|(height, _, dir)|
            *height == archive && dir != fetch.directory());
        let due = archive >= follow.base().saturating_add(self.roll_after());
        // A header-only local staging slot is not a request to lower the threshold.
        if !due && saved.is_none_or(|(_,_,dir)| {
            std::fs::metadata(dir.join(fly_chain_state::store::FILE_NAME)).map_or(true, |m| m.len() <= 48)
        }) {
            return;
        }
        // the blocks above the new header need the same maturity context as any others
        if self.chain.start().height() > maturity_floor(archive) {
            return;
        }
        let Ok(Some(header)) = self.chain.header_at(archive) else { return };
        if fetch.file_trouble() || fetch.fault() || self.chain.switch_pending() { return; }
        let opened = match saved {
            Some((_, hash, dir)) if *hash == header.hash() => Fetch::open(dir, header, false),
            _ if due => Self::open_roll(&self.roll_dir(fetch.directory()), header),
            _ => return,
        };
        match opened {
            Ok(fetch) => {
                self.resume_archive = None;
                self.roll_retry = None;
                let mut roll = Rolling::new(fetch, follow.base(), self.chain.tip().height);
                self.prepare_roll(&mut roll);
                self.rolling = Some(roll);
            }
            Err(_) => self.roll_retry = Some(later(now, RETRY)),
        }
    }

    /// What an interrupted run collected at this header is kept; a state
    /// at another header is started over. A file that is not this
    /// program's is left as it is.
    fn open_roll(dir: &Path, header: BlockHeader) -> Result<Fetch, StoreError> {
        match Fetch::open(dir, header.clone(), false) {
            Err(StoreError::Other(..)) => Fetch::open(dir, header, true),
            other => other,
        }
    }

    fn collect_rolling(&mut self, now: Instant) {
        let Some(rolling) = self.rolling.as_mut() else { return };
        rolling.fetch.retry_write(now);
        if rolling.fetch.file_trouble() {
            return;
        }
        // nodes answer only for the archive header they have now
        let archive = archive_height(self.chain.tip().height);
        if rolling.fetch.header().height < archive {
            let dir = rolling.fetch.directory().to_owned();
            rolling.transfer.finish("target-advanced");
            // the file is let go of before it is opened anew
            self.rolling = None;
            let again = if self.may_move_to(archive) && self.chain.start().height() <= maturity_floor(archive) {
                self.chain.header_at(archive).ok().flatten().and_then(|header| Self::open_roll(&dir, header).ok())
            } else {
                None
            };
            match again {
                Some(fetch) => {
                    let base = self.follow.as_ref().map_or(0, Follow::base);
                    let mut roll = Rolling::new(fetch, base, self.chain.tip().height);
                    self.prepare_roll(&mut roll);
                    self.rolling = Some(roll);
                }
                None => self.roll_retry = Some(later(now, RETRY)),
            }
            return;
        }
        for addr in rolling.fetch.expire(now) {
            self.leave(addr, false, "no answer to requests for the state");
        }
        let mut able = self.able(now);
        able.retain(|addr| self.bulk_available(*addr, now));
        if able.is_empty() {
            return;
        }
        let Some(rolling) = self.rolling.as_mut() else { return };
        let block = rolling.fetch.header().hash();
        let plan = rolling.fetch.plan(now, &able);
        let mut failed = Vec::new();
        for (addr, piece) in plan {
            let Some(link) = self.links.iter().find(|link| link.addr == addr) else {
                continue;
            };
            let sent = match piece {
                Piece::Bitmap(id) => link.peer.send_bitmap_segment_request(block, id),
                Piece::Output(id) => link.peer.send_output_segment_request(block, id),
                Piece::RangeproofTail(id) => link.peer.send_rangeproof_segment_request(block, id),
                Piece::KernelTail(id) => link.peer.send_kernel_segment_request(block, id),
            };
            if sent.is_err() {
                failed.push(addr);
            } else {
                if let Some(roll) = self.rolling.as_mut() { roll.transfer.sent(piece); }
                self.note_bulk_request(addr);
            }
        }
        for addr in failed {
            self.leave(addr, false, "a request could not be sent");
        }
    }

    /// Every segment has verified: open the blocks that will lead from it.
    fn open_rolled(&mut self, now: Instant) {
        let Some(rolling) = self.rolling.as_mut() else { return };
        let dir = rolling.fetch.directory().to_owned();
        let fetch = &mut rolling.fetch;
        let opened = Follow::open_with_state(
            &dir,
            || {
                if let Some(state) = fetch.take_state() {
                    return Ok(state);
                }
                let (store, _) = Store::open(&dir, fetch.header().clone()).map_err(|e| match e {
                    StoreError::Io(e) => BlocksError::Io(e),
                    StoreError::Busy => BlocksError::Busy,
                    StoreError::NotOurs | StoreError::Other(..) => BlocksError::State,
                })?;
                store.finish().ok_or(BlocksError::State)
            },
            &self.chain,
            self.gpu_point.heights(),
        );
        match opened {
            Ok(follow) => {
                rolling.transfer.tail();
                rolling.follow = Some(follow);
            }
            Err(_) => self.drop_rolling(now),
        }
    }

    fn carry_rolling(&mut self, now: Instant) {
        let (Some(rolling), Some(old)) = (self.rolling.as_mut(), self.follow.as_mut()) else { return };
        let Some(new) = rolling.follow.as_mut() else { return };
        // blocks of a branch the chain has left are taken back here as well
        new.rewind(&self.chain);
        let before = new.header().height;
        let carried = new.carry_from(old, &self.chain, CARRY_AT_ONCE);
        rolling.transfer.carried = rolling.transfer.carried.saturating_add(new.header().height.saturating_sub(before));
        match carried {
            Ok(true) => self.replace_with_rolled(now),
            Ok(false) => {}
            Err(_) => self.drop_rolling(now),
        }
    }

    /// Both states stand at one header: the new one takes the old one's
    /// place, unless something still depends on the old one's blocks.
    fn replace_with_rolled(&mut self, now: Instant) {
        let Some(base) = self.rolling.as_ref().map(|rolling| rolling.fetch.header().height) else { return };
        if !self.at_tip() || !self.may_move_to(base) {
            return;
        }
        // nothing asked of the old queue may still be on its way
        if self.follow.as_ref().is_some_and(|follow| self.links.iter().any(|link| follow.queue.outstanding(link.addr) > 0)) {
            return;
        }
        let (Some(old), Some(roll)) = (self.follow.as_mut(), self.rolling.as_mut()) else { return };
        let Some(next) = roll.follow.as_ref() else { return };
        if !matches!(self.chain.header_at(base), Ok(Some(h)) if &h == roll.fetch.header())
            || self.chain.start().height() > maturity_floor(base)
            || archive_height(self.chain.tip().height) < base
            || old.header() != next.header() || old.live().roots() != next.live().roots()
            || old.live().unspent_count() != next.live().unspent_count()
            || old.live().bitmap() != next.live().bitmap() {
            self.drop_rolling(now);
            return;
        }
        old.sync();
        if !old.durable() {
            fly_debug_log::dlog!(Chain, Info, "GS11 defer source-not-durable");
            self.drop_rolling(now);
            return;
        }
        roll.transfer.sums();
        if self.gpu_point.required() {
            let (Some(old), Some(pair)) = (self.follow.as_ref(), self.active_boundary()) else { return };
            let Some(verified) = old.live().tally() else { return };
            let origin_k = pair.excess();
            let anchor = pair.header().clone();
            let origin = &anchor;
            let compare_base = base >= origin.height;
            let basis = if base > origin.height {
                let Some(at) = old.live().tally_at(base) else { self.drop_rolling(now); return };
                fly_chain_state::tally::Basis::new(origin, origin_k, at.header(), at.raw().1)
            } else {
                fly_chain_state::tally::Basis::new(origin, origin_k, origin, origin_k)
            };
            let Ok(basis) = basis else { self.drop_rolling(now); return };
            #[cfg(feature = "gs11")]
            let local_base = self.rolling.as_ref().filter(|r| r.fetch.local_archive)
                .map(|r| r.fetch.header().clone());
            let Some(next) = self.rolling.as_mut().and_then(|roll| roll.follow.as_mut()) else { return };
            if !next.check_sums(&basis) {
                if next.sum_error.is_some() { self.drop_rolling(now); }
                return;
            }
            if compare_base && !old.live().tally_at(base).zip(next.live().tally_at(base))
                .is_some_and(|(a,b)| a.header() == b.header() && a.raw() == b.raw()) {
                self.drop_rolling(now);
                return;
            }
            #[cfg(feature = "gs11")]
            if !compare_base && local_base.is_some() {
                // A < H: the normal replay attests H and the tip. Additionally
                // derive K(A) in each generation before retiring the source.
                let equal = local_base.as_ref().is_some_and(|at| {
                    old.live().sums_before_origin(at, origin)
                        .zip(next.live().sums_before_origin(at, origin))
                        .is_some_and(|(a, b)| a == b)
                });
                if !equal { self.drop_rolling(now); return; }
            }
            if !next.live().tally().is_some_and(|v| v.header()==verified.header() && v.raw()==verified.raw()) {
                self.drop_rolling(now);
                return;
            }
        }
        // No event-loop yield from the final checks through publication.
        let Some(mut roll) = self.rolling.take() else { return };
        let Some(mut follow) = roll.follow.take() else { return };
        follow.sync();
        let dir = roll.fetch.directory().to_owned();
        if !follow.durable() || roll.publish_local().is_err() || self.settled_in(&dir, roll.fetch.header()).is_err() {
            roll.transfer.finish("storage");
            self.archive_storage_error = true;
            self.roll_retry = Some(later(now, RETRY));
            return;
        }
        roll.transfer.finish("commit");
        let fetch = roll.fetch;
        let keep_previous = fetch.local_archive;
        self.archive_storage_error = false;
        follow.sum_settled = true;
        follow.queue = BodyQueue::with_events(&dir, self.chain.net(), self.events.clone());
        // the old files are let go of here, before they are removed
        self.invalidate_published_basis();
        self.follow = Some(follow);
        self.fetch = Some(fetch);
        self.prefetched = None;
        self.blocks_retry = None;
        self.blocks_note = None;
        self.again_from = None;
        self.roll_retry = None;
        if !keep_previous && !self.gpu_point.required() { self.retire_superseded(&dir); }
    }
}
