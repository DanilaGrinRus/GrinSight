use super::{address, client, hex, hex32, key_of_address, refresh, spawn, with, App, ContactRec, QUICK};
use serde_json::{json, Value};
use slint::{ComponentHandle, Model};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

const RECENT: Duration = Duration::from_secs(300);
const MAX_ACTIVITY: usize = 256;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(i32)]
pub(super) enum Phrase {
    // The six-word Nostr comparison does not apply to a signed GlauxMail invitation.
    NotApplicable = -1,
    #[default]
    Idle,
    Waiting,
    Matches,
    Mismatch,
    Timeout,
    Unavailable,
    MissingDetails,
}

impl Phrase {
    pub(super) fn received(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some("waiting") => Self::Waiting,
            Some("matches") => Self::Matches,
            Some("mismatch") => Self::Mismatch,
            Some("timeout") => Self::Timeout,
            Some("unavailable") => Self::Unavailable,
            _ => Self::Idle,
        }
    }
}

pub(super) fn after_add(app: &App, key: String) {
    if !app.global::<crate::ui::Settings>().get_compare_new() || key.is_empty() {
        return;
    }
    with(|flow| {
        if !flow.pending_comparisons.contains(&key) {
            flow.pending_comparisons.push_back(key);
        }
    });
}

fn next_comparison(queue: &mut VecDeque<String>, contacts: &[ContactRec], blocked: bool) -> Option<i32> {
    if blocked { return None; }
    while let Some(key) = queue.front() {
        if let Some((index, contact)) = contacts.iter().enumerate().find(|(_, c)| c.key == *key || c.npub == *key) {
            if !contact.checked && Binding::of(contact).is_some_and(|b| !b.address.is_empty()) {
                return i32::try_from(index).ok();
            }
        }
        queue.pop_front();
    }
    None
}

/// Only consume a request once the comparison actually opened. A wallet
/// refresh can arrive while the accepting dialog or a native child is up.
pub(super) fn compare_when_free(app: &App) {
    if with(|f| f.pending_comparisons.is_empty()) { return; }
    if !app.global::<crate::ui::Settings>().get_compare_new() {
        with(|f| f.pending_comparisons.clear());
        return;
    }
    let market = app.global::<crate::ui::Marketplace>();
    let blocked = !has_self_details(app) || app.get_busy() || app.get_sheet_busy()
        || super::address_book::comparison_blocked(app)
        || app.global::<crate::ui::ConnectionCheck>().get_open()
        || market.get_modules_open() || market.get_apart_open() || market.get_exchange_open();
    let index = with(|f| next_comparison(&mut f.pending_comparisons, &f.contacts, blocked));
    if let Some(index) = index {
        app.invoke_contact_compare(index);
        if app.get_sheet() == 6 && app.get_contact_comparing() {
            with(|f| { f.pending_comparisons.pop_front(); });
        }
    }
}

fn has_details(app: &App, contact: &ContactRec) -> bool {
    Binding::of(contact).is_some() && has_self_details(app)
}

pub(super) fn has_self_details(app: &App) -> bool {
    app.get_identity_made() && !app.get_address_full().is_empty()
}

#[derive(Clone, PartialEq, Eq)]
struct Binding {
    key: String,
    address: String,
}

impl Binding {
    fn of(contact: &ContactRec) -> Option<Self> {
        if contact.glaux || contact.npub.is_empty() || contact.key.is_empty() {
            return None;
        }
        Some(Self { key: contact.key.clone(), address: contact.address.clone()? })
    }

    fn is(&self, contact: &ContactRec) -> bool {
        !contact.glaux && !contact.npub.is_empty() && self.key == contact.key
            && contact.address.as_deref() == Some(self.address.as_str())
    }
}

struct Request {
    binding: Binding,
    origin: Origin,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Manual,
    Background { received: Instant, first_word_differs: bool },
}

struct Activity {
    key: String,
    id: String,
    received: Instant,
    pending: bool,
    first_word_differs: bool,
}

struct Hint {
    address: String,
    open: bool,
}

