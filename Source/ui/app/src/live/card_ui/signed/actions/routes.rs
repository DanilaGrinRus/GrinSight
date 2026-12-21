use super::*;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Person {
    id: String,
    name: String,
    serial: String,
}

#[derive(Clone)]
pub(crate) struct Routes {
    person: Person,
    pub(super) checked: bool,
    blocked: bool,
    live: bool,
    can_glaux: bool,
    details: String,
}

fn person(v: &Value) -> Option<Person> {
    let id = v.get("id")?.as_str()?;
    let serial = v.get("serial")?.as_str()?;
    let label = foreign_line(v.get("name")?.as_str()?, 64);
    if !key(id)
        || serial.parse::<u64>().ok()?.to_string() != serial
        || label.changed
        || label.cut
        || label.text.trim().is_empty()
    {
        return None;
    }
    Some(Person {
        id: id.to_owned(),
        name: label.text,
        serial: serial.to_owned(),
    })
}

fn parse(v: &Value, id: &str, selected: Option<&Person>) -> Option<Routes> {
    let p = person(v)?;
    if p.id != id || selected.is_some_and(|s| s != &p) {
        return None;
    }
    let checked = v.get("checked")?.as_bool()?;
    let blocked = v.get("conflict")?.as_bool()?;
    let live = v.get("active_nostr")?.as_bool()?;
    let glaux_live = v.get("active_glaux")?.as_bool()?;
    let nostr = v.get("nostr")?.as_str()?;
    let glaux = v.get("glaux")?.as_str()?;
    if !key(nostr) || !key(glaux) {
        return None;
    }
    let status = |enabled| {
        if enabled {
            tr("Active", "Активен")
        } else {
            tr("Inactive", "Неактивен")
        }
    };
    let mut details = format!(
        "Nostr · {}\n{nostr}\nGlauxMail · {}\n{glaux}",
        status(live),
        status(glaux_live)
    );
    if v.get("moved")?.as_bool()? && !checked {
        details.push('\n');
        details.push_str(tr(
            "Identity moved. Verify again.",
            "Личность переехала. Повторите сверку.",
        ));
    }
    Some(Routes {
        person: p,
        checked,
        can_glaux: !glaux_live
            && v.get("can_enable_glaux")
                .map_or(Some(false), Value::as_bool)?,
        blocked,
        live,
        details,
    })
}

fn directory(v: &Value) -> Option<(Vec<Person>, bool)> {
    let rows = v.get("contacts")?.as_array()?;
    if rows.len() > 512 {
        return None;
    }
    let entries = rows.iter().map(person).collect::<Option<Vec<_>>>()?;
    let mut ids = std::collections::BTreeSet::new();
    if entries.iter().any(|p| !ids.insert(&p.id)) {
        return None;
    }
    Some((
        entries,
        v.get("truncated").map_or(Some(false), Value::as_bool)?,
    ))
}

pub(super) fn clear(app: &App) {
    with(|f| {
        f.card_v2_directory.clear();
        f.card_v2_route = None;
    });
    app.set_contact_v2_directory(model(Vec::new()));
    app.set_contact_v2_directory_note(SharedString::new());
    app.set_contact_v2_route_id(SharedString::new());
    app.set_contact_v2_route_name(SharedString::new());
    app.set_contact_v2_route_info(SharedString::new());
    app.set_contact_v2_route_checked(false);
    app.set_contact_v2_route_blocked(false);
    app.set_contact_v2_route_enabled(false);
    app.set_contact_v2_route_glaux(false);
}

