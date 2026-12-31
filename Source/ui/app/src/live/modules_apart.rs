//! Detached desktop window for the board and exchange. The main window
//! owns the handlers. Both windows keep their own Slint globals.
use crate::ui::{App, ConnectionCheck, Device, Marketplace, ModulesApart, Settings, Theme};
use crate::ui::{BoardMessage, BookLevel, DealOffer, DealRow, ExchangeLine, ExchangeQuote, Listing, ListingDraft, MarketTrade, OpenOrderRow, OrderDraft, OwnTradeRow, SavedSearch, TorDraftView, TorWithdrawalRow};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode};
use std::cell::RefCell;
use std::time::Duration;

// Declare each property once, keeping the saved value and the Slint
// accessors together. If both windows edited it, the detached edit wins.
macro_rules! shared_fields {
    ($group:ident { $($field:ident: $ty:ty => $get:ident, $set:ident;)+ }) => {
        #[derive(Default)]
        struct $group {
            $($field: $ty,)+
        }

        impl $group {
            fn sync(&mut self, main: &Marketplace<'_>, detached: &Marketplace<'_>) {
                $({
                    let local = detached.$get();
                    if local != self.$field {
                        main.$set(local.clone());
                        self.$field = local;
                    } else {
                        let current = main.$get();
                        if current != self.$field {
                            detached.$set(current.clone());
                            self.$field = current;
                        }
                    }
                })+
            }
        }
    };
}

shared_fields!(Board {
    board_available: bool => get_board_available, set_board_available;
    board_enabled: bool => get_board_enabled, set_board_enabled;
    unseen: i32 => get_unseen, set_unseen;
    reply_notice: SharedString => get_reply_notice, set_reply_notice;
    board_phase: SharedString => get_board_phase, set_board_phase;
    board_route: SharedString => get_board_route, set_board_route;
    board_reason: SharedString => get_board_reason, set_board_reason;
    direct_allowed: bool => get_direct_allowed, set_direct_allowed;
    board_direct_only: bool => get_board_direct_only, set_board_direct_only;
    board_requesting: bool => get_board_requesting, set_board_requesting;
    board_worker_busy: bool => get_board_worker_busy, set_board_worker_busy;
    board_error: SharedString => get_board_error, set_board_error;
    publish_kind: SharedString => get_publish_kind, set_publish_kind;
    publish_state: SharedString => get_publish_state, set_publish_state;
    publication_token: SharedString => get_publication_token, set_publication_token;
    feed_state: SharedString => get_feed_state, set_feed_state;
    feed_kept: SharedString => get_feed_kept, set_feed_kept;
    board_diag: SharedString => get_board_diag, set_board_diag;
    tor_waiting: bool => get_tor_waiting, set_tor_waiting;
    relays_asked: bool => get_relays_asked, set_relays_asked;
    people: bool => get_people, set_people;
    compose_kind: SharedString => get_compose_kind, set_compose_kind;
    listing_draft: ListingDraft => get_listing_draft, set_listing_draft;
    compose_form: ListingDraft => get_compose_form, set_compose_form;
    compose_again: bool => get_compose_again, set_compose_again;
    tab: i32 => get_tab, set_tab;
    modules_view: i32 => get_modules_view, set_modules_view;
    price_line: SharedString => get_price_line, set_price_line;
    price_btc: SharedString => get_price_btc, set_price_btc;
    last_usdt: SharedString => get_last_usdt, set_last_usdt;
    last_btc: SharedString => get_last_btc, set_last_btc;
    last_at: SharedString => get_last_at, set_last_at;
    others: bool => get_others, set_others;
    category: SharedString => get_category, set_category;
    way: SharedString => get_way, set_way;
    board_search: SharedString => get_board_search, set_board_search;
    board_place: SharedString => get_board_place, set_board_place;
    board_sort: i32 => get_board_sort, set_board_sort;
    feed: ModelRc<Listing> => get_feed, set_feed;
    personal: ModelRc<Listing> => get_personal, set_personal;
    bookmarks: ModelRc<Listing> => get_bookmarks, set_bookmarks;
    hidden_open: bool => get_hidden_open, set_hidden_open;
    hidden_authors: ModelRc<Listing> => get_hidden_authors, set_hidden_authors;
    hidden_offset: i32 => get_hidden_offset, set_hidden_offset;
    hidden_total: i32 => get_hidden_total, set_hidden_total;
    dialogs: ModelRc<Listing> => get_dialogs, set_dialogs;
    detail_id: SharedString => get_detail_id, set_detail_id;
    compose: bool => get_compose, set_compose;
    pending_action: SharedString => get_pending_action, set_pending_action;
    pending_id: SharedString => get_pending_id, set_pending_id;
    thread_listing: SharedString => get_thread_listing, set_thread_listing;
    thread_id: SharedString => get_thread_id, set_thread_id;
    thread_draft: SharedString => get_thread_draft, set_thread_draft;
    thread_title: SharedString => get_thread_title, set_thread_title;
    thread_choices: ModelRc<SharedString> => get_thread_choices, set_thread_choices;
    thread_at: i32 => get_thread_at, set_thread_at;
    messages: ModelRc<BoardMessage> => get_messages, set_messages;
    thread_has_older: bool => get_thread_has_older, set_thread_has_older;
    waiting_count: i32 => get_waiting_count, set_waiting_count;
    waiting_full: bool => get_waiting_full, set_waiting_full;
    next_request: SharedString => get_next_request, set_next_request;
    thread_own: bool => get_thread_own, set_thread_own;
    thread_excess: i32 => get_thread_excess, set_thread_excess;
    next_waiting: SharedString => get_next_waiting, set_next_waiting;
    next_text: SharedString => get_next_text, set_next_text;
    next_kind: SharedString => get_next_kind, set_next_kind;
    next_count: i32 => get_next_count, set_next_count;
    blocked_count: i32 => get_blocked_count, set_blocked_count;
    request_declining: SharedString => get_request_declining, set_request_declining;
    thread_removing: bool => get_thread_removing, set_thread_removing;
    glaux_ready: bool => get_glaux_ready, set_glaux_ready;
    glaux_route: SharedString => get_glaux_route, set_glaux_route;
    glaux_format: SharedString => get_glaux_format, set_glaux_format;
    glaux_available: bool => get_glaux_available, set_glaux_available;
    glaux_confirm: bool => get_glaux_confirm, set_glaux_confirm;
    deals: ModelRc<DealRow> => get_deals, set_deals;
    deal_form: bool => get_deal_form, set_deal_form;
    all_deals: ModelRc<DealRow> => get_all_deals, set_all_deals;
    deals_open: bool => get_deals_open, set_deals_open;
    deals_to_file: bool => get_deals_to_file, set_deals_to_file;
    deals_note: SharedString => get_deals_note, set_deals_note;
    searches: ModelRc<SavedSearch> => get_searches, set_searches;
    deal_sum: SharedString => get_deal_sum, set_deal_sum;
    deal_terms: SharedString => get_deal_terms, set_deal_terms;
    deal_pays: bool => get_deal_pays, set_deal_pays;
    deal_busy: bool => get_deal_busy, set_deal_busy;
    deal_error: SharedString => get_deal_error, set_deal_error;
    deal_said: SharedString => get_deal_said, set_deal_said;
    deal_linking: SharedString => get_deal_linking, set_deal_linking;
    deal_offers: ModelRc<DealOffer> => get_deal_offers, set_deal_offers;
});

