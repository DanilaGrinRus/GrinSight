use super::{client, refresh, spawn, with, App, ContactRec, QUICK};
use serde_json::{json, Value};
use slint::Model;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(i32)]
pub(super) enum Phrase {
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

fn has_details(app: &App, contact: &ContactRec) -> bool {
    !contact.glaux && contact.address.is_some() && !contact.npub.is_empty()
        && app.get_identity_made() && !app.get_address_full().is_empty()
}

pub(super) fn shown(app: &App, contact: &ContactRec, requesting: bool) -> i32 {
    if !has_details(app, contact) {
        return Phrase::MissingDetails as i32;
    }
    if requesting { Phrase::Waiting as i32 } else { contact.phrase as i32 }
}

fn display_result(app: &App, key: &str, phase: Phrase) {
    let Some((index, c)) = with(|f| {
        let (index, contact) = f.contacts.iter_mut().enumerate().find(|(_, c)| c.key == key)?;
        contact.phrase = phase;
        Some((index, contact.clone()))
    }) else { return };
    let result = shown(app, &c, false);
    let contacts = app.get_contacts();
    if let Some(mut row) = contacts.row_data(index) {
        row.phrase = result;
        contacts.set_row_data(index, row);
    }
    super::apart::show_phrase(key, result);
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
    let key = contact.key;
    let Some(client) = client() else {
        display_result(app, &key, Phrase::Unavailable);
        return;
    };
    if !with(|f| f.phrase_requests.insert(key.clone())) {
        return;
    }
    display_result(app, &key, Phrase::Waiting);
    let target = key.clone();
    spawn(app, move || client.call("paycore.contacts.compare", json!({ "key": target }), QUICK), move |app, result| {
        with(|f| f.phrase_requests.remove(&key));
        let phase = match result {
            Ok(reply) => Phrase::received(reply.get("check")),
            Err(_) => Phrase::Unavailable,
        };
        display_result(app, &key, phase);
        if phase != Phrase::Unavailable {
            refresh(app);
        }
    });
}
