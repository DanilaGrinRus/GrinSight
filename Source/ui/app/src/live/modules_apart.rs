//! 0.5.1: the modules (the board and exchange) in a window of the system, on a
//! computer, like a conversation in a window of its own: it moves and sizes
//! freely, apart from the main window.
//!
//! The window has its own copy of the `Marketplace` global. Its state stays
//! the main window's: a timer brings the two together several times a second,
//! each property by itself, the side that changed since the last meeting
//! winning; every action of the window is passed to the main window's
//! handler after the two have met, so the handler reads what the owner just
//! did. Locking the wallet closes the window like the conversations.
use crate::ui::{App, ConnectionCheck, Device, Marketplace, ModulesApart, Settings, Theme};
use crate::ui::{BoardMessage, BookLevel, ExchangeLine, ExchangeQuote, Listing, MarketTrade, OpenOrderRow, OrderDraft, OwnTradeRow};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode};
use std::cell::RefCell;
use std::time::Duration;

/// What both copies held at their last meeting.
#[derive(Default)]
struct Last {
    board_available: bool,
    board_enabled: bool,
    unseen: i32,
    reply_notice: SharedString,
    board_phase: SharedString,
    board_route: SharedString,
    board_reason: SharedString,
    direct_allowed: bool,
    board_direct_only: bool,
    board_requesting: bool,
    board_worker_busy: bool,
    board_error: SharedString,
    publish_state: SharedString,
    publish_kind: SharedString,
    publication_token: SharedString,
    feed_state: SharedString,
    feed_people: i32,
    board_diag: SharedString,
    tor_waiting: bool,
    relays_asked: bool,
    people: bool,
    compose_kind: SharedString,
    tab: i32,
    panel: i32,
    modules_view: i32,
    price_line: SharedString,
    others: bool,
    external_count: i32,
    category: SharedString,
    board_search: SharedString,
    board_place: SharedString,
    board_sort: i32,
    feed: ModelRc<Listing>,
    personal: ModelRc<Listing>,
    bookmarks: ModelRc<Listing>,
    hidden_open: bool,
    hidden_authors: ModelRc<Listing>,
    hidden_offset: i32,
    hidden_total: i32,
    dialogs: ModelRc<Listing>,
    detail_id: SharedString,
    compose: bool,
    pending_action: SharedString,
    pending_id: SharedString,
    thread_listing: SharedString,
    thread_id: SharedString,
    thread_draft: SharedString,
    thread_title: SharedString,
    thread_choices: ModelRc<SharedString>,
    messages: ModelRc<BoardMessage>,
    thread_has_older: bool,
    waiting_count: i32,
    waiting_full: bool,
    next_request: SharedString,
    glaux_ready: bool,
    glaux_route: SharedString,
    glaux_format: SharedString,
    glaux_available: bool,
    glaux_confirm: bool,
    exchange_available: bool,
    exchange_enabled: bool,
    exchange_ready: bool,
    exchange_phase: SharedString,
    exchange_reason: SharedString,
    exchange_open: bool,
    exchange_code_form: bool,
    login_open: bool,
    register_open: bool,
    explain_open: bool,
    wallet_balance: SharedString,
    exchange_focus: i32,
    market_name: SharedString,
    chosen: ExchangeQuote,
    book_known: bool,
    book_asks: ModelRc<BookLevel>,
    book_bids: ModelRc<BookLevel>,
    book_buy_share: i32,
    tape: ModelRc<MarketTrade>,
    tape_line: SharedString,
    funds_base: SharedString,
    funds_quote: SharedString,
    book_folded: bool,
    tape_folded: bool,
    exchange_route: SharedString,
    exchange_direct_only: bool,
    has_draft: bool,
    draft: OrderDraft,
    order_draft_id: SharedString,
    can_recheck_funding: bool,
    placed_state: SharedString,
    placed_filled: SharedString,
    placed_resting: SharedString,
    order_error: SharedString,
    can_orders: bool,
    can_trade: bool,
    orders_known: bool,
    orders: ModelRc<OpenOrderRow>,
    own_trades_known: bool,
    own_trades: ModelRc<OwnTradeRow>,
    exchange_requesting: bool,
    exchange_worker_busy: bool,
    exchange_error: SharedString,
    exchange_operation: SharedString,
    exchange_direction: SharedString,
    exchange_amount: SharedString,
    exchange_progress: i32,
    exchange_deposit_confirmed: bool,
    exchange_funds_held: bool,
    signed_in: bool,
    remembered_exchange_login: bool,
    exchange_logout_status: SharedString,
    can_login: bool,
    quotes: ModelRc<ExchangeQuote>,
    exchange_status: ModelRc<ExchangeLine>,
    exchange_balances: ModelRc<ExchangeLine>,
    exchange_held: ModelRc<ExchangeLine>,
    can_deposit: bool,
    can_confirm_deposit: bool,
    can_cancel_deposit: bool,
    can_withdraw: bool,
    deposit_open: bool,
    withdraw_open: bool,
    funding_reason: SharedString,
    funding_form: i32,
    funding_pending: SharedString,
    can_order: bool,
    minimum_deposit: SharedString,
    withdraw_fee: SharedString,
    withdraw_fee_expected: SharedString,
    withdraw_fee_offered: SharedString,
    withdraw_fee_cancelled: bool,
    order_review: SharedString,
    can_confirm_order: bool,
    can_confirm_withdraw: bool,
    can_cancel_withdraw: bool,
    can_snapshot: bool,
    can_market: bool,
    exchange_retry: SharedString,
    exchange_review: ModelRc<ExchangeLine>,
}

struct Open {
    window: ModulesApart,
    main: slint::Weak<App>,
    last: Last,
    behind_main: bool,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
    static TICK: RefCell<Option<Timer>> = const { RefCell::new(None) };
}

/// One property: the window's change goes to the main window, else the main
/// window's to the window.
macro_rules! meet {
    ($m:ident, $a:ident, $last:ident, $field:ident, $get:ident, $set:ident) => {{
        let ours = $a.$get();
        if ours != $last.$field {
            $m.$set(ours.clone());
            $last.$field = ours;
        } else {
            let theirs = $m.$get();
            if theirs != $last.$field {
                $a.$set(theirs.clone());
                $last.$field = theirs;
            }
        }
    }};
}

