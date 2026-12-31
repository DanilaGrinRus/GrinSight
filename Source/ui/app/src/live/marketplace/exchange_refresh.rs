//! Exchange polling. Manual refreshes run before automatic reads. The host
//! serializes requests and throttles snapshots and books independently.
use super::{App, ComponentHandle, Marketplace, STATE, State, Value, exchange_call, json, unix_now};
use std::time::{Duration, Instant};

const PERIOD_SECS: u64 = 60;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Refresh {
    #[default]
    Idle,
    Snapshot,
    Book,
}

impl State {
    // Even failed reads consume the helper's slot. Leave room for the RPC hop.
    pub(super) fn allow_public_read(&mut self, method: &str, foreground: bool, now: Instant) -> bool {
        let next = match method {
            "host.exchange.snapshot" => &mut self.next_snapshot,
            "host.exchange.market" => &mut self.next_book,
            _ => return true,
        };
        if next.is_some_and(|deadline| now < deadline) {
            return false;
        }
        *next = now.checked_add(Duration::from_millis(if foreground { 5250 } else { 10250 }));
        true
    }

    fn snapshot_due(&self, now: u64, interval: u64) -> bool {
        self.markets.is_empty() || now.saturating_sub(self.exchange_snapshot_at) >= interval
    }

    fn book_checked_at(&self, market: &str) -> Option<u64> {
        self.market_details.get(market)?.get("checked_at")?.as_u64()
    }

    // A manual refresh can span two status ticks, even if a balance read
    // was in flight when the owner clicked Refresh.
    pub(super) fn next_refresh(&mut self, chosen: &str, now: u64, foreground: bool) -> Refresh {
        let interval = if foreground { 5 } else { 10 };
        if self.refresh == Refresh::Snapshot {
            self.refresh = Refresh::Book;
            if self.snapshot_due(now, interval) {
                self.exchange_loaded_at = now;
                return Refresh::Snapshot;
            }
        }
        if self.refresh == Refresh::Book {
            self.refresh = Refresh::Idle;
            if self.markets.iter().any(|market| market == chosen)
                && !self.book_checked_at(chosen).is_some_and(|at| at <= now && now.saturating_sub(at) < interval)
            {
                self.exchange_loaded_at = now;
                return Refresh::Book;
            }
        }
        Refresh::Idle
    }

    fn account_due(&mut self, now: u64) -> Option<&'static str> {
        if now.saturating_sub(self.orders_asked_at) >= 30 {
            self.orders_asked_at = now;
            Some("host.exchange.orders")
        } else if now.saturating_sub(self.balances_asked_at) >= PERIOD_SECS {
            self.balances_asked_at = now;
            Some("host.exchange.balances")
        } else {
            None
        }
    }

    fn due_market(&self, chosen: &str, now: u64) -> Option<&str> {
        let due = |name: &str| {
            now.saturating_sub(self.book_checked_at(name).unwrap_or_default()) >= PERIOD_SECS
        };
        // Prefer the selected market if it is still in the current snapshot.
        self.markets.iter().find(|name| name.as_str() == chosen && due(name))
            .or_else(|| self.markets.iter().find(|name| due(name)))
            .map(String::as_str)
    }
}

fn exchange_shown(app: &App, m: &Marketplace<'_>) -> bool {
    // the till counts a price in other money by the last trade
    super::super::till::open(app) || m.get_right() == 2 || (m.get_modules_shown() == 2 && m.get_modules_open())
        || (m.get_apart_open() && m.get_apart_exchange())
}

pub(super) fn poll(app: &App, m: &Marketplace<'_>) {
    let foreground = m.get_exchange_open();
    if m.get_exchange_ready()
        && (foreground || exchange_shown(app, m) || app.get_page() == 1)
        && STATE.with_borrow(|state| {
            state.refresh != Refresh::Idle
                || unix_now().saturating_sub(state.exchange_loaded_at) >= if foreground { 6 } else { 10 }
        })
    {
        refresh_exchange(app, false);
    }
}

pub(super) fn refresh_exchange(app: &App, manual: bool) {
    let m = app.global::<Marketplace>();
    if !m.get_exchange_enabled() {
        return;
    }
    if manual {
        STATE.with_borrow_mut(|state| {
            if state.refresh == Refresh::Idle {
                state.refresh = Refresh::Snapshot;
            }
        });
    }
    if !m.get_exchange_ready() || m.get_exchange_busy() || !m.get_exchange_retry().is_empty() {
        return;
    }
    let now = unix_now();
    if let Some((method, params)) = next_read(app, &m, now) {
        STATE.with_borrow_mut(|state| state.exchange_loaded_at = now);
        exchange_call(app, method, params, false);
    }
}

pub(super) fn next_read(app: &App, m: &Marketplace<'_>, now: u64) -> Option<(&'static str, Value)> {
    let foreground = m.get_exchange_open();
    let snapshot = || ("host.exchange.snapshot", json!({ "foreground": foreground }));
    let book = |market: &str| {
        ("host.exchange.market", json!({ "market": market, "foreground": foreground }))
    };

    // The owner's own request waits for a free moment: nothing is read before
    // it but what may be the thing it waits for, whether the exchange takes it now.
    if !m.get_ask_waiting().is_empty() || (!m.get_tor_draft().id.is_empty() && foreground) || matches!(m.get_funding_pending().as_str(), "deposit" | "withdrawal") {
        let due = STATE.with_borrow(|state| state.snapshot_due(now, PERIOD_SECS));
        return (due && m.get_can_snapshot()).then(snapshot);
    }

    // Only the price tile needs data when no exchange view is visible.
    if !foreground && !exchange_shown(app, m) {
        let due = STATE.with_borrow_mut(|state| {
            state.refresh = Refresh::Idle;
            state.snapshot_due(now, PERIOD_SECS)
        });
        return (due && m.get_can_snapshot()).then(snapshot);
    }

    let chosen = m.get_market_name();
    match STATE.with_borrow_mut(|state| state.next_refresh(&chosen, now, foreground)) {
        Refresh::Snapshot => return m.get_can_snapshot().then(snapshot),
        Refresh::Book => return m.get_can_market().then(|| book(&chosen)),
        Refresh::Idle => {}
    }

    // Account reads take precedence over periodic public reads.
    if foreground && m.get_can_orders() {
        if let Some(method) = STATE.with_borrow_mut(|state| state.account_due(now)) {
            return Some((method, json!({})));
        }
    }
    STATE.with_borrow(|state| {
        if state.snapshot_due(now, PERIOD_SECS) {
            return m.get_can_snapshot().then(snapshot);
        }
        if !m.get_can_market() {
            return None;
        }
        state.due_market(&chosen, now).map(book)
    })
}
