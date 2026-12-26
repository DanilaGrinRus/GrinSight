//! Deals in a conversation of the board: what was agreed, and which payment
//! of this wallet paid it. The notes are the host's; whether one is paid is
//! read from the wallet's own record of the linked payment each time.
use super::table::{csv, plain, save_table};
use super::*;
use crate::ui::{DealOffer, DealRow, Listing, ListingDraft, Marketplace, SavedSearch};

/// More payments than this are not offered for one deal.
const OFFERED: usize = 6;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Deal {
    id: String,
    number: u32,
    listing: String,
    thread: String,
    title: String,
    terms: String,
    amount: u64,
    pays: bool,
    at: u64,
    payment: Option<String>,
    closed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Search {
    words: String,
    place: String,
    category: String,
    seen: u64,
}

impl Deal {
    fn read(v: &Value) -> Option<Self> {
        Some(Self {
            id: text(v, "id")?,
            number: u32::try_from(v.get("number")?.as_u64()?).ok()?,
            listing: text(v, "listing")?,
            thread: text(v, "thread")?,
            title: foreign_line(&text(v, "title").unwrap_or_default(), 200).text,
            terms: foreign_line(&text(v, "terms").unwrap_or_default(), 500).text,
            amount: v.get("amount")?.as_str()?.parse().ok()?,
            pays: v.get("pays")?.as_bool()?,
            at: v.get("at").and_then(Value::as_u64).unwrap_or_default(),
            payment: text(v, "payment"),
            closed: v.get("closed")?.as_bool()?,
        })
    }
}

/// The owner opened the send window from a deal. Only the payment prepared in
/// that very window becomes the deal's: closing the window forgets this.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Paying {
    deal: String,
    amount: u64,
    /// The contact it goes to, when the conversation told it.
    to: Option<String>,
}

/// What the wallet said last of its payments.
#[derive(Default)]
struct Wallet {
    sends: Vec<SendRow>,
    incoming: Vec<IncomingRow>,
    tip: Option<u64>,
    k_conf: u64,
}

#[derive(Default)]
struct Page {
    deals: Vec<Deal>,
    wallet: Wallet,
    /// The listing and the conversation the deals on screen belong to.
    of: (String, String),
    /// Own listings the owner marked as sold.
    sold: std::collections::BTreeSet<String>,
    searches: Vec<Search>,
    read: bool,
    paying: Option<Paying>,
    /// The deal whose Pay was held back because a payment of its sum exists.
    asked: Option<String>,
    /// The send window on the screen was opened from a deal.
    opened: bool,
    /// Payments prepared for deals and not linked yet: the deal and the payment.
    made: Vec<(String, String)>,
    /// The stored draft, read while the form was already open.
    late_draft: Option<ListingDraft>,
    /// The owner wrote a draft in this session: the stored one is older.
    own_draft: bool,
    /// The title and the text of the listing on its way to the relays.
    sent: Option<(SharedString, SharedString)>,
}

thread_local! {
    static PAGE: RefCell<Page> = RefCell::new(Page::default());
}

fn thread(m: &Marketplace<'_>) -> Option<(String, String)> {
    let of = (m.get_thread_listing().to_string(), m.get_thread_id().to_string());
    (!of.0.is_empty() && !of.1.is_empty()).then_some(of)
}

pub(super) fn clear(app: &App) {
    PAGE.with_borrow_mut(|page| *page = Page::default());
    let m = app.global::<Marketplace>();
    m.set_deals(model(Vec::new()));
    m.set_all_deals(model(Vec::new()));
    m.set_deals_open(false);
    m.set_deals_note(SharedString::new());
    m.set_searches(model(Vec::new()));
    m.set_listing_draft(ListingDraft::default());
    m.set_compose_form(ListingDraft::default());
    m.set_deal_busy(false);
    close_form(&m);
}

fn close_form(m: &Marketplace<'_>) {
    m.set_deal_form(false);
    m.set_deal_linking(SharedString::new());
    m.set_deal_offers(model(Vec::new()));
    m.set_deal_sum(SharedString::new());
    m.set_deal_terms(SharedString::new());
    m.set_deal_error(SharedString::new());
    m.set_deal_said(SharedString::new());
}

/// 0 no payment yet, 1 on its way, 2 in a block, 3 paid, 4 closed with no
/// payment, 5 the linked payment did not come through. "Paid" is said of
/// confirmations in the chain and of nothing less: not of a message, not of
/// a delivery.
fn stage(deal: &Deal, wallet: &Wallet) -> (i32, String) {
    if deal.closed { return (4, tr("Closed with no payment", "Закрыт без оплаты").into()); }
    let Some(payment) = &deal.payment else { return (0, tr("No payment linked yet", "Платёж ещё не привязан").into()) };
    let (height, failed) = if deal.pays {
        let Some(row) = wallet.sends.iter().find(|row| &row.op == payment) else { return unread() };
        if row.kernel_height.is_none() && row.state == "contested" {
            // It may have been paid while the wallet was away.
            return (5, tr("The outcome of this payment is not known yet. Do not pay again.", "Исход этого платежа ещё неизвестен. Не платите повторно.").into());
        }
        (row.kernel_height, given_up(row))
    } else {
        let Some(row) = wallet.incoming.iter().find(|row| &row.slate_id == payment) else { return unread() };
        if let (None, Some(by)) = (row.kernel_height, row.found_by) {
            return if row.found_settled {
                (3, fill(tr("Paid · in the chain by block {}", "Оплачен · в цепи к блоку {}"), &[&crate::sync::spaced(by)]))
            } else {
                (2, tr("In a block, being checked", "В блоке, проверяется").into())
            };
        }
        (row.kernel_height, row.abandoned || row.key_reused || row.session_expired)
    };
    let Some(height) = height else {
        return if failed {
            (5, tr("The linked payment did not come through. Unlink it.", "Привязанный платёж не состоялся. Отвяжите его.").into())
        } else {
            (1, tr("The payment is on its way, not in a block yet", "Платёж в пути, в блоке его ещё нет").into())
        };
    };
    match confirmations(Some(height), wallet.tip) {
        Some(have) if wallet.k_conf > 0 && have >= wallet.k_conf =>
            (3, fill(tr("Paid · block {}", "Оплачен · блок {}"), &[&crate::sync::spaced(height)])),
        Some(have) => (2, fill(tr("In a block · confirmations: {} of {}", "В блоке · подтверждений: {} из {}"),
            &[&have.to_string(), &wallet.k_conf.to_string()])),
        None => (2, tr("In a block, being checked", "В блоке, проверяется").into()),
    }
}