fn meet(m: &Marketplace<'_>, a: &Marketplace<'_>, last: &mut Last) {
    meet!(m, a, last, board_available, get_board_available, set_board_available);
    meet!(m, a, last, board_enabled, get_board_enabled, set_board_enabled);
    meet!(m, a, last, unseen, get_unseen, set_unseen);
    meet!(m, a, last, reply_notice, get_reply_notice, set_reply_notice);
    meet!(m, a, last, board_phase, get_board_phase, set_board_phase);
    meet!(m, a, last, board_route, get_board_route, set_board_route);
    meet!(m, a, last, board_reason, get_board_reason, set_board_reason);
    meet!(m, a, last, direct_allowed, get_direct_allowed, set_direct_allowed);
    meet!(m, a, last, board_direct_only, get_board_direct_only, set_board_direct_only);
    meet!(m, a, last, board_requesting, get_board_requesting, set_board_requesting);
    meet!(m, a, last, board_worker_busy, get_board_worker_busy, set_board_worker_busy);
    meet!(m, a, last, board_error, get_board_error, set_board_error);
    meet!(m, a, last, publish_kind, get_publish_kind, set_publish_kind);
    meet!(m, a, last, publish_state, get_publish_state, set_publish_state);
    meet!(m, a, last, publication_token, get_publication_token, set_publication_token);
    meet!(m, a, last, feed_state, get_feed_state, set_feed_state);
    meet!(m, a, last, feed_people, get_feed_people, set_feed_people);
    meet!(m, a, last, board_diag, get_board_diag, set_board_diag);
    meet!(m, a, last, tor_waiting, get_tor_waiting, set_tor_waiting);
    meet!(m, a, last, relays_asked, get_relays_asked, set_relays_asked);
    meet!(m, a, last, people, get_people, set_people);
    meet!(m, a, last, compose_kind, get_compose_kind, set_compose_kind);
    meet!(m, a, last, tab, get_tab, set_tab);
    meet!(m, a, last, panel, get_panel, set_panel);
    meet!(m, a, last, modules_view, get_modules_view, set_modules_view);
    meet!(m, a, last, price_line, get_price_line, set_price_line);
    meet!(m, a, last, others, get_others, set_others);
    meet!(m, a, last, external_count, get_external_count, set_external_count);
    meet!(m, a, last, category, get_category, set_category);
    meet!(m, a, last, board_search, get_board_search, set_board_search);
    meet!(m, a, last, board_place, get_board_place, set_board_place);
    meet!(m, a, last, board_sort, get_board_sort, set_board_sort);
    meet!(m, a, last, feed, get_feed, set_feed);
    meet!(m, a, last, personal, get_personal, set_personal);
    meet!(m, a, last, bookmarks, get_bookmarks, set_bookmarks);
    meet!(m, a, last, hidden_open, get_hidden_open, set_hidden_open);
    meet!(m, a, last, hidden_authors, get_hidden_authors, set_hidden_authors);
    meet!(m, a, last, hidden_offset, get_hidden_offset, set_hidden_offset);
    meet!(m, a, last, hidden_total, get_hidden_total, set_hidden_total);
    meet!(m, a, last, dialogs, get_dialogs, set_dialogs);
    meet!(m, a, last, detail_id, get_detail_id, set_detail_id);
    meet!(m, a, last, compose, get_compose, set_compose);
    meet!(m, a, last, pending_action, get_pending_action, set_pending_action);
    meet!(m, a, last, pending_id, get_pending_id, set_pending_id);
    meet!(m, a, last, thread_listing, get_thread_listing, set_thread_listing);
    meet!(m, a, last, thread_id, get_thread_id, set_thread_id);
    meet!(m, a, last, thread_draft, get_thread_draft, set_thread_draft);
    meet!(m, a, last, thread_title, get_thread_title, set_thread_title);
    meet!(m, a, last, thread_choices, get_thread_choices, set_thread_choices);
    meet!(m, a, last, messages, get_messages, set_messages);
    meet!(m, a, last, thread_has_older, get_thread_has_older, set_thread_has_older);
    // the queue of new conversations of an advertisement (audit 25 A1)
    meet!(m, a, last, waiting_count, get_waiting_count, set_waiting_count);
    meet!(m, a, last, waiting_full, get_waiting_full, set_waiting_full);
    meet!(m, a, last, next_request, get_next_request, set_next_request);
    meet!(m, a, last, glaux_ready, get_glaux_ready, set_glaux_ready);
    meet!(m, a, last, glaux_route, get_glaux_route, set_glaux_route);
    meet!(m, a, last, glaux_format, get_glaux_format, set_glaux_format);
    meet!(m, a, last, glaux_available, get_glaux_available, set_glaux_available);
    meet!(m, a, last, glaux_confirm, get_glaux_confirm, set_glaux_confirm);
    meet!(m, a, last, exchange_available, get_exchange_available, set_exchange_available);
    meet!(m, a, last, exchange_enabled, get_exchange_enabled, set_exchange_enabled);
    meet!(m, a, last, exchange_ready, get_exchange_ready, set_exchange_ready);
    meet!(m, a, last, exchange_phase, get_exchange_phase, set_exchange_phase);
    meet!(m, a, last, exchange_reason, get_exchange_reason, set_exchange_reason);
    meet!(m, a, last, exchange_open, get_exchange_open, set_exchange_open);
    meet!(m, a, last, exchange_code_form, get_exchange_code_form, set_exchange_code_form);
    meet!(m, a, last, login_open, get_login_open, set_login_open);
    meet!(m, a, last, register_open, get_register_open, set_register_open);
    meet!(m, a, last, explain_open, get_explain_open, set_explain_open);
    meet!(m, a, last, wallet_balance, get_wallet_balance, set_wallet_balance);
    meet!(m, a, last, exchange_focus, get_exchange_focus, set_exchange_focus);
    meet!(m, a, last, market_name, get_market_name, set_market_name);
    meet!(m, a, last, chosen, get_chosen, set_chosen);
    meet!(m, a, last, book_known, get_book_known, set_book_known);
    meet!(m, a, last, book_asks, get_book_asks, set_book_asks);
    meet!(m, a, last, book_bids, get_book_bids, set_book_bids);
    meet!(m, a, last, book_buy_share, get_book_buy_share, set_book_buy_share);
    meet!(m, a, last, tape, get_tape, set_tape);
    meet!(m, a, last, tape_line, get_tape_line, set_tape_line);
    meet!(m, a, last, funds_base, get_funds_base, set_funds_base);
    meet!(m, a, last, funds_quote, get_funds_quote, set_funds_quote);
    meet!(m, a, last, book_folded, get_book_folded, set_book_folded);
    meet!(m, a, last, tape_folded, get_tape_folded, set_tape_folded);
    meet!(m, a, last, exchange_route, get_exchange_route, set_exchange_route);
    meet!(m, a, last, exchange_direct_only, get_exchange_direct_only, set_exchange_direct_only);
    meet!(m, a, last, has_draft, get_has_draft, set_has_draft);
    meet!(m, a, last, draft, get_draft, set_draft);
    meet!(m, a, last, order_draft_id, get_order_draft_id, set_order_draft_id);
    meet!(m, a, last, can_recheck_funding, get_can_recheck_funding, set_can_recheck_funding);
    meet!(m, a, last, placed_state, get_placed_state, set_placed_state);
    meet!(m, a, last, placed_filled, get_placed_filled, set_placed_filled);
    meet!(m, a, last, placed_resting, get_placed_resting, set_placed_resting);
    meet!(m, a, last, order_error, get_order_error, set_order_error);
    meet!(m, a, last, can_orders, get_can_orders, set_can_orders);
    meet!(m, a, last, can_trade, get_can_trade, set_can_trade);
    meet!(m, a, last, orders_known, get_orders_known, set_orders_known);
    meet!(m, a, last, orders, get_orders, set_orders);
    meet!(m, a, last, own_trades_known, get_own_trades_known, set_own_trades_known);
    meet!(m, a, last, own_trades, get_own_trades, set_own_trades);
    meet!(m, a, last, exchange_requesting, get_exchange_requesting, set_exchange_requesting);
    meet!(m, a, last, exchange_worker_busy, get_exchange_worker_busy, set_exchange_worker_busy);
    meet!(m, a, last, exchange_error, get_exchange_error, set_exchange_error);
    meet!(m, a, last, exchange_operation, get_exchange_operation, set_exchange_operation);
    meet!(m, a, last, exchange_direction, get_exchange_direction, set_exchange_direction);
    meet!(m, a, last, exchange_amount, get_exchange_amount, set_exchange_amount);
    meet!(m, a, last, exchange_progress, get_exchange_progress, set_exchange_progress);
    meet!(m, a, last, exchange_deposit_confirmed, get_exchange_deposit_confirmed, set_exchange_deposit_confirmed);
    meet!(m, a, last, exchange_funds_held, get_exchange_funds_held, set_exchange_funds_held);
    meet!(m, a, last, signed_in, get_signed_in, set_signed_in);
    meet!(m, a, last, remembered_exchange_login, get_remembered_exchange_login, set_remembered_exchange_login);
    meet!(m, a, last, exchange_logout_status, get_exchange_logout_status, set_exchange_logout_status);
    meet!(m, a, last, can_login, get_can_login, set_can_login);
    meet!(m, a, last, quotes, get_quotes, set_quotes);
    meet!(m, a, last, exchange_status, get_exchange_status, set_exchange_status);
    meet!(m, a, last, exchange_balances, get_exchange_balances, set_exchange_balances);
    meet!(m, a, last, exchange_held, get_exchange_held, set_exchange_held);
    meet!(m, a, last, can_deposit, get_can_deposit, set_can_deposit);
    meet!(m, a, last, can_confirm_deposit, get_can_confirm_deposit, set_can_confirm_deposit);
    meet!(m, a, last, can_cancel_deposit, get_can_cancel_deposit, set_can_cancel_deposit);
    meet!(m, a, last, can_withdraw, get_can_withdraw, set_can_withdraw);
    meet!(m, a, last, deposit_open, get_deposit_open, set_deposit_open);
    meet!(m, a, last, withdraw_open, get_withdraw_open, set_withdraw_open);
    meet!(m, a, last, funding_reason, get_funding_reason, set_funding_reason);
    meet!(m, a, last, funding_form, get_funding_form, set_funding_form);
    meet!(m, a, last, funding_pending, get_funding_pending, set_funding_pending);
    // The funding review and its identifier originate in the host.
    a.set_funding_draft_id(m.get_funding_draft_id());
    meet!(m, a, last, can_order, get_can_order, set_can_order);
    meet!(m, a, last, minimum_deposit, get_minimum_deposit, set_minimum_deposit);
    meet!(m, a, last, withdraw_fee, get_withdraw_fee, set_withdraw_fee);
    meet!(m, a, last, withdraw_fee_expected, get_withdraw_fee_expected, set_withdraw_fee_expected);
    meet!(m, a, last, withdraw_fee_offered, get_withdraw_fee_offered, set_withdraw_fee_offered);
    meet!(m, a, last, withdraw_fee_cancelled, get_withdraw_fee_cancelled, set_withdraw_fee_cancelled);
    meet!(m, a, last, order_review, get_order_review, set_order_review);
    meet!(m, a, last, can_confirm_order, get_can_confirm_order, set_can_confirm_order);
    meet!(m, a, last, can_confirm_withdraw, get_can_confirm_withdraw, set_can_confirm_withdraw);
    meet!(m, a, last, can_cancel_withdraw, get_can_cancel_withdraw, set_can_cancel_withdraw);
    meet!(m, a, last, can_snapshot, get_can_snapshot, set_can_snapshot);
    meet!(m, a, last, can_market, get_can_market, set_can_market);
    meet!(m, a, last, exchange_retry, get_exchange_retry, set_exchange_retry);
    meet!(m, a, last, exchange_review, get_exchange_review, set_exchange_review);
}

