//! A linked contact can share a verified Grin address, never a verified messaging key.
use crate::{model, ui::{App, ContactEndpoint, People, PeopleFilter}};
use slint::{ComponentHandle, Model};

/// Finalize fresh rows built from the address book. The badge and the Tor
/// recommendation refer to the same displayed address on either endpoint.
pub(crate) fn coverage(rows: &mut [ContactEndpoint]) {
    for i in 0..rows.len() {
        let Some(r) = rows.get(i) else { continue };
        let peer = usize::try_from(r.peer).ok().and_then(|j| rows.get(j))
            .filter(|p| p.glaux != r.glaux && usize::try_from(p.peer) == Ok(i));
        let mut any = false;
        let mut all = true;
        for endpoint in std::iter::once(r).chain(peer) {
            if endpoint.nostr || endpoint.glaux {
                any |= endpoint.verified;
                all &= endpoint.verified;
            }
        }
        let address_verified = !r.address.is_empty() && (r.address_verified
            || peer.is_some_and(|p| p.address == r.address && p.address_verified));
        if !r.address.is_empty() {
            any |= address_verified;
            all &= address_verified;
        }
        if let Some(row) = rows.get_mut(i) {
            row.address_verified = address_verified;
            row.fully_verified = any && all;
            row.partial = any && !all;
        }
    }
}

fn says(person: &crate::ui::PersonFound, query: &str) -> bool {
    let query = fly_paycore_board_pipe::lower(query.trim());
    query.is_empty() || [&person.name, &person.words].iter().any(|s| fly_paycore_board_pipe::lower(s).contains(&query))
}

/// Every line by its own name, in the order they stand in.
pub(crate) fn line_order(rows: &slint::ModelRc<crate::ui::Waiting>, asks: &slint::ModelRc<crate::ui::ChatRequestRow>) -> slint::SharedString {
    let mut order = String::new();
    for row in rows.iter() {
        if row.token.is_empty() { order.push_str(&format!("{}|{}\n", row.who, row.what)); } else { order.push_str(&format!("{}\n", row.token)); }
    }
    for ask in asks.iter() { order.push_str(&format!("+{}\n", ask.token)); }
    order.into()
}

pub(crate) fn wire(app: &App) {
    app.global::<crate::ui::Decisions>().on_line_order(|rows, asks| line_order(&rows, &asks));
    app.global::<People>().on_matches(|person, query| says(&person, &query));
    app.global::<People>().on_any_found(|people, query| people.iter().any(|person| says(&person, &query)));
    app.global::<People>().on_filter_list(|contacts, routes, groups, count, query| list(&contacts, &routes, &groups, count, &query));
}

type Rows<T> = slint::ModelRc<T>;

/// Whose rows the list shows: by a name, a key or an address.
fn list(contacts: &Rows<crate::ui::Contact>, routes: &Rows<ContactEndpoint>, groups: &Rows<crate::ui::GroupRow>, count: i32, query: &str) -> PeopleFilter {
    let query = fly_paycore_board_pipe::lower(query.trim());
    let matches = |s: &str| query.is_empty() || fly_paycore_board_pipe::lower(s).contains(&query);
    let people: Vec<bool> = contacts.iter().take(usize::try_from(count).unwrap_or(0)).enumerate().map(|(i, c)| {
        let r = routes.row_data(i).unwrap_or_default();
        matches(&c.name) || matches(&r.address) || matches(&r.key) || matches(&r.npub)
    }).collect();
    let talks: Vec<bool> = groups.iter().map(|g| matches(&g.name)).collect();
    PeopleFilter { any: people.iter().chain(&talks).any(|shown| *shown), contacts: model(people), groups: model(talks) }
}

/// The window of its own has the same list and the same search.
pub(crate) fn wire_window(book: &crate::ui::AddressBookWindow) {
    let people = book.global::<People>();
    people.on_matches(|person, query| says(&person, &query));
    people.on_any_found(|people, query| people.iter().any(|person| says(&person, &query)));
    people.on_filter_list(|contacts, routes, groups, count, query| list(&contacts, &routes, &groups, count, &query));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_badge_requires_every_channel_and_address() {
        let mut rows = [
            ContactEndpoint { nostr: true, verified: true, peer: 1, address: "a".into(), ..Default::default() },
            ContactEndpoint { glaux: true, peer: 0, address: "a".into(), ..Default::default() },
        ];
        coverage(&mut rows);
        assert!(rows.iter().all(|r| r.partial && !r.fully_verified));
        rows[1].verified = true;
        coverage(&mut rows);
        assert!(rows.iter().all(|r| r.partial));
        rows[0].address_verified = true;
        let mut conflict = rows.clone();
        conflict[1].address = "other".into();
        coverage(&mut conflict);
        assert!(!conflict[1].address_verified && !conflict[1].fully_verified);
        coverage(&mut rows);
        assert!(rows.iter().all(|r| r.address_verified && !r.partial && r.fully_verified));
    }

    #[test]
    fn tor_trust_requires_a_reciprocal_pair_and_a_nonempty_address() {
        for (left, right, address, glaux) in [
            (-1, 0, "a", true), (1, -1, "a", true), (1, 2, "a", true),
            (1, 0, "a", false), (1, 0, "", true),
        ] {
            let mut rows = [
                ContactEndpoint { nostr: true, peer: left, address: address.into(), ..Default::default() },
                ContactEndpoint { glaux, nostr: !glaux, peer: right, address: address.into(),
                    address_verified: true, verified: true, ..Default::default() },
            ];
            coverage(&mut rows);
            assert!(!rows[0].address_verified);
            assert_eq!(rows[1].address_verified, !address.is_empty());
        }
    }
}

/// A line replaced in the middle is a change too: the list then takes no press for a moment.
#[test]
fn every_line_counts_in_the_order_of_questions() {
    let row = |token: &str| crate::ui::Waiting { token: token.into(), ..Default::default() };
    let order = |rows: &[&str], asks: &[&str]| line_order(&model(rows.iter().map(|t| row(t)).collect()),
        &model(asks.iter().map(|t| crate::ui::ChatRequestRow { token: (*t).into(), ..Default::default() }).collect()));
    assert_eq!(order(&["a", "b", "c"], &["x", "y"]), order(&["a", "b", "c"], &["x", "y"]));
    assert_ne!(order(&["a", "b", "c"], &[]), order(&["a", "d", "c"], &[]));
    assert_ne!(order(&["a"], &["x", "y"]), order(&["a"], &["x", "z"]));
    assert_ne!(order(&["a"], &[]), order(&[], &["a"]));
}
