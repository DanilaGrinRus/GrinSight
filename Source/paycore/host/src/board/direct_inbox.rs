//! Which reply keys may be asked for over a direct connection.
//!
//! A subscription for replies names the key of the listing. Over a direct
//! connection the relay sees the device's address next to that key, so a
//! key is asked for directly only after the owner confirmed a direct
//! publication or reply for that very listing. Over Tor nothing changes.

use super::*;

const TOKEN_DOMAIN: &[u8] = b"GrinSight board direct inbox v1";

/// Names a reply key in the saved set. Bound to the key, not to the listing:
/// a favorite forgotten and answered again has a new key and no confirmation.
fn token(key: &Key) -> String {
    hex(&Sha256::new().chain_update(TOKEN_DOMAIN).chain_update(key.0).finalize())
}

impl Service {
    fn direct_now(&self) -> bool {
        matches!(self.active_config.as_ref().map(|config| &config.route), Some(Route::Direct))
    }

    /// A publication, change or reply for this listing is about to leave
    /// over the owner's authorised direct board route. A failed
    /// write leaves the listing unconfirmed: its replies wait for Tor.
    pub(super) fn confirm_direct_inbox(&mut self, id: &str, confirmed: bool) {
        if !confirmed || !self.direct_now() { return; }
        let Some(name) = self.saved.own.get(id).map(|item| token(&item.key))
            .or_else(|| self.saved.favorites.get(id).map(|item| token(&item.key))) else { return; };
        if self.saved.direct_inbox.contains(&name) { return; }
        let mut saved = self.saved.clone();
        let live: BTreeSet<String> = saved.own.values().map(|item| token(&item.key))
            .chain(saved.favorites.values().map(|item| token(&item.key))).collect();
        saved.direct_inbox.retain(|known| live.contains(known));
        saved.direct_inbox.insert(name);
        let _ = self.store(saved);
    }

