//! Finding a person by name on the board, and being found there. One presses
//! "Add", the other "Accept": the cards and the conversation behind them are
//! the host's work, see `board/people.rs` there.

use super::*;
use crate::ui::{Listing, Marketplace, Meet, People, PersonFound};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

/// The hashtag of a contact whose wallet reads a link for one person.
pub(super) const READS_LINKS: &str = "grinsightlink";

/// A person who pressed "Add" at the owner's name.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Ask {
    pub(super) listing: String,
    pub(super) thread: String,
    message: String,
    pub(super) name: String,
    /// Accepted already, but the owner's card may not have gone.
    pub(super) again: bool,
    /// A link for one person: it brings every key, and the rest is done by the ordinary way of adding.
    link: Option<String>,
}

#[derive(Default)]
struct Finding {
    people: Vec<Listing>,
    /// How far each asked person is, by listing, as the host says.
    asked: BTreeMap<String, String>,
    /// Pressed while the board was not ready: asked as soon as it is.
    wanted: Vec<String>,
    /// The owner's word to be found, or not, that is not carried out yet.
    wish: Option<bool>,
    tried_at: u64,
    /// The owner's own contact on the board: its listing, how far it is, and the name that stands there.
    contact: Option<(String, String, String)>,
    /// Cards back that were taken, or could not be: not tried twice.
    taken: BTreeSet<String>,
    /// The links given to found people, by listing: which one, and whether it was used.
    links: BTreeMap<String, (String, bool)>,
    /// What the name is asked for: the listing of a person, or being found.
    naming: Option<String>,
    /// The person whose question waits for the owner's name.
    answering: Option<Ask>,
}

