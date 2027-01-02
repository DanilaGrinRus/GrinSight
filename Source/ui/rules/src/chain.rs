//! Where the wallet stands with the chain, as a window says it. Words on the
//! screen only: whether a payment may be signed is asked of the wallet process
//! itself, at that moment.

use serde_json::Value;
use std::time::{Duration, Instant};

/// How long the last "catching up" answer stands in for one the chain layer
/// was too busy to give.
pub const CHAIN_HOLD: Duration = Duration::from_secs(20);

/// A block comes about once a minute, and for a few seconds after each the
/// wallet is one block behind. That is not "catching up" as after a week
/// away: the money is where it was and a payment can be prepared. Soon
/// after the wallet stood at the tip, being a block or two behind a tip the
/// public nodes still agree on, with the time still confirmed, is shown as
/// a state of its own, a calm one - and so is the moment the wallet is too
/// busy with that block to answer. A lost agreement or a lost time is not
/// a new block and is said at once.
pub const BLOCK_HOLD: Duration = Duration::from_secs(300);
/// How many blocks behind still count as a new block on its way in.
pub const BLOCK_NEAR: u64 = 3;

/// Right after a block the chain layer takes a few seconds to choose
/// the new tip again and to vouch for it and for the time: for that moment
/// the wallet is "behind" on the very block it stands on, or has no tip or
/// time to give. Shown as it was, that flashed "CATCHING UP" over a wallet
/// that was verified a moment before. For this short while after the tip,
/// and only when a block higher than that tip is seen, it is the same calm
/// state; longer, or on the block it stood on, it is said as it is: a tip
/// or a time lost without a new block is not a new block.
/// Over a slow connection the public nodes name the new tip a minute or two later.
pub const BLOCK_SETTLE: Duration = Duration::from_secs(180);

/// What the wallet waits for before it signs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SigningWait {
    /// Nothing: it signs.
    Ready,
    /// A connection. An answer that is missing or not understood is this too.
    #[default]
    Connection,
    /// The rest of the chain.
    CatchUp,
    /// The owner's look at a comparison point that disagrees with the chain.
    Comparison,
    /// A check that is not preliminary.
    Preliminary,
    /// A confirmed network time.
    Time,
    /// The end of the search for old money.
    Recovery,
}

impl SigningWait {
    /// Reads `paycore.wallet.chain_status`. Only an explicit "nothing" is ready.
    pub fn read(status: &Value) -> Self {
        match status.get("signing_wait") {
            Some(Value::Null) => Self::Ready,
            Some(Value::String(reason)) => match reason.as_str() {
                "catch_up" => Self::CatchUp,
                "comparison" => Self::Comparison,
                "preliminary" => Self::Preliminary,
                "time" => Self::Time,
                "recovery" => Self::Recovery,
                _ => Self::Connection,
            },
            _ => Self::Connection,
        }
    }

    /// Its code; empty when the wallet is ready.
    pub fn code(self) -> &'static str {
        match self {
            Self::Ready => "",
            Self::Connection => "connection",
            Self::CatchUp => "catch_up",
            Self::Comparison => "comparison",
            Self::Preliminary => "preliminary",
            Self::Time => "time",
            Self::Recovery => "recovery",
        }
    }
}

/// What the wallet said of the chain in one answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    /// `at_tip`, `behind`, `unknown`; `None` when the wallet did not say.
    pub state: Option<String>,
    /// The block the wallet stands at.
    pub wallet: Option<u64>,
    /// The block the chain layer chose as the tip.
    pub selected: Option<u64>,
    /// The confirmed network time.
    pub time: Option<u64>,
}

impl Standing {
    /// Reads `paycore.wallet.chain_status`. An answer that does not hold
    /// together cannot say "at the tip".
    pub fn read(status: &Value) -> Self {
        let time = crate::number(status, "confirmed_time");
        let mut standing = Self {
            state: crate::text(status, "state"),
            wallet: crate::number(status, "tip_height"),
            selected: crate::number(status, "selected_height").filter(|_| time.is_some()),
            time,
        };
        if standing.state.as_deref() == Some("at_tip")
            && (standing.selected.is_none() || standing.wallet != standing.selected) {
            standing.state = Some("behind".into());
        }
        standing
    }

