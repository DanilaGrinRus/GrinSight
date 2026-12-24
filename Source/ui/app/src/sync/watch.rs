//! Tells a wait from a stall. The window remembers what it last saw move in
//! the chain process's own report and since when no node is connected. It
//! guesses nothing, restarts nothing and changes no rule of readiness: after
//! a while it names the stall as a trouble, with the time it began.
use super::{clock, Facts, Kind, Trouble};
use crate::{fill, tr};

/// A direct connection without one node for this long is a trouble.
pub(crate) const NO_PEERS_AFTER: u64 = 2 * 60;
/// Through Tor the first node takes longer to reach.
pub(crate) const NO_PEERS_AFTER_TOR: u64 = 5 * 60;
/// Connected and behind the tip, with nothing in the report changing for
/// this long.
pub(crate) const STALLED_AFTER: u64 = 15 * 60;
/// Tor for the wallet's address that has neither announced it nor failed
/// for this long.
pub(crate) const ADDRESS_AFTER: u64 = 10 * 60;

/// Everything in the report that changes while the check moves.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Mark {
    wallet_height: Option<u64>,
    selected_height: Option<u64>,
    verified: Option<u64>,
    steps: [Option<u64>; 6],
    search: Option<(String, Option<u64>, u64)>,
    starts: u64,
    said: String,
}

