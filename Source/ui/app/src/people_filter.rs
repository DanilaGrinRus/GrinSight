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

pub(crate) fn wire(app: &App) {
    app.global::<People>().on_matches(|person, query| says(&person, &query));
    app.global::<People>().on_any_found(|people, query| people.iter().any(|person| says(&person, &query)));
    app.global::<People>().on_filter_list(|contacts, routes, groups, count, chats, query, filter| {
        let query = fly_paycore_board_pipe::lower(&query);
        let matches = |s: &str| query.is_empty() || fly_paycore_board_pipe::lower(s).contains(&query);
        let mut all = 0i32;
        let mut verified = 0i32;
        let mut hidden = 0i32;
        let mut group_count = 0i32;
        let mut visible = Vec::new();
        for (i, c) in contacts.iter().take(count.max(0) as usize).enumerate() {
            let r = routes.row_data(i).unwrap_or_default();
            let found = (!chats || r.nostr || r.glaux)
                && (matches(&c.name) || matches(&r.address) || matches(&r.key) || matches(&r.npub));
            if found {
                if r.hidden { hidden = hidden.saturating_add(1); }
                else {
                    all = all.saturating_add(1);
                    if r.fully_verified || r.level >= 2 { verified = verified.saturating_add(1); }
                }
            }
            visible.push(found && match filter {
                0 => !r.hidden,
                1 => !r.hidden && (r.fully_verified || r.level >= 2),
                3 => r.hidden,
                _ => false,
            });
        }
        let mut shown_groups = Vec::new();
        for g in groups.iter() {
            let found = matches(&g.name);
            if found { group_count = group_count.saturating_add(1); }
            shown_groups.push(found && matches!(filter, 0 | 2));
        }
        PeopleFilter {
            counts: model(vec![all.saturating_add(group_count), verified, group_count, hidden]),
            contacts: model(visible), groups: model(shown_groups),
        }
    });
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