    /// At the tip, by the wallet's own complete answer.
    pub fn at_tip(&self) -> bool {
        self.state.as_deref() == Some("at_tip") && self.time.is_some()
            && self.selected.is_some() && self.wallet == self.selected
    }
}

/// Whether the wallet and the chain process speak of the same block in this
/// round: after a change of branch at one height they may not. Older programs
/// give neither cursor, and then nothing is held against them.
pub fn coherent(wallet: Option<&Value>, chain: Option<&Value>, standing: &Standing) -> bool {
    match (wallet, chain) {
        (None, None) => true,
        (Some(wallet), Some(chain)) if wallet == chain => {
            wallet.get(1).and_then(Value::as_array).is_some_and(|hash| hash.len() == 32
                && hash.iter().all(|byte| byte.as_u64().is_some_and(|byte| byte <= 255)))
                && wallet.get(0).and_then(Value::as_u64)
                    .is_some_and(|height| Some(height) == standing.selected && Some(height) == standing.wallet)
        }
        _ => false,
    }
}

/// What the wallet last said of a chain it is catching up with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Behind {
    /// When it said so.
    pub at: Instant,
    /// The block it stood at.
    pub wallet: Option<u64>,
    /// The tip it was catching up with.
    pub selected: Option<u64>,
    /// The confirmed network time.
    pub time: Option<u64>,
}

/// The wallet process asks the chain layer one question at a time. While the
/// layer is still answering the previous one, the wallet can say only
/// "unknown" - on a slow phone that is most of the time it is catching up,
/// and the mark flickered between "CHECKING" and "CATCHING UP". For a short
/// while an "unknown" that follows "behind" is shown as what was last known.
/// "At the tip" is never said from memory, and nothing here opens sending:
/// the wallet process decides that from an answer of its own moment.
pub fn steady(last: &mut Option<Behind>, said: &mut Standing, now: Instant) {
    match said.state.as_deref() {
        Some("behind") => {
            *last = Some(Behind { at: now, wallet: said.wallet, selected: said.selected, time: said.time });
        }
        Some("unknown") => match *last {
            Some(seen) if now.saturating_duration_since(seen.at) <= CHAIN_HOLD => {
                said.state = Some("behind".into());
                said.wallet = said.wallet.max(seen.wallet);
                said.selected = said.selected.or(seen.selected);
                said.time = said.time.or(seen.time);
            }
            _ => *last = None,
        },
        // no answer at all in this round says nothing new
        None => {}
        Some(_) => *last = None,
    }
}

/// When the wallet last stood at the tip, and when it last gave an answer
/// that the calm state rests on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockWatch {
    /// When it stood at the tip.
    pub tip: Option<Instant>,
    /// When the calm state was last sure.
    pub sure: Option<Instant>,
    /// The block the wallet stood on then.
    pub height: Option<u64>,
}

/// Whether the wallet stood at the tip within the last few seconds and a
/// block above that tip has come since.
pub fn settling(watch: &BlockWatch, said: &Standing, now: Instant) -> bool {
    let higher = said.wallet.max(said.selected).zip(watch.height).is_some_and(|(seen, tip)| seen > tip);
    higher && watch.tip.is_some_and(|seen| now.saturating_duration_since(seen) <= BLOCK_SETTLE)
}

/// How long after the tip a signature is still promised "in a few seconds".
/// The calm words stay longer than that over a slow connection; the promise
/// does not: an agreement given now would run out before the block is in.
const SOON: Duration = Duration::from_secs(120);
/// The same while the new tip has no name or no time yet.
const SOON_SETTLE: Duration = Duration::from_secs(15);

/// Whether the block on its way in ([`new_block`]) is one the owner can be told to wait for.
pub fn signing_soon(watch: &BlockWatch, said: &Standing, now: Instant) -> bool {
    let within = |hold: Duration| watch.tip.is_some_and(|seen| now.saturating_duration_since(seen) <= hold);
    let named = said.time.is_some() && said.selected.zip(said.wallet).is_some_and(|(tip, at)| tip > at);
    within(SOON_SETTLE) || (within(SOON) && (named || said.state.as_deref() == Some("unknown")))
}

