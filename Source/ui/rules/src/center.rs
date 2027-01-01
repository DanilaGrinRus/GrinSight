//! What the network center says first and what its main button does.
//!
//! Five questions are answered apart from each other: is the chain of the
//! wallet up to date, can a payment arrive at its address, can a contact be
//! reached, can a signed transaction be published, and do the board and the
//! exchange work. One of them never stands for another: Tor that is up does
//! not mean that the address listens, and a board that is down does not stop
//! a payment. What is not known is said to be not known.

/// The state of one service.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    /// Nothing was measured, or this version does not say.
    #[default]
    Unknown,
    /// The owner switched it off.
    Off,
    /// The chosen profile holds it.
    Paused,
    /// It is starting or being looked at.
    Checking,
    /// It answered and the answer is fresh.
    Ready,
    /// It is confirmed not to work.
    Failed,
}

/// The chain as the wallet sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Chain {
    /// The wallet has not said yet.
    #[default]
    Unknown,
    /// No node is connected.
    NoNodes,
    /// So many blocks are still to be checked.
    Behind(u64),
    /// Checking goes on, and how much is left is not known.
    Checking,
    /// Checked up to the tip, and the time is confirmed.
    Ready,
}

/// What the wallet knows at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// A payment whose block left the chain: paying again may pay twice.
    pub returned: bool,
    /// The chain.
    pub chain: Chain,
    /// Payments to the wallet's own address.
    pub address: State,
    /// The address listens, but the words are not written down yet.
    pub words_first: bool,
    /// Publishing a signed transaction by the way the owner allowed.
    pub publish: State,
    /// The main way to contacts.
    pub mail: State,
    /// The spare way to contacts.
    pub relays: State,
}

/// The first line of the center.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Headline {
    /// Do not pay again: the block of a payment left the chain.
    Returned,
    /// No node answers; the height is from the last check.
    NoNodes,
    /// So many blocks are left.
    Behind(u64),
    /// The chain is being checked.
    Checking,
    /// A signed payment cannot be published now.
    NoPublishing,
    /// Neither the address nor a contact can be reached; slatepacks by hand are left.
    ByHand,
    /// Payments to the address do not arrive.
    NoAddress,
    /// Contacts cannot be reached.
    NoContacts,
    /// Money can be sent and received.
    Ready,
    /// Money can be sent; the address is off, or not answered for yet.
    CanPay,
    /// Nothing can be said yet.
    Unknown,
}

/// Where the main button leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// To the payment in question.
    Payment,
    /// To the nodes.
    Nodes,
    /// To the state of the chain.
    Chain,
    /// To Tor and its bridges.
    Tor,
    /// To the ways of delivery.
    Delivery,
    /// The words are to be written down.
    Words,
    /// Run the allowed checks.
    Check,
}

/// How the first line is coloured. The words say the same without colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Nothing to do.
    Good,
    /// Work is going on, or nothing is known.
    Quiet,
    /// Something is to be done.
    Trouble,
}

/// The answer of the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// The first line.
    pub headline: Headline,
    /// The main button.
    pub action: Action,
    /// The colour.
    pub tone: Tone,
}

/// The state of the way to contacts: any way that is ready will do.
pub fn contacts(mail: State, relays: State) -> State {
    for wanted in [State::Ready, State::Checking, State::Failed, State::Unknown, State::Paused] {
        if mail == wanted || relays == wanted { return wanted; }
    }
    State::Off
}

/// First the risk of paying twice, then what stops checking and publishing,
/// then delivery. The rest stays in sight in the lines below.
pub fn verdict(facts: &Facts) -> Verdict {
    let say = |headline, action, tone| Verdict { headline, action, tone };
    if facts.returned { return say(Headline::Returned, Action::Payment, Tone::Trouble); }
    match facts.chain {
        Chain::NoNodes => return say(Headline::NoNodes, Action::Nodes, Tone::Trouble),
        Chain::Behind(left) if left > 0 => return say(Headline::Behind(left), Action::Chain, Tone::Quiet),
        Chain::Behind(_) | Chain::Checking => return say(Headline::Checking, Action::Chain, Tone::Quiet),
        Chain::Unknown => return say(Headline::Unknown, Action::Check, Tone::Quiet),
        Chain::Ready => {}
    }
    let people = contacts(facts.mail, facts.relays);
    if facts.publish == State::Failed {
        return say(Headline::NoPublishing, Action::Tor, Tone::Trouble);
    }
    if facts.address == State::Failed {
        return if people == State::Failed { say(Headline::ByHand, Action::Delivery, Tone::Trouble) }
            else { say(Headline::NoAddress, Action::Tor, Tone::Trouble) };
    }
    if people == State::Failed { return say(Headline::NoContacts, Action::Delivery, Tone::Trouble); }
    if facts.publish != State::Ready { return say(Headline::Unknown, Action::Check, Tone::Quiet); }
    if facts.address == State::Ready {
        return if facts.words_first { say(Headline::CanPay, Action::Words, Tone::Quiet) }
            else { say(Headline::Ready, Action::Check, Tone::Good) };
    }
    say(Headline::CanPay, Action::Check, if facts.address == State::Off { Tone::Good } else { Tone::Quiet })
}