/// The wallet's list does not hold the payment now: nothing is claimed of it.
fn unread() -> (i32, String) {
    (1, tr("The wallet is reading this payment", "Кошелёк читает этот платёж").into())
}

fn row(deal: &Deal, wallet: &Wallet) -> DealRow {
    let (state, words) = stage(deal, wallet);
    DealRow {
        id: deal.id.as_str().into(),
        number: i32::try_from(deal.number).unwrap_or(i32::MAX),
        title: deal.title.as_str().into(),
        terms: deal.terms.as_str().into(),
        amount: amount(deal.amount).into(),
        pays: deal.pays,
        state,
        words: words.into(),
        linked: deal.payment.is_some(),
        made: chat::civil_date(deal.at).into(),
    }
}

/// A payment made from the deal is told at once, before the deal has it.
fn shown(deal: &Deal, page: &Page) -> DealRow {
    let mut row = row(deal, &page.wallet);
    if deal.payment.is_none() && !deal.closed && page.made.iter().any(|(id, _)| *id == deal.id) {
        row.words = being_linked().into();
    }
    row
}

fn being_linked() -> &'static str {
    tr("The payment is made and is being linked to the deal. Do not pay again.", "Платёж создан и привязывается к сделке. Не платите повторно.")
}

fn given_up(row: &SendRow) -> bool {
    matches!(row.state.as_str(), "cancelled" | "dead" | "released" | "contested")
}

/// The send window hands its payment over to the wallet: whether it is made
/// for a deal is settled here, by the sum and the person on the screen.
pub(super) fn sending(value: u64, to: Option<&str>) -> Option<Paying> {
    PAGE.with_borrow_mut(|page| page.paying.take_if(|paying| fits(paying, value, to)))
}

/// Whether the send window was opened by a deal for this sum and person.
pub(super) fn pays_now(value: u64, to: Option<&str>) -> bool {
    PAGE.with_borrow(|page| page.paying.as_ref().is_some_and(|paying| fits(paying, value, to)))
}

fn fits(paying: &Paying, value: u64, to: Option<&str>) -> bool {
    // by hand, or to an address, the window names no contact
    paying.amount == value && (paying.to.is_none() || to.is_none() || paying.to.as_deref() == to)
}

/// Nothing was prepared and the window is still open: the owner may try again.
pub(super) fn not_sent(paying: Option<Paying>) {
    if paying.is_some() { PAGE.with_borrow_mut(|page| page.paying = paying); }
}

pub(super) fn prepared(paying: Option<Paying>, op: &str) {
    if let Some(paying) = paying { PAGE.with_borrow_mut(|page| page.made.push((paying.deal, op.to_owned()))); }
}

/// The send window was closed.
pub(super) fn send_closed() {
    PAGE.with_borrow_mut(|page| page.paying = None);
}

/// A payment made for a deal that the wallet lists by now.
fn ready(made: &[(String, String)], wallet: &Wallet) -> Option<(String, String)> {
    made.iter().find(|(_, op)| wallet.sends.iter().any(|row| &row.op == op)).cloned()
}

/// The person of this conversation, when their card was accepted into the contacts.
fn person(m: &Marketplace<'_>) -> Option<(i32, String)> {
    let card = m.get_thread_card();
    let (_, card) = card.split_once('\n').filter(|(of, _)| *of == m.get_thread_id().as_str())?;
    with(|f| contact_of(card, &f.contacts))
}

/// The contact of this card: its place in the address book and its key. A
/// card names the key as `npub1…`, the address book in hex.
fn contact_of(card: &str, contacts: &[ContactRec]) -> Option<(i32, String)> {
    let key = hex(&crate::contact_card::nostr_public_key(card)?.1);
    let at = contacts.iter().position(|contact| contact.key == key)?;
    Some((i32::try_from(at).ok()?, key))
}

