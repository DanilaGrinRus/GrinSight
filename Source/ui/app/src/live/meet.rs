//! Giving oneself to one person: a link or a code on the screen, and what comes
//! of it. The host signs the card, makes the code and lets the first one in; the
//! window asks for a name once and, where two came by one link, whose it was.
use super::*;
use crate::ui::{Meet, Newcomer};

const PREFIX: &str = "grinsight:contact?v=2&d=";

/// The link as it is shown and copied: this wallet's own form with a code.
fn link(answer: &Value) -> Option<&str> {
    let link = answer.get("link")?.as_str()?;
    let (card, code) = link.strip_prefix(PREFIX)?.split_once("&i=")?;
    let plain = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    (link.len() <= crate::contact_card::LINK_MAX && !card.is_empty() && plain(card) && code.len() == 22 && plain(code)
        && crate::qr::grid(link).is_some()).then_some(link)
}

fn trouble(state: &str) -> &'static str {
    match state {
        "time" => tr("The wallet is still checking the time on the Grin network. Try again in a minute.",
            "Кошелёк ещё сверяет время по сети Grin. Повторите через минуту."),
        "full" => tr("There are too many open links. Wait for one to be used.", "Открытых ссылок слишком много. Подождите, пока одну используют."),
        "nostr" => tr("Could not make a link. Check Nostr in the connection settings.", "Не удалось создать ссылку. Проверьте Nostr в настройках связи."),
        _ => tr("Could not make a link. Try again in a minute.", "Не удалось создать ссылку. Повторите через минуту."),
    }
}

fn give(app: &App, purpose: &str, name: &str) {
    let meet = app.global::<Meet>();
    if purpose == "name" && meet.get_open() && meet.get_view() == 1 { return super::find_people::name_given(app, name); }
    if !meet.get_open() || meet.get_busy() || !matches!(purpose, "link" | "meeting") { return; }
    let Some(client) = client() else { return };
    let name = name.trim();
    let shown = foreign_line(name, 64);
    if !name.is_empty() && (shown.changed || shown.cut || name.len() > 64) {
        return meet.set_error(tr("Choose a shorter name without control characters.", "Укажите более короткое имя без управляющих знаков.").into());
    }
    let ticket = with(|f| { f.meet = f.meet.wrapping_add(1); f.meet });
    let mut params = json!({"purpose":purpose});
    if let (false, Some(fields)) = (name.is_empty(), params.as_object_mut()) { fields.insert("name".into(), name.into()); }
    meet.set_purpose(purpose.into());
    meet.set_busy(true);
    meet.set_closed(false);
    meet.set_error(SharedString::new());
    let meeting = purpose == "meeting";
    spawn(app, move || client.call("host.contact_v2.share", params, SLOW), move |app, answer| {
        let meet = app.global::<Meet>();
        if with(|f| f.meet) != ticket { return; }
        meet.set_busy(false);
        if !meet.get_open() { return; }
        let answer = match answer { Ok(answer) => answer, Err(e) => return meet.set_error(say(&e).into()) };
        match answer.get("state").and_then(Value::as_str).unwrap_or_default() {
            "ready" => {
                let Some(link) = link(&answer) else { return meet.set_error(trouble("").into()) };
                meet.set_copied(false);
                meet.set_link(link.into());
                let lasts = answer.get("lasts").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
                with(|f| f.meet_until = crate::clock::wall().checked_add(Duration::from_secs(lasts.into())));
                meet.set_left(i32::try_from(lasts).unwrap_or(0));
                meet.set_view(if meeting { 3 } else { 2 });
            }
            "name" => meet.set_view(1),
            "off" => { meet.set_view(0); meet.set_closed(true); }
            state => meet.set_error(trouble(state).into()),
        }
    });
}

/// The people and the questions of the last status of the requests.
pub(super) fn apply(app: &App, status: &Value) {
    super::find_people::links_used(app, status);
    let meet = app.global::<Meet>();
    let key = |v: &Value| v.as_str().filter(|k| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit())).map(str::to_owned);
    let rows = |name: &str| status.get(name).and_then(Value::as_array).into_iter().flatten().take(16);
    let people: Vec<Newcomer> = rows("welcomed").filter(|p| p["invited"] == true).filter_map(|p| Some(Newcomer {
        key: key(&p["key"])?.into(),
        name: foreign_line(p["name"].as_str()?, 40).text.into(),
        held: false,
    })).collect();
    if !meet.get_newcomers().iter().eq(people.iter().cloned()) { meet.set_newcomers(model(people)); }
    let doubts: Vec<Doubt> = rows("doubts").filter_map(|d| {
        let id = d["id"].as_str().filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))?;
        let people = d["people"].as_array()?.iter().map(|p| Some(Newcomer {
            key: key(&p["key"])?.into(),
            name: p["name"].as_str().map(|n| foreign_line(n, 40).text).filter(|n| !n.is_empty()).unwrap_or_else(|| tr("Someone", "Кто-то").into()).into(),
            held: p["held"] == true,
        })).collect::<Option<Vec<_>>>()?;
        (people.len() > 1).then(|| Doubt { id: id.to_owned(), people, many: d["many"] == true })
    }).collect();
    // The question on the screen is answered elsewhere, its code is gone, or one more came
    if meet.get_open() && meet.get_view() == 4 && !meet.get_busy() {
        match doubts.iter().find(|d| d.id == meet.get_doubt().as_str()) {
            None => meet.set_open(false),
            Some(d) if !meet.get_claimants().iter().eq(d.people.iter().cloned()) => show(&meet, d),
            Some(_) => (),
        }
    }
    with(|f| f.doubts = doubts);
}