shared_fields!(Exchange {
    exchange_available: bool => get_exchange_available, set_exchange_available;
    exchange_enabled: bool => get_exchange_enabled, set_exchange_enabled;
    exchange_ready: bool => get_exchange_ready, set_exchange_ready;
    exchange_phase: SharedString => get_exchange_phase, set_exchange_phase;
    exchange_reason: SharedString => get_exchange_reason, set_exchange_reason;
    exchange_open: bool => get_exchange_open, set_exchange_open;
    exchange_code_form: bool => get_exchange_code_form, set_exchange_code_form;
    login_open: bool => get_login_open, set_login_open;
    register_open: bool => get_register_open, set_register_open;
    explain_open: bool => get_explain_open, set_explain_open;
    wallet_balance: SharedString => get_wallet_balance, set_wallet_balance;
    exchange_focus: i32 => get_exchange_focus, set_exchange_focus;
    market_name: SharedString => get_market_name, set_market_name;
    chosen: ExchangeQuote => get_chosen, set_chosen;
    book_known: bool => get_book_known, set_book_known;
    book_asks: ModelRc<BookLevel> => get_book_asks, set_book_asks;
    book_bids: ModelRc<BookLevel> => get_book_bids, set_book_bids;
    book_buy_share: i32 => get_book_buy_share, set_book_buy_share;
    tape: ModelRc<MarketTrade> => get_tape, set_tape;
    tape_line: SharedString => get_tape_line, set_tape_line;
    funds_base: SharedString => get_funds_base, set_funds_base;
    funds_quote: SharedString => get_funds_quote, set_funds_quote;
    book_folded: bool => get_book_folded, set_book_folded;
    tape_folded: bool => get_tape_folded, set_tape_folded;
    exchange_route: SharedString => get_exchange_route, set_exchange_route;
    exchange_direct_only: bool => get_exchange_direct_only, set_exchange_direct_only;
    has_draft: bool => get_has_draft, set_has_draft;
    draft: OrderDraft => get_draft, set_draft;
    order_draft_id: SharedString => get_order_draft_id, set_order_draft_id;
    can_recheck_funding: bool => get_can_recheck_funding, set_can_recheck_funding;
    can_close_funding: bool => get_can_close_funding, set_can_close_funding;
    close_funding_wait: SharedString => get_close_funding_wait, set_close_funding_wait;
    close_funding_held: bool => get_close_funding_held, set_close_funding_held;
    order_close: SharedString => get_order_close, set_order_close;
    order_close_wait: SharedString => get_order_close_wait, set_order_close_wait;
    order_close_terms: SharedString => get_order_close_terms, set_order_close_terms;
    placed_state: SharedString => get_placed_state, set_placed_state;
    placed_filled: SharedString => get_placed_filled, set_placed_filled;
    placed_resting: SharedString => get_placed_resting, set_placed_resting;
    order_error: SharedString => get_order_error, set_order_error;
    can_orders: bool => get_can_orders, set_can_orders;
    can_trade: bool => get_can_trade, set_can_trade;
    orders_known: bool => get_orders_known, set_orders_known;
    orders: ModelRc<OpenOrderRow> => get_orders, set_orders;
    tor_withdrawals: ModelRc<TorWithdrawalRow> => get_tor_withdrawals, set_tor_withdrawals;
    tor_draft: TorDraftView => get_tor_draft, set_tor_draft;
    own_trades_known: bool => get_own_trades_known, set_own_trades_known;
    own_trades: ModelRc<OwnTradeRow> => get_own_trades, set_own_trades;
    exchange_requesting: bool => get_exchange_requesting, set_exchange_requesting;
    exchange_worker_busy: bool => get_exchange_worker_busy, set_exchange_worker_busy;
    exchange_error: SharedString => get_exchange_error, set_exchange_error;
    exchange_operation: SharedString => get_exchange_operation, set_exchange_operation;
    exchange_progress: i32 => get_exchange_progress, set_exchange_progress;
    exchange_deposit_confirmed: bool => get_exchange_deposit_confirmed, set_exchange_deposit_confirmed;
    signed_in: bool => get_signed_in, set_signed_in;
    remembered_exchange_login: bool => get_remembered_exchange_login, set_remembered_exchange_login;
    exchange_logout_status: SharedString => get_exchange_logout_status, set_exchange_logout_status;
    can_login: bool => get_can_login, set_can_login;
    quotes: ModelRc<ExchangeQuote> => get_quotes, set_quotes;
    exchange_status: ModelRc<ExchangeLine> => get_exchange_status, set_exchange_status;
    exchange_balances: ModelRc<ExchangeLine> => get_exchange_balances, set_exchange_balances;
    exchange_held: ModelRc<ExchangeLine> => get_exchange_held, set_exchange_held;
    can_deposit: bool => get_can_deposit, set_can_deposit;
    can_confirm_deposit: bool => get_can_confirm_deposit, set_can_confirm_deposit;
    can_cancel_deposit: bool => get_can_cancel_deposit, set_can_cancel_deposit;
    can_withdraw: bool => get_can_withdraw, set_can_withdraw;
    funding_reason: SharedString => get_funding_reason, set_funding_reason;
    funding_form: i32 => get_funding_form, set_funding_form;
    funding_pending: SharedString => get_funding_pending, set_funding_pending;
});

