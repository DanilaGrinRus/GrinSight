//! The address book groups endpoints. Transport, trust and messages stay keyed by endpoint.
use super::*;
use super::channel_health::ChannelWords;
use crate::ui::{ContactEndpoint, ContactRoutes, LinkChoice};

pub(super) type Links = HashMap<String, String>;

/// Only collapse reciprocal, compatible pairs. Keep every underlying index usable
/// for notifications, delivery retries and the second conversation.
pub(super) fn arrange(view: &mut View) {
    if view.links.is_empty() {
        return;
    }
    let by_key: HashMap<_, _> = view.contacts.iter().map(|c| (&c.key, c)).collect();
    let pairs = &view.links;
    view.links = pairs
        .iter()
        .filter(|(key, other)| {
            let (Some(a), Some(b)) = (by_key.get(key), by_key.get(other)) else {
                return false;
            };
            a.glaux != b.glaux
                && pairs.get(*other) == Some(*key)
                && (a.address.is_none() || b.address.is_none() || a.address == b.address)
        })
        .map(|(a, b)| (a.clone(), b.clone()))
        .collect();
    view.contacts
        .sort_by_key(|c| c.glaux && view.links.contains_key(&c.key));
}

pub(super) fn peer<'a>(
    contacts: &'a [ContactRec],
    links: &Links,
    c: &ContactRec,
) -> Option<&'a ContactRec> {
    let key = links.get(&c.key)?;
    contacts.iter().find(|p| p.key == *key)
}

pub(super) fn address_for<'a>(f: &'a Flow, c: &'a ContactRec) -> Option<&'a str> {
    c.address
        .as_deref()
        .or_else(|| peer(&f.contacts, &f.links, c)?.address.as_deref())
}

/// Whether the address [`address_for`] gives is one its person has left.
pub(super) fn left_address(f: &Flow, c: &ContactRec) -> bool {
    let owner = if c.address.is_some() { Some(c) } else { peer(&f.contacts, &f.links, c) };
    owner.is_some_and(|owner| f.moved.contains(&owner.key))
}

/// Whether contacts have this address and each of them has left it.
pub(super) fn only_a_left_address(f: &Flow, address: &str) -> bool {
    let mut left = f.contacts.iter().filter(|c| c.address.as_deref() == Some(address)).map(|c| f.moved.contains(&c.key)).peekable();
    left.peek().is_some() && left.all(|left| left)
}

pub(super) fn clear(app: &App) {
    let routes = app.global::<ContactRoutes>();
    let people = app.global::<crate::ui::People>();
    people.set_open(false);
    people.set_tab(0);
    people.set_reading(false);
    people.set_creating(false);
    routes.set_book_action(0);
    routes.set_pending_tor(Default::default());
    routes.set_rows(Default::default());
    routes.set_choices(Default::default());
    routes.set_editing_name(Default::default());
    routes.set_count(-1);
    routes.set_linked(false);
    routes.set_joining(false);
    routes.set_join_error(Default::default());
}