impl Mark {
    fn of(f: &Facts) -> Self {
        Self {
            wallet_height: f.wallet_height,
            selected_height: f.selected_height,
            verified: f.genesis.progress.as_ref().map(|progress| progress.verified),
            steps: f.sync_steps.as_ref().map(|steps| steps.marks).unwrap_or_default(),
            search: f.search.as_ref().map(|search| (search.state.clone(), search.next, search.pieces)),
            starts: f.chain.starts,
            said: f.chain.problem.clone(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Watch {
    seen: Option<(Mark, u64)>,
    peerless_since: Option<u64>,
    unannounced_since: Option<u64>,
}

impl Watch {
    /// Whether this refresh says anything about the chain's nodes and
    /// progress. Without it an earlier stall is neither confirmed nor over.
    pub(crate) fn observed(f: &Facts) -> bool {
        f.answered && f.chain.configured && f.chain.phase == "ready"
    }

    /// The stalls of this refresh. `offline`: the owner chose to stay
    /// offline, which is said by its own trouble.
    pub(crate) fn observe(&mut self, now: u64, f: &Facts, offline: bool) -> Vec<Trouble> {
        let mut out = self.address(now, f, offline);
        if !Self::observed(f) || offline {
            self.seen = None;
            self.peerless_since = None;
            return out;
        }
        let peerless = f.peer_discovery.as_ref().filter(|peers| peers.connected == 0);
        match peerless {
            Some(peers) => {
                let since = *self.peerless_since.get_or_insert(now);
                let limit = if peers.tor { NO_PEERS_AFTER_TOR } else { NO_PEERS_AFTER };
                if now.saturating_sub(since) >= limit {
                    out.push(Trouble { kind: Kind::NoPeers, detail: fill(tr("since {}", "с {}"), &[&clock(since)]) });
                }
            }
            None => self.peerless_since = None,
        }
        let mark = Mark::of(f);
        let moved_at = match &self.seen {
            Some((last, at)) if *last == mark => *at,
            _ => now,
        };
        self.seen = Some((mark, moved_at));
        // A pause the chain process explains, and a wallet at the tip, are
        // not stalls. Without nodes the trouble above already says why.
        let waiting = f.status_answered && f.state.as_deref().is_some_and(|state| state != "at_tip")
            && peerless.is_none() && f.genesis.space.is_none() && !super::clock_far(f);
        if waiting && now.saturating_sub(moved_at) >= STALLED_AFTER {
            out.push(Trouble {
                kind: Kind::SyncStalled,
                detail: fill(tr("last progress at {}", "последнее продвижение в {}"), &[&clock(moved_at)]),
            });
        }
        out
    }
}

impl Watch {
    /// Tor for the wallet's address that stays between "started" and
    /// "announced". A failure is another trouble, named at once.
    fn address(&mut self, now: u64, f: &Facts, offline: bool) -> Vec<Trouble> {
        if offline || f.tor_off || (f.answered && !f.onion.configured) {
            self.unannounced_since = None;
            return Vec::new();
        }
        if !f.answered {
            // silence neither confirms the wait nor ends it
            return Vec::new();
        }
        match f.onion.phase.as_str() {
            // "none" is a wallet without a Tor process, a locked one for example
            "starting" | "up" => {
                let since = *self.unannounced_since.get_or_insert(now);
                if now.saturating_sub(since) >= ADDRESS_AFTER {
                    return vec![Trouble { kind: Kind::AddressQuiet, detail: fill(tr("since {}", "с {}"), &[&clock(since)]) }];
                }
            }
            // the status of the Tor process was not read this time
            "" => {}
            _ => self.unannounced_since = None,
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::{Part, PeerDiscovery};

    fn peers(connected: u64, tor: bool) -> Option<PeerDiscovery> {
        Some(PeerDiscovery { connected, known: 40, pending: 2, resolving: false, tor, last_failure: None, addresses: Vec::new() })
    }

    fn behind(height: u64) -> Facts {
        Facts {
            answered: true,
            status_answered: true,
            chain: Part { configured: true, phase: "ready".into(), starts: 1, ..Part::default() },
            state: Some("behind".into()),
            wallet_height: Some(height),
            selected_height: Some(4_000_000),
            peer_discovery: peers(3, false),
            ..Facts::default()
        }
    }

    fn kinds(troubles: &[Trouble]) -> Vec<Kind> {
        troubles.iter().map(|trouble| trouble.kind).collect()
    }

    #[test]
    fn no_node_for_a_while_is_a_trouble_and_one_node_ends_it() {
        let mut watch = Watch::default();
        let start: u64 = 1_800_000_000;
        let mut f = behind(100);
        f.peer_discovery = peers(0, false);
        assert!(watch.observe(start, &f, false).is_empty());
        assert!(watch.observe(start.saturating_add(NO_PEERS_AFTER.saturating_sub(1)), &f, false).is_empty());
        let late = watch.observe(start.saturating_add(NO_PEERS_AFTER), &f, false);
        assert_eq!(kinds(&late), vec![Kind::NoPeers]);
        // the words of one stall do not change while it lasts
        assert_eq!(late, watch.observe(start.saturating_add(NO_PEERS_AFTER.saturating_add(600)), &f, false));
        f.peer_discovery = peers(1, false);
        assert!(watch.observe(start.saturating_add(NO_PEERS_AFTER.saturating_add(603)), &f, false).is_empty());
        // through Tor the first node is given more time
        let mut tor = Watch::default();
        f.peer_discovery = peers(0, true);
        assert!(tor.observe(start, &f, false).is_empty());
        assert!(tor.observe(start.saturating_add(NO_PEERS_AFTER), &f, false).is_empty());
        assert_eq!(kinds(&tor.observe(start.saturating_add(NO_PEERS_AFTER_TOR), &f, false)), vec![Kind::NoPeers]);
    }

    #[test]
    fn a_stall_needs_connected_nodes_no_movement_and_a_wallet_behind_the_tip() {
        let start: u64 = 1_800_000_000;
        let late = start.saturating_add(STALLED_AFTER);
        let mut watch = Watch::default();
        assert!(watch.observe(start, &behind(100), false).is_empty());
        assert_eq!(kinds(&watch.observe(late, &behind(100), false)), vec![Kind::SyncStalled]);
        // one more block is movement: the count starts again
        assert!(watch.observe(late.saturating_add(3), &behind(101), false).is_empty());
        assert!(watch.observe(late.saturating_add(STALLED_AFTER), &behind(101), false).is_empty());
        assert_eq!(kinds(&watch.observe(late.saturating_add(STALLED_AFTER.saturating_add(3)), &behind(101), false)), vec![Kind::SyncStalled]);

        // at the tip nothing has to move
        let mut calm = Watch::default();
        let at_tip = Facts { state: Some("at_tip".into()), ..behind(100) };
        assert!(calm.observe(start, &at_tip, false).is_empty());
        assert!(calm.observe(late, &at_tip, false).is_empty());

        // what the chain process says of itself changed: it is not silent
        let mut talking = Watch::default();
        let mut f = behind(100);
        assert!(talking.observe(start, &f, false).is_empty());
        f.chain.problem = "Collecting it again".into();
        assert!(talking.observe(late, &f, false).is_empty());

        // without nodes only the missing nodes are named
        let mut alone = Watch::default();
        let mut f = behind(100);
        f.peer_discovery = peers(0, false);
        assert!(alone.observe(start, &f, false).is_empty());
        assert_eq!(kinds(&alone.observe(late, &f, false)), vec![Kind::NoPeers]);
    }

    #[test]
    fn an_address_that_stays_unannounced_is_a_trouble_until_tor_listens_or_fails() {
        let start: u64 = 1_800_000_000;
        let late = start.saturating_add(ADDRESS_AFTER);
        let tor = |phase: &str| Facts { answered: true, onion: Part { configured: true, phase: phase.into(), ..Part::default() }, ..Facts::default() };
        let mut watch = Watch::default();
        assert!(watch.observe(start, &tor("starting"), false).is_empty());
        assert!(watch.observe(late.saturating_sub(1), &tor("up"), false).is_empty());
        // the chain process is not asked: this wait is the Tor process's own
        let quiet = watch.observe(late, &tor("up"), false);
        assert_eq!(kinds(&quiet), vec![Kind::AddressQuiet]);
        assert_eq!(quiet, watch.observe(late.saturating_add(600), &tor("starting"), false), "one wait keeps its words");
        // silence and an unread status neither end the wait nor repeat it
        assert!(watch.observe(late.saturating_add(601), &Facts::default(), false).is_empty());
        assert!(watch.observe(late.saturating_add(602), &tor(""), false).is_empty());
        assert_eq!(kinds(&watch.observe(late.saturating_add(603), &tor("up"), false)), vec![Kind::AddressQuiet]);
        // an announced address ends it; a failure is the other trouble's
        assert!(watch.observe(late.saturating_add(604), &tor("listening"), false).is_empty());
        assert!(watch.observe(late.saturating_add(605), &tor("up"), false).is_empty(), "the count starts again");
        for ended in [tor("failed"), Facts { tor_off: true, ..tor("up") }, Facts { answered: true, ..Facts::default() }] {
            let mut watch = Watch::default();
            assert!(watch.observe(start, &tor("up"), false).is_empty());
            assert!(watch.observe(late, &ended, false).is_empty());
            assert!(watch.observe(late.saturating_add(1), &tor("up"), false).is_empty());
        }
        let mut offline = Watch::default();
        assert!(offline.observe(start, &tor("up"), true).is_empty());
        assert!(offline.observe(late, &tor("up"), true).is_empty());
    }

    #[test]
    fn silence_and_the_owners_offline_choice_start_the_count_again() {
        let start: u64 = 1_800_000_000;
        let late = start.saturating_add(STALLED_AFTER);
        let mut watch = Watch::default();
        assert!(watch.observe(start, &behind(100), false).is_empty());
        let silent = Facts { answered: false, ..behind(100) };
        assert!(!Watch::observed(&silent));
        assert!(watch.observe(late, &silent, false).is_empty());
        assert!(watch.observe(late.saturating_add(3), &behind(100), false).is_empty(), "the count went on through the silence");

        let mut offline = Watch::default();
        let mut f = behind(100);
        f.peer_discovery = peers(0, false);
        assert!(offline.observe(start, &f, true).is_empty());
        assert!(offline.observe(late, &f, true).is_empty());
    }
}