impl Hint {
    fn is_for(&self, contact: &ContactRec) -> bool {
        !contact.glaux && !contact.npub.is_empty()
            && contact.address.as_deref().and_then(|s| address(s).ok()).as_ref().and_then(key_of_address)
                .map(|key| hex(&key)).as_deref() == Some(self.address.as_str())
    }
}

/// A queue of local starts and the transient evidence for this opening.
/// The bridge remains authoritative about the phase and about the owner's mark.
#[derive(Default)]
pub(super) struct Session {
    activity: VecDeque<Activity>,
    queue: VecDeque<Request>,
    starting: Option<Request>,
    manual: BTreeMap<String, Binding>,
    retried: BTreeSet<String>,
    rechecked: BTreeMap<String, Binding>,
    hints: BTreeMap<String, Hint>,
    saved: BTreeSet<String>,
}

impl Session {
    pub(super) fn saved(&mut self, locator: String) {
        self.saved.insert(locator);
    }

    fn observe(&mut self, key: &str, id: &str, received: Instant, first_word_differs: bool) {
        if self.activity.iter().any(|item| item.key == key && item.id == id) {
            return;
        }
        if self.activity.len() >= MAX_ACTIVITY {
            self.activity.pop_front();
        }
        self.activity.push_back(Activity {
            key: key.to_owned(), id: id.to_owned(), received, pending: true, first_word_differs,
        });
    }

    pub(super) fn event(&mut self, event: &Value, received: Instant) {
        let Some(key) = event.get("from").and_then(Value::as_str).filter(|key| hex32(key).is_some()) else { return };
        let kind = event.get("kind").and_then(Value::as_str);
        if kind == Some("contact_phrase") && event.get("check").and_then(Value::as_str) == Some("peer_checked") {
            let Some(address) = event.get("address").and_then(Value::as_str).and_then(hex32) else { return };
            let address = hex(&address);
            if !self.hints.get(key).is_some_and(|hint| hint.address == address) {
                self.hints.insert(key.to_owned(), Hint { address, open: true });
            }
            return;
        }
        let first_word_differs = kind == Some("dropped") && event.get("reason").and_then(Value::as_str)
            == Some("contact comparison needs a fresh check");
        if first_word_differs || matches!(kind, Some("message" | "needs_approval" | "payment_answered" | "reply_held" | "reply_signed")) {
            if let Some(id) = event.get("id").and_then(Value::as_str).filter(|id| hex32(id).is_some()) {
                self.observe(key, id, received, first_word_differs);
            }
        }
    }

    fn enqueue(&mut self, binding: Binding, origin: Origin) {
        if self.starting.as_ref().is_some_and(|attempt| attempt.binding == binding) {
            return;
        }
        if let Some(old) = self.queue.iter_mut().find(|request| request.binding == binding) {
            old.origin = match (old.origin, origin) {
                (Origin::Manual, _) | (_, Origin::Manual) => Origin::Manual,
                (Origin::Background { received: earlier, first_word_differs: prior },
                 Origin::Background { received, first_word_differs }) => Origin::Background {
                    received: earlier.max(received), first_word_differs: prior || first_word_differs,
                },
            };
            return;
        }
        self.queue.push_back(Request { binding, origin });
    }

