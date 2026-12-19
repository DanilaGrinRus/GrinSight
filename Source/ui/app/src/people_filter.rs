//! Contact-wide badges are presentation only. Payment approval still checks its own endpoint.
use crate::{model, ui::{App, ContactEndpoint, People, PeopleFilter}};
use slint::{ComponentHandle, Model};

pub(crate) fn coverage(rows: &mut [ContactEndpoint]) {
    for i in 0..rows.len() {
        let r = &rows[i];
        let peer = usize::try_from(r.peer).ok().and_then(|j| rows.get(j));
        let mut any = false;
        let mut all = true;
        for endpoint in std::iter::once(r).chain(peer) {
            if endpoint.nostr || endpoint.glaux {
                any |= endpoint.verified;
                all &= endpoint.verified;
            }
        }
        if !r.address.is_empty() {
            let checked = r.address_verified || peer.is_some_and(|p| p.address == r.address && p.address_verified);
            any |= checked;
            all &= checked;
        }
        rows[i].fully_verified = any && all;
        rows[i].partial = any && !all;
    }
}

pub(crate) fn wire(app: &App) {
    app.global::<People>().on_filter_list(|contacts, routes, groups, count, chats, query, filter| {
        let query = query.trim().to_lowercase();
        let matches = |s: &str| query.is_empty() || s.to_lowercase().contains(&query);
        let mut all = 0;
        let mut verified = 0;
        let mut hidden = 0;
        let mut group_count = 0;
        let mut visible = Vec::new();
        for (i, c) in contacts.iter().take(count.max(0) as usize).enumerate() {
            let r = routes.row_data(i).unwrap_or_default();
            let found = (!chats || r.nostr || r.glaux)
                && (matches(&c.name) || matches(&r.address) || matches(&r.key) || matches(&r.npub));
            if found {
                if r.hidden { hidden += 1; }
                else {
                    all += 1;
                    if r.fully_verified { verified += 1; }
                }
            }
            visible.push(found && match filter {
                0 => !r.hidden,
                1 => !r.hidden && r.fully_verified,
                3 => r.hidden,
                _ => false,
            });
        }
        let mut shown_groups = Vec::new();
        for g in groups.iter() {
            let found = matches(&g.name);
            if found { group_count += 1; }
            shown_groups.push(found && matches!(filter, 0 | 2));
        }
        PeopleFilter {
            counts: model(vec![all + group_count, verified, group_count, hidden]),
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
        coverage(&mut rows);
        assert!(rows.iter().all(|r| !r.partial && r.fully_verified));
        rows[1].address = "other".into();
        coverage(&mut rows);
        assert!(!rows[1].fully_verified);
    }
}