fn list(app: &App, pw: &str) {
    let Some(ticket) = issue::ticket(app, 2) else {
        return;
    };
    if !(1..=1024).contains(&pw.len()) || with(|f| f.card_v2_route.is_some()) {
        return;
    }
    let Some(client) = client() else { return };
    let pw = Zeroizing::new(pw.to_owned());
    clear(app);
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
    spawn(
        app,
        move || {
            client
                .call_secret("host.contact_v2.list", json!({}), "password", &pw, SLOW)
                .ok()
                .as_ref()
                .and_then(directory)
        },
        move |app, result| {
            if !issue::current_tool(app, 2, &ticket) {
                return;
            }
            app.set_sheet_busy(false);
            let Some((entries, limited)) = result else {
                return invalid(app);
            };
            let labels = entries
                .iter()
                .map(|p| {
                    let short = p.id.get(..8).unwrap_or_default();
                    let name: String = p.name.chars().take(17).collect();
                    SharedString::from(format!("{short} · {name}"))
                })
                .collect();
            if entries.is_empty() {
                app.set_contact_v2_directory_note(
                    tr("No saved v2 contacts.", "Нет сохранённых контактов v2.").into(),
                );
            } else if limited {
                app.set_contact_v2_directory_note(
                    tr(
                        "Showing 512 contacts. Enter another ID manually.",
                        "Показаны 512 контактов. Другой ID можно ввести вручную.",
                    )
                    .into(),
                );
            }
            with(|f| f.card_v2_directory = entries);
            app.set_contact_v2_directory(model(labels));
        },
    );
}

fn review(app: &App, index: i32, manual: &str, pw: &str) {
    let Some(ticket) = issue::ticket(app, 2) else {
        return;
    };
    if !(1..=1024).contains(&pw.len()) || with(|f| f.card_v2_route.is_some()) {
        return;
    }
    let selected = if index == -1 {
        None
    } else {
        let Some(row) = with(|f| {
            f.card_v2_directory
                .get(usize::try_from(index).ok()?)
                .cloned()
        }) else {
            return;
        };
        Some(row)
    };
    let id = selected
        .as_ref()
        .map_or(manual, |p| p.id.as_str())
        .to_owned();
    if !key(&id) {
        return invalid(app);
    }
    let Some(client) = client() else { return };
    let pw = Zeroizing::new(pw.to_owned());
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
    spawn(
        app,
        move || {
            let v = client
                .call_secret(
                    "host.contact_v2.routes",
                    json!({"id":id}),
                    "password",
                    &pw,
                    SLOW,
                )
                .ok()?;
            parse(&v, &id, selected.as_ref())
        },
        move |app, result| {
            if !issue::current_tool(app, 2, &ticket) {
                return;
            }
            app.set_sheet_busy(false);
            let Some(route) = result else {
                return invalid(app);
            };
            clear(app);
            display(app, route);
        },
    );
}

pub(super) fn matches_review(app: &App, id: &str) -> bool {
    with(|f| {
        f.card_v2_route.as_ref().is_some_and(|r| {
            r.person.id == id
                && id == app.get_contact_v2_route_id().as_str()
                && r.person.name == app.get_contact_v2_route_name().as_str()
                && r.details == app.get_contact_v2_route_info().as_str()
        })
    })
}

fn display(app: &App, route: Routes) {
    app.set_contact_v2_route_id(route.person.id.as_str().into());
    app.set_contact_v2_route_name(route.person.name.as_str().into());
    app.set_contact_v2_route_info(route.details.as_str().into());
    app.set_contact_v2_route_checked(route.checked);
    app.set_contact_v2_route_blocked(route.blocked);
    app.set_contact_v2_route_enabled(route.live);
    app.set_contact_v2_route_glaux(route.can_glaux);
    with(|f| f.card_v2_route = Some(route));
}

pub(super) fn reload(client: &Client, id: &str, password: &str) -> Option<Routes> {
    let v = client
        .call_secret(
            "host.contact_v2.routes",
            json!({"id":id}),
            "password",
            password,
            SLOW,
        )
        .ok()?;
    parse(&v, id, None)
}