    pub(super) fn reconcile(&mut self, before: &[ContactRec], contacts: &[ContactRec], enabled: bool, now: Instant) {
        self.hints.retain(|key, hint| {
            contacts.iter().any(|c| c.key == *key && !c.checked && hint.is_for(c))
        });
        self.manual.retain(|_, binding| {
            let Some(current) = contacts.iter().find(|c| binding.is(c)) else { return false };
            // An unsolicited exchange after a previous manual one is automatic.
            current.phrase != Phrase::Waiting
                || !before.iter().any(|c| binding.is(c) && c.phrase != Phrase::Waiting)
                || self.starting.as_ref().is_some_and(|r| &r.binding == binding)
        });
        self.rechecked.retain(|_, binding| contacts.iter().any(|c| binding.is(c)));
        self.queue.retain(|r| contacts.iter().any(|c| r.binding.is(c)));
        let saved = std::mem::take(&mut self.saved);
        if !enabled {
            self.queue.clear();
            return;
        }
        // Read the host's current phase before interpreting a delivery notice.
        // Notice IDs remain in the bounded history even after their activity
        // expires, so an unanswered payment cannot refresh its own timestamp.
        let mut ready = Vec::new();
        for contact in contacts {
            let Some(binding) = Binding::of(contact) else { continue };
            let changed = saved.contains(&contact.key) || saved.contains(&contact.npub)
                || !before.iter().any(|old| binding.is(old) && old.raw_name == contact.raw_name);
            let observed = self.activity.iter_mut().filter(|item| {
                item.key == contact.key && now.saturating_duration_since(item.received) < RECENT
            });
            let mut recent = None;
            let mut first_word_differs = false;
            for item in observed {
                if item.pending || changed {
                    recent = Some(item.received);
                    first_word_differs |= item.pending && item.first_word_differs;
                    item.pending = false;
                }
            }
            if let Some(received) = recent.filter(|_| matches!(contact.phrase, Phrase::Idle | Phrase::Timeout) || first_word_differs) {
                ready.push((received, binding, first_word_differs));
            }
        }
        ready.sort_by_key(|(received, _, _)| *received);
        for (received, binding, first_word_differs) in ready {
            self.enqueue(binding, Origin::Background { received, first_word_differs });
        }
    }

    fn next(&mut self, contacts: &[ContactRec], now: Instant) -> Option<Request> {
        if self.starting.is_some() {
            return None;
        }
        // A phone that went offline may leave its check pending for five
        // minutes. A manual check of another peer has an independent nonce.
        let waiting = contacts.iter().any(|c| c.phrase == Phrase::Waiting);
        loop {
            let r = if waiting {
                let i = self.queue.iter().position(|r| r.origin == Origin::Manual
                    && contacts.iter().any(|c| r.binding.is(c) && c.phrase != Phrase::Waiting))?;
                self.queue.remove(i)?
            } else {
                self.queue.pop_front()?
            };
            let Some(contact) = contacts.iter().find(|c| r.binding.is(c)) else { continue };
            let key = &r.binding.key;
            if let Origin::Background { received, first_word_differs } = r.origin {
                if now.saturating_duration_since(received) >= RECENT {
                    continue;
                }
                if !matches!(contact.phrase, Phrase::Idle | Phrase::Timeout)
                    && (!first_word_differs || self.rechecked.contains_key(key))
                {
                    continue;
                }
                if self.retried.contains(key) {
                    continue;
                }
                if contact.phrase == Phrase::Timeout {
                    self.retried.insert(key.clone());
                }
                if first_word_differs {
                    self.rechecked.insert(key.clone(), r.binding.clone());
                }
                self.manual.remove(key);
            } else {
                self.manual.insert(key.clone(), r.binding.clone());
            }
            self.starting = Some(Request { binding: r.binding.clone(), origin: r.origin });
            return Some(r);
        }
    }

    pub(super) fn hint(&self, contact: &ContactRec) -> bool {
        !contact.checked && self.hints.get(&contact.key)
            .is_some_and(|hint| hint.open && hint.is_for(contact))
    }

    fn dismiss(&mut self, key: &str) {
        if let Some(hint) = self.hints.get_mut(key) {
            hint.open = false;
        }
    }

    fn visible_phase(&self, contact: &ContactRec) -> Phrase {
        if self.starting.as_ref().is_some_and(|attempt| attempt.binding.is(contact)) {
            return Phrase::Waiting;
        }
        if contact.phrase == Phrase::Timeout && !self.manual.contains_key(&contact.key) {
            return Phrase::Idle;
        }
        contact.phrase
    }
}

pub(super) fn shown(app: &App, contact: &ContactRec, session: &Session) -> i32 {
    if contact.glaux {
        return Phrase::NotApplicable as i32;
    }
    if !has_details(app, contact) {
        return Phrase::MissingDetails as i32;
    }
    session.visible_phase(contact) as i32
}

pub(super) fn show_editor(app: &App, contact: Option<&ContactRec>, session: &Session) {
    let (phase, hint) = contact.map_or((Phrase::Idle as i32, false), |c| (shown(app, c, session), session.hint(c)));
    app.set_contact_edit_phrase(phase);
    app.set_contact_peer_check_hint(hint);
}