shared_fields!(Review {
    can_order: bool => get_can_order, set_can_order;
    minimum_deposit: SharedString => get_minimum_deposit, set_minimum_deposit;
    withdraw_fee: SharedString => get_withdraw_fee, set_withdraw_fee;
    withdraw_fee_expected: SharedString => get_withdraw_fee_expected, set_withdraw_fee_expected;
    withdraw_fee_offered: SharedString => get_withdraw_fee_offered, set_withdraw_fee_offered;
    withdraw_fee_cancelled: bool => get_withdraw_fee_cancelled, set_withdraw_fee_cancelled;
    can_confirm_order: bool => get_can_confirm_order, set_can_confirm_order;
    can_confirm_withdraw: bool => get_can_confirm_withdraw, set_can_confirm_withdraw;
    can_cancel_withdraw: bool => get_can_cancel_withdraw, set_can_cancel_withdraw;
    can_snapshot: bool => get_can_snapshot, set_can_snapshot;
    can_market: bool => get_can_market, set_can_market;
    exchange_retry: SharedString => get_exchange_retry, set_exchange_retry;
    ask_waiting: SharedString => get_ask_waiting, set_ask_waiting;
    tor_error: SharedString => get_tor_error, set_tor_error;
    exchange_review: ModelRc<ExchangeLine> => get_exchange_review, set_exchange_review;
});