pub(super) fn show(app: &App, f: &Flow, rows: &mut [Contact]) {
    let index: HashMap<_, _> = f
        .contacts
        .iter()
        .zip(rows.iter())
        .enumerate()
        .map(|(i, (c, row))| (&c.key, (i, c, row.unread, row.traded, row.mismatch || row.phrase == 3)))
        .collect();
    let routes = app.global::<ContactRoutes>();
    // A choice lives only in this unlocked profile and only for the
    // reciprocal pair that the owner actually selected. Indices can change.
    let old = routes.get_rows();
    let previews: HashMap<_, _> = f.summaries.iter().flatten()
        .filter_map(|s| s.preview.as_ref().map(|p| (s.key.as_str(), p))).collect();
    let now = unix_now();
    let blocked: std::collections::HashSet<_> = app.global::<crate::ui::ChatRequests>()
        .get_blocked_contacts().iter().map(|k| k.to_string()).collect();
    let mut choices = HashMap::new();
    for row in old.iter() {
        if row.mode == 0 || row.peer < 0 {
            continue;
        }
        if let Some(peer) = old.row_data(row.peer as usize) {
            choices.insert(row.key.to_string(), (peer.key, row.mode));
        }
    }
    let lamps = app.global::<crate::ui::Lamps>();
    let only_payments_down = lamps.get_nostr_fault() == "payments";
    let tor_ready = tor_enabled(app);
    let nostr_down = matches!(lamps.get_nostr_tone(), 0 | 2) && !only_payments_down;
    let nostr_route = if only_payments_down { lamps.get_nostr_configured() } else { lamps.get_nostr_route() };
    let glaux_ui = app.global::<crate::ui::Glaux>();
    let glaux_route = glaux_ui.get_route();
    let glaux_down = !glaux_ui.get_known() || !glaux_ui.get_problem().is_empty();
    let mut endpoints = Vec::with_capacity(rows.len());
    let count = rows.len().saturating_sub(f.links.len() / 2);
    for (c, row) in f.contacts.iter().zip(rows.iter_mut()) {
        // The channel switch shows its own unread count. The book shows both.
        let unread = row.unread;
        let other = f.links.get(&c.key).and_then(|key| index.get(key)).copied();
        let peer = other.map(|(_, contact, ..)| contact);
        let addr = c.address.as_deref().or_else(|| peer?.address.as_deref());
        if let Some((_, _, peer_unread, peer_traded, _)) = other.filter(|_| !c.glaux) {
            row.unread = unread.saturating_add(peer_unread);
            row.traded |= peer_traded;
            if !row.attention {
                row.last = if addr.is_some() {
                    "Nostr · GlauxMail · Tor"
                } else {
                    "Nostr · GlauxMail"
                }
                .into();
            }
        }
        let preview = std::iter::once(c).chain(peer)
            .filter_map(|contact| previews.get(contact.key.as_str()).copied())
            .max_by_key(|(at, _)| *at);
        if let Some((at, _)) = preview {
            row.time = when(*at, now).into();
        }
        let available = glaux::can_chat(app, c);
        let reach = f.reach.get(&c.key).copied().unwrap_or_default();
        // Only the Grin address is shared. A linked conversation has its own receipts.
        let tor = if c.address.is_some() {
            reach.tor
        } else {
            peer.filter(|p| p.address.is_some())
                .and_then(|p| f.reach.get(&p.key)).map(|p| p.tor).unwrap_or_default()
        };
        let alike = mutual(f, c, perhaps).filter(|o| !row.mismatch && index.get(&o.key).is_some_and(|(.., wrong)| !wrong));
        endpoints.push(ContactEndpoint {
            chat_stats: if c.glaux { reach.chat.summary(now) } else { reach.relay.relay_summary() },
            pay_stats: reach.pay.summary(now),
            tor_stats: tor.summary(now),
            chat_cooling: reach.chat.cooling(now),
            pay_cooling: reach.pay.cooling(now),
            tor_cooling: tor.cooling(now),
            blocked: blocked.contains(&c.key),
            npub: c.npub.as_str().into(),
            preview: preview.map(|(_, line)| line.as_str()).unwrap_or_default().into(),
            short_address: match addr {
                Some(a) if a.is_ascii() && a.len() > 18 => format!("{}…{}", &a[..9], &a[a.len().saturating_sub(6)..]).into(),
                Some(a) => a.into(),
                None => Default::default(),
            },
            key: c.key.clone().into(),
            glaux: c.glaux,
            nostr: !c.glaux && !c.npub.is_empty(),
            chat_down: if c.glaux { glaux_down } else { nostr_down },
            available,
            verified: c.channel_active && c.checked && !row.mismatch,
            fully_verified: false, partial: false,
            // what is wrong now is stronger than what was proved before
            // and of two linked channels the weaker one tells: a mark on one key
            // says nothing of the other
            level: if row.mismatch || row.phrase == 3 || other.is_some_and(|(.., wrong)| wrong) { 0 } else {
                let of = |key: &str| f.levels.get(key).copied().unwrap_or(0);
                peer.map_or(4, |p| of(&p.key)).min(of(&c.key))
            },
            claimed: if c.address.is_some() { f.claimed.contains(&c.key) } else { peer.is_some_and(|p| f.claimed.contains(&p.key)) },
            automatic: f.automatic.contains(&c.key) && peer.is_none_or(|p| f.automatic.contains(&p.key)),
            // Only the owner of the stored address can supply the check to coverage().
            address_verified: c.channel_active && c.checked && !row.mismatch && c.address.is_some(),
            mismatch: row.mismatch || row.phrase == 3 || other.is_some_and(|(.., wrong)| wrong),
            pay_ready: can_pay(app, c),
            tor_ready: tor_ready && !left_address(f, c),
            route: if c.glaux { glaux_route.clone() } else { nostr_route.clone() },
            reason: if !c.channel_active {
                tr("Unavailable", "Недоступно").into()
            } else if c.glaux {
                if c.needs_signed_invite { glaux::renew_note().into() }
                else if !glaux_ui.get_enabled() { tr("Off", "Выключено").into() }
                // before the state of the channel: that one may be fine
                else if !app.global::<crate::ui::Settings>().get_mail_messages() { tr("Messages are switched off in GlauxMail", "Переписка через GlauxMail выключена").into() }
                else if !available { glaux_ui.get_i2p_status() }
                else if glaux_down { tr("Check status", "Проверить статус").into() }
                else { Default::default() }
            } else { lamps.get_nostr() },
            i2p: c.glaux && (c.glaux_route == glaux::Route::I2p
                || glaux_route == "i2p"),
            mode: choices.get(&c.key)
                .filter(|(key, _)| peer.is_some_and(|contact| key.as_str() == contact.key))
                .map_or(0, |(_, mode)| *mode),
            peer: other.and_then(|(j, ..)| i32::try_from(j).ok()).unwrap_or(-1),
            address: addr.unwrap_or_default().into(),
            unread,
            joins: if row.mismatch { Default::default() } else {
                mutual(f, c, joins).filter(|o| index.get(&o.key).is_some_and(|(.., wrong)| !wrong)).map(|o| o.key.as_str()).unwrap_or_default().into()
            },
            perhaps: alike.map(|o| o.shown.as_str()).unwrap_or_default().into(),
            perhaps_keys: alike.map(|o| [c, o].map(|c| format!("{} · {}…", if c.glaux { "GlauxMail" } else { "Nostr" }, c.key.chars().take(8).collect::<String>())).join("  +  ")).unwrap_or_default().into(),
        });
    }
    crate::people_filter::coverage(&mut endpoints);
    routes.set_rows(model(endpoints));
    routes.set_count(if f.links.is_empty() { -1 } else { i32::try_from(count).unwrap_or(i32::MAX) });
}