fn show_row(app: &App, key: &str) {
    let Some((index, checked, phase, hint, editing)) = with(|f| {
        let (index, contact) = f.contacts.iter().enumerate().find(|(_, c)| c.key == key)?;
        Some((index, contact.checked, shown(app, contact, &f.phrase_checks), f.phrase_checks.hint(contact),
            f.edit_key.as_deref() == Some(key) && contact.address.as_deref() == Some(app.get_contact_stored_address().as_str())))
    }) else { return };
    let contacts = app.get_contacts();
    if let Some(mut row) = contacts.row_data(index) {
        row.checked = checked;
        row.phrase = phase;
        row.peer_check_hint = hint;
        contacts.set_row_data(index, row);
    }
    if editing {
        app.set_contact_peer_check_hint(hint);
        app.set_contact_edit_phrase(phase);
    }
    super::apart::show_phrase(key, phase, hint);
}

pub(super) fn dismiss_hint(app: &App, index: i32) {
    let key = with(|f| {
        let key = if index == -1 && app.get_sheet() == 6 {
            f.edit_key.clone()
        } else {
            usize::try_from(index).ok().and_then(|i| f.contacts.get(i)).map(|c| c.key.clone())
        }?;
        f.phrase_checks.dismiss(&key);
        Some(key)
    });
    if let Some(key) = key {
        show_row(app, &key);
    }
}

pub(super) fn owner_mark(app: &App, key: &str, checked: bool) {
    with(|f| {
        if let Some(contact) = f.contacts.iter_mut().find(|c| c.key == key) {
            contact.checked = checked;
        }
        if checked {
            f.phrase_checks.dismiss(key);
        }
    });
    show_row(app, key);
}

pub(super) fn start(app: &App, index: i32) {
    if !matches!(app.get_page(), 1 | 4 | 5) || app.get_sheet_busy() || app.get_busy() {
        return;
    }
    let Some(contact) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).cloned())) else {
        return;
    };
    if !has_details(app, &contact) || contact.phrase == Phrase::Waiting {
        return;
    }
    if !app.get_nostr_on() || client().is_none() {
        with(|f| {
            if let Some(current) = f.contacts.iter_mut().find(|c| c.key == contact.key) {
                current.phrase = Phrase::Unavailable;
            }
        });
        show_row(app, &contact.key);
        return;
    }
    if let Some(binding) = Binding::of(&contact) {
        with(|f| f.phrase_checks.enqueue(binding, Origin::Manual));
        refresh(app);
    }
}