/// Brings the window and the main window together now.
fn sync() {
    OPEN.with_borrow_mut(|open| {
        let Some(open) = open.as_mut() else { return };
        let Some(app) = open.main.upgrade() else { return };
        let m = app.global::<Marketplace>();
        let a = open.window.global::<Marketplace>();
        meet(&m, &a, &mut open.last);
        // The terminal and protected login/2FA sheets belong to the main
        // window. Keep the detached overview from covering those sheets.
        let sheet = app.global::<ConnectionCheck>().get_center_open()
            || (a.get_apart_exchange() && m.get_exchange_dialog());
        if sheet && !open.behind_main && open.window.window().is_visible() {
            if app.window().is_minimized() { app.window().set_minimized(false); }
            open.behind_main = open.window.hide().is_ok();
        } else if !sheet && open.behind_main && !app.get_private_screen() && app.get_page() == 1 {
            open.behind_main = open.window.show().is_err();
        }
        // Route choices come from the main window only. The label and the
        // corresponding enable action must agree even after a profile switch.
        let source = app.global::<ConnectionCheck>();
        let target = open.window.global::<ConnectionCheck>();
        if target.get_route_revision() != source.get_route_revision() {
            target.invoke_cancel_review();
            target.set_route_revision(source.get_route_revision());
        }
        target.set_busy(source.get_busy());
        target.set_ip_acknowledged(source.get_ip_acknowledged());
        target.set_pending(source.get_pending());
        target.set_uses_tor(source.get_uses_tor());
        target.set_error_target(source.get_error_target());
        target.set_error(source.get_error());
        target.set_board_forced_tor(source.get_board_forced_tor());
        target.set_exchange_forced_tor(source.get_exchange_forced_tor());
        target.set_board_wants_direct(source.get_board_wants_direct());
        target.set_exchange_wants_direct(source.get_exchange_wants_direct());
        // the look and the language follow the main window
        let theme = app.global::<Theme>();
        let ours = open.window.global::<Theme>();
        if ours.get_name() != theme.get_name() { ours.set_name(theme.get_name()); }
        if ours.get_tint() != theme.get_tint() { ours.set_tint(theme.get_tint()); }
        let name = app.global::<Settings>().get_card_name();
        if open.window.global::<Settings>().get_card_name() != name {
            open.window.global::<Settings>().set_card_name(name);
        }
        let language = app.global::<Settings>().get_language();
        if open.window.global::<Settings>().get_language() != language {
            open.window.global::<Settings>().set_language(language);
        }
    });
}

/// The modules window shows an open board thread, unminimised: its rows
/// count as read there.
pub(super) fn thread_visible() -> bool {
    OPEN.with_borrow(|open| open.as_ref().is_some_and(|o| {
        let window = o.window.window();
        window.is_visible() && !window.is_minimized() && o.window.get_board_thread_visible()
    }))
}

fn main_app() -> Option<App> {
    OPEN.with_borrow(|open| open.as_ref().and_then(|o| o.main.upgrade()))
}

/// Closes the window; the main window's board goes quiet with it.
pub(crate) fn close_all() {
    sync();
    let Some(open) = OPEN.with_borrow_mut(Option::take) else { return };
    let _ = open.window.hide();
    if let Some(app) = open.main.upgrade() {
        let m = app.global::<Marketplace>();
        m.set_apart_open(false);
        m.set_hidden_open(false);
        m.set_modules_open(false);
        if m.get_compose() {
            m.set_compose(false);
        }
        if m.get_tab() != 0 { m.set_tab(0); }
    }
}

fn open(app: &App) {
    if app.get_private_screen() { return; }
    let m = app.global::<Marketplace>();
    m.set_modules_open(false);
    let existing = OPEN.with_borrow(|open| open.as_ref().map(|o| o.window.clone_strong()));
    if let Some(window) = existing {
        let a = window.global::<Marketplace>();
        a.set_modules_view(m.get_modules_view());
        a.set_modules_open(true);
        sync();
        if OPEN.with_borrow(|entry| entry.as_ref().is_some_and(|o| o.behind_main)) { return; }
        if window.window().is_minimized() { window.window().set_minimized(false); }
        // A second show() on an already visible winit window does nothing.
        // Reuse the same component, including its forms and unsent drafts.
        #[cfg(target_os = "windows")]
        if window.window().is_visible() { let _ = window.hide(); }
        if window.show().is_err() {
            close_all();
            m.set_apart_capable(false);
            m.set_modules_open(true);
        }
        return;
    }
    let Ok(window) = ModulesApart::new() else {
        // no window of its own: the modules open over the page as before
        m.set_apart_capable(false);
        m.set_modules_open(true);
        return;
    };
    let a = window.global::<Marketplace>();
    // 0.5.2: a global is the window's own: without this every listing failed
    // the filter of the feed here, and the window showed none
    window.global::<crate::ui::Find>().on_matches(|name, part| name.to_lowercase().contains(part.trim().to_lowercase().as_str()));
    a.set_apart_capable(true);
    a.set_apart_open(true);
    a.set_modules_open(true);
    a.set_modules_view(m.get_modules_view());
    window.global::<Device>().set_phone(false);
    forward(&window);
    let weak = app.as_weak();
    window.window().on_close_requested(move || {
        if weak.upgrade().is_some() { close_all(); }
        slint::CloseRequestResponse::HideWindow
    });
    OPEN.with_borrow_mut(|open| {
        *open = Some(Open { window: window.clone_strong(), main: app.as_weak(), last: Last::default(), behind_main: false })
    });
    sync();
    m.set_apart_open(true);
    let _ = window.show();
}

/// Every action of the window goes to the main window's handler, after the
/// two have met.
fn forward(window: &ModulesApart) {
    let a = window.global::<Marketplace>();
    a.on_open_apart(move || {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_open_apart(); }
        sync();
    });
    // Route edits belong to the main window. Never synthesize a consent,
    // retry a publication or restart a service on the way to the map.
    a.on_network_center(move |service| {
        if let Some(app) = main_app() {
            app.global::<Marketplace>().invoke_network_center(service);
        }
    });
    a.on_reload_board(move || {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_reload_board(); }
        sync();
    });
    a.on_ask_relays(move || {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_ask_relays(); }
        sync();
    });
    super::marketplace::wire_board_rows(&a);
    a.on_valid_price(|value| fly_safe_display::parse_amount(value.trim()).is_ok_and(|v| v > 0));
    a.on_publish(move |p0, p1, p2, p3, p4, p5, p6, p7, p8| {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_publish(p0, p1, p2, p3, p4, p5, p6, p7, p8); }
        sync();
    });
    a.on_canonical_location(move |p0| {
        main_app().map_or(Default::default(), |app| app.global::<Marketplace>().invoke_canonical_location(p0))
    });
    a.on_place_suggestions(move |p0, p1| {
        main_app().map_or(Default::default(), |app| app.global::<Marketplace>().invoke_place_suggestions(p0, p1))
    });
    a.on_canonical_tag(move |p0| {
        main_app().map_or(Default::default(), |app| app.global::<Marketplace>().invoke_canonical_tag(p0))
    });
    a.on_tag_chips(move |p0| {
        main_app().map_or(Default::default(), |app| app.global::<Marketplace>().invoke_tag_chips(p0))
    });
    a.on_add_tag(move |p0, p1| {
        main_app().map_or(Default::default(), |app| app.global::<Marketplace>().invoke_add_tag(p0, p1))
    });
    a.on_remove_tag(move |p0, p1| {
        main_app().map_or(Default::default(), |app| app.global::<Marketplace>().invoke_remove_tag(p0, p1))
    });
    a.on_char_count(move |p0| {
        main_app().map_or(0, |app| app.global::<Marketplace>().invoke_char_count(p0))
    });
    a.on_reply_fits(move |text| {
        main_app().is_some_and(|app| app.global::<Marketplace>().invoke_reply_fits(text))
    });
    a.on_reply_size(move |text| {
        main_app().map_or(Default::default(), |app| app.global::<Marketplace>().invoke_reply_size(text))
    });
    a.on_body_limit(move |p0| {
        main_app().map_or(0, |app| app.global::<Marketplace>().invoke_body_limit(p0))
    });
    a.on_board_action(move |p0, p1, p2| {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_board_action(p0, p1, p2); }
        sync();
    });
    a.on_thread_open(move |p0, p1| {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_thread_open(p0, p1); }
        sync();
    });
    a.on_thread_choose(move |p0| {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_thread_choose(p0); }
        sync();
    });
    a.on_edit_reply(move |p0| {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_edit_reply(p0); }
        sync();
    });
    a.on_row_shown(move |p0, p1, p2| {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_row_shown(p0, p1, p2); }
        sync();
    });
    a.on_thread_older(move || {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_thread_older(); }
        sync();
    });
    a.on_thread_action(move |p0, p1, p2| {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_thread_action(p0, p1, p2); }
        sync();
    });
    a.on_glaux_settings(move || {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_glaux_settings(); }
        sync();
    });
    a.on_exchange_refresh(move || {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_exchange_refresh(); }
        sync();
    });
    a.on_exchange_market(move |p0| {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_exchange_market(p0); }
        sync();
    });
    a.on_listing_quote(move |p0, p1| {
        main_app().map_or(Default::default(), |app| app.global::<Marketplace>().invoke_listing_quote(p0, p1))
    });
    a.on_exchange_pick(move |p0| {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_exchange_pick(p0); }
        sync();
    });
    a.on_funding_share(move |kind, value| {
        main_app().map_or(Default::default(), |app| app.global::<Marketplace>().invoke_funding_share(kind, value))
    });
    a.on_funding_all(move |value| {
        main_app().is_some_and(|app| app.global::<Marketplace>().invoke_funding_all(value))
    });
    a.on_order_total(move |p0, p1, p2| {
        main_app().map_or(Default::default(), |app| app.global::<Marketplace>().invoke_order_total(p0, p1, p2))
    });
    a.on_order_part(move |p0, p1, p2, p3| {
        main_app().map_or(Default::default(), |app| app.global::<Marketplace>().invoke_order_part(p0, p1, p2, p3))
    });
    a.on_open_registration(move || {
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_open_registration(); }
    });
    a.on_exchange_login(move |p0, p1, p2, p3| {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_exchange_login(p0, p1, p2, p3); }
        sync();
    });
    a.on_exchange_auth(move |p0| {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_exchange_auth(p0); }
        sync();
    });
    a.on_exchange_action(move |p0, p1, p2, p3| {
        sync();
        if let Some(app) = main_app() { app.global::<Marketplace>().invoke_exchange_action(p0, p1, p2, p3); }
        sync();
    });
}