/// The ordinary send window opens with the sum; the payment is checked and
/// signed there as any other.
fn pay(app: &App, id: &str) {
    let m = app.global::<Marketplace>();
    if app.get_page() != 1 || app.get_sheet() != 0 || app.get_sheet_busy() {
        return m.set_deal_error(tr("Close the conversation or the window that is open in the wallet, then press Pay again.",
            "Закройте переписку или окно, открытое в кошельке, и нажмите «Оплатить» снова.").into());
    }
    if PAGE.with_borrow(|page| page.made.iter().any(|(deal, _)| deal == id)) {
        return m.set_deal_error(being_linked().into());
    }
    // An answer lost on the way, or a lock in between, leaves a payment that
    // the deal does not know of: the wallet's own list is asked first.
    let found = PAGE.with_borrow_mut(|page| {
        let alike = page.deals.iter().find(|deal| deal.id == id).is_some_and(|deal| !offers(deal, &page.deals, &page.wallet).is_empty());
        alike && page.asked.replace(id.to_owned()).as_deref() != Some(id)
    });
    if found {
        return m.set_deal_error(tr("The wallet already has a payment of this sum that belongs to no deal. If it is for this deal, link it. If not, press Pay again.",
            "В кошельке уже есть платёж на эту сумму, не привязанный к сделке. Если он за эту сделку, привяжите его. Если нет, нажмите «Оплатить» ещё раз.").into());
    }
    let person = person(&m);
    let Some(sum) = PAGE.with_borrow(|page| page.deals.iter()
        .find(|deal| deal.id == id && deal.pays && deal.payment.is_none() && !deal.closed).map(|deal| deal.amount)) else { return };
    let to = person.as_ref().map(|(_, key)| key.clone());
    match person {
        Some((index, _)) => app.invoke_contact_pay(index),
        None => {
            app.set_sheet_error(SharedString::new());
            app.set_send_to(-1);
            app.set_sheet(1);
        }
    }
    if app.get_sheet() == 1 {
        app.set_send_amount(payment_request::exact(sum).into());
        PAGE.with_borrow_mut(|page| {
            page.paying = Some(Paying { deal: id.to_owned(), amount: sum, to });
            page.opened = true;
            // the next Pay asks anew: this window may leave a payment unheard of
            page.asked = None;
        });
    }
}

/// The payment of a deal is on the main window: a board in a window of its
/// own must not lie over it.
pub(super) fn send_shown(app: &App) -> bool {
    PAGE.with_borrow_mut(|page| {
        page.opened &= app.get_sheet() != 0;
        page.opened
    })
}

/// The other side gets a card with the sum in the ordinary conversation and pays it from there.
fn ask(app: &App, id: &str) {
    let m = app.global::<Marketplace>();
    let Some((_, key)) = person(&m).filter(|(_, key)| payment_request::by_chat(app, key)) else {
        return m.set_deal_error(tr("To ask for the payment, exchange contact cards first: send yours and accept theirs.",
            "Чтобы попросить оплату, сначала обменяйтесь визитками: отправьте свою и примите визитку собеседника.").into());
    };
    let Some(sum) = PAGE.with_borrow(|page| page.deals.iter().find(|deal| deal.id == id && !deal.pays && deal.payment.is_none()).map(|deal| deal.amount))
        else { return };
    if m.get_deal_busy() { return; }
    m.set_deal_error(SharedString::new());
    m.set_deal_busy(true);
    let link = payment_request::ask_link(&payment_request::new_id(&key, sum), sum);
    payment_request::send_line(app, key, link, |app, out| {
        let m = app.global::<Marketplace>();
        m.set_deal_busy(false);
        match out {
            Ok(_) => m.set_deal_said(tr("The request is sent. It is in the conversation with this contact.", "Просьба отправлена. Она в переписке с этим контактом.").into()),
            Err(why) => m.set_deal_error(say_chat(&why).into()),
        }
    });
}

/// The payments of this wallet that could be the one of the deal: the same
/// direction, exactly the same sum, not given up and of no other deal.
fn offers(deal: &Deal, deals: &[Deal], wallet: &Wallet) -> Vec<DealOffer> {
    let free = |id: &str| !id.is_empty() && !deals.iter().any(|other| other.payment.as_deref() == Some(id));
    let when = |made: Option<u64>, height: Option<u64>| match (height, made) {
        (Some(height), _) => fill(tr("in block {}", "в блоке {}"), &[&crate::sync::spaced(height)]),
        (None, Some(made)) => fill(tr("made at block {}, not in a block yet", "создан на блоке {}, в блоке ещё нет"), &[&crate::sync::spaced(made)]),
        (None, None) => tr("not in a block yet", "в блоке ещё нет").into(),
    };
    let mut found: Vec<(u64, DealOffer)> = if deal.pays {
        wallet.sends.iter().filter(|row| row.amount == deal.amount && free(&row.op)
            && !given_up(row))
            .map(|row| (row.made.or(row.kernel_height).unwrap_or(u64::MAX), row.op.clone(), when(row.made, row.kernel_height)))
            .map(offer).collect()
    } else {
        wallet.incoming.iter().filter(|row| row.value == deal.amount && free(&row.slate_id)
            && (row.in_chain() || !row.abandoned && !row.key_reused))
            .map(|row| (row.made.or(row.kernel_height).unwrap_or(u64::MAX), row.slate_id.clone(), when(row.made, row.kernel_height.or(row.found_by))))
            .map(offer).collect()
    };
    found.sort_by_key(|(made, _)| std::cmp::Reverse(*made));
    found.into_iter().take(OFFERED).map(|(_, offer)| offer).collect()
}

fn offer((made, id, words): (u64, String, String)) -> (u64, DealOffer) {
    let short: String = id.chars().take(8).collect();
    (made, DealOffer { words: format!("{words} · {short}…").into(), id: id.into() })
}

fn paint(app: &App) {
    use slint::Model;
    let m = app.global::<Marketplace>();
    PAGE.with_borrow(|page| {
        let rows: Vec<_> = page.deals.iter().map(|deal| shown(deal, page)).collect();
        if m.get_all_deals().iter().ne(rows.iter().cloned()) { m.set_all_deals(model(rows)); }
    });
    let Some(of) = thread(&m) else { return };
    PAGE.with_borrow_mut(|page| {
        if page.of != of {
            page.of.clone_from(&of);
            close_form(&m);
        }
        let rows: Vec<_> = page.deals.iter().filter(|deal| deal.listing == of.0 && deal.thread == of.1)
            .map(|deal| shown(deal, page)).collect();
        if m.get_deals().iter().ne(rows.iter().cloned()) { m.set_deals(model(rows)); }
        let linking = m.get_deal_linking();
        if let Some(deal) = page.deals.iter().find(|deal| deal.id == linking.as_str()) {
            let list = offers(deal, &page.deals, &page.wallet);
            if m.get_deal_offers().iter().ne(list.iter().cloned()) { m.set_deal_offers(model(list)); }
        }
    });
}