/// Pump after a complete contacts read. The next read is requested after
/// the RPC receipt, so a snapshot from before it cannot release the queue.
pub(super) fn pump(app: &App) {
    if !matches!(app.get_page(), 1 | 4 | 5) || !app.get_nostr_on()
        || app.get_sheet_busy() || app.get_busy() || !has_self_details(app)
    {
        return;
    }
    let Some(client) = client() else { return };
    let Some(request) = with(|f| f.phrase_checks.next(&f.contacts, Instant::now())) else { return };
    show_row(app, &request.binding.key);
    let target = request.binding.key.clone();
    let expected = address(&request.binding.address).ok().as_ref().and_then(key_of_address);
    let Some(expected) = expected else {
        with(|f| f.phrase_checks.starting = None);
        show_row(app, &target);
        return;
    };
    spawn(app, move || client.call("paycore.contacts.compare", json!({ "key": target, "expected_address": hex(&expected) }), QUICK), move |app, result| {
        let phase = match result {
            Ok(reply) => Phrase::received(reply.get("check")),
            Err(_) => Phrase::Unavailable,
        };
        with(|f| {
            f.phrase_checks.starting = None;
            if let Some(contact) = f.contacts.iter_mut().find(|c| request.binding.is(c)) {
                contact.phrase = phase;
            }
        });
        show_row(app, &request.binding.key);
        refresh(app);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contact(key: u8, saved_address: Option<u8>) -> ContactRec {
        ContactRec {
            key: hex(&[key; 32]),
            npub: String::from("synthetic message key"),
            shown: String::new(),
            raw_name: String::new(),
            glaux: false,
            channel_active: true, needs_signed_invite: false, glaux_route: Default::default(),
            address: saved_address.map(|byte| super::super::address_of_key(&[byte; 32], true)),
            checked: false,
            phrase: Phrase::Idle,
        }
    }

    #[test]
    fn queued_comparison_waits_for_free_window_and_uses_fresh_contact_order() {
        let mut checked = contact(1, Some(3));
        checked.checked = true;
        let incomplete = contact(2, None);
        let new = contact(3, Some(7));
        let mut queue = VecDeque::from([checked.key.clone(), incomplete.key.clone(), new.key.clone()]);
        let mut list = [checked, incomplete, new];
        assert_eq!(next_comparison(&mut queue, &list, true), None);
        assert_eq!(queue.len(), 3);
        list.swap(0, 2);
        assert_eq!(next_comparison(&mut queue, &list, false), Some(0));
        assert_eq!(queue.len(), 1, "until the dialog has actually opened");
        assert_eq!(next_comparison(&mut queue, &[], false), None);
        assert!(queue.is_empty());
    }

    fn message(c: &ContactRec, id: u8, kind: &str) -> Value {
        json!({ "kind": kind, "from": c.key, "id": hex(&[id; 32]) })
    }

    #[test]
    fn messages_and_payments_wait_their_turn_with_manual_checks() -> Result<(), &'static str> {
        let now = Instant::now();
        let first = contact(11, Some(1));
        let mut second = contact(12, Some(2));
        let third = contact(13, Some(3));
        let mut session = Session::default();
        session.event(&message(&first, 21, "message"), now);
        session.event(&message(&second, 22, "needs_approval"), now);
        let contacts = [first.clone(), second.clone(), third.clone()];
        session.reconcile(&contacts, &contacts, true, now);
        session.enqueue(Binding::of(&third).ok_or("complete binding")?, Origin::Manual);
        assert_eq!(session.next(&contacts, now).ok_or("scheduled check")?.binding.key, first.key);
        assert!(session.next(&contacts, now).is_none(), "one RPC in flight");
        session.starting = None;
        second.phrase = Phrase::Waiting;
        assert_eq!(session.next(&[first.clone(), second.clone(), third.clone()], now).ok_or("manual check independent of busy peer")?.binding.key, third.key);
        session.starting = None;
        assert_eq!(session.next(&contacts, now).ok_or("scheduled check")?.binding.key, second.key);
        session.starting = None;
        assert!(session.next(&contacts, now).is_none());
        Ok(())
    }

    #[test]
    fn saving_details_uses_recent_activity_and_keeps_duplicates_from_renewing_it() -> Result<(), &'static str> {
        let now = Instant::now();
        let mut missing = contact(31, None);
        let ready = contact(31, Some(4));
        let mut session = Session::default();
        let msg = message(&missing, 32, "payment_answered");
        session.event(&msg, now);
        session.reconcile(&[], std::slice::from_ref(&missing), true, now);
        assert!(session.next(std::slice::from_ref(&missing), now).is_none());
        let recent = now.checked_add(Duration::from_secs(20)).ok_or("instant overflow")?;
        session.reconcile(std::slice::from_ref(&missing), std::slice::from_ref(&ready), true, recent);
        assert_eq!(session.next(std::slice::from_ref(&ready), recent).ok_or("scheduled check")?.binding.key, ready.key);
        session.starting = None;
        let contacts = std::slice::from_ref(&ready);
        session.reconcile(contacts, contacts, true, recent);
        assert!(session.next(contacts, recent).is_none());
        session.saved(ready.key.clone());
        session.reconcile(contacts, contacts, true, recent);
        assert_eq!(session.next(contacts, recent).ok_or("scheduled check after save")?.binding.key, ready.key);

        let overdue = now.checked_add(RECENT).ok_or("instant overflow")?;
        session.starting = None;
        session.event(&msg, overdue);
        missing.address = ready.address.clone();
        let changed = contact(31, Some(5));
        session.reconcile(&[missing], std::slice::from_ref(&changed), true, overdue);
        assert!(session.next(std::slice::from_ref(&changed), overdue).is_none());
        Ok(())
    }

    #[test]
    fn one_background_retry_hides_timeouts_and_manual_checks_remain_possible() -> Result<(), &'static str> {
        let now = Instant::now();
        let mut c = contact(41, Some(6));
        let mut session = Session::default();
        session.event(&message(&c, 42, "message"), now);
        session.reconcile(&[], std::slice::from_ref(&c), true, now);
        session.next(std::slice::from_ref(&c), now).ok_or("scheduled check")?;
        session.starting = None;
        c.phrase = Phrase::Timeout;
        assert_eq!(session.visible_phase(&c), Phrase::Idle);
        session.event(&message(&c, 43, "reply_held"), now);
        session.reconcile(std::slice::from_ref(&c), std::slice::from_ref(&c), true, now);
        session.next(std::slice::from_ref(&c), now).ok_or("scheduled check")?;
        session.starting = None;
        session.event(&message(&c, 44, "message"), now);
        session.reconcile(std::slice::from_ref(&c), std::slice::from_ref(&c), true, now);
        assert!(session.next(std::slice::from_ref(&c), now).is_none());
        session.enqueue(Binding::of(&c).ok_or("complete binding")?, Origin::Manual);
        assert!(session.next(std::slice::from_ref(&c), now).ok_or("scheduled check")?.origin == Origin::Manual);
        session.starting = None;
        assert_eq!(session.visible_phase(&c), Phrase::Timeout);
        session = Session::default(); // The old timeout is no longer attributed to a click.
        assert_eq!(session.visible_phase(&c), Phrase::Idle);
        Ok(())
    }

    #[test]
    fn disabled_route_or_incomplete_details_do_not_start_checks() {
        let now = Instant::now();
        let c = contact(51, Some(7));
        let mut session = Session::default();
        session.event(&message(&c, 52, "message"), now);
        session.reconcile(&[], std::slice::from_ref(&c), false, now);
        assert!(session.next(std::slice::from_ref(&c), now).is_none());
        let mut glaux = c.clone();
        glaux.glaux = true;
        let mut no_npub = c.clone();
        no_npub.npub.clear();
        for contacts in [[glaux], [no_npub]] {
            session.reconcile(&[], &contacts, true, now);
            assert!(session.next(&contacts, now).is_none());
        }
    }

    #[test]
    fn validated_hint_is_bound_to_the_saved_address_and_dismissal_never_marks() {
        let now = Instant::now();
        let mut c = contact(61, Some(8));
        let altered = contact(61, Some(9));
        let hint = json!({
            "kind": "contact_phrase", "check": "peer_checked", "from": c.key, "address": hex(&[8; 32]),
        });
        let mut session = Session::default();
        session.event(&hint, now);
        assert!(session.hint(&c));
        assert!(!session.hint(&altered));
        assert!(!c.checked);
        assert!(session.next(std::slice::from_ref(&c), now).is_none());
        c.checked = true;
        assert!(!session.hint(&c));
        c.checked = false;
        session.dismiss(&c.key);
        session.event(&hint, now);
        assert!(!session.hint(&c));
        assert!(!c.checked);
        session.reconcile(std::slice::from_ref(&c), std::slice::from_ref(&altered), true, now);
        assert!(!session.hint(&c));
    }

    #[test]
    fn wrong_first_word_enqueues_a_fresh_check_without_creating_a_hint() -> Result<(), &'static str> {
        let now = Instant::now();
        let mut c = contact(71, Some(10));
        c.phrase = Phrase::Matches;
        let mut session = Session::default();
        session.event(&json!({
            "kind": "dropped", "reason": "contact comparison needs a fresh check",
            "from": c.key, "id": hex(&[72; 32]),
        }), now);
        let contacts = std::slice::from_ref(&c);
        session.reconcile(contacts, contacts, true, now);
        assert!(!session.hint(&c));
        assert_eq!(session.next(contacts, now).ok_or("scheduled check")?.binding.key, c.key);
        Ok(())
    }
}
