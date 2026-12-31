//! Getting to know a person of the address book. One of the two asks with a
//! card, the other answers once with a card back: nothing is written by hand.
//! The messages are the ordinary ones of the board, so a wallet that knows
//! nothing of this shows the same cards in its conversation.

use super::*;

/// A hashtag of a published contact: this wallet reads a link for one person.
pub(super) const READS_LINKS: &str = "grinsightlink";

/// As many as the window can show one after another.
const MOST: usize = 16;

fn card_of(rows: &[Chat], incoming: bool) -> Option<&Chat> {
    rows.iter().rev().find(|m| m.incoming == incoming && m.kind == MessageKind::ContactCard)
}

fn went(card: &Chat) -> bool { card.delivery == Some(Delivery::Accepted) }

fn person(view: &Listing) -> bool { view.category == Some(fly_paycore_board_pipe::Category::People) }

impl Service {
    /// For the window: who asks to be added, whom the owner asked, whose
    /// answer came, and the owner's own published contact.
    pub(super) fn people(&self) -> Value {
        let working = self.activity.as_ref().is_some_and(|a| a.state == "working");
        let mut asks = Vec::new();
        for (id, own) in self.saved.own.iter().filter(|(_, own)| person(&own.view)) {
            for (thread, rows) in &own.threads {
                let Some(card) = card_of(rows, true) else { continue };
                // taken, and the card back is not known to have gone
                let again = card.accepted && card_of(rows, false).is_some_and(|mine| !went(mine));
                if card.reviewed && !again { continue; }
                if working && self.answering.as_ref().is_some_and(|(i, t, _)| i == id && t == thread) { continue; }
                // a link is used by the window through the ordinary way of adding a person
                let link = crate::contact_v2::one_time(&card.text, self.network);
                let Some(name) = link.clone().or_else(|| crate::board_contact::card_name(&card.text, self.network)) else { continue };
                asks.push((card.created_at, json!({"id":id, "thread":thread, "message":card.id, "name":name, "again":again,
                    "link":link.map(|_| card.text.as_str())})));
            }
        }
        asks.sort_by_key(|(at, _)| *at);
        let asks: Vec<_> = asks.into_iter().take(MOST).map(|(_, row)| row).collect();
        let mut asked = Vec::new();
        let mut answers = Vec::new();
        for (id, item) in self.saved.favorites.iter().filter(|(_, item)| person(&item.view)) {
            let Some(mine) = card_of(&item.messages, false) else { continue };
            let theirs = card_of(&item.messages, true);
            // The owner gave a card first: the card back needs no second question.
            if let Some(card) = theirs.filter(|card| !card.reviewed && answers.len() < MOST) {
                answers.push(json!({"id":id, "thread":item.view.author, "message":card.id}));
            }
            let state = if theirs.is_some_and(|card| card.accepted) { "added" } else if went(mine) { "asked" } else { "unsent" };
            asked.push(json!({"id":id, "state":state}));
        }
        let contact = self.saved.own.iter()
            .filter(|(_, own)| person(&own.view) && !own.archived && own.view.expires_at > now())
            .map(|(id, own)| json!({"id":id, "name":own.view.title, "state":
                if own.pending_change == Some(Edit::Withdraw) { "leaving" } else if own.publication_pending { "unsent" } else { "on" }}))
            .next();
        json!({"asks":asks, "asked":asked, "answers":answers, "contact":contact})
    }

    /// One word of the owner: the person is saved and gets the owner's card.
    /// The question is answered only once that card is on its way. Until then
    /// it is asked again, and saving the same person twice changes nothing.
    pub(super) fn answer_ask(&mut self, bridge: &mut HostBridge, params: &Value) -> Result<Value, HostFail> {
        self.ready_for_action(params)?;
        let (id, thread, message) = (text(params, "id")?.to_owned(), text(params, "thread")?.to_owned(), text(params, "message_id")?.to_owned());
        let rows = self.saved.own.get(&id).filter(|own| person(&own.view)).and_then(|own| own.threads.get(&thread))
            .ok_or_else(|| bad_params("thread"))?;
        let card = rows.iter().find(|m| m.incoming && m.id == message && m.kind == MessageKind::ContactCard).ok_or_else(|| bad_params("offer"))?;
        if card.reviewed && !card.accepted { return Err(bad_params("offer reviewed")); }
        let has_mine = card_of(rows, false).is_some_and(went);
        let wire = card.text.clone();
        let saved = crate::board_contact::accept_card(bridge, &wire, self.network)?;
        self.answering = Some((id.clone(), thread.clone(), message));
        if has_mine {
            self.card_back_goes(&id, &thread)?;
            return Ok(saved);
        }
        let sent = self.reply(bridge, "contact_card", params)?;
        let mut reply = saved;
        if let (Some(reply), Some(activity)) = (reply.as_object_mut(), sent.get("activity")) { reply.insert("activity".into(), activity.clone()); }
        Ok(reply)
    }

