//! What the choice of a route may start by itself.

/// Whether "Tor for payments" may start Tor without bridges at once. A person
/// who said that Tor is blocked here, did not tick Tor itself or saved bridges
/// gets the check first: bare Tor would not work, and would show that Tor is used.
pub fn plain_tor_allowed(ticked: bool, blocked: bool, saved_bridges: bool) -> bool {
    ticked && !blocked && !saved_bridges
}

/// What to do with a permission still wanted for a service, the board or the
/// exchange: (keep waiting, give it now). A service that is off stays off.
pub fn direct_step(on: bool, allowed: bool, asks: bool, busy: bool) -> (bool, bool) {
    if !on || allowed { return (false, false); }
    let now = asks && !busy;
    (!now, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_tor_starts_only_for_who_needs_no_bridges() {
        assert!(plain_tor_allowed(true, false, false));
        for (ticked, blocked, saved) in [(false, false, false), (true, true, false), (true, false, true), (false, true, true)] {
            assert!(!plain_tor_allowed(ticked, blocked, saved));
        }
    }

    #[test]
    fn a_permission_is_given_once_and_only_to_what_asks() {
        assert_eq!(direct_step(false, false, true, false), (false, false), "off stays off");
        assert_eq!(direct_step(true, true, true, false), (false, false), "it has it");
        assert_eq!(direct_step(true, false, false, false), (true, false), "still starting");
        assert_eq!(direct_step(true, false, true, true), (true, false), "busy now");
        assert_eq!(direct_step(true, false, true, false), (false, true));
    }
}