/// Freeze both addresses when the editor opens. Never resolve a confirmation
/// by position in the contact list, which can change on a background refresh.
pub(super) fn editor(app: &App, f: &Flow, c: &ContactRec) {
    let routes = app.global::<ContactRoutes>();
    let linked = f.links.get(&c.key);
    routes.set_editing_name(c.shown.clone().into());
    routes.set_linked(linked.is_some());
    routes.set_choices(model(
        f.contacts
            .iter()
            .filter(|g| {
                g.glaux
                    && match linked {
                        Some(key) => key == &g.key,
                        None => !f.links.contains_key(&g.key) && !g.needs_signed_invite,
                    }
            })
            .map(|g| LinkChoice {
                key: g.key.clone().into(),
                short_key: g.key.chars().take(8).collect::<String>().into(),
                name: g.shown.clone().into(),
                address: g.address.clone().unwrap_or_default().into(),
            })
            .collect(),
    ));
}

/// Another entry of the same person: the other kind of key, the same address,
/// and both compared with the person. A name proves nothing, and an address
/// alone is only what a card says: joined entries are paid as one.
pub(super) fn joins<'a>(f: &'a Flow, c: &ContactRec) -> Option<&'a ContactRec> {
    let fit = |c: &ContactRec| c.checked && c.channel_active && !c.needs_signed_invite && !f.links.contains_key(&c.key)
        && !f.moved.contains(&c.key);
    if !fit(c) || c.address.as_deref().is_none_or(str::is_empty) { return None; }
    let mut others = f.contacts.iter().filter(|o| o.glaux != c.glaux && o.address == c.address && fit(o));
    // more than one is a question for the owner, not for one press
    others.next().filter(|_| others.next().is_none())
}

/// An entry of the other kind that reads like the same person: the name or the
/// address is the same and nothing contradicts it. Neither is a proof, so this
/// is only asked about and never said as a fact.
fn perhaps<'a>(f: &'a Flow, c: &ContactRec) -> Option<&'a ContactRec> {
    fn address(c: &ContactRec) -> Option<&str> { c.address.as_deref().filter(|a| !a.is_empty()) }
    let fit = |c: &ContactRec| c.channel_active && !c.needs_signed_invite && !f.links.contains_key(&c.key) && !f.moved.contains(&c.key);
    if !fit(c) { return None; }
    let name = fly_paycore_board_pipe::name_as_read(&c.raw_name);
    let mut others = f.contacts.iter().filter(|o| o.glaux != c.glaux && fit(o) && match (address(o), address(c)) {
        (Some(a), Some(b)) => a == b,
        _ => !name.is_empty() && fly_paycore_board_pipe::name_as_read(&o.raw_name) == name,
    });
    others.next().filter(|_| others.next().is_none())
}

/// Each of the two finds the other alone. Of two that read alike on one side
/// neither may be offered the one on the other.
fn mutual<'a>(f: &'a Flow, c: &ContactRec, find: fn(&'a Flow, &ContactRec) -> Option<&'a ContactRec>) -> Option<&'a ContactRec> {
    find(f, c).filter(|other| find(f, other).is_some_and(|back| back.key == c.key))
}