/// Each reading of the wallet: the states follow it while a conversation is open.
pub(super) fn show(app: &App, view: &View) {
    let m = app.global::<Marketplace>();
    if thread(&m).is_none() && !m.get_deals_open() && PAGE.with_borrow(|page| page.made.is_empty()) { return; }
    let found = PAGE.with_borrow_mut(|page| {
        page.wallet = Wallet {
            sends: view.sends.clone(),
            incoming: view.incoming.clone(),
            tip: view.history_tip,
            k_conf: view.k_conf,
        };
        ready(&page.made, &page.wallet)
    });
    paint(app);
    if let Some((deal, payment)) = found { link(app, deal, payment); }
}

/// Link the payment the owner made from a deal. It needs no conversation on
/// the screen, and a busy or silent wallet is asked again at the next reading.
fn link(app: &App, deal: String, payment: String) {
    let m = app.global::<Marketplace>();
    if m.get_deal_busy() { return; }
    let Some(client) = client() else { return };
    m.set_deal_busy(true);
    let params = json!({"deal": deal, "payment": payment});
    spawn(app, move || client.call("host.deals.link", params, SLOW), move |app, reply| {
        // Not answered: the payment stays noted, and the deal does not offer
        // to pay once more. A link that was made unheard is seen by `load`.
        let again = reply.as_ref().err().is_some_and(unanswered);
        if !again { PAGE.with_borrow_mut(|page| page.made.retain(|(_, op)| op != &payment)); }
        let told = !again || matches!(&reply, Err(CallError::Rpc { name, .. }) if name == "deal_not_saved");
        if let (Err(why), true) = (&reply, told) { app.global::<Marketplace>().set_deal_error(say_deal(why).into()); }
        load(app);
    });
}

fn unanswered(why: &CallError) -> bool {
    match why {
        CallError::Timeout => true,
        CallError::Rpc { name, .. } => matches!(name.as_str(), "deal_wallet_silent" | "deal_not_saved" | "busy"),
        CallError::Gone => false,
    }
}

/// What the host has linked by now needs no second try.
fn settle(made: &mut Vec<(String, String)>, deals: &[Deal]) {
    made.retain(|(_, op)| !deals.iter().any(|deal| deal.payment.as_deref() == Some(op.as_str())));
}

fn say_deal(err: &CallError) -> String {
    let CallError::Rpc { name, .. } = err else { return say(err) };
    match name.as_str() {
        "deal_unavailable" => tr("The deals could not be read. The wallet and the board work.", "Сделки не удалось прочитать. Кошелёк и доска работают."),
        "deal_not_saved" => tr("The deal could not be saved.", "Сделку не удалось сохранить."),
        "deal_full" => tr("2,000 deals are kept and no more are taken.", "Хранится 2000 сделок, больше не поместится."),
        "deal_other" => tr("This payment belongs to another deal.", "Этот платёж относится к другой сделке."),
        "deal_other_sum" => tr("The sum of this payment is not the sum of the deal.", "Сумма этого платежа не равна сумме сделки."),
        "deal_no_payment" => tr("The wallet has no such payment.", "В кошельке нет такого платежа."),
        "deal_settled" => tr("This deal already has its payment or is closed.", "У этой сделки уже есть платёж, или она закрыта."),
        "deal_wallet_silent" => tr("The wallet did not answer. Try again.", "Кошелёк не ответил. Попробуйте ещё раз."),
        _ => return say(err),
    }.to_string()
}

pub(super) fn load(app: &App) {
    let Some(client) = client() else { return };
    spawn(app, move || {
        let mut told = client.call("host.deals.list", json!({}), QUICK)?;
        loop {
            let before = told.get("next").cloned().unwrap_or_default();
            if before.is_null() { return Ok(told); }
            let mut page = client.call("host.deals.list", json!({"before": before}), QUICK)?;
            if let (Some(rows), Some(more)) = (told.get_mut("deals").and_then(Value::as_array_mut), page.get_mut("deals").and_then(Value::as_array_mut)) {
                rows.append(more);
            }
            if let Some(fields) = told.as_object_mut() { fields.insert("next".into(), page.get("next").cloned().unwrap_or_default()); }
        }
    }, |app, reply: Result<Value, CallError>| {
        let m = app.global::<Marketplace>();
        m.set_deal_busy(false);
        match reply {
            Ok(reply) => {
                let deals = reply.get("deals").and_then(Value::as_array).map(|rows| rows.iter().filter_map(Deal::read).collect());
                let sold = reply.get("sold").and_then(Value::as_array).into_iter().flatten()
                    .filter_map(Value::as_str).map(str::to_owned).collect();
                let first = PAGE.with_borrow_mut(|page| {
                    page.deals = deals.unwrap_or_default();
                    settle(&mut page.made, &page.deals);
                    page.sold = sold;
                    let first = !std::mem::replace(&mut page.read, true);
                    if first { page.searches = searches(&reply); }
                    first
                });
                // read once; what the owner wrote meanwhile is newer than the file
                if first && !PAGE.with_borrow(|page| page.own_draft) {
                    let stored = draft(reply.get("draft"));
                    if m.get_compose() {
                        PAGE.with_borrow_mut(|page| page.late_draft = Some(stored));
                    } else {
                        m.set_listing_draft(stored);
                    }
                }
                show_sold(&m);
                show_searches(&m);
                paint(app);
            }
            Err(why) => m.set_deal_error(say_deal(&why).into()),
        }
    });
}

pub(super) fn publishing(listing: Option<(SharedString, SharedString)>) {
    PAGE.with_borrow_mut(|page| page.sent = listing);
}

