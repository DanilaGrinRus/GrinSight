//! The chain line and gauge: holding a tip, new blocks, deferred notices, the money shown.

use super::*;

/// How long the last "catching up" answer stands in for one the chain layer
/// was too busy to give.
pub(super) const CHAIN_HOLD: Duration = Duration::from_secs(20);

/// What the wallet last said of a chain it is catching up with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Behind {
    pub(super) at: Instant,
    pub(super) wallet: Option<u64>,
    pub(super) selected: Option<u64>,
    pub(super) time: Option<u64>,
}

/// The wallet process asks the chain layer one question at a time. While the
/// layer is still answering the previous one, the wallet can say only
/// "unknown" - on a slow phone that is most of the time it is catching up,
/// and the mark flickered between "CHECKING" and "CATCHING UP". For a short
/// while an "unknown" that follows "behind" is shown as what was last known.
/// "At the tip" is never said from memory, and nothing here opens sending:
/// the wallet process decides that from an answer of its own moment.
pub(crate) fn steady_chain(last: &mut Option<Behind>, sync: &mut crate::sync::Facts, now: Instant) {
    match sync.state.as_deref() {
        Some("behind") => {
            *last = Some(Behind { at: now, wallet: sync.wallet_height, selected: sync.selected_height, time: sync.confirmed_time });
        }
        Some("unknown") => match *last {
            Some(seen) if now.saturating_duration_since(seen.at) <= CHAIN_HOLD => {
                sync.state = Some("behind".into());
                sync.wallet_height = sync.wallet_height.max(seen.wallet);
                sync.selected_height = sync.selected_height.or(seen.selected);
                sync.confirmed_time = sync.confirmed_time.or(seen.time);
            }
            _ => *last = None,
        },
        // no answer at all in this round says nothing new
        None => {}
        Some(_) => *last = None,
    }
}

/// A block comes about once a minute, and for a few seconds after each the
/// wallet is one block behind. That is not "catching up" as after a week
/// away: the money is where it was and a payment can be prepared. Soon
/// after the wallet stood at the tip, being a block or two behind a tip the
/// public nodes still agree on, with the time still confirmed, is shown as
/// a state of its own, a calm one - and so is the moment the wallet is too
/// busy with that block to answer. A lost agreement or a lost time is not
/// a new block and is said at once.
pub(super) const BLOCK_HOLD: Duration = Duration::from_secs(120);
pub(super) const BLOCK_NEAR: u64 = 3;

/// Right after a block the chain layer takes a few seconds to choose
/// the new tip again and to vouch for it and for the time: for that moment
/// the wallet is "behind" on the very block it stands on, or has no tip or
/// time to give. Shown as it was, that flashed "CATCHING UP" over a wallet
/// that was verified a moment before. For this short while after the tip,
/// and only when a block higher than that tip is seen, it is the same calm
/// state; longer, or on the block it stood on, it is said as it is: a tip
/// or a time lost without a new block is not a new block.
pub(super) const BLOCK_SETTLE: Duration = Duration::from_secs(15);

/// Whether the wallet stood at the tip within the last few seconds and a
/// block above that tip has come since.
pub(crate) fn settling(watch: &BlockWatch, sync: &crate::sync::Facts, now: Instant) -> bool {
    let higher = sync.wallet_height.max(sync.selected_height).zip(watch.height).is_some_and(|(seen, tip)| seen > tip);
    higher && watch.tip.is_some_and(|seen| now.saturating_duration_since(seen) <= BLOCK_SETTLE)
}

/// When the wallet last stood at the tip, and when it last gave an answer
/// that the calm state rests on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BlockWatch {
    pub(super) tip: Option<Instant>,
    pub(super) sure: Option<Instant>,
    /// the block the wallet stood on then
    pub(super) height: Option<u64>,
}