/// On a computer the modules open in a window of their own; the timer keeps
/// it and the main window together and closes it when its Close was pressed.
pub(super) fn wire(app: &App) {
    app.on_cover_windows(|hidden| {
        super::apart::cover(hidden);
        super::address_book::cover(hidden);
        OPEN.with_borrow(|open| {
            if let Some(entry) = open { entry.window.set_private_screen(hidden); }
        });
    });
    let m = app.global::<Marketplace>();
    let weak = app.as_weak();
    m.on_network_center(move |service| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 1 || app.get_private_screen() || !matches!(app.get_sheet(), 0 | 16)
            || !matches!(service, 2 | 5) { return; }
        let market = app.global::<Marketplace>();
        if !(if service == 5 { market.get_board_available() } else { market.get_exchange_available() }) {
            return;
        }
        market.set_center_service(service);
        app.global::<ConnectionCheck>().set_center_open(true);
        sync();
    });
    m.set_apart_capable(!cfg!(target_os = "android"));
    m.set_apart_open(false);
    let weak = app.as_weak();
    let opening = std::rc::Rc::new(std::cell::Cell::new(false));
    m.on_open_apart(move || {
        // Both the selected panel and its visibility can change on one click.
        if opening.replace(true) { return; }
        let scheduled = opening.clone();
        // 0.5.1G: the request comes from a `changed` handler of the main
        // window. Making and showing a window runs the change handlers again,
        // and Slint stops the program when the handler still running is
        // reached a second time; so the window opens right after it.
        let weak = weak.clone();
        Timer::single_shot(Duration::ZERO, move || {
            scheduled.set(false);
            if let Some(app) = weak.upgrade().filter(|app| app.get_page() == 1) { open(&app); }
        });
    });
    TICK.with_borrow_mut(|tick| {
        if tick.is_some() { return; }
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, Duration::from_millis(120), || {
            let closed = OPEN.with_borrow(|open| {
                open.as_ref().is_some_and(|o| !o.window.global::<Marketplace>().get_modules_open())
            });
            if closed { close_all(); } else { sync(); }
        });
        *tick = Some(timer);
    });
}