fn join_params(f: &Flow, key: &str) -> Option<Value> {
    let a = f.contacts.iter().find(|c| c.key == key)?;
    let b = mutual(f, a, joins).or_else(|| mutual(f, a, perhaps))?;
    let (n, g) = if a.glaux { (b, a) } else { (a, b) };
    let address = |c: &ContactRec| payment_address_key(c.address.as_deref().filter(|a| !a.is_empty()), f.testnet?).ok().map(|a| a.map(|k| hex(&k)));
    Some(json!({"nostr":n.key, "glaux":g.key, "linked":true, "nostr_address":address(n)?, "glaux_address":address(g)?}))
}

fn request(f: &Flow, npub: &str, stored: &str, choice: &LinkChoice, link: bool) -> Option<Value> {
    let network = f.testnet?;
    let key = f.edit_key.as_ref()?;
    let n = f
        .contacts
        .iter()
        .find(|c| !c.glaux && &c.key == key && c.npub == npub)?;
    let g = f
        .contacts
        .iter()
        .find(|c| c.glaux && c.key == choice.key.as_str())?;
    if n.address.as_deref().unwrap_or_default() != stored
        || g.address.as_deref().unwrap_or_default() != choice.address.as_str()
        || g.shown != choice.name.as_str()
        || (link
            && (g.needs_signed_invite || f.links.contains_key(key) || f.links.contains_key(&g.key)))
        || (!link && f.links.get(key) != Some(&g.key))
    {
        return None;
    }
    let encode = |c: &ContactRec| {
        payment_address_key(c.address.as_deref(), network)
            .ok()
            .map(|a| a.map(|k| hex(&k)))
    };
    let a = encode(n)?;
    let b = encode(g)?;
    if a.is_some() && b.is_some() && a != b {
        return None;
    }
    Some(json!({"nostr":n.key, "glaux":g.key, "linked":link, "nostr_address":a, "glaux_address":b}))
}

fn can_pay(app: &App, c: &ContactRec) -> bool {
    !app.global::<crate::ui::Settings>().get_by_hand()
        && glaux::can_pay(app, c)
        && (c.glaux || (!c.npub.is_empty() && app.get_contact_delivery()))
}

fn tor_enabled(app: &App) -> bool {
    !app.global::<crate::ui::Settings>().get_by_hand() && app.get_tor_on() && app.get_tor_address()
}

