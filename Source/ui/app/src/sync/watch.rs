//! The stalls of the shared rule, each with the time it began in words.
use super::{clock, Facts, Kind, Trouble};
use crate::{fill, tr};
use fly_ui_rules::trouble::Report;
#[cfg(test)]
pub(crate) use fly_ui_rules::trouble::{ADDRESS_AFTER, NO_PEERS_AFTER, NO_PEERS_AFTER_TOR, STALLED_AFTER};

#[derive(Clone, Debug, Default)]
pub(crate) struct Watch(fly_ui_rules::trouble::Watch);

impl Watch {
    #[cfg(test)]
    fn observed(f: &Facts) -> bool { fly_ui_rules::trouble::Watch::observed(&f.signs()) }

    /// The stalls of this refresh. `offline`: the owner chose to stay
    /// offline, which is said by its own trouble.
    pub(crate) fn observe(&mut self, now: u64, f: &Facts, offline: bool) -> Vec<Trouble> {
        self.0.observe(now, &f.signs(), offline).into_iter().map(|stall| {
            let words = if stall.kind == Kind::SyncStalled { tr("last progress at {}", "последнее продвижение в {}") } else { tr("since {}", "с {}") };
            Trouble { kind: stall.kind, detail: fill(words, &[&clock(stall.since)]) }
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::{Part, PeerDiscovery};

    fn peers(connected: u64, tor: bool) -> Option<PeerDiscovery> {
        Some(PeerDiscovery { connected, known: 40, pending: 2, resolving: false, tor, clock_wrong: false, last_failure: None, addresses: Vec::new() })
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