/// Those who came by one link, in the order of arrival.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Doubt {
    pub(super) id: String,
    pub(super) people: Vec<Newcomer>,
    pub(super) many: bool,
}

fn show(meet: &Meet<'_>, doubt: &Doubt) {
    meet.set_doubt(doubt.id.as_str().into());
    meet.set_many(doubt.many);
    meet.set_held(doubt.people.iter().find(|p| p.held).map(|p| p.name.clone()).unwrap_or_default());
    meet.set_claimants(model(doubt.people.clone()));
}

pub(super) fn ask(app: &App, id: &str) {
    let meet = app.global::<Meet>();
    let Some(doubt) = with(|f| f.doubts.iter().find(|d| d.id == id).cloned()) else { return };
    if meet.get_open() { return; }
    meet.set_error(SharedString::new());
    show(&meet, &doubt);
    meet.set_view(4);
    meet.set_open(true);
}

fn whose(app: &App, who: &str) {
    let meet = app.global::<Meet>();
    if meet.get_view() != 4 || meet.get_busy() || (who != "nobody" && !meet.get_claimants().iter().any(|p| p.key == who)) { return; }
    let Some(client) = client() else { return };
    let params = json!({"action":"whose","id":meet.get_doubt().as_str(),"who":who,"shown":meet.get_claimants().row_count()});
    meet.set_busy(true);
    meet.set_error(SharedString::new());
    spawn(app, move || client.call("host.chat_requests", params, QUICK), |app, answer| {
        let meet = app.global::<Meet>();
        meet.set_busy(false);
        match answer {
            Ok(status) => {
                meet.set_open(false);
                apply(app, &status);
                refresh(app);
            }
            Err(_) => meet.set_error(tr("The answer was not saved. Try again.", "Ответ не сохранён. Повторите.").into()),
        }
    });
}

fn seen(app: &App, key: &str) {
    let meet = app.global::<Meet>();
    meet.set_newcomers(model(meet.get_newcomers().iter().filter(|p| p.key != key).collect()));
    let Some(client) = client() else { return };
    let params = json!({"action":"welcomed","key":key});
    spawn(app, move || client.call("host.chat_requests", params, QUICK), |app, answer| {
        if let Ok(status) = answer { apply(app, &status); }
    });
}

pub(super) fn forget(app: &App) {
    let meet = app.global::<Meet>();
    with(|f| { f.meet = f.meet.wrapping_add(1); f.doubts.clear(); });
    meet.set_open(false);
    meet.set_busy(false);
    meet.set_link(SharedString::new());
    meet.set_newcomers(model(Vec::new()));
}