/// The relays have the listing: its draft goes, one written since stays.
pub(super) fn published(app: &App) {
    let Some((title, text)) = PAGE.with_borrow_mut(|page| page.sent.take()) else { return };
    let m = app.global::<Marketplace>();
    let draft = m.get_listing_draft();
    if draft.title.trim() == title.trim() && draft.text.trim() == text.trim() { m.invoke_keep_draft(ListingDraft { category: "sell".into(), ..ListingDraft::default() }); }
}

fn is_sold(listing: &str) -> bool {
    PAGE.with_borrow(|page| page.sold.contains(listing))
}

/// The marks and the draft are read once, when the board is first shown.
pub(super) fn ensure(app: &App) {
    if !PAGE.with_borrow(|page| page.read) { load(app); }
}

pub(super) fn show_sold(m: &Marketplace<'_>) {
    use slint::Model;
    let rows = m.get_personal();
    for index in 0..rows.row_count() {
        let Some(mut row) = rows.row_data(index) else { continue };
        let sold = is_sold(&row.id);
        if row.marked_sold != sold {
            row.marked_sold = sold;
            rows.set_row_data(index, row);
        }
    }
}

fn searches(reply: &Value) -> Vec<Search> {
    let line = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    reply.get("searches").and_then(Value::as_array).into_iter().flatten().map(|v| Search {
        words: line(v, "words"), place: line(v, "place"), category: line(v, "category"),
        seen: v.get("seen").and_then(Value::as_u64).unwrap_or_default(),
    }).collect()
}

fn newest(m: &Marketplace<'_>, search: &Search) -> (usize, u64) {
    use slint::Model;
    let wanted = marketplace::Wanted::new(&search.words, &search.place, &search.category);
    m.get_feed().iter().filter(|row| !row.external && row.category != "people" && wanted.fits(row))
        .filter_map(|row| row.created.parse::<u64>().ok())
        .fold((0, search.seen), |(fresh, last), created| (fresh.saturating_add(usize::from(created > search.seen)), last.max(created)))
}

/// How many listings of the feed came since the owner last looked by each search.
pub(crate) fn show_searches(m: &Marketplace<'_>) {
    use slint::Model;
    let rows: Vec<_> = PAGE.with_borrow(|page| page.searches.iter().map(|search| SavedSearch {
        words: search.words.as_str().into(), place: search.place.as_str().into(), category: search.category.as_str().into(),
        fresh: i32::try_from(newest(m, search).0.min(99)).unwrap_or_default(),
    }).collect());
    if m.get_searches().iter().ne(rows.iter().cloned()) { m.set_searches(model(rows)); }
}

fn keep_searches(app: &App) {
    show_searches(&app.global::<Marketplace>());
    let all: Vec<_> = PAGE.with_borrow(|page| page.searches.iter().map(|s|
        json!({"words": s.words, "place": s.place, "category": s.category, "seen": s.seen})).collect());
    note(app, "host.deals.searches", json!({"searches": all}));
}

/// The deals as a table. Keys, messages and the balance are not in it.
fn table(deals: &[Deal], wallet: &Wallet) -> String {
    let head = [tr("Deal No.", "Сделка"), tr("Made (UTC)", "Создан (UTC)"), tr("Listing", "Объявление"), tr("Terms", "Условия"),
        tr("Who pays", "Кто платит"), tr("Sum, GRIN", "Сумма, GRIN"), tr("State", "Состояние"), tr("Payment ID", "Номер платежа")];
    csv(head, deals.iter().map(|deal| {
        let who = if deal.pays { tr("I pay", "Плачу я") } else { tr("I am paid", "Мне платят") };
        [deal.number.to_string(), crate::report_time(deal.at), deal.title.clone(), deal.terms.clone(), who.to_string(),
            plain(deal.amount), stage(deal, wallet).1, deal.payment.clone().unwrap_or_default()]
    }))
}

fn save(app: &App) {
    let m = app.global::<Marketplace>();
    if m.get_deal_busy() { return; }
    #[cfg(not(target_os = "android"))]
    m.set_deals_note(SharedString::new());
    let bytes = PAGE.with_borrow(|page| table(&page.deals, &page.wallet)).into_bytes();
    save_table(app, "grinsight-deals.csv", bytes, |app, busy| app.global::<Marketplace>().set_deal_busy(busy), |app, words| app.global::<Marketplace>().set_deals_note(words));
}

fn draft(value: Option<&Value>) -> ListingDraft {
    let Some(value) = value.filter(|value| value.is_object()) else { return ListingDraft::default() };
    let line = |key: &str| SharedString::from(value.get(key).and_then(Value::as_str).unwrap_or_default());
    ListingDraft {
        title: line("title"), text: line("text"), category: line("category"), price: line("price"), place: line("place"),
        tags: line("tags"), icon: line("icon"), negotiable: value.get("negotiable").and_then(Value::as_bool).unwrap_or(false),
    }
}

fn note(app: &App, method: &'static str, params: Value) {
    let Some(client) = client() else { return };
    spawn(app, move || client.call(method, params, QUICK), |app, reply| {
        if let Err(why) = reply { app.global::<Marketplace>().set_deal_error(say_deal(&why).into()); }
    });
}

/// One change of the deals, then the whole list again.
fn change(app: &App, method: &'static str, params: Value) {
    let m = app.global::<Marketplace>();
    if m.get_deal_busy() || thread(&m).is_none() { return; }
    let Some(client) = client() else { return };
    m.set_deal_error(SharedString::new());
    m.set_deal_busy(true);
    spawn(app, move || client.call(method, params, SLOW), |app, reply| {
        let m = app.global::<Marketplace>();
        match reply {
            Ok(_) => close_form(&m),
            Err(why) => m.set_deal_error(say_deal(&why).into()),
        }
        load(app);
    });
}