thread_local! {
    static FINDING: RefCell<Finding> = RefCell::new(Finding::default());
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str { value.get(key).and_then(Value::as_str).unwrap_or_default() }

fn id(value: &Value, key: &str) -> Option<String> { hex32(text(value, key)).map(|_| text(value, key).to_owned()) }

fn asks(value: &Value) -> Vec<Ask> {
    value.get("asks").and_then(Value::as_array).into_iter().flatten().take(16).filter_map(|row| Some(Ask {
        listing: id(row, "id")?, thread: id(row, "thread")?, message: id(row, "message")?,
        name: Some(foreign_line(text(row, "name"), 40).text).filter(|name| !name.is_empty())?,
        again: row.get("again").and_then(Value::as_bool) == Some(true),
        link: Some(text(row, "link")).filter(|link| !link.is_empty() && link.len() <= crate::contact_card::LINK_MAX).map(str::to_owned),
    })).collect()
}

/// The name people know the owner by; `None` while the wallet's own number stands there.
fn chosen_name(app: &App) -> Option<String> {
    let name = app.global::<crate::ui::Settings>().get_card_name();
    crate::card_name_kept(name.as_str()).filter(|name| !crate::is_random_card_name(name)).map(str::to_owned)
}

/// The saved contact whose name reads like this one. It may be the same person
/// or a stranger who took the name: the key on the board is not the one of letters.
pub(super) fn contact_named_alike(contacts: &[ContactRec], name: &str) -> Option<String> {
    let wanted = fly_paycore_board_pipe::name_as_read(name);
    if wanted.is_empty() { return None; }
    contacts.iter().find(|c| fly_paycore_board_pipe::name_as_read(&c.raw_name) == wanted).map(|c| c.shown.clone())
}

/// What is said under a found person before "Add": a name the owner knows, or
/// one that several people have. The latter once, under the first of them.
fn caution(people: &[Listing], at: usize, state: &str, contacts: &[ContactRec]) -> String {
    let Some(row) = people.get(at).filter(|_| state != "added") else { return String::new() };
    if let Some(known) = contact_named_alike(contacts, &row.title) {
        return fill(tr("“{}” is in your contacts already. This may be another person: ask yours before you pay.",
            "«{}» уже есть в ваших контактах. Это может быть другой человек: спросите своего, прежде чем платить."), &[&known]);
    }
    let read = |row: &Listing| fly_paycore_board_pipe::name_as_read(&row.title);
    let name = read(row);
    let mut same = people.iter().enumerate().filter(|(_, other)| read(other) == name).map(|(i, _)| i);
    if same.next() == Some(at) && same.next().is_some() {
        return tr("Several people go by this name. Ask yours for a link: it leads only to them.", "Под этим именем несколько человек. Попросите у своего ссылку: она ведёт только к нему.").into();
    }
    String::new()
}

/// What the host says of people, with every status of the board.
pub(super) fn apply(app: &App, status: &Value) {
    let people = status.get("people").unwrap_or(&Value::Null);
    let fresh = asks(people);
    if with(|f| std::mem::replace(&mut f.board_asks, fresh.clone()) != fresh) { refresh(app); }
    let answers = FINDING.with_borrow_mut(|f| {
        // the board is off: nobody of it can be asked
        if status.is_null() { f.people.clear(); f.wanted.clear(); }
        f.asked = people.get("asked").and_then(Value::as_array).into_iter().flatten().take(200)
            .filter_map(|row| Some((id(row, "id")?, text(row, "state").to_owned()))).collect();
        f.contact = people.get("contact").and_then(|c| Some((id(c, "id")?, text(c, "state").to_owned(), text(c, "name").to_owned())));
        people.get("answers").and_then(Value::as_array).into_iter().flatten().take(16)
            .filter_map(|row| Some((id(row, "id")?, id(row, "thread")?, id(row, "message")?)))
            .find(|(_, _, message)| f.taken.insert(message.clone()))
    });
    // The owner asked this person, so the answer is taken without another question.
    if let Some((listing, thread, message)) = answers {
        call(app, "host.board.accept_card", json!({"id":listing, "thread":thread, "message_id":message}), |app, reply| {
            if let Ok(reply) = reply { added(app, &reply); }
        });
    }
    // Wallet restored or moved: the window made up a number, but people know the owner by this name.
    if let Some(name) = FINDING.with_borrow(|f| f.contact.as_ref().filter(|(_, state, _)| state != "leaving").map(|(_, _, name)| name.clone())) {
        marketplace::take_the_name(app, &name);
    }
    carry_out(app);
    show(app);
}

pub(super) fn clear(app: &App) {
    FINDING.with_borrow_mut(|f| *f = Finding::default());
    with(|f| f.board_asks.clear());
    show(app);
}

fn call(app: &App, method: &'static str, params: Value, then: impl FnOnce(&App, Result<Value, CallError>) + Send + 'static) {
    let Some(client) = client() else { return };
    // a signed card is made and proven, which takes longer than a question to the board
    let time = if method.starts_with("host.contact_v2.") { SLOW } else { QUICK };
    spawn(app, move || client.call(method, params, time), move |app, reply| {
        then(app, reply);
        marketplace::tick(app);
    });
}

fn added(app: &App, reply: &Value) {
    if reply.get("added").and_then(Value::as_bool) == Some(true) { contact_phrase::after_add(app, text(reply, "key").to_owned()); }
    refresh(app);
}

/// The next thing the owner asked for that the board can do now: one at a time.
fn carry_out(app: &App) {
    let m = app.global::<Marketplace>();
    if !m.get_board_enabled() || m.get_board_phase() != "ready" || m.get_board_busy() { return; }
    let Some(name) = chosen_name(app) else { return };
    let time = chat::unix_now();
    enum Next { Ask(String), Publish, Retry(String), Withdraw(String) }
    let next = FINDING.with_borrow_mut(|f| {
        if !f.wanted.is_empty() { return Some(Next::Ask(f.wanted.remove(0))); }
        let state = f.contact.as_ref().map(|(id, state, _)| (id.clone(), state.clone()));
        if match (f.wish, &state) {
            (Some(true), Some((_, state))) => state == "on",
            (Some(false), None) => true,
            _ => false,
        } { f.wish = None; }
        let wish = f.wish?;
        // no relay took it: once more, but not in every status
        if time.saturating_sub(f.tried_at) < 30 { return None; }
        f.tried_at = time;
        match (wish, state) {
            (true, None) => Some(Next::Publish),
            (true, Some((id, state))) if state == "unsent" => Some(Next::Retry(id)),
            (false, Some((id, _))) => Some(Next::Withdraw(id)),
            _ => None,
        }
    });
    match next {
        Some(Next::Ask(listing)) => {
            let reads_links = FINDING.with_borrow(|f| f.people.iter().any(|row| row.id.as_str() == listing && row.reads_links));
            if !reads_links { return give(app, listing, json!({"name":name})); }
            call(app, "host.contact_v2.share", json!({"purpose":"link", "name":name}), move |app, reply| {
                let reply = reply.unwrap_or(Value::Null);
                match (text(&reply, "state"), text(&reply, "link")) {
                    ("ready", link) if !link.is_empty() => {
                        FINDING.with_borrow_mut(|f| f.links.insert(listing.clone(), (text(&reply, "id").to_owned(), false)));
                        give(app, listing, json!({"link":link}));
                    }
                    // the time of the network is not known yet: a little later
                    ("time", _) => FINDING.with_borrow_mut(|f| f.wanted.push(listing)),
                    // a link cannot be made here now: the plain card still brings the two together
                    _ => {
                        let name = crate::card_name(app);
                        give(app, listing, json!({"name":name.as_str()}));
                    }
                }
            });
        }
        Some(Next::Publish) => {
            let locale = app.global::<crate::ui::Settings>().get_language();
            call(app, "host.board.publish", json!({
                "title":name, "text":name, "category":"people", "price":null, "location":null, "tags":[],
                "locale":locale.as_str(), "notifications":true,
            }), told);
        }
        Some(Next::Retry(id)) => call(app, "host.board.retry", json!({"id":id}), told),
        Some(Next::Withdraw(id)) => call(app, "host.board.withdraw", json!({"id":id}), told),
        None => {}
    }
}

fn give(app: &App, listing: String, mut params: Value) {
    if let Some(fields) = params.as_object_mut() { fields.insert("id".into(), listing.as_str().into()); }
    call(app, "host.board.contact_card", params, move |_, reply| {
        let busy = matches!(&reply, Err(CallError::Rpc { name, .. }) if name == "board_busy" || name == "board_offline");
        if busy { FINDING.with_borrow_mut(|f| f.wanted.push(listing)); }
    });
}

/// A link that was used says that the person accepted.
pub(super) fn links_used(app: &App, requests: &Value) {
    let used: BTreeSet<&str> = requests.get("cards").and_then(Value::as_array).into_iter().flatten()
        .filter(|card| card.get("used").and_then(Value::as_u64).is_some_and(|used| used > 0))
        .filter_map(|card| card.get("id").and_then(Value::as_str)).collect();
    let changed = FINDING.with_borrow_mut(|f| {
        let mut changed = false;
        for (id, done) in f.links.values_mut() {
            if !*done && used.contains(id.as_str()) { *done = true; changed = true; }
        }
        changed
    });
    if changed { show(app); }
}

/// A refusal that will not pass by itself ends the wish and is said.
fn told(app: &App, reply: Result<Value, CallError>) {
    let Err(CallError::Rpc { name, .. }) = &reply else { return };
    if matches!(name.as_str(), "board_busy" | "board_offline") { return; }
    FINDING.with_borrow_mut(|f| f.wish = None);
    app.global::<Meet>().set_error(tr("The board did not take it. Try again in a minute.", "Доска не приняла. Повторите через минуту.").into());
}

pub(super) fn set_people(app: &App, people: Vec<Listing>) {
    FINDING.with_borrow_mut(|f| f.people = people);
    show(app);
}

fn show(app: &App) {
    let contacts = with(|f| f.contacts.clone());
    let (rows, findable, name) = FINDING.with_borrow(|f| {
        let rows: Vec<PersonFound> = f.people.iter().enumerate().map(|(at, row)| {
            let state: SharedString = if f.links.get(row.id.as_str()).is_some_and(|(_, used)| *used) { "added".into() } else if f.wanted.iter().any(|id| *id == row.id.as_str()) { "waiting".into() }
                else { f.asked.get(row.id.as_str()).map_or_else(Default::default, |state| state.as_str().into()) };
            PersonFound {
            note: caution(&f.people, at, &state, &contacts).into(),
            id: row.id.clone(), name: row.title.clone(),
            words: Some(&row.description).filter(|words| **words != row.title && !words.is_empty()).unwrap_or(&row.place).clone(),
            state,
        } }).collect();
        let state = f.contact.as_ref().map_or("", |(_, state, _)| state.as_str());
        let findable = match (f.wish, state) {
            (Some(true), _) => "working",
            (Some(false), _) | (None, "leaving") => "leaving",
            (None, "") => "",
            (None, _) => "on",
        };
        (rows, findable, f.contact.as_ref().map(|(_, _, name)| foreign_line(name, 40).text).unwrap_or_default())
    });
    let people = app.global::<People>();
    if !people.get_found().iter().eq(rows.iter().cloned()) { people.set_found(crate::model(rows)); }
    let meet = app.global::<Meet>();
    meet.set_findable(findable.into());
    meet.set_found_as(name.into());
}

/// The name is needed once, before anybody sees it.
fn named(app: &App, purpose: &str) -> bool {
    if chosen_name(app).is_some() { return true; }
    FINDING.with_borrow_mut(|f| f.naming = Some(purpose.to_owned()));
    let meet = app.global::<Meet>();
    meet.set_error(SharedString::new());
    meet.set_purpose("name".into());
    meet.set_view(1);
    meet.set_open(true);
    false
}

/// "Done" under the name: it is kept, and what waited for it goes on.
pub(super) fn name_given(app: &App, name: &str) {
    let meet = app.global::<Meet>();
    let Some(name) = crate::card_name_kept(name).filter(|name| !crate::is_random_card_name(name)) else {
        return meet.set_error(tr("Choose a name people will know you by.", "Укажите имя, по которому вас узнают.").into());
    };
    let settings = app.global::<crate::ui::Settings>();
    settings.set_card_name(name.into());
    settings.invoke_save();
    match FINDING.with_borrow_mut(|f| f.naming.take()).as_deref() {
        Some("") => { meet.set_view(0); find_me(app, true); }
        Some("-") => {
            meet.set_open(false);
            if let Some(ask) = FINDING.with_borrow_mut(|f| f.answering.take()) { answer(app, ask, true); }
        }
        Some(listing) => { meet.set_open(false); add(app, listing); }
        None => meet.set_view(0),
    }
}

fn find_me(app: &App, on: bool) {
    if on && !named(app, "") { return; }
    app.global::<Meet>().set_error(SharedString::new());
    FINDING.with_borrow_mut(|f| { f.wish = Some(on); f.tried_at = 0; });
    carry_out(app);
    show(app);
}

fn add(app: &App, listing: &str) {
    if hex32(listing).is_none() || !named(app, listing) { return; }
    FINDING.with_borrow_mut(|f| if f.wanted.len() < 16 && !f.wanted.iter().any(|id| id == listing) { f.wanted.push(listing.to_owned()); });
    show(app);
    carry_out(app);
}

/// The owner's answer to somebody who asked.
pub(super) fn answer(app: &App, ask: Ask, yes: bool) {
    if !yes {
        call(app, "host.board.decline_thread", json!({"id":ask.listing, "thread":ask.thread, "confirmed":true}), not_gone);
        return;
    }
    if let Some(link) = ask.link {
        // the name goes on the owner's signed card, so it is chosen first
        if !named(app, "-") {
            FINDING.with_borrow_mut(|f| f.answering = Some(Ask { link: Some(link), ..ask }));
            return;
        }
        let done = json!({"id":ask.listing, "thread":ask.thread, "message_id":ask.message});
        call(app, "host.contact_v2.add", json!({"link":link, "confirm_add":true, "introduce":true, "name":crate::card_name(app).as_str()}), move |app, reply| {
            if reply.as_ref().is_ok_and(|reply| reply.get("added").and_then(Value::as_bool) == Some(true)) {
                refresh(app);
                call(app, "host.board.done", done, |_, _| ());
            } else {
                app.set_wait_note(tr("The person was not added. Try again in a minute.", "Человек не добавлен. Повторите через минуту.").into());
            }
        });
        return;
    }
    let name = crate::card_name(app);
    call(app, "host.board.answer_ask", json!({"id":ask.listing, "thread":ask.thread, "message_id":ask.message, "name":name.as_str()}), |app, reply| {
        if let Ok(reply) = &reply { added(app, reply); }
        not_gone(app, reply);
    });
}

fn not_gone(app: &App, reply: Result<Value, CallError>) {
    if reply.is_err() {
        app.set_wait_note(tr("The board is not connected yet. Try again in a minute.", "Доска ещё не подключилась. Повторите через минуту.").into());
    }
}

/// A card is asked about at the top of the window: the board does not tell of it once more.
pub(super) fn is_asked(event: &Value) -> bool {
    text(event, "kind") == "contact_card" && FINDING.with_borrow(|f| {
        let listing = text(event, "listing");
        f.asked.contains_key(listing) || f.contact.as_ref().is_some_and(|(id, _, _)| id == listing)
    })
}

pub(super) fn wire(app: &App) {
    let people = app.global::<People>();
    let weak = app.as_weak();
    people.on_add(move |listing| { if let Some(app) = weak.upgrade() { add(&app, &listing); } });
    let weak = app.as_weak();
    app.global::<Meet>().on_look(move || { if let Some(app) = weak.upgrade() { marketplace::book_people(&app, false); } });
    let weak = app.as_weak();
    app.global::<Meet>().on_find_me(move |on| { if let Some(app) = weak.upgrade() { find_me(&app, on); } });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_questions_are_read() {
        let (a, b, c) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
        let read = asks(&json!({"asks":[
            {"id":a, "thread":b, "message":c, "name":"Boris", "again":false},
            {"id":"short", "thread":b, "message":c, "name":"Boris"},
            {"id":a, "thread":b, "message":c, "name":""},
        ]}));
        assert_eq!(read.len(), 1);
        assert_eq!(read.first().map(|ask| (ask.name.as_str(), ask.again, ask.link.is_none())), Some(("Boris", false, true)));
        assert!(asks(&Value::Null).is_empty(), "a host of an earlier version says nothing");
    }

    /// What is said of finding the owner is the name that stands on the board,
    /// not the one of this window, and a made-up number gives way to it.
    #[test]
    fn the_owner_is_found_by_the_name_on_the_board() -> Result<(), Box<dyn std::error::Error>> {
        crate::package01_tests::own_process!("live::find_people::tests::the_owner_is_found_by_the_name_on_the_board");
        crate::keys_tests::window()?;
        let app = App::new()?;
        let (meet, settings) = (app.global::<Meet>(), app.global::<crate::ui::Settings>());
        let status = |state: &str| json!({"people":{"contact":{"id":"a".repeat(64), "name":"DanilaBear", "state":state}}});
        settings.set_card_name("#1276305".into());
        apply(&app, &status("leaving"));
        assert_eq!(settings.get_card_name(), "#1276305", "a name that is being taken off is not taken up");
        apply(&app, &status("on"));
        assert_eq!((meet.get_findable().as_str(), meet.get_found_as().as_str(), settings.get_card_name().as_str()), ("on", "DanilaBear", "DanilaBear"));
        settings.set_card_name("Danila".into());
        apply(&app, &status("on"));
        assert_eq!((meet.get_found_as().as_str(), settings.get_card_name().as_str()), ("DanilaBear", "Danila"), "a chosen name stays");
        apply(&app, &json!({"people":{"contact":null}}));
        assert_eq!((meet.get_findable().as_str(), meet.get_found_as().as_str()), ("", ""));
        Ok(())
    }

    #[test]
    fn a_name_that_is_known_or_shared_is_said_before_adding() {
        let row = |title: &str| Listing { title: title.into(), ..Default::default() };
        let people = [row("Vera"), row("Boris"), row("V\u{0435}ra"), row("Anna")];
        let contacts = [ContactRec { key: "a".repeat(64), npub: String::new(), shown: "ANNA".into(), raw_name: "ANNA".into(), glaux: false, channel_active: true,
            needs_signed_invite: false, glaux_route: Default::default(), address: None, checked: false, phrase: contact_phrase::Phrase::Idle }];
        let said = |at, state| caution(&people, at, state, &contacts);
        assert!(!said(0, "").is_empty() && said(2, "").is_empty(), "two of one name: once");
        assert!(said(1, "").is_empty());
        assert!(said(3, "").contains("ANNA"));
        assert!(said(3, "added").is_empty());
        assert!(contact_named_alike(&contacts, "").is_none());
    }

    /// The owner is asked for a name first, and the answer then goes on by itself.
    #[test]
    fn an_answer_waits_for_the_name_and_the_people_leave_with_the_board() -> Result<(), Box<dyn std::error::Error>> {
        crate::package01_tests::own_process!("live::find_people::tests::an_answer_waits_for_the_name_and_the_people_leave_with_the_board");
        crate::keys_tests::window()?;
        let app = App::new()?;
        app.set_page(1);
        super::super::meet::wire(&app);
        let meet = app.global::<Meet>();
        app.global::<crate::ui::Settings>().set_card_name("#1234567".into());
        let ask = Ask { listing: "a".repeat(64), thread: "b".repeat(64), message: "c".repeat(64), name: "Boris".into(), again: false, link: Some("link".into()) };
        answer(&app, ask.clone(), true);
        assert!(meet.get_open() && meet.get_view() == 1);
        assert_eq!(FINDING.with_borrow(|f| f.answering.clone()), Some(ask));
        name_given(&app, "Anna");
        assert!(!meet.get_open());
        assert!(FINDING.with_borrow(|f| f.answering.is_none() && f.naming.is_none()));
        let people = app.global::<People>();
        set_people(&app, vec![Listing { id: "d".repeat(64).into(), title: "Vera".into(), ..Default::default() }]);
        assert_eq!(people.get_found().iter().count(), 1);
        apply(&app, &Value::Null);
        assert_eq!(people.get_found().iter().count(), 0);
        // nobody to look among while the board is off: it is offered
        meet.invoke_board();
        assert!(app.global::<Marketplace>().get_modules_open() && !people.get_open());
        Ok(())
    }
}
