//! Requests for GRIN in a conversation: a line of the chat that opens the
//! ordinary send window. A request holds no payment, and its number goes into
//! none, so a transfer of the same sum is a reason to look and never a receipt.
#![allow(missing_docs)]

use std::collections::{btree_map::Entry, BTreeMap, BTreeSet, HashMap};

const ASK: &str = "grinsight:ask?v=1&";
const ANSWER: &str = "grinsight:ask-answer?v=1&";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub id: String,
    pub value: u64,
}

fn pairs(rest: &str) -> Option<HashMap<&str, &str>> {
    let mut map = HashMap::new();
    for pair in rest.split('&') {
        let (name, value) = pair.split_once('=')?;
        if map.insert(name, value).is_some() { return None; }
    }
    Some(map)
}

fn is_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn read_ask(text: &str) -> Option<Ask> {
    let map = pairs(text.trim().strip_prefix(ASK)?)?;
    let id = *map.get("id")?;
    let value = map.get("a")?.parse::<u64>().ok().filter(|v| *v > 0)?;
    (is_id(id) && map.len() == 2).then(|| Ask { id: id.to_owned(), value })
}

/// An answer to a request: its id and "declined" or "cancelled".
pub fn read_answer(text: &str) -> Option<(String, &'static str)> {
    let map = pairs(text.trim().strip_prefix(ANSWER)?)?;
    let id = *map.get("id")?;
    let said = match *map.get("s")? { "declined" => "declined", "cancelled" => "cancelled", _ => return None };
    (is_id(id) && map.len() == 2).then(|| (id.to_owned(), said))
}

pub fn ask_link(id: &str, value: u64) -> String { format!("{ASK}id={id}&a={value}") }
pub fn answer_link(id: &str, said: &str) -> String { format!("{ANSWER}id={id}&s={said}") }

pub fn new_id(key: &str, value: u64) -> String {
    use std::hash::BuildHasher;
    let state = std::collections::hash_map::RandomState::new();
    format!("{:016x}", state.hash_one((key, value, std::time::SystemTime::now(), std::process::id())))
}

/// The exact amount for the send window: no rounding.
pub fn exact(value: u64) -> String {
    let whole = value / 1_000_000_000;
    let part = value % 1_000_000_000;
    if part == 0 { return whole.to_string(); }
    let digits = format!("{part:09}");
    format!("{whole}.{}", digits.trim_end_matches('0'))
}

/// A line of the conversation, in its order.
pub struct Line<'a> {
    pub mine: bool,
    pub at: u64,
    pub text: &'a str,
    /// Brought back from a contact book.
    pub archived: bool,
}

/// A payment between the two of the conversation.
pub struct Transfer {
    pub at: u64,
    pub value: u64,
    pub incoming: bool,
    /// By the chain, not by a word.
    pub confirmed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stand {
    /// It can be paid, declined or cancelled.
    Open,
    Cancelled,
    Declined,
    /// One transfer of this sum came after it and is confirmed.
    Matched,
    /// There is a transfer that may be for it: nothing is offered.
    Review,
    /// It may have been paid long ago.
    Archived,
}

impl Stand {
    pub fn code(self) -> &'static str {
        match self {
            Self::Open => "open", Self::Cancelled => "cancelled", Self::Declined => "declined",
            Self::Matched => "matched", Self::Review => "review", Self::Archived => "archived",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// An ordinary line.
    Text,
    /// An answer to a request, or a repeat of one: the card says it.
    Hidden,
    Card(Ask, Stand),
}

/// How each line of the conversation is shown.
pub fn shown(lines: &[Line<'_>], transfers: &[Transfer]) -> Vec<Shown> {
    // only the payer declines, only the one who asked cancels
    let answers: Vec<(bool, String, &str)> = lines.iter().filter_map(|line| read_answer(line.text).map(|(id, said)| (line.mine, id, said))).collect();
    // A request brought back from a contact book may have been paid long ago by
    // a wallet this one knows nothing of. One such copy, wherever it stands,
    // takes the Pay button off every request with its number.
    let archived: BTreeSet<(bool, String)> = lines.iter().filter(|line| line.archived)
        .filter_map(|line| read_ask(line.text).map(|ask| (line.mine, ask.id))).collect();
    let mut requests = BTreeMap::new();
    let mut matches = BTreeMap::new();
    let mut review = BTreeSet::new();
    let mut out = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        let Some(ask) = read_ask(line.text) else {
            out.push(if read_answer(line.text).is_some() { Shown::Hidden } else { Shown::Text });
            continue;
        };
        // a replay must not add another Pay button for the same request
        match requests.entry((line.mine, ask.id.clone())) {
            Entry::Vacant(slot) => { slot.insert((ask.value, index)); }
            Entry::Occupied(slot) => {
                let &(value, first) = slot.get();
                if value != ask.value { review.insert(first); }
                out.push(Shown::Hidden);
                continue;
            }
        }
        let answered = |said: &str| answers.iter().any(|(by, id, s)| *id == ask.id && *s == said && (*by == line.mine) == (said == "cancelled"));
        let mut possible = transfers.iter().filter(|t| t.value == ask.value && t.incoming == line.mine && t.at.saturating_add(600) >= line.at);
        let stand = if answered("cancelled") {
            Stand::Cancelled
        } else if answered("declined") {
            Stand::Declined
        } else if let Some(transfer) = possible.next() {
            let previous = matches.insert((line.mine, ask.value), index);
            if let Some(first) = previous { review.insert(first); }
            if previous.is_none() && possible.next().is_none() && transfer.confirmed && transfer.at >= line.at { Stand::Matched } else { Stand::Review }
        } else if archived.contains(&(line.mine, ask.id.clone())) {
            Stand::Archived
        } else {
            Stand::Open
        };
        out.push(Shown::Card(ask, stand));
    }
    // a later request can make an earlier match ambiguous in either order
    for index in review {
        if let Some(Shown::Card(_, stand)) = out.get_mut(index) { *stand = Stand::Review; }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_paid_once_and_only_by_its_reader() {
        let (first, second) = (ask_link("aaaaaaaaaaaaaaaa", 100), ask_link("aaaaaaaaaaaaaaaa", 200));
        let line = |mine, text| Line { mine, at: 1_000, text, archived: false };
        let ask = |value| Ask { id: "aaaaaaaaaaaaaaaa".into(), value };
        assert_eq!(shown(&[line(false, &first), line(false, &first), line(false, "hello")], &[]), [Shown::Card(ask(100), Stand::Open), Shown::Hidden, Shown::Text]);
        assert_eq!(shown(&[line(false, &first), line(false, &second)], &[]), [Shown::Card(ask(100), Stand::Review), Shown::Hidden]);
        let paid = |confirmed| Transfer { at: 1_001, value: 100, incoming: false, confirmed };
        assert_eq!(shown(&[line(false, &first)], &[paid(true)]), [Shown::Card(ask(100), Stand::Matched)]);
        assert_eq!(shown(&[line(false, &first)], &[paid(false)]), [Shown::Card(ask(100), Stand::Review)]);
        let declined = answer_link("aaaaaaaaaaaaaaaa", "declined");
        assert_eq!(shown(&[line(true, &first), line(false, &declined)], &[]).first(), Some(&Shown::Card(ask(100), Stand::Declined)));
        assert_eq!(shown(&[line(true, &first), line(true, &declined)], &[]).first(), Some(&Shown::Card(ask(100), Stand::Open)));
    }
}