    /// The card back is written down, so the question it answers is closed.
    pub(super) fn card_back_goes(&mut self, id: &str, thread: &str) -> Result<(), HostFail> {
        let Some((_, _, message)) = self.answering.clone().filter(|(i, t, _)| i == id && t == thread) else { return Ok(()) };
        let mut saved = self.saved.clone();
        let Some(card) = saved.own.get_mut(id).and_then(|own| own.threads.get_mut(thread))
            .and_then(|rows| rows.iter_mut().find(|m| m.incoming && m.id == message)) else { return Ok(()) };
        card.reviewed = true;
        card.accepted = true;
        card.unseen = false;
        self.store(saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestFailure, TestResult};
    use crate::module_file::fixture;
    use crate::profile::Network;

    fn card(name: &str) -> TestResult<String> {
        use bech32::ToBase32;
        let npub = fly_paycore_wallet::npub_encode(&[7; 32]).map_err(|_| TestFailure::new("npub"))?;
        let address = bech32::encode("tgrin", [9_u8; 32].to_base32(), bech32::Variant::Bech32).map_err(|_| TestFailure::new("address"))?;
        Ok(format!("grinsight:contact?v=1&n={name}&k={npub}&a={address}"))
    }

    fn message(id: &str, text: String, incoming: bool, delivery: Option<Delivery>) -> Chat {
        Chat { id: id.repeat(64), kind: MessageKind::ContactCard, text, incoming, created_at: now(), delivery,
            retry_envelope: None, reviewed: false, accepted: false, unseen: incoming }
    }

    fn view(id: &str, author: &str) -> TestResult<Listing> {
        serde_json::from_value(json!({"id":id, "event_id":"e".repeat(64), "author":author, "identifier":"contact", "title":"Alice",
            "text":"Alice", "category":"people", "price":null, "location":null, "tags":[], "photos":[], "icon":"",
            "created_at":now(), "expires_at":now().saturating_add(1000), "others":false, "sold":false})).checked()
    }

    #[test]
    fn a_question_is_closed_only_when_the_card_back_is_on_its_way() -> TestResult {
        let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
        let mut board = Service::new(&places, &secrets);
        board.network = Network::Test;
        let (listing, thread) = ("a".repeat(64), "b".repeat(64));
        let own: Own = serde_json::from_value(json!({
            "draft":{"title":"Alice","text":"Alice","category":"people","price":null,"location":null,"tags":[],"photos":[],"icon":""},
            "view":view(&listing, &"c".repeat(64))?, "key":Key([11;32]), "locale":"en", "published_at":now(),
            "archived":false, "notifications":true, "threads":{},
        })).checked()?;
        board.saved.own.insert(listing.clone(), own);
        board.append(&listing, &thread, message("1", card("Boris")?, true, None)).map_err(|e| TestFailure::new(e.kind))?;
        let asks = board.people();
        assert_eq!(asks.pointer("/asks/0/name"), Some(&json!("Boris")));
        assert_eq!(asks.pointer("/asks/0/again"), Some(&json!(false)));
        assert_eq!(asks.pointer("/contact/state"), Some(&json!("on")));
        // The answer is being prepared. Nothing went yet, so a new start asks again.
        assert_eq!(asks.pointer("/asks/0/link"), Some(&Value::Null), "a plain card is answered here");
        board.answering = Some((listing.clone(), thread.clone(), "1".repeat(64)));
        assert_eq!(board.people().pointer("/asks/0/name"), Some(&json!("Boris")));
        let ours = Message { kind: MessageKind::ContactCard, text: card("Alice")? };
        board.response(Job::PrepareReply { id: listing.clone(), thread: thread.clone(), message: ours, ticket: "t".into(), direct_confirmed: false },
            Response::Prepared { id: "2".repeat(64), envelope: "sealed".into() });
        assert_eq!(board.people().pointer("/asks/0"), None, "nothing is asked while the card is on its way");
        let (job, _) = board.queued.take().checked()?;
        board.response(job, Response::Sent { id: "2".repeat(64), status: Delivery::Unknown });
        assert_eq!(board.people().pointer("/asks/0/again"), Some(&json!(true)), "it may not have gone");
        let rows = board.saved.own.get_mut(&listing).and_then(|own| own.threads.get_mut(&thread)).checked()?;
        rows.iter_mut().find(|m| !m.incoming).checked()?.delivery = Some(Delivery::Accepted);
        assert_eq!(board.people().pointer("/asks/0"), None);
        Ok(())
    }

    #[test]
    fn a_link_for_one_person_is_given_to_the_window_and_closed_by_it() -> TestResult {
        let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
        let mut board = Service::new(&places, &secrets);
        board.network = Network::Test;
        let link = crate::contact_v2::tests::link_for_one().map_err(TestFailure::new)?;
        let name = crate::contact_v2::one_time(&link, Network::Test).checked()?;
        assert!(crate::contact_v2::one_time(&link, Network::Main).is_none(), "of another network");
        assert!(crate::contact_v2::one_time(link.split("&i=").next().checked()?, Network::Test).is_none(), "a card for everybody");
        let (listing, thread) = ("a".repeat(64), "b".repeat(64));
        let own: Own = serde_json::from_value(json!({
            "draft":{"title":"Alice","text":"Alice","category":"people","price":null,"location":null,"tags":[],"photos":[],"icon":""},
            "view":view(&listing, &"c".repeat(64))?, "key":Key([11;32]), "locale":"en", "published_at":now(),
            "archived":false, "notifications":true, "threads":{},
        })).checked()?;
        board.saved.own.insert(listing.clone(), own);
        board.append(&listing, &thread, message("1", link.clone(), true, None)).map_err(|e| TestFailure::new(e.kind))?;
        let people = board.people();
        assert_eq!(people.pointer("/asks/0/name"), Some(&json!(name)));
        assert_eq!(people.pointer("/asks/0/link"), Some(&json!(link)));
        // the window added the person by the link: nothing goes back through the board
        board.saved.own.get_mut(&listing).and_then(|own| own.threads.get_mut(&thread))
            .and_then(|rows| rows.first_mut()).checked()?.reviewed = true;
        assert_eq!(board.people().pointer("/asks/0"), None);
        Ok(())
    }

    #[test]
    fn whoever_asked_first_is_not_asked_about_the_answer() -> TestResult {
        let (_home, places, secrets) = fixture(crate::connection::Route::pending(1))?;
        let mut board = Service::new(&places, &secrets);
        board.network = Network::Test;
        let (listing, author) = ("a".repeat(64), "b".repeat(64));
        board.saved.favorites.insert(listing.clone(), Favorite { view: view(&listing, &author)?, key: Key([33; 32]), messages: Vec::new() });
        assert_eq!(board.people().pointer("/asked/0"), None);
        // a card nobody asked for is not taken by itself
        let theirs = message("1", card("Boris")?, true, None);
        board.saved.favorites.get_mut(&listing).checked()?.messages.push(theirs);
        assert_eq!(board.people().pointer("/answers/0"), None);
        let mine = message("2", card("Alice")?, false, Some(Delivery::Accepted));
        board.saved.favorites.get_mut(&listing).checked()?.messages.push(mine);
        let people = board.people();
        assert_eq!(people.pointer("/asked/0/state"), Some(&json!("asked")));
        assert_eq!(people.pointer("/answers/0/message"), Some(&json!("1".repeat(64))));
        let row = board.saved.favorites.get_mut(&listing).and_then(|item| item.messages.first_mut()).checked()?;
        row.reviewed = true;
        row.accepted = true;
        let people = board.people();
        assert_eq!(people.pointer("/asked/0/state"), Some(&json!("added")));
        assert_eq!(people.pointer("/answers/0"), None);
        Ok(())
    }
}