/// Whether a new block is on its way in, as opposed to a chain to catch up with.
pub fn new_block(watch: &mut BlockWatch, said: &Standing, now: Instant) -> bool {
    let within = |seen: Option<Instant>, hold: Duration| seen.is_some_and(|seen| now.saturating_duration_since(seen) <= hold);
    match said.state.as_deref() {
        Some("at_tip") => {
            *watch = BlockWatch { tip: Some(now), sure: Some(now), height: said.wallet.max(said.selected) };
            false
        }
        Some("behind") => {
            let gap = match (said.wallet, said.selected) {
                (Some(wallet), Some(selected)) => selected.checked_sub(wallet),
                _ => None,
            };
            let near = gap.is_some_and(|gap| (1..=BLOCK_NEAR).contains(&gap));
            // a tip or a time not given yet, or the same block not yet vouched for
            let settle = settling(watch, said, now) && gap.is_none_or(|gap| gap <= BLOCK_NEAR);
            let coming = ((near && said.time.is_some()) || settle) && within(watch.tip, BLOCK_HOLD);
            if coming {
                watch.sure = Some(now);
            }
            coming
        }
        // too busy to answer: only for as long as a busy answer is held elsewhere
        Some("unknown") => within(watch.tip, BLOCK_HOLD) && (within(watch.sure, CHAIN_HOLD) || settling(watch, said, now)),
        // no answer at all in this round says nothing new
        None => false,
        Some(_) => {
            *watch = BlockWatch::default();
            false
        }
    }
}

/// The other short gaps around a block, once the chain was fully checked:
/// the wallet gave no answer in this round, or it stands at the tip and only
/// the kernels of the newest block are still being compared. `chain_ready`:
/// the chain process works; `covered`: its proofs reach the tip.
pub fn between_checks(said: &Standing, chain_ready: bool, covered: bool, since_checked: Option<Duration>, wait: SigningWait) -> bool {
    let within = |hold: Duration| since_checked.is_some_and(|age| age <= hold);
    match said.state.as_deref() {
        None => within(CHAIN_HOLD),
        Some("at_tip") => within(BLOCK_HOLD) && chain_ready && said.at_tip() && !covered,
        // busy with the block: soon after a finished check that is no news for the owner
        // but a reason of its own not to sign is news, however soon it comes
        Some("unknown") => within(BLOCK_HOLD) && chain_ready && matches!(wait, SigningWait::Ready | SigningWait::CatchUp | SigningWait::Connection),
        Some(_) => false,
    }
}

/// A block on its way in is a calm state only while the wallet itself has
/// no other reason to keep the pen down. A comparison it asks for, a time
/// it has lost or a recovery is said at once, by its own mark and words: the
/// calm mark promises that payments are signed as usual, and they are not.
/// For the few seconds the layer takes to vouch for the new tip
/// and the time (`settling`), a preliminary answer or a time not yet given
/// is that same block, not a reason of its own.
pub fn calm_block(coming: bool, wait: SigningWait, settling: bool) -> bool {
    coming && (matches!(wait, SigningWait::Ready | SigningWait::CatchUp | SigningWait::Connection)
        || (settling && matches!(wait, SigningWait::Preliminary | SigningWait::Time)))
}

/// The mark under the balance: where the wallet stands with the chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// A new block is being added: calm, and nothing is closed to the owner.
    NewBlock,
    /// At this block, still looking for earlier money.
    Searching(Option<u64>),
    /// This block is verified.
    Verified(Option<u64>),
    /// At this block; the tip to catch up with is not chosen yet.
    CatchingUp(Option<u64>),
    /// At this block of that one, with so many to go.
    CatchingUpTo(Option<u64>, u64, u64),
    /// The program that checks the chain is missing.
    NoChain,
    /// The chain is still being checked.
    Checking,
    /// The wallet said nothing about the chain.
    NoData,
}

impl Mark {
    /// "Verified" is said only when the wallet is at the tip and its money is
    /// found: while the search for old outputs runs the amount can still grow
    /// and the wallet does not send, and the mark says that instead.
    pub fn of(chain: Option<(&str, Option<u64>, Option<u64>)>, configured: bool, searching: bool, coming: bool) -> Self {
        match chain {
            Some(("behind" | "unknown", _, _)) if coming && configured && !searching => Self::NewBlock,
            Some(("at_tip", tip, _)) if searching => Self::Searching(tip),
            Some(("at_tip", tip, _)) => Self::Verified(tip),
            Some(("behind", tip, None)) => Self::CatchingUp(tip),
            Some(("behind", tip, Some(selected))) => Self::CatchingUpTo(tip, selected, selected.saturating_sub(tip.unwrap_or(0))),
            Some(_) if !configured => Self::NoChain,
            Some(_) => Self::Checking,
            None => Self::NoData,
        }
    }