fn listing(m: &Marketplace<'_>, id: &str) -> Option<Listing> {
    use slint::Model;
    [m.get_personal(), m.get_feed(), m.get_bookmarks(), m.get_dialogs()].iter()
        .find_map(|rows| rows.iter().find(|row| row.id == id))
}

/// Who pays by the kind of the listing: the side that offers goods or work
/// for GRIN is paid. For a trade the owner chooses.
fn pays_by(category: &str, own: bool) -> bool {
    match category {
        "buy" | "jobs" => own,
        _ => !own,
    }
}

/// The agreement as a line for the other side, sent only by the owner's press.
fn proposal(deal: &Deal) -> String {
    let who = if deal.pays { tr("I pay {} GRIN", "Я плачу {} GRIN") } else { tr("You pay {} GRIN", "Вы платите {} GRIN") };
    let mut line = format!("{} · {}", deal.title, fill(who, &[&amount(deal.amount)]));
    if !deal.terms.is_empty() {
        line.push_str(" · ");
        line.push_str(&deal.terms);
    }
    line
}

pub(crate) fn wire(app: &App) {
    let m = app.global::<Marketplace>();
    m.set_deals_to_file(true);
    {
        let weak = app.as_weak();
        m.on_deals_save(move || { if let Some(app) = weak.upgrade() { save(&app); } });
    }
    let weak = app.as_weak();
    m.on_search_keep(move || {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        let cut = |text: SharedString| text.trim().chars().take(120).collect::<String>();
        let mut search = Search { words: cut(m.get_board_search()), place: cut(m.get_board_place()), category: m.get_category().into(), seen: 0 };
        if search == Search::default() { return; }
        // the whole list is written: it has to be read first
        if !PAGE.with_borrow(|page| page.read) { return load(&app); }
        // what is on screen now has been seen
        search.seen = newest(&m, &search).1;
        let added = PAGE.with_borrow_mut(|page| {
            let known = page.searches.iter().any(|s| (&s.words, &s.place, &s.category) == (&search.words, &search.place, &search.category));
            let add = !known && page.searches.len() < 20;
            if add { page.searches.push(search); }
            add
        });
        if added { keep_searches(&app); }
    });
    let weak = app.as_weak();
    m.on_search_use(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        let Some(search) = PAGE.with_borrow_mut(|page| {
            let search = page.searches.get_mut(usize::try_from(index).ok()?)?;
            search.seen = newest(&m, search).1;
            Some(search.clone())
        }) else { return };
        m.set_board_search(search.words.as_str().into());
        m.set_board_place(search.place.as_str().into());
        m.set_category(search.category.as_str().into());
        keep_searches(&app);
    });
    let weak = app.as_weak();
    m.on_search_drop(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else { return };
        let dropped = PAGE.with_borrow_mut(|page| (index < page.searches.len()).then(|| page.searches.remove(index)).is_some());
        if dropped { keep_searches(&app); }
    });
    let weak = app.as_weak();
    m.on_deals_load(move || {
        let Some(app) = weak.upgrade() else { return };
        paint(&app);
        load(&app);
        refresh(&app);
    });
    let weak = app.as_weak();
    m.on_keep_draft(move |form| {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        if m.get_listing_draft() == form { return; }
        let blank = form.title.trim().is_empty() && form.text.trim().is_empty();
        if blank {
            // a form closed empty does not erase a draft it never showed
            if !PAGE.with_borrow(|page| page.read) { return; }
            if let Some(stored) = PAGE.with_borrow_mut(|page| page.late_draft.take()) { return m.set_listing_draft(stored); }
        } else {
            PAGE.with_borrow_mut(|page| { page.own_draft = true; page.late_draft = None; });
        }
        m.set_listing_draft(if blank { ListingDraft::default() } else { form.clone() });
        let params = if blank { json!({"draft": null}) } else {
            json!({"draft": {"title": form.title.as_str(), "text": form.text.as_str(), "category": form.category.as_str(),
                "price": form.price.as_str(), "negotiable": form.negotiable, "place": form.place.as_str(),
                "tags": form.tags.as_str(), "icon": form.icon.as_str()}})
        };
        note(&app, "host.deals.draft", params);
    });
    let weak = app.as_weak();
    m.on_mark_sold(move |listing, sold| {
        let Some(app) = weak.upgrade() else { return };
        PAGE.with_borrow_mut(|page| if sold { page.sold.insert(listing.to_string()) } else { page.sold.remove(listing.as_str()) });
        show_sold(&app.global::<Marketplace>());
        note(&app, "host.deals.mark", json!({"listing": listing.as_str(), "sold": sold}));
    });
    let weak = app.as_weak();
    m.on_deal_start(move || {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        close_form(&m);
        if let Some(listing) = listing(&m, &m.get_thread_listing()) {
            m.set_deal_sum(listing.price);
            m.set_deal_pays(pays_by(&listing.category, listing.own));
        }
        m.set_deal_form(true);
    });
    let weak = app.as_weak();
    m.on_deal_make(move || {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        let Some((listing, thread)) = thread(&m) else { return };
        let sum = match parse_amount(&m.get_deal_sum()) {
            Ok(sum) if sum > 0 => sum,
            Ok(_) => return m.set_deal_error(tr("Enter the sum of the deal.", "Укажите сумму сделки.").into()),
            Err(why) => return m.set_deal_error(amount_error(why).into()),
        };
        let terms = m.get_deal_terms().trim().replace(['\n', '\r', '\t'], " ");
        if terms.chars().count() > 500 {
            return m.set_deal_error(tr("The terms are longer than 500 characters.", "Условия длиннее 500 знаков.").into());
        }
        let title: String = m.get_thread_title().trim().replace(['\n', '\r', '\t'], " ").chars().take(200).collect();
        change(&app, "host.deals.make", json!({"listing": listing, "thread": thread, "title": title, "terms": terms,
            "amount": sum.to_string(), "pays": m.get_deal_pays()}));
    });
    let weak = app.as_weak();
    m.on_deal_action(move |action, id, payment| {
        let Some(app) = weak.upgrade() else { return };
        let m = app.global::<Marketplace>();
        match action.as_str() {
            // the payments that fit are looked for in the wallet, the owner picks one
            "choose" => {
                close_form(&m);
                m.set_deal_linking(id);
                paint(&app);
                refresh(&app);
            }
            "link" => change(&app, "host.deals.link", json!({"deal": id.as_str(), "payment": payment.as_str()})),
            "unlink" => change(&app, "host.deals.unlink", json!({"deal": id.as_str()})),
            "close" => change(&app, "host.deals.close", json!({"deal": id.as_str()})),
            "pay" => { m.set_deal_error(SharedString::new()); pay(&app, &id); }
            "ask" => ask(&app, &id),
            "open" => {
                let Some(deal) = PAGE.with_borrow(|page| page.deals.iter().find(|deal| deal.id == id.as_str()).cloned()) else { return };
                m.set_deals_open(false);
                m.invoke_thread_open(deal.listing.into(), deal.title.into());
                marketplace::select_thread(&app, &deal.thread);
            }
            "say" => {
                let Some(line) = PAGE.with_borrow(|page| page.deals.iter().find(|deal| deal.id == id.as_str()).map(proposal)) else { return };
                let draft = m.get_thread_draft();
                let text: SharedString = if draft.trim().is_empty() { line.into() } else { format!("{draft} {line}").into() };
                m.set_thread_draft(text.clone());
                m.invoke_edit_reply(text);
            }
            _ => {}
        }
    });
}