/// What the checked history says of one payment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// It is in a block.
    InBlock,
    /// It waits for a block.
    Waiting,
    /// It is cancelled or over: nothing is waited for.
    Over,
    /// The wallet cannot place it: the owner is asked to look.
    Review,
    /// The history does not say now, for the chain is being read.
    Unclear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Since { InBlock, Lost, Unsure }

/// Payments that were in a block and are in none now. Only the checked
/// history decides; one look at a height proves nothing.
#[derive(Clone, Debug, Default)]
pub struct Payments { known: std::collections::BTreeMap<String, Since>, begun: Option<u64> }

impl Payments {
    /// The whole list as it is now: the name of each payment and where it stands.
    pub fn look(&mut self, now: u64, all: impl IntoIterator<Item = (String, Standing)>) {
        self.begun.get_or_insert(now);
        let before = std::mem::take(&mut self.known);
        for (name, standing) in all {
            if name.is_empty() { continue; }
            let since = match (standing, before.get(&name).copied()) {
                (Standing::InBlock, _) => Since::InBlock,
                (Standing::Waiting, Some(_)) => Since::Lost,
                (Standing::Review, Some(Since::InBlock)) => Since::Unsure,
                (Standing::Unclear | Standing::Review, Some(was)) => was,
                _ => continue,
            };
            self.known.insert(name, since);
        }
    }

    /// Those whose block left the chain.
    pub fn lost(&self) -> impl Iterator<Item = &str> { self.known.iter().filter(|(_, since)| **since == Since::Lost).map(|(name, _)| name.as_str()) }

    /// Nothing is lost: known for sure only if every payment can be placed and
    /// the list was read before the first of the changes, whose times are given.
    pub fn untouched(&self, changes: impl IntoIterator<Item = u64>) -> bool {
        self.begun.is_some_and(|begun| changes.into_iter().all(|at| at >= begun)) && self.known.values().all(|since| *since == Since::InBlock)
    }
}

/// The middle of the measured answers. Without any there is no number.
pub fn median(answers: impl IntoIterator<Item = u64>) -> Option<u64> {
    let mut sorted: Vec<u64> = answers.into_iter().collect();
    sorted.sort_unstable();
    let half = sorted.len() / 2;
    let upper = *sorted.get(half)?;
    if sorted.len() % 2 == 1 { return Some(upper); }
    let lower = *sorted.get(half.checked_sub(1)?)?;
    Some(lower.saturating_add(upper.saturating_sub(lower) / 2))
}

