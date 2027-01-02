//! Puts one `View` into the window, and the notifications the host sent since the last one.

use super::*;

mod feed;
mod host_notes;
mod people;
mod signing;
mod standing;
mod waiting;

pub(crate) use feed::publish;
pub(super) use self::waiting::sent_words;

pub(crate) use self::host_notes::take_notes;

// Keep the original indices for details/retry, even when the first row
// of a day is hidden by the incoming/outgoing filter.
pub(super) fn mark_feed_days(lines: &mut [OpLine]) {
    let mut outgoing_day = SharedString::new();
    let mut incoming_day = SharedString::new();
    let mut contact_day = SharedString::new();
    for line in lines {
        line.continues_contact_day = !line.contact.is_empty() && !line.day.is_empty() && line.day == contact_day;
        if !line.contact.is_empty() {
            contact_day = line.day.clone();
        }
        let last = if line.incoming { &mut incoming_day } else { &mut outgoing_day };
        line.continues_day = !line.day.is_empty() && *last == line.day;
        *last = line.day.clone();
    }
}

/// The journal's own filter, as `seen` of `OpsPage` has it (pages.slint).
fn journal_shows(line: &OpLine, filter: i32, who: &str, query: &str) -> bool {
    let kind = match filter {
        0 => true,
        1 => line.incoming,
        2 => !line.incoming,
        3 => line.cancelled,
        4 => !line.contact.is_empty() && line.contact == who,
        _ => false,
    };
    kind && (query.is_empty() || fly_paycore_board_pipe::lower(&format!("{} {} {} {} {}", line.who, line.sub, line.amount, line.block, line.contact))
        .contains(fly_paycore_board_pipe::lower(query).as_str()))
}

/// Audit 30 A1: whether no earlier line of the day of line `at` is seen
/// under the journal's filter, so that this line names the day. The lines
/// of one day stand together.
pub(super) fn heads_journal_day(lines: &slint::ModelRc<OpLine>, at: usize, filter: i32, who: &str, query: &str) -> bool {
    let Some(line) = lines.row_data(at) else { return false };
    (0..at).rev().map_while(|i| lines.row_data(i).filter(|earlier| earlier.day == line.day))
        .all(|earlier| !journal_shows(&earlier, filter, who, query))
}

use fly_ui_rules::chain::visible_amount;

#[test]
fn checkpoint_unknown_balance_is_not_a_verified_zero() {
    assert!(!visible_amount(0, false, false, false));
    assert!(!visible_amount(0, true, true, true));
    assert!(visible_amount(0, true, false, false));
    assert!(visible_amount(0, false, true, false)); // a new block after a checked zero
    assert!(visible_amount(7, false, false, true)); // previous amount, with a height
}

pub(super) fn apply(app: &App, view: View) {
    apply_with_history_cutoff(app, view, crate::history_hidden());
}

// One consistent visibility boundary for every row in this snapshot.
pub(super) fn apply_with_history_cutoff(app: &App, mut view: View, through: u64) {
    chat_requests::apply_poll(app, view.chat_requests.take());
    if view.history_loaded {
        expire_signed_notice(app, crate::clock::now(), &view.incoming);
    }
    if !view.contacts_known {
        (view.contacts, view.links, view.reach, view.levels, view.automatic, view.claimed) =
            with(|f| (f.contacts.clone(), f.links.clone(), f.reach.clone(), f.levels.clone(), f.automatic.clone(), f.claimed.clone()));
    }
    with(|f| HistoryCache::update(&mut f.history_cache, &mut view));
    app.set_history_stale(!view.history_loaded);
    if let Some(status) = view.connection.clone() {
        connection::update(app, status);
    }
    view.sync.legacy_bridges_unreadable = connection::bridge_import_warning();
    with(|f| steady_chain(&mut f.chain_seen, &mut view.sync, crate::clock::now()));
    if let Some(locked) = view.money_locked { locked_money::apply(app, locked); }
    // A locked wallet reads no blocks, and this is no trouble: the screen stays
    // as it was when the money was locked (ADR-098).
    let coming = signing::step(app, &view) || app.global::<crate::ui::LockedMoney>().get_locked();
    // What the screen says between two finished checks stays as it was.
    let steady = with(|f| f.synced_after.is_some()
        && (coming || between_checks(&view.sync, f.checked_at.map(|at| crate::clock::since(at)), view.signing_wait)));
    if let Some(shared) = view.storage_shared {
        app.set_storage_shared(shared);
    }
    if let Some(short) = view.short_password {
        app.set_short_password(short);
    }
    if let Some(due) = view.words_due {
        words_first::apply(app, due);
    }
    glaux::show(app, view.glaux.as_ref());
    if view.connection.is_some() { glaux::start_once(app, view.glaux.as_ref()); }
    tor_step(app, &view);
    app.set_network(match view.testnet { Some(true) => "TESTNET", Some(false) => "MAINNET", None => tr("NETWORK UNKNOWN", "СЕТЬ НЕ ОПРЕДЕЛЕНА") }.into());
    let (current_balance, searching) = standing::show_balance(app, &view, steady);
    let full = standing::show_address(app, &view);
    standing::show_chain(app, &view, current_balance, searching, coming || steady);
    standing::show_connection(app, &view);
    let now = unix_now();
    let (history_catching_up, payments) = people::chat_payments(app, &view, coming, now);
    let fresh_unread = with(|f| {
        people::keep_choices(app, f, &view, full);
        let waits = feed::show(app, f, &view, through, now, history_catching_up);
        let now = waiting::show(app, f, &view, waits);
        people::show_list(app, f, &mut view, payments, now)
    });
    // the state of the network and the payments above are of the same answer
    crate::center::settle(app);
    super::sheets::read_amounts(app);
    super::till::show(app, &view);
    super::miner::show(app, &view);
    super::deals::show(app, &view);
    // Refresh the second window only after releasing the wallet state.
    address_book::refresh(app);
    if let Some(seen) = fresh_unread {
        notices::contacts(app, &seen);
    }
    notices::grouped::refresh(app, &view);
    apart::read(app);
    if view.contacts_known {
        contact_phrase::compare_when_free(app);
        contact_phrase::pump(app);
    }
    // The groups, once the contacts are known
    if let Some(groups) = view.groups.take() {
        super::groups::show(app, groups);
    }
}

pub(super) use fly_ui_rules::approval::update as update_approvals;