pub(super) fn updated(app: &App, route: Option<Routes>) {
    let old = with(|f| f.card_v2_route.take());
    if let Some(r) = route.filter(|r| old.is_some_and(|was| was.person == r.person)) {
        display(app, r);
    } else {
        app.set_contact_v2_route_blocked(true);
        app.set_contact_v2_route_glaux(false);
        app.set_contact_v2_route_info(SharedString::new());
        sheet_error(
            app,
            tr(
                "Changes saved. Reopen the latest card to see its channels.",
                "Изменения сохранены. Откройте свежую визитку для просмотра каналов.",
            ),
        );
    }
}

fn enable(app: &App, pw: &str, consent: bool, glaux: bool) {
    let Some(ticket) = issue::ticket(app, 2) else {
        return;
    };
    if !consent || !(1..=1024).contains(&pw.len()) {
        return;
    }
    let Some(r) = with(|f| {
        f.card_v2_route
            .clone()
            .filter(|_| f.card_v2_words.is_none())
    }) else {
        return;
    };
    if r.blocked
        || (if glaux {
            !r.can_glaux || app.get_contact_v2_match() < 0
        } else {
            !r.checked || r.live
        })
        || !matches_review(app, &r.person.id)
    {
        return;
    }
    let Some(client) = client() else { return };
    let pw = Zeroizing::new(pw.to_owned());
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
    spawn(
        app,
        move || {
            let ok = client
                .call_secret(
                    if glaux {
                        "host.contact_v2.enable_glaux"
                    } else {
                        "host.contact_v2.enable_nostr"
                    },
                    json!({
                        "id":r.person.id, "serial":r.person.serial, "confirm_enable":true
                    }),
                    "password",
                    &pw,
                    SLOW,
                )
                .is_ok_and(|v| v.get("enabled").and_then(Value::as_bool) == Some(true));
            ok.then(|| reload(&client, &r.person.id, &pw))
        },
        move |app, outcome| {
            if !issue::current_tool(app, 2, &ticket) {
                return;
            }
            app.set_sheet_busy(false);
            let Some(route) = outcome else {
                return sheet_error(
                    app,
                    tr(
                        "Could not add this channel. Check the password and review the latest card.",
                        "Не удалось добавить канал. Проверьте пароль и откройте свежую визитку.",
                    ),
                );
            };
            updated(app, route);
            refresh(app);
        },
    );
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_contact_v2_list(move |pw| {
        if let Some(app) = weak.upgrade() {
            list(&app, &pw);
        }
    });
    let weak = app.as_weak();
    app.on_contact_v2_routes(move |i, id, pw| {
        if let Some(app) = weak.upgrade() {
            review(&app, i, id.trim(), &pw);
        }
    });
    let weak = app.as_weak();
    app.on_contact_v2_enable_nostr(move |pw, confirmed| {
        if let Some(app) = weak.upgrade() {
            enable(&app, &pw, confirmed, false);
        }
    });
    let weak = app.as_weak();
    app.on_contact_v2_enable_glaux(move |pw, confirmed| {
        if let Some(app) = weak.upgrade() {
            enable(&app, &pw, confirmed, true);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_stale_contact_or_missing_conflict_result() -> Result<(), String> {
        let id = "a".repeat(64);
        let mut v = json!({"id":id,"name":"Test","serial":"10","checked":true,"conflict":false,
            "active_nostr":false,"active_glaux":true,"nostr":"c".repeat(64),"glaux":"d".repeat(64),"moved":false});
        let selected = person(&v).ok_or("bad fixture")?;
        assert!(parse(&v, &id, Some(&selected)).is_some());
        assert!(directory(&json!({"contacts":[v,v]})).is_none());
        assert!(parse(&v, &"f".repeat(64), Some(&selected)).is_none());
        for (k, value) in [
            ("serial", json!("11")),
            ("name", json!("Changed")),
            ("conflict", Value::Null),
        ] {
            let previous = v[k].take();
            v[k] = value;
            assert!(parse(&v, &id, Some(&selected)).is_none());
            v[k] = previous;
        }
        Ok(())
    }
}