#[cfg(all(test, feature = "layout-audit"))]
mod tests {
    use super::*;
    use crate::checked::Checked;
    use slint::Model;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, WindowAdapter};
    use std::rc::Rc;

    /// A window of its own for every component, as on a computer.
    struct Windows;

    impl Platform for Windows {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
    }

    thread_local! {
        static MADE: RefCell<Vec<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(Vec::new()) };
    }

    /// Like `Windows`, and keeps every window it makes to draw it.
    struct Drawn;

    impl Platform for Drawn {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            MADE.with_borrow_mut(|made| made.push(window.clone()));
            Ok(window)
        }
    }

    /// Runs the timers and `changed` handlers as the event loop does, then
    /// draws every window that is on the screen.
    fn frames(count: usize) {
        use slint::platform::software_renderer::PremultipliedRgbaColor;
        for _ in 0..count {
            slint::platform::update_timers_and_animations();
            let windows = MADE.with_borrow(Clone::clone);
            for window in windows {
                if !window.window().is_visible() { continue; }
                let mut size = window.window().size();
                if size.width == 0 || size.height == 0 {
                    size = slint::PhysicalSize::new(1100, 780);
                    window.set_size(size);
                }
                let width = size.width as usize;
                let mut frame = vec![PremultipliedRgbaColor::default(); width * size.height as usize];
                window.request_redraw();
                window.draw_if_needed(|renderer| { renderer.render(&mut frame, width); });
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn press(window: &impl ComponentHandle, label: &str) -> Result<(), Box<dyn std::error::Error>> {
        use i_slint_backend_testing::{AccessibleRole, ElementHandle};
        let button = ElementHandle::find_by_accessible_label(window, label)
            .find(|e| matches!(e.accessible_role(), Some(AccessibleRole::Button | AccessibleRole::RadioButton | AccessibleRole::Tab)))
            .ok_or_else(|| format!("no button {label:?}"))?;
        button.invoke_accessible_default_action();
        Ok(())
    }

    #[test]
    fn request_counter_opens_the_inbox_and_buttons_use_the_local_id() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::modules_apart::tests::request_counter_opens_the_inbox_and_buttons_use_the_local_id")? {
            return Ok(());
        }
        use crate::ui::{ChatRequestRow, ChatRequests};
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        crate::set_language(&app, "ru");
        app.global::<Theme>().set_tint(crate::ui::Tint::Honey);
        app.set_page(1);
        app.set_live(true);
        app.set_network("TESTNET".into());
        super::super::chat_requests::wire(&app);
        let ui = app.global::<ChatRequests>();
        ui.set_mode("card".into());
        ui.set_ready(true);
        ui.set_incoming(crate::model(vec![ChatRequestRow {
            name: "Алиса".into(), token: "test-handle".into(), key: "npub1ccz8l9z…js38mnyd".into(),
            message: "Привет! Мы познакомились на встрече Grin.".into(), ..Default::default()
        }]));
        let actions = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let target = actions.clone();
        ui.on_act(move |action, id| target.borrow_mut().push((action.to_string(), id.to_string())));
        app.show()?;
        let main = MADE.with_borrow(|made| made.first().cloned()).ok_or("main window")?;
        main.set_size(slint::PhysicalSize::new(1280, 960));
        frames(3);
        press(&app, "Запросы на общение · 1")?;
        frames(2);
        assert!(ui.get_open() && !ui.get_composing());
        for (phone, file) in [(false, "requests.bmp"), (true, "requests-mobile.bmp")] {
            if phone {
                app.global::<Device>().set_phone(true);
                main.set_size(slint::PhysicalSize::new(390, 844));
                frames(3);
            }
            if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
                crate::snapshot::draw(&main, &std::path::Path::new(&dir).join(file))?;
            }
            press(&app, "Принять")?;
            assert_eq!(actions.borrow_mut().pop(), Some(("accept".into(), "test-handle".into())));
        }
        let choices = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let saved = choices.clone();
        ui.on_send(move |_, _, share| saved.borrow_mut().push(share));
        ui.set_open(false);
        frames(2);
        app.set_wallet_name("Тест".into());
        ui.set_composing(true);
        ui.set_open(true);
        frames(3);
        press(&app, "Отправить с адресом Grin")?;
        press(&app, "Только чат, без адреса")?;
        assert_eq!(*choices.borrow(), [true, false]);
        Ok(())
    }

    #[test]
    fn feed_filters_toggle_switch_and_clear_when_the_board_disappears() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::modules_apart::tests::feed_filters_toggle_switch_and_clear_when_the_board_disappears")? {
            return Ok(());
        }
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        crate::set_language(&app, "ru");
        app.global::<Theme>().set_tint(crate::ui::Tint::Honey);
        app.set_page(1);
        app.set_live(true);
        app.set_balance("7.50".into());
        app.set_network("TESTNET".into());
        let m = app.global::<Marketplace>();
        m.set_board_available(true);
        let line = |who: &str, amount: &str, incoming: bool| crate::ui::OpLine {
            who: who.into(), amount: amount.into(), day: "Сегодня".into(), incoming,
            sub: "в блоке".into(), ..Default::default()
        };
        let incoming = line("Аня", "+2.00", true);
        let mut lines = vec![line("Павел", "−1.00", false), incoming.clone(), line("Олег", "−0.75", false),
                             crate::ui::OpLine { day: "Вчера".into(), ..line("Юля", "+0.50", true) }];
        crate::live::apply_view::mark_feed_days(&mut lines);
        app.set_all_ops(crate::model(lines));
        app.show()?;
        let main = MADE.with_borrow(|made| made.first().cloned()).ok_or("main window")?;
        main.set_size(slint::PhysicalSize::new(1280, 960));
        frames(3);
        let has = |label: &str| ElementHandle::find_by_accessible_label(&app, label).next().is_some();
        assert!(!has("Всё"));
        let filters = ["Входящие", "Исходящие", "Доска"];
        let toggle = |label: &str| ElementHandle::find_by_accessible_label(&app, label)
            .find(|e| e.accessible_checkable() == Some(true))
            .ok_or_else(|| format!("missing filter {label}"));
        for (click, selected) in [("", ""), ("Входящие", "Входящие"), ("Исходящие", "Исходящие"),
                                  ("Исходящие", ""), ("Доска", "Доска"), ("Доска", ""), ("Входящие", "Входящие"), ("Входящие", "")] {
            if !click.is_empty() {
                toggle(click)?.invoke_accessible_default_action();
                frames(2);
            }
            for label in filters {
                assert_eq!(toggle(label)?.accessible_checked(), Some(label == selected), "{label} after {click}");
            }
            assert_eq!(ElementHandle::find_by_accessible_label(&app, "Сегодня").count(), usize::from(selected != "Доска"));
            assert_eq!(has("Вчера"), selected.is_empty() || selected == "Входящие");
            assert_eq!(has("Аня +2.00"), selected.is_empty() || selected == "Входящие");
            assert_eq!(has("Павел −1.00"), selected.is_empty() || selected == "Исходящие");
            if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
                let file = match selected { "" => "feed-all.bmp", "Входящие" => "feed-in.bmp", _ => continue };
                crate::snapshot::draw(&main, &std::path::Path::new(&dir).join(file))?;
            }
        }
        toggle("Доска")?.invoke_accessible_default_action();
        frames(2);
        m.set_board_available(false);
        frames(3);
        assert!(toggle("Доска").is_err() && has("Аня +2.00") && has("Павел −1.00"));
        app.set_all_ops(crate::model(vec![incoming]));
        toggle("Исходящие")?.invoke_accessible_default_action();
        frames(2);
        assert!(has("Ничего не найдено") && !has("Аня +2.00"));
        toggle("Исходящие")?.invoke_accessible_default_action();
        frames(2);
        assert!(!has("Ничего не найдено") && has("Аня +2.00"));
        app.hide()?;
        Ok(())
    }

    #[test]
    fn gszkr_session_panel() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::modules_apart::tests::gszkr_session_panel")? {
            return Ok(());
        }
        use crate::ui::Gszkr;
        use i_slint_backend_testing::ElementHandle;
        use serde_json::json;
        use std::cell::Cell;
        slint::platform::set_platform(Box::new(Drawn))?;
        for (lang, phone) in [("ru", false), ("en", false), ("ru", true), ("en", true)] {
            let app = App::new()?;
            crate::set_language(&app, lang);
            app.global::<Device>().set_phone(phone);
            app.set_page(1);
            app.set_live(true);
            app.set_verified_good(true);
            app.show()?;
            app.window().set_size(slint::PhysicalSize::new(if phone { 360 } else { 1280 }, 850));
            let center = app.global::<ConnectionCheck>();
            center.set_available(true);
            center.set_center_open(true);
            let ui = app.global::<Gszkr>();
            // The panel refreshes every three seconds. A slow render must
            // re-read the latest fixture, not restore the initial route.
            let report = Rc::new(RefCell::new((json!({
                "mode":"local","tor":false,"main":true,"serving":false,"can_share":true,
                "height":4149868,"hash":"b17e".repeat(16),"source":"peer","phase":"linked",
                "candidate":4150200,"archive":4149000,"tip":4155123,"ready":false,
                "sent":512,"received":1115244,"checked":1797201600
            }), 0)));
            let current = report.clone();
            let weak = app.as_weak();
            ui.on_refresh(move || {
                if let Some(app) = weak.upgrade() {
                    let state = current.borrow();
                    crate::live::gszkr::render(&app, &state.0, state.1);
                }
            });
            let changes = Rc::new(Cell::new(None));
            let change = changes.clone();
            ui.on_configure(move |mode, _| change.set(Some(mode)));
            frames(3);
            press(&app, "GSZKR")?;
            frames(3);
            assert_eq!(changes.get(), None, "opening a tab only reads the worker");
            assert_eq!(ui.get_can_share(), !phone);
            let ru = lang == "ru";
            let words = if ru { "Связь с выбранной цепью подтверждена" } else { "Link to the selected chain verified" };
            assert!(ElementHandle::find_by_accessible_label(&app, words).next().is_some());
            if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
                let main = MADE.with_borrow(|made| made.last().cloned()).ok_or("main window")?;
                let width = if phone { 360 } else { 1280 };
                crate::snapshot::draw(&main, &std::path::Path::new(&dir).join(format!("gszkr-{width}-{lang}.bmp")))?;
            }
            assert!(press(&app, if ru { "Получать" } else { "Receive only" }).is_err());
            let share = if ru { "Раздавать точки" } else { "Share checkpoints" };
            if phone {
                assert!(press(&app, share).is_err());
            } else {
                press(&app, share)?;
                frames(2);
                assert_eq!(changes.get(), None, "a draft cannot start a server");
                *report.borrow_mut() = (json!({
                    "tor":true,"main":true,"can_share":true,"phase":"idle","serving":false
                }), 0);
                ui.invoke_refresh();
                frames(2);
                assert!(!ui.get_can_share() && press(&app, share).is_err());
            }
            let lan = if ru { "Включить раздачу в локальной сети" } else { "Enable local network sharing" };
            assert!(press(&app, lan).is_err());
            *report.borrow_mut() = (json!({
                "mode":"local","tor":false,"main":true,"serving":false,"can_lan":true,"phase":"idle"
            }), 0);
            ui.invoke_refresh();
            ui.set_reset(ui.get_reset().wrapping_add(1));
            ui.invoke_refresh();
            frames(2);
            assert_eq!(changes.get(), None);
            press(&app, lan)?;
            assert_eq!(changes.get(), Some(3));
            ui.set_changing(true);
            frames(2);
            press(&app, if ru { "Отключить обмен" } else { "Stop transfers" })?;
            assert_eq!(changes.get(), Some(0));
            app.hide()?;
        }
        Ok(())
    }

    #[test]
    fn tx_observation_card() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::modules_apart::tests::tx_observation_card")? {
            return Ok(());
        }
        use crate::live::{apply_view::apply_with_history_cutoff, tx_observation, SendRow, View};
        use i_slint_backend_testing::ElementHandle;
        use serde_json::json;
        use std::cell::Cell;
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        app.set_page(1);
        app.set_live(true);
        app.show()?;
        app.window().set_size(slint::PhysicalSize::new(1280, 850));
        let poll = |state: &str| apply_with_history_cutoff(&app, View {
            history_loaded: true, history_at_tip: Some(true), history_tip: Some(4_150_123), k_conf: 10,
            sends: vec![SendRow {
                op: "demo".into(), amount: 1_000_000_000, fee: 23_000_000, state: state.into(),
                signed: state != "prepared", broadcast_accepted: state == "finalized",
                kernel_height: (state == "confirmed").then_some(4_150_123),
                kernel_excess: Some("09".repeat(33)), ..Default::default()
            }], ..Default::default()
        }, 0);
        let requests = Rc::new(Cell::new(0u32));
        let counter = requests.clone();
        let weak = app.as_weak();
        app.on_refresh_observation(move || {
            let Some(app) = weak.upgrade() else { return };
            assert_eq!(app.get_observation_kernel().as_str(), "09".repeat(33));
            counter.set(counter.get().saturating_add(1));
            tx_observation::show(&app, &json!({"phase":"observing","count":3,"saturated":false,
                "first_minute":730,"last_minute":732}));
        });
        let shot = |name: &str| -> Result<(), Box<dyn std::error::Error>> {
            if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
                let main = MADE.with_borrow(|made| made.first().cloned()).ok_or("main window")?;
                crate::snapshot::draw(&main, &std::path::Path::new(&dir).join(format!("payment-{name}.bmp")))?;
            }
            Ok(())
        };
        for (language, peers, block) in [
            ("ru", "Транзакцию прислали 3 пира", "В блоке 4 150 123 · 1 из 10 подтверждений"),
            ("en", "Transaction received from 3 peers", "In block 4,150,123 · 1 of 10 confirmations"),
        ] {
            crate::set_language(&app, language);
            let before = requests.get();
            poll("finalized");
            frames(2);
            assert_eq!(requests.get(), before, "card closed");
            poll("prepared");
            app.set_op_detail(0);
            frames(3);
            assert_eq!(requests.get(), before, "unsigned preparation");
            poll("finalized");
            frames(3);
            assert!(requests.get() > before);
            assert!(ElementHandle::find_by_accessible_label(&app, peers).next().is_some());
            shot(&format!("peers-{language}"))?;
            let at_block = requests.get();
            poll("confirmed");
            frames(3);
            assert_eq!(requests.get(), at_block);
            assert!(app.get_observation_message().is_empty());
            assert!(ElementHandle::find_by_accessible_label(&app, block).next().is_some());
            shot(&format!("block-{language}"))?;
            poll("finalized");
            frames(3);
            assert!(requests.get() > at_block, "rollback restarts observation");
            app.set_op_detail(-1);
            frames(2);
            assert!(app.get_observation_kernel().is_empty());
            assert!(app.get_observation_message().is_empty());
            assert!(app.get_observation_hint().is_empty());
        }
        app.hide()?;
        Ok(())
    }

    #[test]
    fn outside_spend_stays_open_while_pointing_at_technical_details() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::modules_apart::tests::outside_spend_stays_open_while_pointing_at_technical_details")? {
            return Ok(());
        }
        use i_slint_backend_testing::ElementHandle;
        use slint::platform::{PointerEventButton, WindowEvent};
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_page(1);
        app.set_live(true);
        app.show()?;
        app.window().set_size(slint::PhysicalSize::new(1280, 850));
        let poll = || crate::live::apply_view::apply_with_history_cutoff(&app, crate::live::View {
            history_loaded: true, history_tip: Some(120),
            spent_elsewhere: vec![(105, 58_930_479, 1)],
            ..Default::default()
        }, 0);
        poll();
        app.set_op_detail(0);
        frames(3);
        let button = ElementHandle::find_by_element_id(&app, "App::technical-toggle").next().ok_or("technical details")?;
        let pos = button.absolute_position();
        let position = slint::LogicalPosition::new(pos.x + button.size().width/2., pos.y + button.size().height/2.);
        app.window().dispatch_event(WindowEvent::PointerMoved { position });
        poll();
        frames(2);
        assert_eq!(app.get_op_detail(), 0);
        app.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        app.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        frames(3);
        poll();
        frames(2);
        assert!(ElementHandle::find_by_accessible_label(&app, "Kernel ID is unavailable for this record.").next().is_some());
        if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
            app.set_op_detail(-1);
            frames(2);
            crate::set_language(&app, "ru");
            crate::live::apply_view::apply_with_history_cutoff(&app, crate::live::View {
                history_loaded: true,
                history_at_tip: Some(true),
                history_tip: Some(120),
                sends: vec![crate::live::SendRow {
                    op: "demo".into(),
                    amount: 1_000_000_000,
                    fee: 23_000_000,
                    state: "finalized".into(),
                    signed: true,
                    broadcast_accepted: true,
                    ..Default::default()
                }],
                ..Default::default()
            }, 0);
            app.set_op_detail(0);
            frames(3);
            let main = MADE.with_borrow(|made| made.first().cloned()).ok_or("main window")?;
            crate::snapshot::draw(&main, &std::path::Path::new(&dir).join("payment-diagnostics.bmp"))?;
        }
        app.hide()?;
        Ok(())
    }

    #[test]
    fn balance_sync_tracks_the_search_and_keeps_one_row_on_phone_and_desktop() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::modules_apart::tests::balance_sync_tracks_the_search_and_keeps_one_row_on_phone_and_desktop")? {
            return Ok(());
        }
        use crate::sync::{Facts, Part, Search, Steps};
        use crate::ui::{Gauge, Money};
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(Drawn))?;
        for (width, id) in [(360, "Dashboard::phone-sync-place"), (1280, "Dashboard::flow-sync-place")] {
            let app = App::new()?;
            crate::set_language(&app, "ru");
            app.global::<Device>().set_phone(width == 360);
            app.set_page(1);
            app.set_live(true);
            app.show()?;
            app.window().set_size(slint::PhysicalSize::new(width, 850));
            let gauge = app.global::<Gauge>();
            let mut facts = Facts {
                answered: true, status_answered: true,
                chain: Part { configured: true, phase: "ready".into(), ..Default::default() },
                sync_steps: Some(Steps { marks: [Some(1), Some(2), None, None, None, None], ..Default::default() }),
                state: Some("behind".into()), wallet_height: Some(6), selected_height: Some(12),
                confirmed_time: Some(1_800_000_000), ..Default::default()
            };
            let refresh = |sync: &Facts, incomplete| {
                crate::live::apply_view::apply_with_history_cutoff(&app, crate::live::View {
                    sync: sync.clone(), balance: Some((0, 0, 0, incomplete)), ..Default::default()
                }, 0);
                frames(2);
            };
            refresh(&facts, false);
            let row = ElementHandle::find_by_element_id(&app, id).next().ok_or("balance status row")?;
            let height = row.size().height;
            assert!(height > 0. && !gauge.get_elapsed().is_empty());
            assert_eq!(gauge.get_stage(), "Сбор состояния сети");
            facts.state = Some("at_tip".into());
            facts.wallet_height = facts.selected_height;
            facts.sync_steps = Some(Steps { marks: [Some(3); 6], ..Default::default() });
            facts.search = Some(Search { state: "reading".into(), pieces: 10, next: Some(4), ..Default::default() });
            // The balance and the search are independent observations.
            refresh(&facts, false);
            assert!(!app.get_verified_good() && app.global::<Money>().get_searching());
            assert_eq!(gauge.get_stage(), "Поиск старых монет");
            assert_eq!(row.size().height, height);
            facts.search = None;
            refresh(&facts, true);
            assert!(!app.get_verified_good());
            refresh(&facts, false);
            assert!(app.get_verified_good() && gauge.get_elapsed().is_empty());
            assert_eq!(row.size().height, height);
            facts.state = Some("behind".into());
            facts.selected_height = Some(13);
            refresh(&facts, false);
            assert!(!app.get_verified_good() && !gauge.get_timing());
            assert_eq!(row.size().height, height);
            app.hide()?;
        }
        Ok(())
    }

    #[test]
    fn desktop_feed_shows_live_routes_and_keeps_quiet_journals_accessible() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::modules_apart::tests::desktop_feed_shows_live_routes_and_keeps_quiet_journals_accessible")? {
            return Ok(());
        }
        use crate::ui::{Activity, Commands, Gauge};
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        crate::set_language(&app, "ru");
        app.global::<Theme>().set_tint(crate::ui::Tint::Honey);
        app.set_page(1);
        app.set_live(true);
        app.set_auto_known(true);
        app.set_auto_on(true);
        app.set_wallet_name("Демо".into());
        app.set_balance("7.50".into());
        app.set_network("TESTNET".into());
        app.set_verified_good(true);
        app.set_verified_chip("ПРОВЕРЕНО".into());
        app.global::<Gauge>().set_at_tip(true);
        app.global::<Gauge>().set_clock("7 с".into());
        let mut facts = crate::sync::Facts { answered: true, ..Default::default() };
        facts.transport.configured = true;
        facts.transport.phase = "ready".into();
        app.show()?;
        let main = MADE.with_borrow(|made| made.first().cloned()).ok_or("main window")?;
        main.set_size(slint::PhysicalSize::new(1280, 960));
        let has = |label: &str| ElementHandle::find_by_accessible_label(&app, label).next().is_some();
        for (direct, socks, off, route) in [(true, false, false, "Напрямую"), (false, true, false, "SOCKS5"),
                                            (false, false, true, "выключен"), (false, false, false, "через Tor")] {
            facts.direct_chat = direct;
            facts.socks_chat = socks;
            facts.nostr_off = off;
            crate::show_sync(&app, &facts, &Default::default());
            frames(2);
            assert!(has(&format!("Добавьте контакт по ключу npub1…\nNostr · {route}")), "{route}");
        }
        let market = app.global::<Marketplace>();
        market.set_board_available(true);
        market.set_exchange_available(true);
        market.set_board_enabled(true);
        market.set_exchange_enabled(true);
        market.set_board_phase("ready".into());
        market.set_exchange_phase("ready".into());
        market.set_exchange_ready(true);
        market.set_board_route("tor".into());
        market.set_exchange_route("tor".into());
        app.set_active_problems(2);
        let activity = app.global::<Activity>();
        let seen = Rc::new(std::cell::Cell::new(-1));
        let tracked = seen.clone();
        let feed = app.global::<crate::ui::NoticeFeed>();
        let weak = app.as_weak();
        feed.on_history(move |token| {
            assert_eq!(token, 0);
            if let Some(app) = weak.upgrade() { app.global::<Activity>().set_open(4); }
        });
        feed.on_navigate(move |token| tracked.set(token));
        feed.set_groups(crate::model(vec![crate::ui::NoticeGroup {
            token: 42, label: "Алиса".into(), text: "Новое сообщение".into(), ..Default::default()
        }]));
        let capture = |name: &str| -> Result<(), String> {
            if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
                crate::snapshot::draw(&main, &std::path::Path::new(&dir).join(name))?;
            }
            Ok(())
        };
        crate::live::show_money(&app, Some((7_500_000_000, 0, 0, 0, false)));
        frames(3);
        assert!(has("Синхронизировано за 7 с") && has("Неполадки · 2"));
        assert!(!has("в резерве 0.00") && !has("созревает 0.00"));
        assert!(!has("Переписка · 3"));
        capture("quiet.bmp")?;
        activity.set_contacts(3);
        crate::live::show_money(&app, Some((7_500_000_000, 500_000_000, 250_000_000, 0, false)));
        main.set_size(slint::PhysicalSize::new(1060, 900));
        frames(3);
        assert!(has("в резерве 0.50") && has("созревает 0.25"));
        assert!(has("Переписка · 3"));
        let book = ElementHandle::find_by_element_id(&app, "ConversationCard::narrow-book").next().ok_or("narrow address book")?;
        let chat = ElementHandle::find_by_element_id(&app, "Dashboard::flow-conversation").next().ok_or("chat panel")?;
        assert!(book.absolute_position().x >= chat.absolute_position().x);
        assert!(book.absolute_position().x + book.size().width <= chat.absolute_position().x + chat.size().width);
        capture("notices.bmp")?;
        press(&app, "Журнал уведомлений · 0")?;
        frames(2);
        assert_eq!(seen.get(), -1);
        assert_eq!(activity.get_open(), 4);
        press(&app, "Алиса\nНовое сообщение")?;
        assert_eq!(seen.get(), 42);
        activity.set_open(-1);
        app.global::<Settings>().set_notices_muted(true);
        frames(2);
        assert!(!has("Переписка · 3") && has("Журнал уведомлений · 0"));
        app.global::<Commands>().set_open(true);
        press(&app, "Что умеет строка")?;
        assert!(app.global::<Commands>().get_guide() && !app.global::<Commands>().get_open());
        app.global::<Commands>().set_guide(false);
        app.set_contacts(crate::model(["Алиса", "Илья", "Марта", "Макс", "Нина"].iter().enumerate().map(|(i, name)| crate::ui::Contact {
            name: (*name).into(), initial: name.chars().next().unwrap_or_default().to_string().into(),
            unread: if i == 3 { 2 } else { 0 }, ..Default::default()
        }).collect()));
        app.set_chat_picked_at_start(0);
        app.set_chat_name("Алиса".into());
        app.set_chat_key("alice".into());
        app.set_chat_lines(crate::model(vec![
            crate::ui::ChatLine { text: "Привет! Перевод дошёл?".into(), when: "12:40".into(), ..Default::default() },
            crate::ui::ChatLine { kind: 1, text: "Вы получили 1.00 GRIN".into(), state: "в блоке · подтверждений 12".into(), ..Default::default() },
            crate::ui::ChatLine { mine: true, text: "Да, спасибо!".into(), when: "12:42".into(), ..Default::default() },
        ]));
        app.set_chat_can_write(true);
        app.set_verified_good(false);
        app.set_verified_chip("Синхронизация".into());
        app.set_sync_stages(crate::model(["Заголовки", "Состояние", "Блоки", "Вершина", "Кошелёк"]
            .iter().enumerate().map(|(i, label)| crate::ui::SyncRow {
                label: (*label).into(), value: "".into(), tone: [1, 1, 3, 0, 0][i],
            }).collect()));
        let gauge = app.global::<crate::ui::Gauge>();
        gauge.set_timing(true);
        gauge.set_stage("Загрузка блоков".into());
        gauge.set_elapsed("1 мин 23 с".into());
        gauge.set_shown(true);
        gauge.set_good(true);
        gauge.set_at(0.62);
        gauge.set_from("4 145 212".into());
        gauge.set_to("4 146 900".into());
        main.set_size(slint::PhysicalSize::new(1280, 900));
        frames(3);
        capture("dashboard-sync.bmp")?;
        let sync = ElementHandle::find_by_element_id(&app, "Dashboard::flow-sync-place").next().ok_or("sync progress")?;
        let full = sync.size().height;
        sync.invoke_accessible_default_action();
        frames(2);
        assert_eq!(app.get_sheet(), 15);
        capture("dashboard-details.bmp")?;
        press(&app, "Управление монетами")?;
        assert_eq!(app.get_sheet(), 13);
        app.set_sheet(0);
        frames(2);
        sync.invoke_accessible_default_action();
        frames(2);
        press(&app, "Заново найти старые выходы кошелька")?;
        assert_eq!(app.get_sheet(), 22);
        app.set_sheet(0);
        app.set_verified_good(true);
        app.set_verified_chip("ПРОВЕРЕНО".into());
        gauge.set_timing(false);
        gauge.set_at(1.);
        frames(3);
        assert_eq!(sync.size().height, full, "finishing sync must not move the payment buttons");
        let compact = sync.size().height;
        app.set_verified_good(false);
        gauge.set_at(0.99);
        frames(3);
        assert_eq!(sync.size().height, compact, "new block must not expand the startup stages");
        app.set_verified_good(true);
        gauge.set_at(1.);
        frames(3);
        assert_eq!(sync.size().height, compact);
        capture("dashboard-ready.bmp")?;
        if std::env::var_os("GRINSIGHT_ACTIVITY_SHOT").is_some() {
            for (tint, name, _) in crate::card_tests::PALETTES {
                app.global::<Theme>().set_tint(tint);
                frames(3);
                capture(&format!("{name}-dashboard.bmp"))?;
            }
            app.global::<Theme>().set_tint(crate::ui::Tint::Honey);
            frames(3);
        }
        main.set_size(slint::PhysicalSize::new(1180, 640));
        frames(3);
        let pane = ElementHandle::find_by_element_id(&app, "Dashboard::people-scroll").next().ok_or("people scroll")?;
        let top = pane.absolute_position();
        let bottom = top.y + pane.size().height;
        let feed = ElementHandle::find_by_element_id(&app, "Dashboard::flow-feed").next().ok_or("feed")?;
        let feed_y = feed.absolute_position().y;
        let button_y = chat.absolute_position().y;
        app.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(top.x + 10., top.y + 90.),
            delta_x: 0., delta_y: -3000.,
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            frames(1);
            if ElementHandle::find_by_element_id(&app, "Dashboard::flow-activity").next()
                .is_some_and(|row| row.absolute_position().y + row.size().height <= bottom + 1.)
            { break; }
            assert!(std::time::Instant::now() < deadline, "activity must be reachable in a short window");
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        assert!(chat.absolute_position().y < button_y);
        assert_eq!(feed_y, feed.absolute_position().y);
        capture("people-scrolled.bmp")?;
        app.hide()?;
        Ok(())
    }

    #[test]
    fn activity_opens_the_named_module_without_consent_or_reading_another_feed() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::modules_apart::tests::activity_opens_the_named_module_without_consent_or_reading_another_feed")? {
            return Ok(());
        }
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        wire(&app);
        app.set_page(1);
        app.set_live(true);
        crate::set_language(&app, "ru");
        app.global::<Theme>().set_tint(crate::ui::Tint::Honey);
        app.set_wallet_name("Демо".into());
        app.set_network("TESTNET".into());
        app.set_balance("7.50".into());
        app.set_auto_known(true);
        app.set_auto_on(true);
        let m = app.global::<Marketplace>();
        m.set_board_available(true);
        m.set_exchange_available(true);
        m.set_board_enabled(true);
        m.set_board_phase("ready".into());
        m.set_board_route("tor".into());
        m.set_exchange_enabled(true);
        m.set_exchange_ready(true);
        m.set_exchange_phase("ready".into());
        m.set_exchange_route("tor".into());
        app.show()?;
        let main = MADE.with_borrow(|made| made.first().cloned()).ok_or("main window")?;
        for width in [1060, 1280] {
            app.global::<crate::ui::Activity>().set_contacts(if width < 1100 { 3 } else { 0 });
            main.set_size(slint::PhysicalSize::new(width, 960));
            frames(3);
            let board = ElementHandle::find_by_accessible_label(&app, "Доска · через Tor").next().ok_or("board tile")?;
            let exchange = ElementHandle::find_by_accessible_label(&app, "Биржа · через Tor").next().ok_or("exchange tile")?;
            assert!(board.size().width >= 100. && board.size().height >= 44.);
            assert!(board.absolute_position().y + board.size().height <= exchange.absolute_position().y);
            assert!(exchange.absolute_position().x + exchange.size().width <= width as f32);
            if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
                crate::snapshot::draw(&main, &std::path::Path::new(&dir).join(format!("activity-{width}.bmp")))?;
            }
        }
        let journal = app.global::<crate::ui::Activity>();
        crate::live::notices::wire(&app);
        press(&app, "Журнал уведомлений · 0")?;
        frames(3);
        assert_eq!(journal.get_open(), 4);
        press(&app, "Настройки активности")?;
        frames(3);
        assert!(ElementHandle::find_by_element_id(&app, "ActivityJournal::activity-options").next().is_some());
        press(&app, "Настройки активности")?;
        journal.set_open(-1);
        frames(3);
        press(&app, "Доска · через Tor")?;
        frames(6);
        assert!(apart().ok_or("board window")?.global::<Marketplace>().get_board_shown());
        m.set_thread_listing("thread".into());
        m.set_thread_draft("unsent".into());
        press(&app, "Биржа · через Tor")?;
        frames(7);
        let window = apart().ok_or("exchange window")?;
        let a = window.global::<Marketplace>();
        assert!(a.get_apart_exchange() && !a.get_board_shown() && !window.get_board_thread_visible());
        assert_eq!(m.get_tab(), 0);
        assert_eq!(app.global::<crate::ui::Activity>().get_open(), -1);
        press(&app, "Доска · через Tor")?;
        frames(6);
        assert!(a.get_board_shown() && window.get_board_thread_visible());
        app.invoke_cover(true);
        frames(2);
        assert!(window.get_private_screen() && !window.get_board_thread_visible() && !thread_visible());
        app.invoke_cover(false);
        frames(2);
        assert!(!window.get_private_screen() && window.get_board_thread_visible());
        assert_eq!(a.get_thread_draft(), "unsent");
        close_all();
        m.set_exchange_enabled(false);
        m.set_exchange_ready(false);
        m.set_exchange_phase("off".into());
        frames(4);
        assert!(ElementHandle::find_by_accessible_label(&app, "Биржа · Выкл").next().is_none());
        // A saved notice can still open a disabled market without starting it.
        m.invoke_open_service(2);
        frames(6);
        let window = apart().ok_or("off exchange")?;
        let a = window.global::<Marketplace>();
        assert!(a.get_apart_exchange() && !a.get_exchange_enabled());
        assert!(!a.get_exchange_open());
        let called = Rc::new(std::cell::Cell::new(false));
        let record = called.clone();
        m.on_configure(move |_, _, _| record.set(true));
        let record = called.clone();
        m.on_reload_board(move || record.set(true));
        let record = called.clone();
        m.on_exchange_refresh(move || record.set(true));
        let check = app.global::<ConnectionCheck>();
        for service in [2, 5] {
            a.invoke_network_center(service);
            assert!(check.get_center_open());
            assert_eq!(m.get_center_service(), service);
            assert!(!window.window().is_visible() && !a.get_exchange_enabled());
            assert!(!check.get_reviewing() && !window.global::<ConnectionCheck>().get_reviewing());
            check.set_center_open(false);
            sync();
            assert!(window.window().is_visible());
            assert_eq!(a.get_thread_draft(), "unsent");
        }
        app.invoke_cover(true);
        a.invoke_network_center(2);
        assert!(!check.get_center_open() && !called.get());
        app.invoke_cover(false);
        close_all();
        Ok(())
    }

    /// 0.5.1G: "Board and exchange" on the main page of a computer. The
    /// window opens, every part of it is drawn while the timer brings the two
    /// windows together, and nothing in it stops the wallet.
    #[test]
    fn board_and_exchange_opens_and_every_part_draws() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::modules_apart::tests::board_and_exchange_opens_and_every_part_draws")? {
            return Ok(());
        }
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        super::super::marketplace::wire(&app);
        wire(&app);
        app.set_page(1);
        app.set_live(true);
        app.set_balance("24.137".into());
        let m = app.global::<Marketplace>();
        m.set_board_available(true);
        m.set_exchange_available(true);
        m.set_exchange_enabled(true);
        m.set_price_line("0.0213 USDT".into());
        app.show()?;
        MADE.with_borrow(|made| made.iter().for_each(|w| w.set_size(slint::PhysicalSize::new(1280, 960))));
        frames(3);
        // the button does exactly this
        if press(&app, "Board and exchange").is_err() { m.set_modules_open(true); }
        frames(10);
        let window = apart().ok_or("no window of its own")?;
        let a = window.global::<Marketplace>();
        assert!(a.get_modules_open() && m.get_apart_open());
        // the tabs: the exchange, the board, the exchange again
        for view in [2, 1, 2] {
            a.set_modules_view(view);
            frames(8);
            assert_eq!(m.get_modules_view(), view);
        }
        sync();
        assert!(a.get_apart_exchange());
        a.set_register_open(true);
        sync();
        assert!(m.get_register_open());
        assert!(!window.window().is_visible());
        m.set_register_open(false);
        sync();
        assert!(window.window().is_visible());
        for (what, set) in [
            ("sign in", (|a: &Marketplace<'_>| a.set_login_open(true)) as fn(&Marketplace<'_>)),
            ("how it works", |a| { a.set_login_open(false); a.set_explain_open(true); }),
            ("terminal", |a| { a.set_explain_open(false); a.set_exchange_open(true); }),
        ] {
            eprintln!("sheet {what}");
            set(&a);
            frames(8);
        }
        a.set_exchange_open(false);
        a.set_modules_open(false);
        frames(5);
        assert!(apart().is_none() && !m.get_apart_open());
        // and once more, as a second press does
        // 0.5.2A: the window of its own is the board's
        if press(&app, "Board and exchange").is_err() { m.set_modules_view(1); m.set_modules_open(true); }
        frames(8);
        assert!(apart().is_some());
        Ok(())
    }

    /// 0.5.2: the window of its own is the board alone, and its feed shows
    /// every listing the main window holds. GRINSIGHT_APART_SHOT names a
    /// folder for its pictures.
    #[test]
    fn the_board_window_shows_the_feed() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::modules_apart::tests::the_board_window_shows_the_feed")? {
            return Ok(());
        }
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        super::super::marketplace::wire(&app);
        wire(&app);
        app.global::<crate::ui::Find>().on_matches(|name, part| name.to_lowercase().contains(part.trim().to_lowercase().as_str()));
        app.set_page(1);
        app.set_live(true);
        let m = app.global::<Marketplace>();
        m.set_board_available(true);
        m.set_board_enabled(true);
        m.set_exchange_available(true);
        m.set_board_phase("ready".into());
        m.set_board_route("tor".into());
        m.set_feed_state("ready".into());
        m.set_category("".into());
        let listing = |id: u8, title: &str, text: &str, category: &str, price: &str, place: &str| Listing {
            id: format!("{id:02}").repeat(32).into(),
            title: title.into(), description: text.into(), category: category.into(),
            price: price.into(), place: place.into(), search: title.to_lowercase().into(),
            ..Default::default()
        };
        m.set_feed(crate::model(vec![
            listing(1, "Продам iPhone 17", "Новый, в плёнке. Встреча в центре.", "sell", "5.00", "Москва"),
            listing(2, "Куплю велосипед", "Горный, размер M, недорого.", "buy", "", "Казань"),
            listing(3, "Ремонт ноутбуков", "Чистка, замена термопасты, диагностика бесплатно.", "services", "1.50", ""),
        ]));
        app.show()?;
        frames(3);
        // View 2 is the exchange in Flow. Keep the same board when switching themes.
        m.set_modules_view(1);
        m.invoke_open_apart();
        frames(10);
        let window = apart().ok_or("no window of its own")?;
        MADE.with_borrow(|made| made.iter().for_each(|w| w.set_size(slint::PhysicalSize::new(1100, 780))));
        frames(8);
        // the window speaks the main window's language, English or Russian here
        // buttons only: the text inside a button carries the same label
        let count = |labels: &[&str]| labels.iter().map(|label| ElementHandle::find_by_accessible_label(&window, label)
            .filter(|e| matches!(e.accessible_role(), Some(i_slint_backend_testing::AccessibleRole::Button | i_slint_backend_testing::AccessibleRole::Tab | i_slint_backend_testing::AccessibleRole::RadioButton)))
            .count()).sum::<usize>();
        // every listing of the feed, and only the board: no exchange tab here
        assert_eq!(count(&["Reply", "Откликнуться"]), 3);
        assert_eq!(count(&["Exchange service", "Биржа"]), 0);
        let shoot = |name: &str| -> Result<(), Box<dyn std::error::Error>> {
            if let Some(dir) = std::env::var_os("GRINSIGHT_APART_SHOT") {
                let made = MADE.with_borrow(Clone::clone);
                let shown = made.iter().rev().find(|w| w.window().is_visible() && w.size().width == 1100).ok_or("no window to draw")?;
                crate::snapshot::draw(shown, &std::path::Path::new(&dir).join(format!("{name}.bmp")))?;
            }
            Ok(())
        };
        shoot("board-window-feed")?;
        frames(6);
        shoot("board-window-columns")?;
        assert_eq!(count(&["Reply", "Откликнуться"]), 3);
        // a search narrows it in the window too
        m.set_category("sell".into());
        frames(6);
        assert_eq!(count(&["Reply", "Откликнуться"]), 1);
        shoot("board-window-sell")?;
        Ok(())
    }

    fn apart() -> Option<ModulesApart> {
        OPEN.with_borrow(|open| open.as_ref().map(|o| o.window.clone_strong()))
    }

    /// The modules open in a window of their own; what either window
    /// changes the other sees, the window's actions reach the main window's
    /// handlers with its latest state, and Close takes the window away.
    #[test]
    fn the_modules_window_and_the_main_window_keep_one_state() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::modules_apart::tests::the_modules_window_and_the_main_window_keep_one_state")? {
            return Ok(());
        }
        slint::platform::set_platform(Box::new(Windows))?;
        let app = App::new()?;
        wire(&app);
        app.set_page(1);
        let m = app.global::<Marketplace>();
        assert_eq!(m.get_apart_capable(), !cfg!(target_os = "android"));
        m.set_board_available(true);
        m.set_board_enabled(true);
        m.set_feed(crate::model(vec![Listing { id: "one".into(), ..Default::default() }]));
        m.invoke_open_apart();
        // the window opens right after the handler that asked for it
        slint::platform::update_timers_and_animations();
        assert!(m.get_apart_open() && !m.get_modules_open());
        let window = apart().checked()?;
        let a = window.global::<Marketplace>();
        assert!(a.get_modules_open() && a.get_board_enabled());
        assert_eq!(a.get_feed().row_count(), 1);
        // the feed of the window filters by the search with the main window's rule
        let find = window.global::<crate::ui::Find>();
        assert!(find.invoke_matches("Office lamp".into(), " LAMP ".into()) && !find.invoke_matches("Office lamp".into(), "chair".into()));
        // the owner picks a category in the window: the main window knows it
        // before the reload it asks for is handled there
        let seen = Rc::new(RefCell::new(String::new()));
        let heard = seen.clone();
        let weak = app.as_weak();
        m.on_reload_board(move || {
            if let Some(app) = weak.upgrade() {
                *heard.borrow_mut() = app.global::<Marketplace>().get_category().to_string();
            }
        });
        a.set_category("services".into());
        a.invoke_reload_board();
        assert_eq!(seen.borrow().as_str(), "services");
        m.set_feed_people(1);
        sync();
        assert_eq!(a.get_feed_people(), 1);
        a.invoke_choose_scope(true);
        assert!(m.get_others());
        assert_eq!(m.get_feed().row_count(), 0);
        assert_eq!(m.get_feed_people(), 0);
        assert_eq!(m.get_feed_state(), "loading");
        a.invoke_all_listings();
        assert!(!m.get_others());
        assert!(m.get_category().is_empty());
        // and what the wallet sets in the main window comes to the window
        m.set_board_error("busy".into());
        sync();
        assert_eq!(a.get_board_error(), "busy");
        // a pure helper answers from the main window
        m.on_char_count(|text| i32::try_from(text.chars().count()).unwrap_or(i32::MAX));
        assert_eq!(a.invoke_char_count("абв".into()), 3);
        // Close in the window: gone, and the main window's board is quiet
        a.set_tab(1);
        sync();
        assert_eq!(m.get_tab(), 1);
        a.set_modules_open(false);
        close_all();
        assert!(apart().is_none());
        assert!(!m.get_apart_open() && !m.get_modules_open());
        assert_eq!(m.get_tab(), 0);
        Ok(())
    }

    /// Audit 25 A1: the replies of the 51st person and later wait in a queue;
    /// the board's own window shows the queue and opens its next
    /// conversation, as the main window does.
    #[test]
    fn the_board_window_gets_the_queue_of_new_conversations() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("live::modules_apart::tests::the_board_window_gets_the_queue_of_new_conversations")? {
            return Ok(());
        }
        slint::platform::set_platform(Box::new(Windows))?;
        let app = App::new()?;
        wire(&app);
        app.set_page(1);
        let m = app.global::<Marketplace>();
        m.set_board_available(true);
        m.set_board_enabled(true);
        m.invoke_open_apart();
        slint::platform::update_timers_and_animations();
        let window = apart().checked()?;
        let a = window.global::<Marketplace>();
        // what the wallet's answer about a conversation puts into the main window
        m.set_thread_listing("advert".into());
        m.set_waiting_count(3);
        m.set_waiting_full(true);
        m.set_next_request("next-reply".into());
        sync();
        assert_eq!((a.get_waiting_count(), a.get_waiting_full(), a.get_next_request().as_str()), (3, true, "next-reply"));
        // «Open next conversation» in the window reaches the main window's handler with the same reply
        let asked = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
        let heard = asked.clone();
        let weak = app.as_weak();
        m.on_thread_action(move |action, value, _| {
            if let Some(app) = weak.upgrade() {
                let known = app.global::<Marketplace>().get_next_request() == value;
                heard.borrow_mut().push((action.to_string(), if known { value.to_string() } else { String::new() }));
            }
        });
        a.invoke_thread_action("admit_thread".into(), a.get_next_request(), false);
        assert_eq!(asked.borrow().as_slice(), [("admit_thread".to_owned(), "next-reply".to_owned())]);
        // closing the conversation in the window empties the queue in both
        a.invoke_close_thread();
        sync();
        assert_eq!((m.get_waiting_count(), m.get_waiting_full(), m.get_next_request().as_str()), (0, false, ""));
        close_all();
        Ok(())
    }
}