pub(super) fn wire(app: &App) {
    crate::people_filter::wire(app);
    let weak = app.as_weak();
    app.global::<ContactRoutes>().on_payment(move |key, tor| {
        let Some(app) = weak.upgrade() else { return };
        if key.is_empty() || app.get_sheet() != 0 || app.get_sheet_busy() || app.get_send_contact_retry() {
            return;
        }
        // Recheck by endpoint identity. Never replace a missing endpoint
        // with its linked neighbour, even if that service is available.
        let Some(i) = with(|f| {
            let (i, c) = f.contacts.iter().enumerate().find(|(_, c)| c.key == key.as_str())?;
            let allowed = if tor {
                tor_enabled(&app) && !left_address(f, c) && address_for(f, c).is_some_and(|a| !a.is_empty())
            } else {
                can_pay(&app, c)
            };
            allowed.then_some(i).and_then(|i| i32::try_from(i).ok())
        }) else { return };
        app.global::<ContactRoutes>().set_pending_tor(if tor { key } else { Default::default() });
        app.invoke_contact_pay(i);
        if app.get_sheet() != 1 {
            app.global::<ContactRoutes>().set_pending_tor(Default::default());
        }
    });
    let weak = app.as_weak();
    app.global::<ContactRoutes>().on_goblin(move || {
        if let Some(app) = weak.upgrade() {
            address_book::open_goblin(&app);
        }
    });
    let weak = app.as_weak();
    app.global::<ContactRoutes>().on_prefer(move |key, mode| {
        let Some(app) = weak.upgrade() else { return };
        let routes = app.global::<ContactRoutes>();
        let mut rows: Vec<_> = routes.get_rows().iter().collect();
        let Some((i, row)) = rows.iter().enumerate().find(|(_, r)| r.key == key) else { return };
        let Ok(j) = usize::try_from(row.peer) else { return };
        let Ok([row, peer]) = rows.get_disjoint_mut([i, j]) else { return };
        if !(0..=2).contains(&mode) || usize::try_from(peer.peer).ok() != Some(i) || peer.glaux == row.glaux {
            return;
        }
        row.mode = mode;
        peer.mode = mode;
        routes.set_rows(model(rows));
    });
    let weak = app.as_weak();
    app.global::<ContactRoutes>().on_join(move |key| {
        let Some(app) = weak.upgrade() else { return };
        let routes = app.global::<ContactRoutes>();
        if routes.get_joining() { return; }
        let Some(params) = with(|f| join_params(f, &key)) else { return };
        let Some(client) = client() else { return };
        routes.set_joining(true);
        routes.set_join_error(SharedString::new());
        spawn(&app, move || client.call("paycore.contacts.link", params, QUICK), |app, out| {
            let routes = app.global::<ContactRoutes>();
            routes.set_joining(false);
            if let Err(e) = out { routes.set_join_error(say(&e).into()); }
            refresh(app);
        });
    });
    let weak = app.as_weak();
    app.global::<ContactRoutes>()
        .on_change(move |choice, link| {
            let Some(app) = weak.upgrade() else { return };
            if app.get_sheet() != 6 || !app.get_contact_editing() || app.get_sheet_busy() {
                return;
            }
            let stored = app.get_contact_stored_address();
            if app.get_contact_edit_address() != stored
                || app.get_contact_edit_name() != app.global::<ContactRoutes>().get_editing_name()
            {
                return;
            }
            let params =
                with(|f| request(f, &app.get_contact_stored_key(), &stored, &choice, link));
            let Some(params) = params else {
                return sheet_error(
                    &app,
                    tr(
                        "Reopen the contact and check both addresses.",
                        "Откройте контакт заново и сверьте оба адреса.",
                    ),
                );
            };
            let Some(client) = client() else { return };
            app.set_sheet_busy(true);
            app.set_sheet_error(SharedString::new());
            let asker = Asker::now(&app);
            spawn(
                &app,
                move || client.call("paycore.contacts.link", params, QUICK),
                move |app, out| {
                    let open = asker.is_open(app);
                    asker.release(app);
                    match out {
                        Ok(_) if open => close_sheet(app),
                        Ok(_) => {}
                        Err(e) => answer_error(app, open, say(&e)),
                    }
                    refresh(app);
                },
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> View {
        let n = ContactRec {
            key: "11".repeat(32),
            npub: "npub1test".into(),
            raw_name: "Ada".into(),
            shown: "Ada".into(),
            address: Some(crate::SAMPLE_ADDRESS.into()),
            glaux: false,
            glaux_route: Default::default(),
            channel_active: true, needs_signed_invite: false,
            checked: true,
            phrase: contact_phrase::Phrase::Idle,
        };
        let g = ContactRec {
            key: "22".repeat(32),
            npub: String::new(),
            address: None,
            glaux: true,
            checked: false,
            ..n.clone()
        };
        let links = Links::from([
            (n.key.clone(), g.key.clone()),
            (g.key.clone(), n.key.clone()),
        ]);
        View {
            contacts: vec![g, n],
            links,
            contacts_known: true,
            ..View::default()
        }
    }

    #[test]
    fn editor_checks_the_exact_pair_even_when_names_match() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut view = pair();
        let tor = address_of_key(&[7; 32], true);
        view.contacts[1].address = Some(tor.clone());
        let nostr = view.contacts[1].clone();
        let mut f = Flow {
            contacts: view.contacts.clone(),
            testnet: Some(true),
            edit_key: Some(nostr.key.clone()),
            ..Flow::default()
        };
        let choice = LinkChoice {
            key: view.contacts[0].key.clone().into(),
            name: "Ada".into(),
            ..Default::default()
        };
        let params =
            request(&f, &nostr.npub, &tor, &choice, true).ok_or("valid pair")?;
        assert!(params["glaux_address"].is_null());
        assert_eq!(params["nostr_address"], "07".repeat(32));
        f.contacts[0].address = nostr.address.clone();
        assert!(request(&f, &nostr.npub, &tor, &choice, true).is_none());
        view.links.remove(&nostr.key);
        arrange(&mut view);
        assert!(view.links.is_empty());
        Ok(())
    }

    #[test]
    fn compared_entries_are_offered_as_one_person_and_alike_ones_are_asked_about() -> Result<(), Box<dyn std::error::Error>> {
        let mut contacts = pair().contacts;
        let address = address_of_key(&[7; 32], true);
        for c in &mut contacts { c.address = Some(address.clone()); c.checked = true; }
        let flow = |contacts: Vec<ContactRec>| Flow { contacts, testnet: Some(true), ..Flow::default() };
        let (g, n) = (contacts[0].key.clone(), contacts[1].key.clone());
        let f = flow(contacts.clone());
        for key in [&g, &n] {
            let params = join_params(&f, key).ok_or("the same person")?;
            assert_eq!((params["nostr"].as_str(), params["glaux"].as_str()), (Some(n.as_str()), Some(g.as_str())));
            assert_eq!(params["nostr_address"], "07".repeat(32));
        }
        // a name is never said to be the same person, and neither is a copied
        // address: of these the owner is asked, unless something contradicts
        let other = address_of_key(&[8; 32], true);
        let spoil: [(bool, &dyn Fn(&mut Vec<ContactRec>)); 8] = [
            (true, &|c| c[0].checked = false),
            (true, &|c| c[1].checked = false),
            (true, &|c| c.iter_mut().for_each(|c| c.address = None)),
            (true, &|c| c[0].address = None),
            (false, &|c| { c[0].address = None; c[0].raw_name = "Eve".into(); }),
            (false, &|c| c[0].address = Some(other.clone())),
            (false, &|c| { c[0].checked = false; c[0].needs_signed_invite = true; }),
            (false, &|c| { let mut third = c[0].clone(); third.key = "33".repeat(32); c.push(third); }),
        ];
        for (i, (asked, spoil)) in spoil.iter().enumerate() {
            let mut rows = contacts.clone();
            spoil(&mut rows);
            let f = flow(rows);
            let row = f.contacts.iter().find(|c| c.key == n).ok_or("no contact")?;
            assert!(joins(&f, row).is_none(), "{i}");
            assert_eq!((perhaps(&f, row).is_some(), join_params(&f, &n).is_some()), (*asked, *asked), "{i}");
        }
        // two on one side: nobody is offered anything, and no button stands there in vain
        let mut twins = contacts.clone();
        for c in &mut twins { c.checked = false; c.address = None; }
        let mut twin = twins[1].clone();
        twin.key = "44".repeat(32);
        twins.push(twin);
        let twins = flow(twins);
        for c in &twins.contacts { assert!(mutual(&twins, c, perhaps).is_none() && join_params(&twins, &c.key).is_none(), "{}", c.key); }
        let mut linked = flow(contacts);
        linked.links = Links::from([(n.clone(), g.clone()), (g, n.clone())]);
        assert!(join_params(&linked, &n).is_none());
        Ok(())
    }

    #[test]
    fn automatic_chat_uses_a_healthy_fallback_and_keeps_manual_selection() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        let routes = app.global::<ContactRoutes>();
        let update = |n_down, g_down, mode, via: &str| routes.set_rows(crate::model(vec![
            ContactEndpoint { key: "n".into(), peer: 1, mode, nostr: true, available: true, chat_down: n_down, route: via.into(), ..Default::default() },
            ContactEndpoint { key: "g".into(), peer: 0, mode, glaux: true, available: true, chat_down: g_down, i2p: true, ..Default::default() },
        ]));
        // both work: GlauxMail; it is down or would show the IP: Nostr
        update(false, false, 0, "tor");
        assert_eq!(routes.invoke_preferred(0), 1);
        update(false, true, 0, "tor");
        assert_eq!(routes.invoke_preferred(1), 0);
        assert!(!routes.invoke_direct_risk(0));
        update(true, false, 0, "");
        assert_eq!(routes.invoke_preferred(0), 1);
        assert!(!routes.invoke_direct_risk(0));
        let lamps = app.global::<crate::ui::Lamps>();
        lamps.set_nostr_configured("direct".into());
        assert!(routes.invoke_direct_risk(0));
        assert!(!routes.invoke_chat_ready(0));
        assert_eq!(routes.invoke_preferred(0), 1);
        update(false, false, 0, "");
        assert!(routes.invoke_direct_risk(0));
        lamps.set_nostr_configured("tor".into());
        assert!(!routes.invoke_direct_risk(0));
        lamps.set_nostr_configured("socks5".into());
        assert!(!routes.invoke_direct_risk(0));
        lamps.set_nostr_configured("".into());
        update(true, true, 0, "");
        for i in [0, 1] {
            assert_eq!(routes.invoke_preferred(i), i);
            assert!(!routes.invoke_chat_ready(i));
        }
        update(false, false, 1, "direct");
        assert_eq!(routes.invoke_preferred(0), 1);
        assert!(routes.invoke_direct_risk(0));
        assert!(!routes.invoke_direct_risk(1));
        update(false, true, 0, "socks5");
        assert_eq!(routes.invoke_preferred(1), 0);
        routes.set_rows(crate::model(vec![
            ContactEndpoint { peer: 1, nostr: true, available: true, route: "tor".into(), ..Default::default() },
            ContactEndpoint { peer: 0, glaux: true, available: true, i2p: false, ..Default::default() },
        ]));
        assert_eq!(routes.invoke_preferred(1), 0);
        update(false, false, 0, "socks5");
        assert!(!routes.invoke_direct_risk(0));
        Ok(())
    }

    #[test]
    fn an_old_v2_endpoint_cannot_be_recommended_by_its_past_successes() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        app.set_nostr_on(true);
        app.set_identity_made(true);
        app.set_tor_on(true);
        app.global::<crate::ui::Settings>().set_by_hand(false);
        for (flags, active) in [
            (json!({}), true),
            (json!({"person_id":"id","channel_active":true}), true),
            (json!({"person_id":"id"}), false),
            (json!({"channel_active":false}), false),
            (json!({"channel_active":"true"}), false),
        ] {
            let mut contact = flags;
            contact["key"] = json!("11".repeat(32));
            contact["npub"] = json!("npub1test");
            contact["reach"] = json!({"nostr":{"ok":1,"failed":0}});
            let view = gather_from(None, None, false, |name, _| Ok(match name {
                "paycore.contacts.list" => json!({"contacts":[contact]}),
                _ => Value::Null,
            }));
            let row = view.contacts.first().ok_or("contact not readable")?;
            assert_eq!(glaux::can_chat(&app, row), active);
            assert_eq!(can_pay(&app, row), active);
        }
        Ok(())
    }

    #[test]
    fn a_missing_contact_refresh_preserves_only_the_previous_snapshot() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        let mut first = pair();
        let key = first.contacts[1].key.clone();
        let now = chat::unix_now();
        first.reach.insert(key.clone(), channel_health::Reach::read(&json!({
            "reach":{"nostr":{"ok":0,"failed":1,"last_failed":now}}
        }), false).ok_or("no observation")?);
        apply(&app, first);
        apply(&app, View::default());
        assert!(with(|f| f.reach.get(&key).is_some_and(|s| s.pay.cooling(now))));
        apply(&app, pair());
        assert!(with(|f| f.reach.is_empty()));
        Ok(())
    }

    #[test]
    fn recent_failure_changes_preference_but_never_authorizes_a_payment() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        let routes = app.global::<ContactRoutes>();
        let set = |n, t, g, mode| {
            let common = ContactEndpoint { mode, available: true, address: crate::SAMPLE_ADDRESS.into(),
                tor_cooling: t, ..ContactEndpoint::default() };
            routes.set_rows(crate::model(vec![
                ContactEndpoint { peer: 1, nostr: true, pay_cooling: n, chat_cooling: n, ..common.clone() },
                ContactEndpoint { peer: 0, glaux: true, i2p: true, pay_cooling: g, chat_cooling: g, ..common },
            ]));
        };
        for entry in [0, 1] {
            let choose = |n, t, g| routes.invoke_payment_choice(entry, n, t, g).to_string();
            set(false, false, false, 0);
            assert_eq!(choose(true, true, true), "GlauxMail");
            assert_eq!(routes.invoke_preferred(entry), 1);
            assert_eq!(choose(true, true, false), "Nostr");
            set(false, false, true, 0);
            assert_eq!(choose(true, true, true), "Nostr");
            assert_eq!(routes.invoke_preferred(entry), 0);
            set(true, false, true, 0);
            assert_eq!(choose(true, true, true), "Tor");
            assert_eq!(choose(true, false, false), "Nostr");
            assert_eq!(choose(false, false, false), "");
            set(true, true, false, 2);
            assert_eq!(choose(true, true, true), "GlauxMail");
            assert_eq!(routes.invoke_preferred(entry), 0);
            set(true, true, true, 0);
            assert_eq!(choose(true, true, true), "GlauxMail");
            assert_eq!(choose(true, true, false), "Nostr");
            assert_eq!(choose(false, true, false), "Tor");
            assert_eq!(routes.invoke_preferred(entry), 0);
        }
        // nothing goes by itself to an address that only a link has named
        routes.set_rows(crate::model(vec![ContactEndpoint { peer: -1, nostr: true, available: true, pay_cooling: true,
            address: crate::SAMPLE_ADDRESS.into(), claimed: true, ..ContactEndpoint::default() }]));
        assert_eq!(routes.invoke_payment_choice(0, true, true, false), "Nostr");
        assert_eq!(routes.invoke_payment_choice(0, false, true, false), "");
        Ok(())
    }

    #[test]
    fn tor_uses_the_address_checked_on_the_second_endpoint_only() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        let mut view = pair();
        arrange(&mut view);
        let [n, g] = view.contacts.as_mut_slice() else { return Err("expected a pair".into()) };
        g.address = n.address.take();
        g.checked = true;
        n.checked = false;
        let f = Flow { contacts: view.contacts, links: view.links, ..Flow::default() };
        let mut rows = [Contact::default(), Contact::default()];
        show(&app, &f, &mut rows);
        let endpoints = app.global::<ContactRoutes>().get_rows();
        assert_eq!(endpoints.row_count(), 2);
        assert!(endpoints.iter().all(|r| r.address == crate::SAMPLE_ADDRESS && r.address_verified && r.partial));
        assert!(!endpoints.row_data(0).ok_or("Nostr")?.verified);
        assert!(endpoints.row_data(1).ok_or("GlauxMail")?.verified);
        rows[1].mismatch = true;
        show(&app, &f, &mut rows);
        assert!(app.global::<ContactRoutes>().get_rows().iter().all(|r| !r.address_verified));
        Ok(())
    }

    #[test]
    fn one_row_two_inboxes_and_a_changed_link_clears_the_payment(
    ) -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        app.set_page(1);
        let mut view = pair();
        arrange(&mut view);
        assert!(!view.contacts[0].glaux && view.contacts[1].glaux);
        let f = Flow {
            contacts: view.contacts.clone(),
            links: view.links.clone(),
            ..Flow::default()
        };
        let mut rows = vec![
            Contact {
                unread: 2,
                checked: true,
                ..Default::default()
            },
            Contact {
                unread: 3,
                ..Default::default()
            },
        ];
        show(&app, &f, &mut rows);
        let routes = app.global::<ContactRoutes>();
        assert_eq!(routes.get_count(), 1);
        assert_eq!(rows[0].unread, 5);
        assert!(!rows[1].checked);
        let endpoints = routes.get_rows();
        assert_eq!(endpoints.row_data(0).ok_or("Nostr")?.unread, 2);
        let g = endpoints.row_data(1).ok_or("GlauxMail")?;
        assert_eq!((g.peer, g.unread), (0, 3));
        assert_eq!(g.address, crate::SAMPLE_ADDRESS);
        wire(&app);
        routes.invoke_prefer(g.key.clone(), 2);
        show(&app, &f, &mut rows);
        assert_eq!(routes.get_rows().row_data(0).ok_or("Nostr")?.mode, 2);
        assert_eq!(routes.get_rows().row_data(1).ok_or("GlauxMail")?.mode, 2);
        routes.invoke_prefer(g.key.clone(), 1);
        assert_eq!(routes.get_rows().row_data(0).ok_or("Nostr")?.mode, 1);
        app.set_sheet(1);
        app.set_send_to(0);
        app.set_send_amount("1".into());
        view.links.clear();
        with(|flow| *flow = f);
        let invoice = app.global::<crate::ui::InvoiceFor>();
        assert!(payment_request::for_contact(&app, &g.key));
        assert_eq!(invoice.get_name(), "Ada · GlauxMail");
        assert_eq!(invoice.get_contact_key(), g.key);
        assert_eq!(invoice.get_address(), crate::SAMPLE_ADDRESS);
        assert!(payment_request::for_contact(&app, &view.contacts[0].key));
        assert_eq!(invoice.get_name(), "Ada · Nostr");
        assert_ne!(invoice.get_contact_key(), g.key);
        apply(&app, view);
        assert_eq!(app.get_send_to(), -1);
        assert!(app.get_send_amount().is_empty());
        assert_eq!(routes.get_rows().row_data(0).ok_or("unlinked")?.mode, 0);
        clear(&app);
        assert_eq!(routes.get_rows().row_count(), 0);
        Ok(())
    }

    /// The old contact of a person who moved is not paid, also through a
    /// linked record; the new contact with an address of its own is.
    #[test]
    fn only_the_address_a_person_left_is_closed() {
        let contact = |key: &str, address: Option<&str>| ContactRec {
            key: key.into(), npub: String::new(), shown: key.into(), raw_name: key.into(),
            glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(),
            address: address.map(str::to_owned), checked: false, phrase: Default::default(),
        };
        let mut f = Flow { contacts: vec![contact("old", Some("one")), contact("linked", None), contact("new", Some("two"))], ..Default::default() };
        f.links.insert("linked".into(), "old".into());
        f.moved.insert("old".into());
        let left: Vec<bool> = f.contacts.iter().map(|c| left_address(&f, c)).collect();
        assert_eq!(left, [true, true, false]);
        assert!(only_a_left_address(&f, "one") && !only_a_left_address(&f, "two") && !only_a_left_address(&f, "three"));
        // somebody else really has that address
        f.contacts.push(contact("other", Some("one")));
        assert!(!only_a_left_address(&f, "one"));
    }
}