    /// Over a direct connection only confirmed keys are asked for. Over Tor
    /// every key is, as before.
    pub(super) fn inbox_key_allowed(&self, key: &Key) -> bool {
        !self.direct_now() || self.saved.direct_inbox.contains(&token(key))
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::checked::{Checked, TestResult};
    use crate::module_file::fixture;
    use fly_paycore_board_pipe::Category;

    fn draft(title: &str) -> TestResult<Draft> {
        // read as JSON: the test names only the fields it needs, whatever else a draft gains
        serde_json::from_value(json!({"title": title, "text": "Fixture text", "category": Category::Sell}))
            .checked()
    }

    fn route(service: &mut Service, route: Route) -> TestResult {
        service.active_config = Some(Config {
            backup_only: false, route, identity: board_identity::identity().checked()?,
            tor_relays: Vec::new(), chat_relays: Vec::new(), direct_relays: Vec::new(), book_relays: Vec::new(), data_dir: String::new(),
        });
        Ok(())
    }

    fn tor() -> Route { Route::Tor { bridges: String::new() } }

    /// Every listing the inbox would ask the relays about, over many turns.
    fn polled(service: &mut Service) -> TestResult<BTreeSet<String>> {
        let mut seen = BTreeSet::new();
        let mut time = Instant::now().checked_add(Duration::from_secs(60)).checked()?;
        for _ in 0..64 {
            service.next_inbox = time;
            if let Some((Job::Inbox { id }, Request::NextIncoming { listing, key, .. })) = service.next_inbox_job(time) {
                assert_eq!(id, listing);
                let stored = service.saved.own.get(&id).map(|item| &item.key)
                    .or_else(|| service.saved.favorites.get(&id).map(|item| &item.key)).checked()?;
                assert!(*stored == key);
                seen.insert(id);
            }
            time = time.checked_add(Duration::from_secs(10)).checked()?;
        }
        Ok(seen)
    }

    fn publish(service: &mut Service, title: &str, confirmed: bool) -> TestResult<String> {
        let result = service.publish_draft(draft(title)?, "en".into(), None, true, confirmed).map_err(|e| crate::checked::TestFailure::new(e.kind))?;
        service.queued = None;
        service.activity = None;
        Ok(result.get("id").and_then(Value::as_str).checked()?.to_owned())
    }

    fn favorite(service: &mut Service, id: &str, author: &str, key: u8) -> TestResult {
        let created_at = now();
        service.saved.favorites.insert(id.to_owned(), Favorite {
            view: serde_json::from_value(json!({
                "id": id, "event_id": "a".repeat(64), "author": author, "identifier": "fixture",
                "title": "Fixture", "text": "Fixture", "category": Category::Sell, "price": null,
                "location": null, "tags": [], "created_at": created_at,
                "expires_at": created_at.saturating_add(fly_paycore_board_pipe::LISTING_SECS), "sold": false, "others": true,
            })).checked()?,
            key: Key([key; 32]), messages: Vec::new(),
        });
        Ok(())
    }

    #[test]
    fn a_listing_published_over_tor_is_not_asked_for_directly() -> TestResult {
        let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.saved.enabled = true;
        route(&mut service, tor())?;
        // The window may send the flag on any route: over Tor it confirms nothing.
        let private = publish(&mut service, "Published over Tor", true)?;
        assert_eq!(polled(&mut service)?, BTreeSet::from([private.clone()]));

        route(&mut service, Route::Direct)?;
        assert!(polled(&mut service)?.is_empty(), "the relay would see the address next to the author's key");
        let open = publish(&mut service, "Published directly", true)?;
        assert_eq!(polled(&mut service)?, BTreeSet::from([open.clone()]));

        route(&mut service, tor())?;
        assert_eq!(polled(&mut service)?, BTreeSet::from([private.clone(), open.clone()]));

        // The choice is kept with the listings and survives a restart.
        drop(service);
        let mut service = Service::new(&places, &secrets);
        assert!(!service.damaged);
        route(&mut service, Route::Direct)?;
        assert_eq!(polled(&mut service)?, BTreeSet::from([open.clone()]));
        // An archived listing follows the same rule.
        for item in service.saved.own.values_mut() { item.archived = true; }
        assert_eq!(polled(&mut service)?, BTreeSet::from([open.clone()]));
        route(&mut service, tor())?;
        assert_eq!(polled(&mut service)?, BTreeSet::from([private, open]));
        Ok(())
    }

    #[test]
    fn a_direct_change_or_reply_confirms_that_listing_only() -> TestResult {
        let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.saved.enabled = true;
        route(&mut service, tor())?;
        let extended = publish(&mut service, "Extended directly later", false)?;
        let answered = publish(&mut service, "Answered directly later", false)?;
        let silent = publish(&mut service, "Never touched directly", false)?;
        route(&mut service, Route::Direct)?;
        assert!(polled(&mut service)?.is_empty());

        // Without the owner's word nothing is confirmed, whatever the route.
        assert!(service.queue_edit("extend", extended.clone(), false).is_ok());
        service.queued = None;
        service.activity = None;
        assert!(polled(&mut service)?.is_empty());
        assert!(service.queue_edit("extend", extended.clone(), true).is_ok());
        service.queued = None;
        service.activity = None;
        assert_eq!(polled(&mut service)?, BTreeSet::from([extended.clone()]));

        service.deliver(answered.clone(), "c".repeat(64), "d".repeat(64), "envelope".into(), "ticket".into(), true);
        service.queued = None;
        service.activity = None;
        assert_eq!(polled(&mut service)?, BTreeSet::from([extended.clone(), answered.clone()]));
        assert!(!polled(&mut service)?.contains(&silent));
        Ok(())
    }

    #[test]
    fn a_favorite_answered_over_tor_is_not_asked_for_directly() -> TestResult {
        let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.saved.enabled = true;
        let (first, second, author) = ("1".repeat(64), "2".repeat(64), "a".repeat(64));
        favorite(&mut service, &first, &author, 21)?;
        favorite(&mut service, &second, &author, 22)?;
        route(&mut service, tor())?;
        assert_eq!(polled(&mut service)?.len(), 2);
        route(&mut service, Route::Direct)?;
        assert!(polled(&mut service)?.is_empty(), "the relay would tie the address to the reply key");

        service.deliver(first.clone(), author.clone(), "d".repeat(64), "envelope".into(), "ticket".into(), true);
        service.queued = None;
        service.activity = None;
        assert_eq!(polled(&mut service)?, BTreeSet::from([first.clone()]));

        // Forgotten and answered again over Tor: a new key, and no old consent for it.
        let mut saved = service.saved.clone();
        saved.favorites.remove(&first);
        assert!(service.store(saved).is_ok());
        favorite(&mut service, &first, &author, 23)?;
        assert!(polled(&mut service)?.is_empty());
        Ok(())
    }

    #[test]
    fn a_snapshot_without_confirmations_reads_and_writes_as_before() -> TestResult {
        let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.saved.enabled = true;
        route(&mut service, tor())?;
        let id = publish(&mut service, "Published over Tor", false)?;
        let written = serde_json::to_value(&service.saved).checked()?;
        // Nothing new is written until a direct confirmation exists, so an
        // earlier build still opens the snapshot.
        assert!(written.get("direct_inbox").is_none());
        let old: Saved = serde_json::from_value(written).checked()?;
        assert!(old.own.contains_key(&id));
        route(&mut service, Route::Direct)?;
        assert!(polled(&mut service)?.is_empty());
        Ok(())
    }
}