#[derive(Default)]
struct Mirror {
    board: Board,
    exchange: Exchange,
    review: Review,
}

impl Mirror {
    fn sync(&mut self, main: &Marketplace<'_>, detached: &Marketplace<'_>) {
        self.board.sync(main, detached);
        self.exchange.sync(main, detached);
        // Only the host assigns the funding review identifier.
        detached.set_funding_draft_id(main.get_funding_draft_id());
        self.review.sync(main, detached);
    }
}

struct Open {
    window: ModulesApart,
    main: slint::Weak<App>,
    mirror: Mirror,
    behind_main: bool,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
    static TICK: RefCell<Option<Timer>> = const { RefCell::new(None) };
}

/// Sync edits before dispatching actions and on each timer tick.
fn sync() {
    OPEN.with_borrow_mut(|open| {
        let Some(open) = open.as_mut() else { return };
        let Some(app) = open.main.upgrade() else { return };
        let m = app.global::<Marketplace>();
        let a = open.window.global::<Marketplace>();
        open.mirror.sync(&m, &a);
        // The terminal and protected login/2FA sheets belong to the main
        // window. Keep the detached overview from covering those sheets.
        let sheet = app.global::<ConnectionCheck>().get_center_open()
            || (a.get_apart_exchange() && m.get_exchange_dialog())
            || super::deals::send_shown(&app);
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
    super::idle_lock::watch(window.window());
    crate::glyphs::wire(&window.global());
    let a = window.global::<Marketplace>();
    // Each window needs its own feed filter callback.
    window.global::<crate::ui::Find>().on_matches(|name, part| {
        fly_paycore_board_pipe::lower(&name).contains(fly_paycore_board_pipe::lower(&part).as_str())
    });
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
        *open = Some(Open {
            window: window.clone_strong(),
            main: app.as_weak(),
            mirror: Mirror::default(),
            behind_main: false,
        });
    });
    sync();
    m.set_apart_open(true);
    let _ = window.show();
}