pub(super) fn wire(app: &App) {
    super::find_people::wire(app);
    let meet = app.global::<Meet>();
    let weak = app.as_weak();
    meet.on_give(move |purpose, name| { if let Some(app) = weak.upgrade() { give(&app, &purpose, &name); } });
    let weak = app.as_weak();
    meet.on_whose(move |who| { if let Some(app) = weak.upgrade() { whose(&app, &who); } });
    let weak = app.as_weak();
    meet.on_seen(move |key| { if let Some(app) = weak.upgrade() { seen(&app, &key); } });
    // By the clock: a computer that slept does not show a code past its time.
    meet.on_tick(|| with(|f| f.meet_until).map_or(0, |until| {
        let left = until.duration_since(crate::clock::wall()).unwrap_or_default().as_secs();
        i32::try_from(left).unwrap_or(0)
    }));
    // The link leaves the window with it: what was shown is not kept.
    let weak = app.as_weak();
    meet.on_forget(move || {
        let Some(app) = weak.upgrade() else { return };
        with(|f| f.meet = f.meet.wrapping_add(1));
        app.global::<Meet>().set_link(SharedString::new());
    });
    let people = app.global::<crate::ui::People>();
    let weak = app.as_weak();
    people.on_look(move || { if let Some(app) = weak.upgrade() { marketplace::book_people(&app, false); } });
    let weak = app.as_weak();
    people.on_ask(move || {
        let Some(app) = weak.upgrade() else { return };
        app.global::<crate::ui::People>().set_asking(true);
        marketplace::book_people(&app, true);
        // a relay that never answers does not hold the button
        let back = app.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_secs(25), move || {
            if let Some(app) = back.upgrade() { app.global::<crate::ui::People>().set_asking(false); }
        });
    });
    let weak = app.as_weak();
    people.on_hide(move |id| {
        let Some(app) = weak.upgrade() else { return };
        if app.global::<crate::ui::People>().get_found().iter().any(|p| p.id == id) {
            app.global::<crate::ui::Marketplace>().invoke_board_action("hide".into(), id, false);
        }
    });
    let weak = app.as_weak();
    meet.on_add(move |text| { if let Some(app) = weak.upgrade() { card_ui::add_pasted(&app, &text); } });
    let weak = app.as_weak();
    meet.on_board(move || {
        let Some(app) = weak.upgrade() else { return };
        app.global::<Meet>().invoke_dismiss();
        let board = app.global::<crate::ui::Marketplace>();
        if !board.get_board_enabled() { return board.invoke_open_service(1); }
        // those of the board stand in the one list of people
        let people = app.global::<crate::ui::People>();
        people.set_tab(0);
        people.set_open(true);
        people.invoke_ask();
    });
    let weak = app.as_weak();
    meet.on_other(move || {
        let Some(app) = weak.upgrade() else { return };
        app.global::<Meet>().invoke_dismiss();
        card_ui::reset(&app);
        app.set_sheet_error(SharedString::new());
        app.set_sheet(6);
    });
    let weak = app.as_weak();
    meet.on_everyone(move || {
        let Some(app) = weak.upgrade() else { return };
        app.global::<Meet>().invoke_dismiss();
        app.set_sheet(23);
    });
    let weak = app.as_weak();
    meet.on_share(move || {
        let Some(app) = weak.upgrade() else { return };
        #[cfg(target_os = "android")]
        if !crate::contact_card_android::share(&app.global::<Meet>().get_link()) {
            app.global::<Meet>().set_error(tr("Could not open Android sharing. You can copy the link.",
                "Не удалось открыть меню Android. Ссылку можно скопировать.").into());
        }
        #[cfg(not(target_os = "android"))]
        let _ = app;
    });
    meet.on_index(|key| with(|f| f.contacts.iter().position(|c| c.key == key.as_str())).and_then(|i| i32::try_from(i).ok()).unwrap_or(-1));
    let weak = app.as_weak();
    meet.on_remove(move |key| {
        let Some(app) = weak.upgrade() else { return };
        seen(&app, &key);
        remove_contacts(&app, vec![key.to_string()]);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_wallets_own_link_with_a_code_is_shown() {
        let code = "A".repeat(22);
        let good = format!("{PREFIX}abc&i={code}");
        assert_eq!(link(&json!({"link":good})), Some(good.as_str()));
        for bad in [format!("{PREFIX}abc"), format!("{PREFIX}&i={code}"), format!("https://x/?{good}"),
            format!("{PREFIX}abc&i=short"), format!("{PREFIX}a c&i={code}"), format!("{PREFIX}abc&i={code}&x=1")] {
            assert_eq!(link(&json!({"link":bad})), None, "{bad}");
        }
        assert_eq!(link(&Value::Null), None);
    }

    #[test]
    fn newcomers_and_questions_are_read_with_strange_names_made_plain() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        let key = "ab".repeat(32);
        let status = json!({
            "welcomed":[{"key":key,"name":"Boris\u{202e}","invited":true},{"key":key,"name":"Anna","invited":false},{"key":"short","name":"X","invited":true}],
            "doubts":[{"id":"cd".repeat(16),"people":[{"key":key,"name":"Boris"},{"key":"cd".repeat(32),"name":null}],"many":false},
                {"id":"ce".repeat(16),"people":[{"key":key,"name":"Alone"}]},{"id":"no","people":[]}]
        });
        apply(&app, &status);
        let meet = app.global::<Meet>();
        assert_eq!(meet.get_newcomers().iter().map(|p| p.name.to_string()).collect::<Vec<_>>(), ["Boris"]);
        let doubts = with(|f| f.doubts.clone());
        assert_eq!(doubts.iter().map(|d| (d.id.clone(), d.people.len(), d.many)).collect::<Vec<_>>(), [("cd".repeat(16), 2, false)]);
        ask(&app, "of somebody else");
        assert!(!meet.get_open());
        ask(&app, &"cd".repeat(16));
        assert!(meet.get_open() && meet.get_view() == 4);
        assert!(!meet.get_claimants().row_data(1).is_none_or(|p| p.name.is_empty()), "one without a name is still one");
        // the same question stays, one more person is shown, an answered one goes
        apply(&app, &status);
        assert!(meet.get_open());
        let mut more = status.clone();
        if let Some(people) = more["doubts"][0]["people"].as_array_mut() { people.push(json!({"key":"ef".repeat(32),"name":"Clara"})); }
        apply(&app, &more);
        assert!(meet.get_open() && meet.get_claimants().row_count() == 3);
        // the text names the one who is on hold, not the first of the list
        assert!(meet.get_held().is_empty());
        more["doubts"][0]["people"][2]["held"] = json!(true);
        apply(&app, &more);
        assert_eq!(meet.get_held(), "Clara");
        apply(&app, &json!({"welcomed":[],"doubts":[]}));
        assert!(!meet.get_open() && meet.get_newcomers().iter().next().is_none());
        meet.set_link("x".into());
        forget(&app);
        assert!(meet.get_link().is_empty() && with(|f| f.doubts.is_empty()));
        Ok(())
    }
}
