//! The chain line and gauge: holding a tip, new blocks, deferred notices, the money shown.

use super::*;

pub(crate) use fly_ui_rules::chain::{calm_block, gauge, Behind, BlockWatch};
#[cfg(test)]
pub(super) use fly_ui_rules::chain::CHAIN_HOLD;
use fly_ui_rules::chain::{self, Mark, Standing};

/// What the wallet said of the chain, out of everything gathered in a round.
fn standing(sync: &crate::sync::Facts) -> Standing {
    Standing { state: sync.state.clone(), wallet: sync.wallet_height, selected: sync.selected_height, time: sync.confirmed_time }
}

/// See [`chain::steady`]: a busy answer right after "behind" is still "behind".
pub(crate) fn steady_chain(last: &mut Option<Behind>, sync: &mut crate::sync::Facts, now: Instant) {
    let mut said = standing(sync);
    chain::steady(last, &mut said, now);
    (sync.state, sync.wallet_height, sync.selected_height, sync.confirmed_time) = (said.state, said.wallet, said.selected, said.time);
}

/// Whether the wallet stood at the tip within the last few seconds and a
/// block above that tip has come since.
pub(crate) fn settling(watch: &BlockWatch, sync: &crate::sync::Facts, now: Instant) -> bool {
    chain::settling(watch, &standing(sync), now)
}

pub(crate) fn signing_soon(watch: &BlockWatch, sync: &crate::sync::Facts, now: Instant) -> bool {
    chain::signing_soon(watch, &standing(sync), now)
}

pub(crate) fn new_block(watch: &mut BlockWatch, sync: &crate::sync::Facts, now: Instant) -> bool {
    chain::new_block(watch, &standing(sync), now)
}

/// The other short gaps around a block, once the chain was fully checked.
/// Words on screen only: signing asks the wallet process itself.
pub(crate) fn between_checks(sync: &crate::sync::Facts, since_checked: Option<Duration>, wait: SigningWait) -> bool {
    chain::between_checks(&standing(sync), sync.chain.configured && sync.chain.phase == "ready",
        sync.checkpoint.kernels_cover(sync.selected_height), since_checked, wait)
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

/// The mark under the buttons: where the wallet stands with the chain, in one
/// word and one line, and whether all is well. Which mark it is, the shared
/// rule decides.
pub(crate) fn chain_chip(chain: Option<(&str, Option<u64>, Option<u64>)>, configured: bool, searching: bool, coming: bool) -> (&'static str, bool, String) {
    let block = |n: Option<u64>| n.map_or("—".to_string(), |n| n.to_string());
    let mark = Mark::of(chain, configured, searching, coming);
    let (chip, line) = match mark {
        Mark::NewBlock => (tr("NEW BLOCK", "НОВЫЙ БЛОК"), tr("a new block is being added", "добавляется новый блок").into()),
        Mark::Searching(tip) => (
            tr("SEARCHING", "ИДЁТ ПОИСК"),
            fill(tr("block {} · looking for earlier money · sending after that", "блок {} · ищем прежние деньги · отправка после поиска"), &[&block(tip)]),
        ),
        Mark::Verified(tip) => (tr("VERIFIED", "ПРОВЕРЕНО"), fill(tr("Block {} verified", "Блок {} проверен"), &[&block(tip)])),
        Mark::CatchingUp(tip) => (
            tr("CATCHING UP", "ДОГОНЯЕТ"),
            fill(tr("block {} · waiting for the tip", "блок {} · ждём вершину"), &[&block(tip)]),
        ),
        Mark::CatchingUpTo(tip, selected, left) => (
            tr("CATCHING UP", "ДОГОНЯЕТ"),
            fill(tr("block {} of {} · {} to go", "блок {} из {} · осталось {}"), &[&block(tip), &selected.to_string(), &left.to_string()]),
        ),
        Mark::NoChain => (tr("NO CHAIN", "НЕТ ЦЕПИ"), tr("the network checker is missing", "нет проверки сети").into()),
        Mark::Checking => (tr("CHECKING", "ПРОВЕРЯЕТСЯ"), tr("the chain is still being checked", "цепь ещё проверяется").into()),
        Mark::NoData => (tr("NO DATA", "НЕТ ДАННЫХ"), tr("the wallet said nothing about the chain", "кошелёк не ответил о цепи").into()),
    };
    (chip, mark.calm(), line)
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