pub(crate) fn new_block(watch: &mut BlockWatch, sync: &crate::sync::Facts, now: Instant) -> bool {
    let within = |seen: Option<Instant>, hold: Duration| seen.is_some_and(|seen| now.saturating_duration_since(seen) <= hold);
    match sync.state.as_deref() {
        Some("at_tip") => {
            *watch = BlockWatch { tip: Some(now), sure: Some(now), height: sync.wallet_height.max(sync.selected_height) };
            false
        }
        Some("behind") => {
            let gap = match (sync.wallet_height, sync.selected_height) {
                (Some(wallet), Some(selected)) => selected.checked_sub(wallet),
                _ => None,
            };
            let near = gap.is_some_and(|gap| (1..=BLOCK_NEAR).contains(&gap));
            // a tip or a time not given yet, or the same block not yet vouched for
            let settle = settling(watch, sync, now) && gap.is_none_or(|gap| gap <= BLOCK_NEAR);
            let coming = ((near && sync.confirmed_time.is_some()) || settle) && within(watch.tip, BLOCK_HOLD);
            if coming {
                watch.sure = Some(now);
            }
            coming
        }
        // too busy to answer: only for as long as a busy answer is held elsewhere
        Some("unknown") => within(watch.tip, BLOCK_HOLD) && (within(watch.sure, CHAIN_HOLD) || settling(watch, sync, now)),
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
/// the kernels of the newest block are still being compared. Words on screen
/// only: signing asks the wallet process itself.
pub(crate) fn between_checks(sync: &crate::sync::Facts, since_checked: Option<Duration>) -> bool {
    let within = |hold: Duration| since_checked.is_some_and(|age| age <= hold);
    match sync.state.as_deref() {
        None => within(CHAIN_HOLD),
        Some("at_tip") => within(BLOCK_HOLD) && sync.chain.configured && sync.chain.phase == "ready"
            && sync.confirmed_time.is_some() && sync.selected_height.is_some() && sync.wallet_height == sync.selected_height
            && !sync.checkpoint.kernels_cover(sync.selected_height),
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
pub(super) fn calm_block(coming: bool, wait: SigningWait, settling: bool) -> bool {
    coming && (matches!(wait, SigningWait::Ready | SigningWait::CatchUp | SigningWait::Connection)
        || (settling && matches!(wait, SigningWait::Preliminary | SigningWait::Time)))
}

// Tests: what the wallet was about to be asked to sign or pay, in order.
#[cfg(test)]
thread_local! {
    pub(super) static SIGN_ASKED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What the owner agreed to while a new block was coming in. The agreement
/// is to one payment: the one the window showed when it was given. It is
/// carried here with the payment's own identity, not looked up again when
/// the block is in.
#[derive(Clone)]
pub(super) enum Deferred {
    /// Sign the payment `op`; `direct`: by the direct way.
    Sign { op: String, direct: bool },
    /// Pay this invoice, with the numbers the window showed.
    Pay(InvoiceFlow),
}

impl Deferred {
    /// The agreement still stands: the window it was given in is open and
    /// shows the same payment. A window closed and opened on another payment
    /// between two looks at the chain does not inherit it.
    pub(super) fn stands(&self, sheet: i32, send: Option<&SendFlow>, invoice: Option<&InvoiceFlow>) -> bool {
        match self {
            Deferred::Sign { op, .. } => sheet == 3 && send.is_some_and(|shown| shown.op == *op),
            Deferred::Pay(flow) => sheet == 10 && invoice == Some(flow),
        }
    }
}

/// Withdraws an agreement given ahead of a block: the window it was given
/// in was left.
pub(super) fn drop_deferred() {
    // asked by the window at any moment; what stands is checked again before the wallet is asked
    FLOW.with(|flow| {
        if let Ok(mut f) = flow.try_borrow_mut() {
            f.deferred = None;
            f.deferred_at = None;
        }
    });
}

/// How long an agreement given ahead of a block is kept. The window says
/// "a few seconds". A block that takes longer than this, or a phone that
/// slept or kept the wallet behind another app meanwhile, ends the
/// agreement: nothing is signed and the owner is asked again.
pub(super) const AGREEMENT_HOLD: Duration = Duration::from_secs(30);

/// When an agreement was given: by the clock that only runs while the
/// device is awake, and by the clock on the wall, which also counts the time
/// a phone slept.
#[derive(Clone, Copy)]
pub(super) struct Given {
    pub(super) run: Instant,
    pub(super) wall: std::time::SystemTime,
}

impl Given {
    pub(super) fn now() -> Self {
        Given { run: Instant::now(), wall: std::time::SystemTime::now() }
    }

    /// Within the hold by both clocks. A wall clock that went back says
    /// nothing good about the time that passed: not fresh.
    pub(super) fn fresh(self, now: Given) -> bool {
        now.run.saturating_duration_since(self.run) <= AGREEMENT_HOLD
            && now.wall.duration_since(self.wall).is_ok_and(|passed| passed <= AGREEMENT_HOLD)
    }
}

/// Keeps an agreement given ahead of a block, with the moment it was given.
pub(super) fn defer(what: Deferred) {
    with(|f| {
        f.deferred = Some(what);
        f.deferred_at = Some(Given::now());
    });
}

/// The mark under the buttons: where the wallet stands with the chain,
/// in one word and one line, and whether all is well. "VERIFIED" is said
/// only when the wallet is at the tip and its money is found: while the
/// search for old outputs runs the amount can still grow and the wallet
/// does not send, and the mark says that instead.
pub(crate) fn chain_chip(chain: Option<(&str, Option<u64>, Option<u64>)>, configured: bool, searching: bool, coming: bool) -> (&'static str, bool, String) {
    let block = |n: Option<u64>| n.map_or("—".to_string(), |n| n.to_string());
    match chain {
        // a new block on its way in: calm, and nothing is closed to the owner
        Some(("behind" | "unknown", _, _)) if coming && configured && !searching => (
            tr("NEW BLOCK", "НОВЫЙ БЛОК"),
            true,
            tr("a new block is being added", "добавляется новый блок").into(),
        ),
        Some(("at_tip", tip, _)) if searching => (
            tr("SEARCHING", "ИДЁТ ПОИСК"),
            false,
            fill(tr("block {} · looking for earlier money · sending after that", "блок {} · ищем прежние деньги · отправка после поиска"), &[&block(tip)]),
        ),
        Some(("at_tip", tip, _)) => (tr("VERIFIED", "ПРОВЕРЕНО"), true, fill(tr("Block {} verified", "Блок {} проверен"), &[&block(tip)])),
        // behind, and the tip to catch up with is not chosen yet
        Some(("behind", tip, None)) => (
            tr("CATCHING UP", "ДОГОНЯЕТ"),
            false,
            fill(tr("block {} · waiting for the tip", "блок {} · ждём вершину"), &[&block(tip)]),
        ),
        Some(("behind", tip, Some(selected))) => (
            tr("CATCHING UP", "ДОГОНЯЕТ"),
            false,
            fill(tr("block {} of {} · {} to go", "блок {} из {} · осталось {}"), &[&block(tip), &selected.to_string(), &selected.saturating_sub(tip.unwrap_or(0)).to_string()]),
        ),
        Some(_) if !configured => (tr("NO CHAIN", "НЕТ ЦЕПИ"), false, tr("the network checker is missing", "нет проверки сети").into()),
        Some(_) => (tr("CHECKING", "ПРОВЕРЯЕТСЯ"), false, tr("the chain is still being checked", "цепь ещё проверяется").into()),
        None => (tr("NO DATA", "НЕТ ДАННЫХ"), false, tr("the wallet said nothing about the chain", "кошелёк не ответил о цепи").into()),
    }
}

/// The scale of the chain check: from where the wallet started in
/// this opening (at least a day of blocks before the tip) to the tip, and
/// how much of it is checked, 0 to 1.
pub(crate) fn gauge(start: u64, at: u64, tip: u64) -> (u64, u64, f32) {
    const DAY: u64 = 1440;
    let from = start.min(tip.saturating_sub(DAY));
    let span = tip.saturating_sub(from).max(1);
    let done = at.min(tip).saturating_sub(from);
    #[allow(clippy::cast_precision_loss)]
    let share = (done as f32 / span as f32).clamp(0.0, 1.0);
    (from, tip, share)
}

/// «Send GRIN» next to a contact chooses that contact, even when
/// its route is down now: the window then says why and offers the other
/// ways. Only with «By hand» chosen is the payment not addressed to it.
pub(super) fn recipient_for(app: &App, index: i32) -> i32 {
    if app.global::<crate::ui::Settings>().get_by_hand() { -1 } else { index }
}

/// Tor through Snowflake or meek is slow: the lamps say so, and while the
/// message service is still connecting, that it can take minutes.
pub(crate) fn slow_tor(app: &App, bridge: Option<&str>) {
    let lamps = app.global::<crate::ui::Lamps>();
    lamps.set_slow_bridge(bridge.unwrap_or_default().into());
    let Some(bridge) = bridge else { return };
    lamps.set_tor_hint(format!("{} {}", lamps.get_tor_hint(), fill(tr(
        "Tor goes through {}: it works, but slower than usual.",
        "Tor идёт через {}: это работает, но медленнее обычного."), &[bridge])).into());
    if lamps.get_nostr_tone() == 3 {
        lamps.set_nostr(tr("connecting, up to 5 min", "подключается, до 5 мин").into());
        lamps.set_nostr_hint(fill(tr(
            "Tor goes through {}, so connecting to the relays can take 3 to 5 minutes. Keep the wallet open; nothing needs to be done.",
            "Tor идёт через {}, поэтому подключение к релеям может занять 3–5 минут. Держите кошелёк открытым, ничего делать не нужно."), &[bridge]).into());
    }
}

/// The parts of the money for the cells under the amount:
/// spendable, reserved, maturing, marked «not to be spent», still searching.
pub(crate) fn show_money(app: &App, parts: Option<(u64, u64, u64, u64, bool)>) {
    let m = app.global::<crate::ui::Money>();
    m.set_known(parts.is_some());
    if let Some((spendable, reserved, immature, kept, searching)) = parts {
        let total = spendable.saturating_add(reserved).saturating_add(immature).saturating_add(kept);
        m.set_reserved(amount(reserved).into());
        m.set_maturing(amount(immature).into());
        m.set_kept(amount(kept).into());
        m.set_total(amount(total).into());
        m.set_has_reserved(reserved > 0);
        m.set_has_maturing(immature > 0);
        m.set_has_kept(kept > 0);
        m.set_searching(searching);
    } else {
        m.set_reserved(SharedString::new());
        m.set_maturing(SharedString::new());
        m.set_kept(SharedString::new());
        m.set_total(SharedString::new());
        m.set_has_reserved(false);
        m.set_has_maturing(false);
        m.set_has_kept(false);
        m.set_searching(false);
    }
}

pub(crate) fn show_gauge(app: &App, scale: Option<(u64, u64, f32)>, good: bool) {
    let g = app.global::<crate::ui::Gauge>();
    g.set_shown(scale.is_some());
    if let Some((from, tip, share)) = scale {
        g.set_from(crate::sync::spaced(from).into());
        g.set_to(crate::sync::spaced(tip).into());
        g.set_at(share);
        g.set_good(good);
    }
}