    /// Whether nothing is wrong and nothing is waited for.
    pub fn calm(self) -> bool {
        matches!(self, Self::NewBlock | Self::Verified(_))
    }

    /// Its code.
    pub fn code(self) -> &'static str {
        match self {
            Self::NewBlock => "new_block",
            Self::Searching(_) => "searching",
            Self::Verified(_) => "verified",
            Self::CatchingUp(_) | Self::CatchingUpTo(..) => "catching_up",
            Self::NoChain => "no_chain",
            Self::Checking => "checking",
            Self::NoData => "no_data",
        }
    }

    /// The numbers that go with it: the block, the tip, and how many to go.
    pub fn numbers(self) -> (Option<u64>, Option<u64>, Option<u64>) {
        match self {
            Self::Searching(at) | Self::Verified(at) | Self::CatchingUp(at) => (at, None, None),
            Self::CatchingUpTo(at, tip, left) => (at, Some(tip), Some(left)),
            _ => (None, None, None),
        }
    }
}

/// Whether the chain process says now that a transaction could not be sent.
pub fn not_sent(problem: &str) -> bool { problem.starts_with(crate::trouble::NOT_SENT) }

/// The scale of the chain check: from where the wallet started in
/// this opening (at least a day of blocks before the tip) to the tip, and
/// how much of it is checked, 0 to 1.
pub fn gauge(start: u64, at: u64, tip: u64) -> (u64, u64, f32) {
    const DAY: u64 = 1440;
    let from = start.min(tip.saturating_sub(DAY));
    let span = tip.saturating_sub(from).max(1);
    let done = at.min(tip).saturating_sub(from);
    #[allow(clippy::cast_precision_loss)]
    let share = (done as f32 / span as f32).clamp(0.0, 1.0);
    (from, tip, share)
}

/// The wallet's money in one answer, in nanogrin. The parts belong together:
/// what is held on the screen is held whole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    /// Can be spent now.
    pub spendable: u64,
    /// Held by unfinished payments.
    pub reserved: u64,
    /// Waits for more blocks.
    pub immature: u64,
    /// Marked "not to be spent" by the owner; not a part of `spendable`.
    pub kept: u64,
    /// The search for earlier money still runs.
    pub incomplete: bool,
}

impl Parts {
    /// Whether there is any money at all.
    pub fn any(self) -> bool { self.total() != 0 }
    /// All of it.
    pub fn total(self) -> u64 {
        self.spendable.saturating_add(self.reserved).saturating_add(self.immature).saturating_add(self.kept)
    }
}

/// The money the window shows: what the wallet says now, and while it says
/// nothing, or a zero it has not checked, what it said before. A block that is
/// being checked does not take the money off the screen. Words only: what can
/// be spent is asked of the wallet itself.
pub fn money_shown(said: Option<Parts>, before: Option<Parts>, at_tip: bool) -> Option<Parts> {
    match (said, before) {
        (Some(now), Some(before)) if !now.any() && before.any() && (!at_tip || now.incomplete) => Some(before),
        (Some(now), _) => Some(now),
        (None, before) => before,
    }
}

/// Whether what was found is still of an old state of the chain. A search from the
/// beginning reads a state of two or three days ago first: a coin spent since then
/// is there, and is not the owner's money any more. Until the blocks after it are
/// read nothing of it is called a balance; what was known before the search stays.
pub fn found_in_the_past(seeking: bool, at_tip: bool) -> bool {
    seeking && !at_tip
}

/// A search from the beginning lasts from its first answer until all of it is
/// read and the chain is checked to its tip.
pub fn still_seeking(before: bool, said: Option<Parts>, at_tip: bool) -> bool {
    match said {
        Some(parts) if parts.incomplete => true,
        Some(_) if at_tip => false,
        _ => before,
    }
}