/// Made-up deals and payments for pictures and layout tests.
#[cfg(test)]
pub(crate) fn sample(app: &App, deals: &Value, sends: &Value, tip: u64) {
    let wallet = Wallet {
        sends: sends.as_array().into_iter().flatten().map(|row| SendRow {
            op: text(row, "op").unwrap_or_default(),
            state: text(row, "state").unwrap_or_default(),
            amount: row.get("amount").and_then(Value::as_u64).unwrap_or_default(),
            made: row.get("made").and_then(Value::as_u64),
            kernel_height: row.get("height").and_then(Value::as_u64),
            ..SendRow::default()
        }).collect(),
        incoming: Vec::new(),
        tip: Some(tip),
        k_conf: 10,
    };
    PAGE.with_borrow_mut(|page| {
        page.deals = deals.as_array().into_iter().flatten().filter_map(Deal::read).collect();
        page.wallet = wallet;
        page.read = true;
    });
    paint(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A payment whose link was not answered keeps the deal from asking for money again.
    #[test]
    fn a_payment_not_linked_yet_is_told_and_tried_again() {
        let refused = |name: &str| CallError::Rpc { code: -32050, name: name.into(), message: String::new() };
        assert!(unanswered(&CallError::Timeout) && unanswered(&refused("busy")) && unanswered(&refused("deal_wallet_silent")));
        assert!(!unanswered(&refused("deal_other_sum")) && !unanswered(&CallError::Gone));
        let mut page = Page { deals: vec![deal("one", true, None), deal("two", true, None)], made: vec![("one".into(), "op".into())], ..Page::default() };
        let words = |page: &Page, at: usize| page.deals.get(at).map(|deal| shown(deal, page).words.to_string());
        assert_eq!(words(&page, 0).as_deref(), Some(being_linked()));
        assert_ne!(words(&page, 1).as_deref(), Some(being_linked()));
        page.deals = vec![deal("one", true, Some("op"))];
        settle(&mut page.made, &page.deals);
        assert!(page.made.is_empty(), "linked by the request that was not answered");
    }

    fn deal(id: &str, pays: bool, payment: Option<&str>) -> Deal {
        Deal { id: id.into(), title: "Bike".into(), amount: 5_000_000_000, pays, payment: payment.map(str::to_owned), ..Deal::default() }
    }

    fn send(op: &str, state: &str, amount: u64, height: Option<u64>) -> SendRow {
        SendRow { op: op.into(), state: state.into(), amount, kernel_height: height, made: Some(90), ..SendRow::default() }
    }

    #[test]
    fn only_confirmations_in_the_chain_pay_a_deal() {
        let mut wallet = Wallet { sends: vec![send("o1", "finalized", 5_000_000_000, None)], incoming: Vec::new(), tip: Some(100), k_conf: 10 };
        let paid = deal("a", true, Some("o1"));
        assert_eq!(stage(&deal("b", true, None), &wallet).0, 0);
        assert_eq!(stage(&paid, &wallet).0, 1, "signed and sent is not paid");
        for (height, tip, state) in [(95, Some(100), 2), (91, Some(100), 3), (91, None, 2), (101, Some(100), 2)] {
            wallet.sends = vec![send("o1", "confirmed", 5_000_000_000, Some(height))];
            wallet.tip = tip;
            assert_eq!(stage(&paid, &wallet).0, state, "{height} {tip:?}");
        }
        // the block was taken back: the deal is not paid any more
        wallet.sends = vec![send("o1", "finalized", 5_000_000_000, None)];
        assert_eq!(stage(&paid, &wallet).0, 1);
        wallet.sends = vec![send("o1", "cancelled", 5_000_000_000, None)];
        assert_eq!(stage(&paid, &wallet).0, 5);
        let ended = stage(&paid, &wallet).1;
        wallet.sends = vec![send("o1", "contested", 5_000_000_000, None)];
        let (state, words) = stage(&paid, &wallet);
        assert!(state == 5 && words != ended, "not said to have failed: {words}");
        // the block of a received payment passed while the wallet was away
        let taken = deal("d", false, Some("i1"));
        for (settled, state) in [(false, 2), (true, 3)] {
            wallet.incoming = vec![IncomingRow { value: 5_000_000_000, slate_id: "i1".into(), abandoned: true,
                found_by: Some(90), found_settled: settled, ..IncomingRow::default() }];
            assert_eq!(stage(&taken, &wallet).0, state);
        }
        assert_eq!(offers(&deal("e", false, None), &[], &wallet).len(), 1, "it can still be linked");
        wallet.sends.clear();
        assert_eq!(stage(&paid, &wallet).0, 1, "a list without the payment says nothing against it");
        assert_eq!(stage(&Deal { closed: true, ..deal("c", true, None) }, &wallet).0, 4);
    }

    /// The card names the key in another form than the address book does.
    #[test]
    fn the_person_of_a_deal_is_found_by_the_card() -> crate::checked::TestResult {
        use crate::checked::Checked;
        const ANNA: &str = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";
        const BORIS: &str = "npub1ccz8l9zpa47k6vz9gphftsrumpw80rjt3nhnefat4symjhrsnmjs38mnyd";
        let contact = |npub: &str| -> crate::checked::TestResult<ContactRec> {
            Ok(ContactRec { key: hex(&crate::contact_card::nostr_public_key(npub).checked()?.1), npub: npub.into(),
                shown: String::new(), raw_name: String::new(), glaux: false, channel_active: true, needs_signed_invite: false,
                glaux_route: Default::default(), address: None, checked: false, phrase: contact_phrase::Phrase::Idle })
        };
        let book = [contact(BORIS)?, contact(ANNA)?];
        let anna = book.get(1).checked()?.key.clone();
        assert_eq!(contact_of(ANNA, &book), Some((1, anna)));
        assert_eq!(contact_of("npub1broken", &book), None);
        assert_eq!(contact_of(ANNA, book.get(..1).checked()?), None, "the card is not in the address book");
        Ok(())
    }

    #[test]
    fn a_payment_is_offered_to_one_deal_of_its_sum_and_side() {
        let deals = [deal("a", true, Some("o1")), deal("b", true, None), deal("c", false, None)];
        let wallet = Wallet {
            sends: vec![send("o1", "confirmed", 5_000_000_000, Some(95)), send("o2", "finalized", 5_000_000_000, None),
                send("o3", "finalized", 5_000_000_001, None), send("o4", "cancelled", 5_000_000_000, None)],
            incoming: vec![IncomingRow { value: 5_000_000_000, slate_id: "i1".into(), ..IncomingRow::default() },
                IncomingRow { value: 5_000_000_000, slate_id: "i2".into(), abandoned: true, ..IncomingRow::default() }],
            tip: Some(100), k_conf: 10,
        };
        let ids = |deal: &Deal| offers(deal, &deals, &wallet).into_iter().map(|offer| offer.id.to_string()).collect::<Vec<_>>();
        assert_eq!(deals.get(1).map(ids), Some(vec!["o2".to_string()]));
        assert_eq!(deals.get(2).map(ids), Some(vec!["i1".to_string()]));
    }

    /// Only the payment prepared in the window the deal opened is the deal's.
    #[test]
    fn a_deal_takes_only_the_payment_prepared_in_its_own_window() {
        let arm = |to: Option<&str>| PAGE.with_borrow_mut(|page| page.paying = Some(Paying { deal: "a".into(), amount: 5, to: to.map(str::to_owned) }));
        PAGE.with_borrow_mut(|page| *page = Page::default());
        arm(None);
        send_closed();
        assert_eq!(sending(5, None), None, "the window was closed: a later payment of this sum is another one");
        arm(Some("k1"));
        assert_eq!(sending(6, Some("k1")), None, "another sum");
        assert_eq!(sending(5, Some("k2")), None, "another person");
        assert!(sending(5, None).is_some(), "handed over by hand, it is still the payment of the deal");
        arm(Some("k1"));
        let taken = sending(5, Some("k1"));
        assert!(taken.is_some() && sending(5, Some("k1")).is_none(), "one payment for one press");
        not_sent(taken);
        prepared(sending(5, Some("k1")), "o1");
        let made = PAGE.with_borrow(|page| page.made.clone());
        assert_eq!(made, [("a".to_string(), "o1".to_string())]);
        let mut wallet = Wallet { sends: vec![send("o0", "prepared", 5, None)], ..Wallet::default() };
        assert_eq!(ready(&made, &wallet), None, "the wallet does not list it yet");
        wallet.sends.push(send("o1", "prepared", 5, None));
        assert_eq!(ready(&made, &wallet), made.first().cloned());
        PAGE.with_borrow_mut(|page| *page = Page::default());
    }

    #[test]
    fn the_file_of_deals_holds_no_formula_and_no_more_than_the_deals() {
        let mut paid = deal("a", true, Some("o1"));
        paid.title = "=SUM(1)".into();
        paid.terms = "a \"b\"; c".into();
        let wallet = Wallet { sends: vec![send("o1", "confirmed", 5_000_000_000, Some(91))], incoming: Vec::new(), tip: Some(100), k_conf: 10 };
        let text = table(&[paid], &wallet);
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains("\"'=SUM(1)\"") && text.contains("\"a \"\"b\"\"; c\"") && text.contains("\"o1\""), "{text}");
    }

    #[test]
    fn the_side_that_pays_follows_the_listing() {
        for (category, own, pays) in [("sell", true, false), ("sell", false, true), ("services", false, true), ("buy", true, true),
            ("buy", false, false), ("jobs", true, true), ("jobs", false, false)] {
            assert_eq!(pays_by(category, own), pays, "{category} {own}");
        }
    }
}