/// How many nodes name which height, the highest first, and how many name none.
pub fn heights(named: impl IntoIterator<Item = Option<u64>>) -> (Vec<(u64, usize)>, usize) {
    let (mut all, mut silent) = (std::collections::BTreeMap::<u64, usize>::new(), 0usize);
    for height in named {
        match height {
            Some(height) => { let n = all.entry(height).or_default(); *n = n.saturating_add(1); }
            None => silent = silent.saturating_add(1),
        }
    }
    (all.into_iter().rev().collect(), silent)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fine() -> Facts {
        Facts { chain: Chain::Ready, address: State::Ready, publish: State::Ready, mail: State::Ready, relays: State::Ready, ..Facts::default() }
    }

    fn said(facts: Facts) -> (Headline, Action, Tone) {
        let it = verdict(&facts);
        (it.headline, it.action, it.tone)
    }

    #[test]
    fn nothing_is_promised_before_it_is_known() {
        assert_eq!(said(Facts::default()), (Headline::Unknown, Action::Check, Tone::Quiet));
        // Tor that is up, or a chat that works, does not answer for the rest
        for facts in [Facts { publish: State::Unknown, ..fine() }, Facts { publish: State::Checking, ..fine() }, Facts { publish: State::Off, ..fine() }] {
            assert_eq!(said(facts).0, Headline::Unknown, "{facts:?}");
        }
        for address in [State::Unknown, State::Checking, State::Paused, State::Off] {
            assert_eq!(said(Facts { address, ..fine() }).0, Headline::CanPay, "{address:?}");
        }
        assert_eq!(said(fine()), (Headline::Ready, Action::Check, Tone::Good));
    }

    #[test]
    fn the_danger_of_paying_twice_comes_first() {
        let worst = Facts { returned: true, chain: Chain::NoNodes, address: State::Failed, publish: State::Failed, mail: State::Failed, relays: State::Failed, words_first: true };
        assert_eq!(said(worst), (Headline::Returned, Action::Payment, Tone::Trouble));
        assert_eq!(said(Facts { returned: false, ..worst }).0, Headline::NoNodes);
        assert_eq!(said(Facts { returned: false, chain: Chain::Behind(18), ..worst }), (Headline::Behind(18), Action::Chain, Tone::Quiet));
        assert_eq!(said(Facts { returned: false, chain: Chain::Behind(0), ..worst }).0, Headline::Checking);
        assert_eq!(said(Facts { returned: false, chain: Chain::Ready, ..worst }).0, Headline::NoPublishing);
    }

    #[test]
    fn one_dead_way_limits_only_what_depends_on_it() {
        assert_eq!(said(Facts { address: State::Failed, ..fine() }), (Headline::NoAddress, Action::Tor, Tone::Trouble));
        // the spare way is enough, and a way that is off is no failure
        assert_eq!(said(Facts { mail: State::Failed, ..fine() }).0, Headline::Ready);
        assert_eq!(said(Facts { mail: State::Off, relays: State::Off, ..fine() }).0, Headline::Ready);
        let silent = Facts { mail: State::Failed, relays: State::Failed, ..fine() };
        assert_eq!(said(silent), (Headline::NoContacts, Action::Delivery, Tone::Trouble));
        assert_eq!(said(Facts { address: State::Failed, ..silent }).0, Headline::ByHand);
        assert_eq!(said(Facts { mail: State::Failed, relays: State::Off, ..fine() }).0, Headline::NoContacts);
    }

    #[test]
    fn working_without_tor_is_no_trouble() {
        assert_eq!(said(Facts { address: State::Off, ..fine() }), (Headline::CanPay, Action::Check, Tone::Good));
        assert_eq!(said(Facts { words_first: true, ..fine() }), (Headline::CanPay, Action::Words, Tone::Quiet));
    }

    #[test]
    fn the_middle_answer_and_the_heights() {
        assert_eq!(median([]), None);
        assert_eq!(median([90]), Some(90));
        assert_eq!(median([400, 90]), Some(245));
        assert_eq!(median([3, 1, 2]), Some(2));
        assert_eq!(median([u64::MAX, u64::MAX]), Some(u64::MAX));
        assert_eq!(heights([Some(7), None, Some(9), Some(7)]), (vec![(9, 1), (7, 2)], 1));
        assert_eq!(heights([]), (Vec::new(), 0));
    }

    #[test]
    fn a_payment_whose_block_left_is_known_until_it_is_back() {
        use Standing::{InBlock, Over, Review, Unclear, Waiting};
        let mut all = Payments::default();
        let lost = |all: &Payments| all.lost().map(str::to_owned).collect::<Vec<_>>();
        let list = |rows: &[(&str, Standing)]| rows.iter().map(|(name, at)| ((*name).to_owned(), *at)).collect::<Vec<_>>();
        assert!(!all.untouched([]), "nothing was read yet");
        // waiting for its first block is no loss
        all.look(10, list(&[("a", Waiting), ("b", InBlock), ("c", InBlock), ("", InBlock)]));
        assert!(lost(&all).is_empty() && all.untouched([]) && all.untouched([10, 12]) && !all.untouched([9]));
        all.look(20, list(&[("a", InBlock), ("b", Waiting), ("c", InBlock)]));
        assert!(lost(&all) == ["b"] && !all.untouched([]));
        // while the chain is read again nothing is taken back and nothing added
        all.look(21, list(&[("a", Unclear), ("b", Unclear), ("c", Unclear)]));
        assert_eq!(lost(&all), ["b"]);
        all.look(22, list(&[("a", InBlock), ("b", Review), ("c", InBlock)]));
        assert_eq!(lost(&all), ["b"], "a loss stays one until it is settled");
        all.look(23, list(&[("a", InBlock), ("b", InBlock), ("c", Review)]));
        assert!(lost(&all).is_empty() && !all.untouched([]), "one that cannot be placed is not fine");
        all.look(24, list(&[("a", InBlock), ("b", InBlock), ("c", Waiting)]));
        assert_eq!(lost(&all), ["c"]);
        all.look(25, list(&[("a", InBlock), ("b", InBlock), ("c", Over)]));
        assert!(lost(&all).is_empty() && all.untouched([30]));
        all.look(26, list(&[("c", Waiting)]));
        assert!(lost(&all).is_empty(), "a payment that is over does not come back as a loss");
    }
}