/// A zero is said only of a checked chain. Once it was, the block that comes
/// next does not take the zero off the screen.
pub fn visible_amount(available: u64, at_tip: bool, steady: bool, searching: bool) -> bool {
    available != 0 || ((at_tip || steady) && !searching)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn said(state: &str, wallet: Option<u64>, selected: Option<u64>) -> Standing {
        Standing { state: Some(state.into()), wallet, selected, time: Some(1_800_000_000) }
    }

    #[test]
    fn only_a_whole_answer_says_at_the_tip() {
        let whole = json!({"state":"at_tip", "tip_height":42, "selected_height":42, "confirmed_time":1});
        assert!(Standing::read(&whole).at_tip());
        for (key, bad) in [("tip_height", json!(41)), ("selected_height", Value::Null), ("confirmed_time", Value::Null), ("state", json!("fine"))] {
            let mut other = whole.clone();
            if let Some(fields) = other.as_object_mut() { fields.insert(key.into(), bad); }
            assert!(!Standing::read(&other).at_tip(), "{key}");
        }
        assert_eq!(Standing::read(&json!({})), Standing::default());
        for wait in [json!({}), json!({"signing_wait":"a new reason"}), json!({"signing_wait":false})] {
            assert_eq!(SigningWait::read(&wait), SigningWait::Connection);
        }
        assert_eq!(SigningWait::read(&json!({"signing_wait":null})), SigningWait::Ready);
    }

    #[test]
    fn another_branch_at_the_same_height_is_not_the_same_chain() {
        let at = said("at_tip", Some(42), Some(42));
        let (one, other) = (json!([42, vec![7u8; 32]]), json!([42, vec![8u8; 32]]));
        assert!(coherent(None, None, &at));
        assert!(coherent(Some(&one), Some(&one), &at));
        assert!(!coherent(Some(&one), Some(&other), &at));
        assert!(!coherent(Some(&one), None, &at) && !coherent(None, Some(&one), &at));
        assert!(!coherent(Some(&one), Some(&one), &said("at_tip", Some(43), Some(43))));
        assert!(!coherent(Some(&Value::Null), Some(&Value::Null), &at));
        assert!(!coherent(Some(&json!([42, "x"])), Some(&json!([42, "x"])), &at));
    }

    #[test]
    fn a_block_a_minute_is_calm_and_a_week_away_is_not() {
        let start = Instant::now();
        let after = |secs| start.checked_add(Duration::from_secs(secs)).unwrap_or(start);
        let mut watch = BlockWatch::default();
        assert!(!new_block(&mut watch, &said("behind", Some(99), Some(100)), start), "never at the tip yet");
        assert!(!new_block(&mut watch, &said("at_tip", Some(100), Some(100)), start));
        assert!(new_block(&mut watch, &said("behind", Some(100), Some(101)), after(6)));
        assert!(!new_block(&mut watch, &said("behind", Some(100), Some(104)), after(7)));
        // the block is applied and the public nodes have not named the new tip yet: a slow connection
        let unnamed = Standing { selected: None, ..said("behind", Some(101), None) };
        assert!(new_block(&mut watch, &unnamed, after(120)) && !new_block(&mut watch, &unnamed, after(181)));
        // the same without a new block is a lost agreement, and it is said at once
        let lost = Standing { selected: None, ..said("behind", Some(100), None) };
        assert!(!new_block(&mut watch, &lost, after(5)));
        assert!(new_block(&mut watch, &said("behind", Some(100), Some(101)), after(290)));
        assert!(!new_block(&mut watch, &said("behind", Some(100), Some(101)), after(301)));
        assert!(!calm_block(true, SigningWait::Comparison, true) && calm_block(true, SigningWait::CatchUp, false));
        // the calm words stay for minutes, the promise of a signature in seconds does not
        let next = said("behind", Some(100), Some(101));
        assert!(signing_soon(&watch, &next, after(119)) && !signing_soon(&watch, &next, after(121)));
        assert!(signing_soon(&watch, &unnamed, after(14)) && !signing_soon(&watch, &unnamed, after(16)));
        assert!(!signing_soon(&BlockWatch::default(), &next, after(1)));
    }

    #[test]
    fn a_busy_moment_keeps_the_last_word_for_a_short_while() {
        let start = Instant::now();
        let mut last = None;
        steady(&mut last, &mut said("behind", Some(5), Some(9)), start);
        let mut busy = said("unknown", None, None);
        steady(&mut last, &mut busy, start);
        assert_eq!((busy.state.as_deref(), busy.wallet, busy.selected), (Some("behind"), Some(5), Some(9)));
        let mut late = said("unknown", None, None);
        steady(&mut last, &mut late, start.checked_add(CHAIN_HOLD).and_then(|t| t.checked_add(CHAIN_HOLD)).unwrap_or(start));
        assert_eq!(late.state.as_deref(), Some("unknown"));
    }

    #[test]
    fn a_busy_wallet_is_calm_and_one_that_refuses_to_sign_is_not() {
        let calm = |wait| between_checks(&said("unknown", Some(5), None), true, true, Some(Duration::from_secs(9)), wait);
        for wait in [SigningWait::Ready, SigningWait::CatchUp, SigningWait::Connection] { assert!(calm(wait), "{wait:?}"); }
        for wait in [SigningWait::Comparison, SigningWait::Preliminary, SigningWait::Time, SigningWait::Recovery] { assert!(!calm(wait), "{wait:?}"); }
    }

    #[test]
    fn money_stays_on_the_screen_until_a_checked_answer() {
        let parts = |spendable, reserved| Parts { spendable, reserved, ..Parts::default() };
        let (held, zero, partial) = (parts(5, 1), Parts::default(), Parts { incomplete: true, ..Parts::default() });
        assert_eq!(money_shown(None, Some(held), false), Some(held), "no answer");
        assert_eq!(money_shown(Some(zero), Some(held), false), Some(held), "a zero nobody checked");
        assert_eq!(money_shown(Some(partial), Some(held), true), Some(held), "a search that has only begun");
        assert_eq!(money_shown(Some(zero), Some(held), true), Some(zero), "really spent");
        assert_eq!(money_shown(Some(parts(0, 6)), Some(held), false), Some(parts(0, 6)), "all of it in a payment");
        assert_eq!(money_shown(Some(parts(7, 0)), Some(held), false), Some(parts(7, 0)));
        let marked = Parts { kept: 6, ..Parts::default() };
        assert_eq!(money_shown(Some(marked), Some(held), false), Some(marked), "marked not to be spent: counted once");
        assert_eq!(money_shown(None, Some(marked), false).map(Parts::total), Some(6), "and held with the rest");
        assert_eq!((money_shown(None, None, true), money_shown(Some(zero), None, false)), (None, Some(zero)));
    }

    #[test]
    fn verified_is_not_said_while_money_is_looked_for() {
        assert_eq!(Mark::of(Some(("at_tip", Some(7), Some(7))), true, false, false), Mark::Verified(Some(7)));
        assert_eq!(Mark::of(Some(("at_tip", Some(7), Some(7))), true, true, true), Mark::Searching(Some(7)));
        assert_eq!(Mark::of(Some(("behind", Some(5), Some(9))), true, false, false), Mark::CatchingUpTo(Some(5), 9, 4));
        assert_eq!(Mark::of(Some(("unknown", None, None)), false, false, true), Mark::NoChain);
        assert_eq!(Mark::of(None, true, false, false), Mark::NoData);
        assert!(Mark::NewBlock.calm() && !Mark::Searching(None).calm() && !Mark::Checking.calm());
        assert!(!visible_amount(0, false, false, false) && !visible_amount(0, true, true, true));
        assert!(visible_amount(0, true, false, false) && visible_amount(0, false, true, false) && visible_amount(7, false, false, true));
        // found in the old state and not yet followed to the tip: not money
        assert!(found_in_the_past(true, false) && !found_in_the_past(true, true) && !found_in_the_past(false, false));
        // the search ends with a whole answer at the tip and with nothing less
        let (whole, part) = (Some(Parts::default()), Some(Parts { incomplete: true, ..Parts::default() }));
        assert!(still_seeking(false, part, true) && still_seeking(true, whole, false) && still_seeking(true, None, true));
        assert!(!still_seeking(true, whole, true) && !still_seeking(false, whole, false) && !still_seeking(false, None, false));
        assert_eq!(gauge(10, 12, 11), (0, 11, 1.0));
    }
}
