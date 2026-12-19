//! A peer's advertised services are routing hints, never proof of a block
//! or an archive. Keep request eligibility separate from control privileges.
use super::{Capabilities, Link, Node};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Segments,
    RecentBlock,
    HistoricalBlock,
}

impl Request {
    fn block(first: u64, tip: u64, horizon: u64) -> Self {
        if first < tip.saturating_sub(horizon) {
            Self::HistoricalBlock
        } else {
            Self::RecentBlock
        }
    }

    pub(super) fn required(self) -> Capabilities {
        match self {
            // Grin 5.5.2's corrected segment encoding. Neither the old
            // PIBD bit nor the historical header protocol is sufficient.
            Self::Segments => Capabilities::PIBD_HIST_1,
            Self::RecentBlock => Capabilities::UNKNOWN,
            Self::HistoricalBlock => Capabilities::BLOCK_HIST,
        }
    }

    pub(crate) fn supported(self, caps: Capabilities) -> bool {
        caps.contains(self.required())
    }

    pub(super) fn admit(self, caps: Capabilities, bulk_only: bool) -> bool {
        !bulk_only || self.supported(caps)
    }

    pub(super) fn eligible(self, link: &Link) -> bool {
        link.peer.is_connected() && self.supported(link.peer.info.capabilities)
    }

    pub(super) fn preserves(self, current: Capabilities, replacement: Capabilities) -> bool {
        [Self::Segments, self]
            .into_iter()
            .all(|task| !task.supported(current) || task.supported(replacement))
    }
}

impl Node {
    // A timed-out or invalid boundary reply rules out that peer only for
    // this M6 run. Its other advertised services remain usable.
    pub(super) fn usable_donor(&self, task: Request, link: &Link) -> bool {
        task.eligible(link)
            && !(task == Request::HistoricalBlock && self.ranges.local.rejected_archive_peer(link.addr))
    }

    pub(super) fn segment_work(&self, now: Instant) -> bool {
        self.fetch.as_ref().is_some_and(|f| !f.complete())
            || self
                .rolling
                .as_ref()
                .is_some_and(|roll| roll.needs_segments())
            || self.old.wanted(now)
            || self.ranges.local.needs_segments()
            || self.history_kernels.active(now)
    }

    // Classify the oldest missing body, also when prefetching behind a
    // verified archive header. A peer cannot push this boundary by boasting
    // a higher tip. Every later body in the window is at least this recent.
    pub(super) fn block_request(&self) -> Request {
        let tip = self.chain.tip().height;
        let at = self
            .follow
            .as_ref()
            .map(|f| f.header().height)
            .or_else(|| self.fetch.as_ref().map(|f| f.header().height))
            .unwrap_or(tip);
        Request::block(
            at.saturating_add(1),
            tip,
            u64::from(grin_core::global::cut_through_horizon()),
        )
    }

    pub(super) fn bulk_request(&self, now: Instant) -> Request {
        if self.ranges.local.needs_archive_blocks() {
            return Request::HistoricalBlock;
        }
        if self.segment_work(now) {
            Request::Segments
        } else {
            self.block_request()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Capabilities as C, Request::*};

    #[test]
    fn control_and_dedicated_connections_route_by_service() {
        let partial = C::PEER_LIST | C::TX_KERNEL_HASH | C::PIBD_HIST | C::PIHD_HIST;
        for caps in [
            C::UNKNOWN,
            C::PIBD_HIST,
            C::PIHD_HIST,
            partial,
            C::BLOCK_HIST,
        ] {
            assert!(Segments.admit(caps, false));
            assert!(!Segments.admit(caps, true));
            assert!(!Segments.supported(caps));
            assert!(RecentBlock.supported(caps));
        }
        for caps in [C::PIBD_HIST_1, partial | C::PIBD_HIST_1] {
            assert!(Segments.admit(caps, true));
            assert!(Segments.admit(caps, false));
            assert!(Segments.supported(caps));
            assert!(!HistoricalBlock.supported(caps));
        }
        assert_eq!(Segments.required(), C::PIBD_HIST_1);
        assert!(HistoricalBlock.admit(C::BLOCK_HIST, true));
        assert!(!HistoricalBlock.admit(partial, true));
        assert!(!RecentBlock.preserves(C::PIBD_HIST_1, partial));
        assert!(!HistoricalBlock.preserves(C::BLOCK_HIST, C::PIBD_HIST_1));
        assert!(Segments.preserves(partial, C::PIBD_HIST_1));
    }

    #[test]
    fn only_bodies_older_than_the_pruning_horizon_need_history() {
        use super::Request;
        assert_eq!(Request::block(79, 100, 20), HistoricalBlock);
        assert_eq!(Request::block(80, 100, 20), RecentBlock);
        assert_eq!(Request::block(100, 100, 20), RecentBlock);
        assert_eq!(Request::block(1, 5, 20), RecentBlock);
    }
}