fn with_main<T: Default>(call: impl FnOnce(&Marketplace<'_>) -> T) -> T {
    main_app().map_or_else(T::default, |app| call(&app.global::<Marketplace>()))
}

// Flush detached edits before the handler reads them, then mirror its reply.
fn dispatch(action: impl FnOnce(&Marketplace<'_>)) {
    sync();
    with_main(action);
    sync();
}

fn forward(window: &ModulesApart) {
    let view = window.global::<Marketplace>();
    view.on_open_apart(|| dispatch(|m| m.invoke_open_apart()));
    // The question about Tor is asked where its button is. The main window alone
    // keeps the consent and changes the route.
    let check = window.global::<ConnectionCheck>();
    check.on_remember_ip(|on| { if let Some(app) = main_app() { app.global::<ConnectionCheck>().invoke_remember_ip(on); } sync(); });
    check.on_set_module_route(|id, direct, accepted| {
        if let Some(app) = main_app() { app.global::<ConnectionCheck>().invoke_set_module_route(id, direct, accepted); }
        sync();
    });
    view.on_network_center(|service| with_main(|m| m.invoke_network_center(service)));
    view.on_reload_board(|| dispatch(|m| m.invoke_reload_board()));
    view.on_ask_relays(|| dispatch(|m| m.invoke_ask_relays()));
    super::marketplace::wire_board_rows(&view);
    view.on_publish(|title, text, kind, price, place, tags, icon, notifications, confirmed| {
        dispatch(|m| m.invoke_publish(title, text, kind, price, place, tags, icon, notifications, confirmed))
    });
    view.on_canonical_location(|place| with_main(|m| m.invoke_canonical_location(place)));
    view.on_place_suggestions(|language, typed| {
        with_main(|m| m.invoke_place_suggestions(language, typed))
    });
    view.on_canonical_tag(|tag| with_main(|m| m.invoke_canonical_tag(tag)));
    view.on_tag_chips(|tags| with_main(|m| m.invoke_tag_chips(tags)));
    view.on_add_tag(|tags, entry| with_main(|m| m.invoke_add_tag(tags, entry)));
    view.on_remove_tag(|tags, entry| with_main(|m| m.invoke_remove_tag(tags, entry)));
    view.on_char_count(|text| with_main(|m| m.invoke_char_count(text)));
    view.on_reply_fits(|text| with_main(|m| m.invoke_reply_fits(text)));
    view.on_reply_size(|text| with_main(|m| m.invoke_reply_size(text)));
    view.on_body_limit(|locale| with_main(|m| m.invoke_body_limit(locale)));
    view.on_board_action(|action, id, confirmed| {
        dispatch(|m| m.invoke_board_action(action, id, confirmed))
    });

    view.on_thread_open(|id, title| dispatch(|m| m.invoke_thread_open(id, title)));
    view.on_thread_choose(|index| dispatch(|m| m.invoke_thread_choose(index)));
    view.on_edit_reply(|text| dispatch(|m| m.invoke_edit_reply(text)));
    view.on_row_shown(|listing, thread, id| dispatch(|m| m.invoke_row_shown(listing, thread, id)));
    view.on_thread_older(|| dispatch(|m| m.invoke_thread_older()));
    view.on_thread_action(|action, value, confirmed| {
        dispatch(|m| m.invoke_thread_action(action, value, confirmed))
    });
    view.on_glaux_settings(|| dispatch(|m| m.invoke_glaux_settings()));
    view.on_deals_load(|| dispatch(|m| m.invoke_deals_load()));
    view.on_deals_save(|| dispatch(|m| m.invoke_deals_save()));
    view.on_search_keep(|| dispatch(|m| m.invoke_search_keep()));
    view.on_search_use(|index| dispatch(|m| m.invoke_search_use(index)));
    view.on_search_drop(|index| dispatch(|m| m.invoke_search_drop(index)));
    view.on_keep_draft(|draft| dispatch(|m| m.invoke_keep_draft(draft)));
    view.on_mark_sold(|listing, sold| dispatch(|m| m.invoke_mark_sold(listing, sold)));
    view.on_deal_start(|| dispatch(|m| m.invoke_deal_start()));
    view.on_deal_make(|| dispatch(|m| m.invoke_deal_make()));
    view.on_deal_action(|action, id, payment| dispatch(|m| m.invoke_deal_action(action, id, payment)));

    view.on_exchange_refresh(|| dispatch(|m| m.invoke_exchange_refresh()));
    view.on_listing_quote(|price, quote| with_main(|m| m.invoke_listing_quote(price, quote)));
    view.on_exchange_pick(|market| dispatch(|m| m.invoke_exchange_pick(market)));
    view.on_funding_share(|kind, typed| with_main(|m| m.invoke_funding_share(kind, typed)));
    view.on_funding_all(|value| with_main(|m| m.invoke_funding_all(value)));
    view.on_worth_words(|amount, rate, asset| fly_ui_rules::market::worth_words(&amount, &rate, &asset).into());
    view.on_book_sweep(|market, asset, buy, typed, money, own, price, turn| with_main(|m| m.invoke_book_sweep(market, asset, buy, typed, money, own, price, turn)));
    view.on_order_total(|price, quantity, asset| {
        with_main(|m| m.invoke_order_total(price, quantity, asset))
    });
    view.on_order_part(|funds, percent, price, buy| {
        with_main(|m| m.invoke_order_part(funds, percent, price, buy))
    });
    view.on_open_registration(|| with_main(|m| m.invoke_open_registration()));
    view.on_exchange_login(|user, password, code, remember| {
        dispatch(|m| m.invoke_exchange_login(user, password, code, remember))
    });
    view.on_exchange_auth(|action| dispatch(|m| m.invoke_exchange_auth(action)));
    view.on_exchange_action(|action, a, b, c| dispatch(|m| m.invoke_exchange_action(action, a, b, c)));
}

/// Keep the detached window in sync and close it when its panel is dismissed.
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
        // Opening a window can re-enter Slint's changed handler. Defer it
        // until the current callback returns.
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
    use crate::keys_tests::{Drawn, MADE, Windows};
    use slint::Model;
    use slint::platform::WindowAdapter;
    use std::rc::Rc;

    /// Runs the timers and `changed` handlers as the event loop does, then
    /// draws every window that is on the screen.
    fn frames(count: usize) {
        for _ in 0..count {
            slint::platform::update_timers_and_animations();
            let windows = MADE.with_borrow(Clone::clone);
            for window in windows {
                if !window.window().is_visible() { continue; }
                let size = window.window().size();
                if size.width == 0 || size.height == 0 {
                    window.set_size(slint::PhysicalSize::new(1100, 780));
                }
                crate::keys_tests::draw(&window);
            }
            crate::clock::sleep(Duration::from_millis(25));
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
        crate::package01_tests::own_process!("live::modules_apart::tests::request_counter_opens_the_inbox_and_buttons_use_the_local_id");
        use crate::ui::{ChatRequestRow, ChatRequests};
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        crate::set_language(&app, "ru");
        app.global::<crate::ui::Settings>().set_side_open(true);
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
        crate::package01_tests::own_process!("live::modules_apart::tests::feed_filters_toggle_switch_and_clear_when_the_board_disappears");
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        crate::set_language(&app, "ru");
        app.global::<crate::ui::Settings>().set_detailed(true);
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
        // the kinds stand behind one word, and are put away once one is chosen
        let toggle = |label: &str| {
            let there = || ElementHandle::find_by_accessible_label(&app, label).find(|e| e.accessible_checkable() == Some(true));
            if there().is_none() {
                if let Some(choice) = ElementHandle::find_by_element_id(&app, "Dashboard::feed-choice").next() {
                    if choice.accessible_expanded() != Some(true) { choice.invoke_accessible_default_action(); frames(2); }
                }
            }
            there().ok_or_else(|| format!("missing filter {label}"))
        };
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
        crate::package01_tests::own_process!("live::modules_apart::tests::gszkr_session_panel");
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
            app.global::<crate::ui::Settings>().set_detailed(true);
            center.set_center_open(true);
            let ui = app.global::<Gszkr>();
            // The panel refreshes every three seconds. A slow render must
            // re-read the latest fixture, not restore the initial route.
            let report = Rc::new(RefCell::new((json!({
                "mode":"local","tor":false,"main":true,"serving":false,"can_share":true,
                "height":4149868,"hash":"b17e".repeat(16),"source":"local","phase":"idle","can_receive":true,
               "archive":4149000,"tip":4155123,"ready":false,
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
            let words = if ru { "Действует точка на блоке 4 149 868" } else { "Point in use: block 4 149 868" };
            assert!(ElementHandle::find_by_accessible_label(&app, words).next().is_some());
            if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
                let main = MADE.with_borrow(|made| made.last().cloned()).ok_or("main window")?;
                let width = if phone { 360 } else { 1280 };
                crate::snapshot::draw(&main, &std::path::Path::new(&dir).join(format!("gszkr-{width}-{lang}.bmp")))?;
            }
            assert!(press(&app, if ru { "Получать" } else { "Receive only" }).is_err());
            // a source can be named on any device; it is shown until taken away
            assert!(ui.get_can_receive());
            let asked = Rc::new(RefCell::new(None));
            let ask = asked.clone();
            ui.on_receive(move |from| { *ask.borrow_mut() = Some(from.to_string()); });
            for tor in [false, true] {
                {
                    let mut state = report.borrow_mut();
                    state.0["receive_from"] = json!("points.example.org:19451");
                    state.0["receive_phase"] = json!("broken");
                    state.0["tor"] = json!(tor);
                }
                ui.invoke_refresh();
                frames(2);
                let from = if ru { "Источник точек: points.example.org:19451" } else { "Source of points: points.example.org:19451" };
                assert!(ElementHandle::find_by_accessible_label(&app, from).next().is_some());
                press(&app, if ru { "Не спрашивать" } else { "Do not ask" })?;
                assert_eq!(asked.take().as_deref(), Some(""));
                if let Some(fields) = report.borrow_mut().0.as_object_mut() { fields.remove("receive_from"); }
                ui.invoke_refresh();
                frames(2);
                let ask = if ru { "Спрашивать этот источник" } else { "Ask this source" };
                assert!(ElementHandle::find_by_accessible_label(&app, ask).next().is_some(), "Tor: {tor}");
            }
            report.borrow_mut().0["tor"] = json!(false);
            ui.invoke_refresh();
            frames(2);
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
        crate::package01_tests::own_process!("live::modules_apart::tests::tx_observation_card");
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
        crate::package01_tests::own_process!("live::modules_apart::tests::outside_spend_stays_open_while_pointing_at_technical_details");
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
        // Payments from a transfer file are lines of the past only
        app.set_op_detail(-1);
        crate::live::apply_view::apply_with_history_cutoff(&app, crate::live::View {
            history_loaded: true, history_tip: Some(120),
            past: vec![
                crate::live::PastRow { op: "a".into(), incoming: true, value: 1_000_000_000, height: Some(100), ..Default::default() },
                crate::live::PastRow { op: "b".into(), value: 2_000_000_000, fee: Some(500_000_000), height: Some(110), height_bound: true, ..Default::default() },
            ],
            ..Default::default()
        }, 0);
        frames(2);
        let lines: Vec<_> = slint::Model::iter(&app.get_all_ops()).collect();
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|line| line.sub.starts_with("From the copy") && line.phase == crate::ui::PaymentPhase::Copied && !line.has_steps));
        assert!(lines.first().is_some_and(|line| line.amount.starts_with("−2.5") && line.block == "—" && line.seen_by == "110"));
        assert!(lines.get(1).is_some_and(|line| line.amount.starts_with("+1") && line.block == "100"));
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
        crate::package01_tests::own_process!("live::modules_apart::tests::balance_sync_tracks_the_search_and_keeps_one_row_on_phone_and_desktop");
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
            // On a phone a finished check is said by the word above the card, and the row gives its place up;
            // on a desktop the row is emptied and keeps its place, so that the buttons do not move
            let done_height = if width == 360 { 0. } else { height };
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
            assert_eq!(row.size().height, done_height);
            facts.state = Some("behind".into());
            facts.selected_height = Some(13);
            refresh(&facts, false);
            assert!(!app.get_verified_good() && !gauge.get_timing());
            // the next block on its way in changes nothing for the owner: the row stays empty
            assert!(app.get_verified_calm() && app.get_verified_chip() == "НОВЫЙ БЛОК");
            assert_eq!(row.size().height, done_height);
            // a wallet that really fell behind says so again
            facts.selected_height = Some(400);
            refresh(&facts, false);
            assert!(!app.get_verified_calm() && app.get_verified_chip() == "ДОГОНЯЕТ", "{}", app.get_verified_chip());
            assert_eq!(row.size().height, height);
            app.hide()?;
        }
        Ok(())
    }

    #[test]
    fn desktop_feed_shows_live_routes_and_keeps_quiet_journals_accessible() -> Result<(), Box<dyn std::error::Error>> {
        crate::package01_tests::own_process!("live::modules_apart::tests::desktop_feed_shows_live_routes_and_keeps_quiet_journals_accessible");
        use crate::ui::{Activity, Commands, Gauge};
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        crate::set_language(&app, "ru");
        app.global::<crate::ui::Settings>().set_side_open(true);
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
            assert!(has(&format!("Добавьте человека или дайте людям найти вас.\nNostr · {route}")), "{route}");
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
        // the parts of the money stand under the amount in the detailed view
        app.global::<crate::ui::Settings>().set_detailed(true);
        crate::live::show_money(&app, Some((7_500_000_000, 0, 0, 0, false)));
        frames(3);
        // With problems listed the header says so instead of the time the check took
        assert!(has("Есть неполадки"));
        assert!(!has("в резерве 0.00") && !has("созревает 0.00"));
        assert!(!has("Переписка · 3"));
        capture("quiet.bmp")?;
        activity.set_contacts(3);
        crate::live::show_money(&app, Some((7_500_000_000, 500_000_000, 250_000_000, 0, false)));
        main.set_size(slint::PhysicalSize::new(1060, 900));
        frames(3);
        assert!(has("в резерве 0.50") && has("созревает 0.25"));
        assert!(has("Переписка · 3"));
        let book = ElementHandle::find_by_element_id(&app, "ConversationCard::people-start").next().ok_or("what to do with no people")?;
        let chat = ElementHandle::find_by_element_id(&app, "Dashboard::flow-conversation").next().ok_or("chat panel")?;
        assert!(book.absolute_position().x >= chat.absolute_position().x);
        assert!(book.absolute_position().x + book.size().width <= chat.absolute_position().x + chat.size().width);
        capture("notices.bmp")?;
        press(&app, "Прошлые уведомления · 0")?;
        frames(2);
        assert_eq!(seen.get(), -1);
        assert_eq!(activity.get_open(), 4);
        press(&app, "Алиса\nНовое сообщение")?;
        assert_eq!(seen.get(), 42);
        activity.set_open(-1);
        app.global::<Settings>().set_notices_muted(true);
        frames(2);
        assert!(!has("Переписка · 3") && has("Прошлые уведомления · 0"));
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
        // the page behind may have a button of the same name; the one in the window over it comes last
        let inside = ElementHandle::find_by_accessible_label(&app, "Найти монеты")
            .filter(|e| matches!(e.accessible_role(), Some(i_slint_backend_testing::AccessibleRole::Button)));
        let inside: Vec<_> = inside.collect();
        inside.last().ok_or("find coins")?.invoke_accessible_default_action();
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
        let deadline = crate::clock::now() + std::time::Duration::from_secs(3);
        loop {
            frames(1);
            if ElementHandle::find_by_element_id(&app, "Dashboard::flow-activity").next()
                .is_some_and(|row| row.absolute_position().y + row.size().height <= bottom + 1.)
            { break; }
            assert!(crate::clock::now() < deadline, "activity must be reachable in a short window");
            crate::clock::sleep(std::time::Duration::from_millis(16));
        }
        assert!(chat.absolute_position().y < button_y);
        assert_eq!(feed_y, feed.absolute_position().y);
        capture("people-scrolled.bmp")?;
        app.hide()?;
        Ok(())
    }

    #[test]
    fn activity_opens_the_named_module_without_consent_or_reading_another_feed() -> Result<(), Box<dyn std::error::Error>> {
        crate::package01_tests::own_process!("live::modules_apart::tests::activity_opens_the_named_module_without_consent_or_reading_another_feed");
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        wire(&app);
        app.set_page(1);
        app.set_live(true);
        crate::set_language(&app, "ru");
        app.global::<crate::ui::Settings>().set_side_open(true);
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
        press(&app, "Прошлые уведомления · 0")?;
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
        // the question is asked in this window, the main one makes the change
        let switched = Rc::new(RefCell::new(Vec::new()));
        let seen = switched.clone();
        check.on_set_module_route(move |id, direct, accepted| seen.borrow_mut().push((id, direct, accepted)));
        let here = window.global::<ConnectionCheck>();
        here.invoke_ask_module(5, false);
        assert!(here.get_reviewing() && !check.get_reviewing() && switched.borrow().is_empty());
        here.invoke_cancel_review();
        here.invoke_set_module_route(5, false, false);
        assert_eq!(switched.take(), vec![(5, false, false)]);
        app.invoke_cover(true);
        a.invoke_network_center(2);
        assert!(!check.get_center_open() && !called.get());
        app.invoke_cover(false);
        close_all();
        Ok(())
    }

    /// "Board and exchange" on the main page of a computer. The
    /// window opens, every part of it is drawn while the timer brings the two
    /// windows together, and nothing in it stops the wallet.
    #[test]
    fn board_and_exchange_opens_and_every_part_draws() -> Result<(), Box<dyn std::error::Error>> {
        crate::package01_tests::own_process!("live::modules_apart::tests::board_and_exchange_opens_and_every_part_draws");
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
        for (_sheet, set) in [
            ("sign in", (|a: &Marketplace<'_>| a.set_login_open(true)) as fn(&Marketplace<'_>)),
            ("how it works", |a| { a.set_login_open(false); a.set_explain_open(true); }),
            ("terminal", |a| { a.set_explain_open(false); a.set_exchange_open(true); }),
        ] {
            set(&a);
            frames(8);
        }
        a.set_exchange_open(false);
        a.set_modules_open(false);
        frames(5);
        assert!(apart().is_none() && !m.get_apart_open());
        // and once more, as a second press does
        // The window of its own is the board's
        if press(&app, "Board and exchange").is_err() { m.set_modules_view(1); m.set_modules_open(true); }
        frames(8);
        assert!(apart().is_some());
        Ok(())
    }

    /// The window of its own is the board alone, and its feed shows
    /// every listing the main window holds. GRINSIGHT_APART_SHOT names a
    /// folder for its pictures.
    #[test]
    fn the_board_window_shows_the_feed() -> Result<(), Box<dyn std::error::Error>> {
        crate::package01_tests::own_process!("live::modules_apart::tests::the_board_window_shows_the_feed");
        use i_slint_backend_testing::ElementHandle;
        slint::platform::set_platform(Box::new(Drawn))?;
        let app = App::new()?;
        super::super::marketplace::wire(&app);
        wire(&app);
        app.global::<crate::ui::Find>().on_matches(|name, part| fly_paycore_board_pipe::lower(&name).contains(fly_paycore_board_pipe::lower(&part).as_str()));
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
        let cards = || ElementHandle::find_by_element_type_name(&window, "ListingCard").count();
        // every listing of the feed, and only the board: no exchange tab here
        assert_eq!(cards(), 3);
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
        assert_eq!(cards(), 3);
        // a search narrows it in the window too
        m.set_category("sell".into());
        frames(6);
        assert_eq!(cards(), 1);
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
        crate::package01_tests::own_process!("live::modules_apart::tests::the_modules_window_and_the_main_window_keep_one_state");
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
        a.invoke_choose_scope(true);
        assert!(m.get_others());
        assert_eq!(m.get_feed().row_count(), 0);
        assert_eq!(m.get_feed_state(), "loading");
        a.invoke_choose_scope(false);
        assert!(!m.get_others());
        // and what the wallet sets in the main window comes to the window
        m.set_board_error("busy".into());
        m.set_feed_kept("12 min ago".into());
        sync();
        assert_eq!(a.get_feed_kept(), "12 min ago");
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
        crate::package01_tests::own_process!("live::modules_apart::tests::the_board_window_gets_the_queue_of_new_conversations");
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
        m.set_blocked_count(2);
        sync();
        assert_eq!(a.get_blocked_count(), 2);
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
        assert_eq!(m.get_blocked_count(), 0);
        close_all();
        Ok(())
    }
}
