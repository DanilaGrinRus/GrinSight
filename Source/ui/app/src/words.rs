//! The phone's own keys for wallet words.
//!
//! The 24 words are the wallet. A phone's keyboard is another program: it
//! may suggest, correct and remember what is typed, and it shows its own
//! suggestions even when asked not to. On the phone the words are therefore
//! typed on keys the window draws itself, and the word is offered from the
//! same list the wallet makes its words from. The window still holds no
//! keys: these are letters on their way to the wallet process.

use crate::ui::{App, Words};
use slint::{ComponentHandle, Model, SharedString};

/// The list the wallet's words come from: the wallet's own copy of it.
const LIST: &str = include_str!("../../../vendor/grin/keychain/src/wordlists/en.txt");

/// How many words are offered at once.
const OFFERED: usize = 4;

fn list() -> impl Iterator<Item = &'static str> {
    LIST.lines().map(str::trim).filter(|word| !word.is_empty())
}

/// The words of the list that begin with these letters, at most four, in
/// the order of the list: a word typed in full comes before longer ones.
pub(crate) fn complete(typed: &str) -> Vec<&'static str> {
    let typed = typed.trim().to_ascii_lowercase();
    if typed.is_empty() || !typed.bytes().all(|byte| byte.is_ascii_lowercase()) {
        return Vec::new();
    }
    list().filter(|word| word.starts_with(typed.as_str())).take(OFFERED).collect()
}

/// The text without its last letter.
pub(crate) fn shorter(text: &str) -> String {
    let mut text = text.to_string();
    text.pop();
    text
}

/// Words separated by spaces, one by one.
pub(crate) fn apart(words: &str) -> Vec<String> {
    words.split_whitespace().map(str::to_string).collect()
}

/// The words without the last of them.
pub(crate) fn fewer(words: &str) -> String {
    let mut all = apart(words);
    all.pop();
    all.join(" ")
}

/// How many words a wallet has.
pub(crate) const COUNT: usize = 24;

/// The words of a text as a person may paste them: separated by spaces,
/// new lines, commas or semicolons, with or without their numbers ("1.",
/// "2)", "#3", "4:", "05"). Small letters, as the wallet's list has them.
pub(crate) fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '|'))
        .map(|piece| piece.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ')' | '(' | '#' | ':' | '-' | '\u{2013}')))
        .map(|piece| piece.trim_end_matches(['.', ')', ':']))
        .filter(|piece| !piece.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The cells after cell `at` got `text`: one word (or none) stays in that
/// cell; several go into it and the cells after it; all 24 fill the form
/// from the first cell, wherever they were pasted. Words beyond the last
/// cell are not kept.
pub(crate) fn spread(cells: &[String], at: usize, text: &str) -> Vec<String> {
    // As many cells as the form has: 12, 18 or 24
    let count = cells.len().clamp(1, COUNT);
    let mut out: Vec<String> = (0..count).map(|i| cells.get(i).cloned().unwrap_or_default()).collect();
    let words = tokens(text);
    let at = at.min(count.saturating_sub(1));
    // a whole list (as many words as cells, or a list of 12, 18 or 24) starts at the
    // first cell, but half of a longer list goes on from where the other half ended
    let from = if words.len() >= count || (whole(words.len()) && alone(cells, at)) { 0 } else { at };
    if words.is_empty() {
        if let Some(cell) = out.get_mut(at) { cell.clear(); }
    }
    for (cell, word) in out.iter_mut().skip(from).zip(words) {
        *cell = word;
    }
    out
}

/// Whether no other cell holds a word: what is pasted is then the whole list.
pub(crate) fn alone(cells: &[String], at: usize) -> bool {
    cells.iter().enumerate().all(|(i, cell)| i == at || cell.trim().is_empty())
}

/// A wallet is written with 12, 18 or 24 words.
pub(crate) fn whole(count: usize) -> bool {
    matches!(count, 12 | 18 | 24)
}

/// The cells for a wallet of `count` words, keeping what was typed.
pub(crate) fn resized(cells: &[String], count: usize) -> Vec<String> {
    let count = if whole(count) { count } else { COUNT };
    (0..count).map(|i| cells.get(i).cloned().unwrap_or_default()).collect()
}

/// The cells as one line, in their order.
pub(crate) fn joined(cells: &[String]) -> String {
    cells.iter().map(|cell| cell.trim()).filter(|cell| !cell.is_empty()).collect::<Vec<_>>().join(" ")
}

pub(crate) fn wire(app: &App) {
    let words = app.global::<Words>();
    words.on_complete(|typed| crate::model(complete(&typed).into_iter().map(SharedString::from).collect()));
    words.on_shorter(|text| shorter(&text).into());
    words.on_apart(|text| crate::model(apart(&text).into_iter().map(SharedString::from).collect()));
    words.on_fewer(|text| fewer(&text).into());
    words.on_alone(|cells, at| {
        let cells: Vec<String> = cells.iter().map(|cell| cell.to_string()).collect();
        usize::try_from(at).is_ok_and(|at| alone(&cells, at))
    });
    words.on_spread(|cells, at, text| {
        let cells: Vec<String> = cells.iter().map(|cell| cell.to_string()).collect();
        // a cell below the first: the form is emptied
        let Ok(at) = usize::try_from(at) else { return crate::model(vec![SharedString::new(); cells.len().clamp(1, COUNT)]) };
        crate::model(spread(&cells, at, &text).into_iter().map(SharedString::from).collect())
    });
    words.on_resized(|cells, count| {
        let cells: Vec<String> = cells.iter().map(|cell| cell.to_string()).collect();
        crate::model(resized(&cells, usize::try_from(count).unwrap_or(COUNT)).into_iter().map(SharedString::from).collect())
    });
    words.on_listed(|text| i32::try_from(tokens(&text).len()).unwrap_or(0));
    words.on_joined(|cells| {
        let cells: Vec<String> = cells.iter().map(|cell| cell.to_string()).collect();
        joined(&cells).into()
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> Vec<String> { vec![String::new(); COUNT] }

    /// A full list pasted into any cell fills the form in its order, with
    /// or without numbers, on one line or one word a line.
    #[test]
    fn a_pasted_list_of_24_goes_in_order_from_the_first_cell() {
        let all: Vec<&str> = list().take(COUNT).collect();
        let plain = all.join(" ");
        let numbered: String = all.iter().enumerate().map(|(i, w)| format!("{}. {w}\n", i + 1)).collect();
        let glued: String = all.iter().enumerate().map(|(i, w)| format!("{}){w}, ", i + 1)).collect();
        for text in [plain.clone(), numbered, glued, plain.to_uppercase()] {
            let cells = spread(&empty(), 7, &text);
            assert_eq!(cells, all.iter().map(|w| w.to_string()).collect::<Vec<_>>(), "{text}");
            assert_eq!(joined(&cells), plain);
        }
    }

    /// One word stays in its cell; a few go from that cell on and leave the
    /// others as they were; the end of the form is the end.
    #[test]
    fn a_word_stays_and_a_few_words_go_on_from_their_cell() {
        let at = |cells: &[String], i: usize| cells.get(i).cloned().unwrap_or_default();
        let mut cells = spread(&empty(), 3, "River");
        assert_eq!(at(&cells, 3), "river");
        cells = spread(&cells, 0, "apple");
        cells = spread(&cells, 10, "stone moon\nsun");
        assert_eq!((at(&cells, 0), at(&cells, 3)), ("apple".to_string(), "river".to_string()));
        assert_eq!(cells.get(10..13), Some(&["stone".to_string(), "moon".to_string(), "sun".to_string()][..]));
        assert_eq!(joined(&cells), "apple river stone moon sun");
        cells = spread(&cells, 22, "one two three");
        assert_eq!(cells.get(22..), Some(&["one".to_string(), "two".to_string()][..]));
        assert_eq!(at(&spread(&cells, 3, "  "), 3), "");
        assert_eq!(cells.len(), COUNT);
    }

    /// A form of 12 or 18 cells keeps its size, and a pasted list
    /// of its length fills it from the first cell.
    #[test]
    fn a_form_of_twelve_or_eighteen_cells_keeps_its_size() {
        for count in [12, 18] {
            let empty = vec![String::new(); count];
            let all: Vec<&str> = list().take(count).collect();
            let cells = spread(&empty, 5, &all.join(" "));
            assert_eq!(cells.len(), count);
            assert_eq!(joined(&cells), all.join(" "));
            assert_eq!(spread(&cells, 3, "").len(), count);
        }
        let kept = resized(&["a".to_string(), "b".to_string()], 18);
        assert_eq!((kept.len(), kept.first().map(String::as_str)), (18, Some("a")));
        assert_eq!(resized(&[], 7).len(), COUNT);
    }

    /// The list is the wallet's: 2048 small-letter words in their order, and
    /// four letters are enough to tell any two of them apart.
    #[test]
    fn the_list_is_the_one_the_wallet_uses() {
        let all: Vec<&str> = list().collect();
        assert_eq!(all.len(), 2048);
        assert_eq!((all.first().copied(), all.last().copied()), (Some("abandon"), Some("zoo")));
        assert!(all.iter().zip(all.iter().skip(1)).all(|(one, next)| one < next));
        assert!(all.iter().all(|word| (3..=8).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_lowercase())));
        let mut starts: Vec<String> = all.iter().map(|word| word.chars().take(4).collect()).collect();
        starts.dedup();
        assert_eq!(starts.len(), 2048);
    }

    #[test]
    fn letters_offer_words_of_the_list_and_nothing_else() {
        assert!(complete("").is_empty());
        assert!(complete("  ").is_empty());
        assert_eq!(complete("zo"), ["zone", "zoo"]);
        assert_eq!(complete("ZO"), ["zone", "zoo"]);
        assert_eq!(complete("a").len(), OFFERED);
        // a whole word is offered first though others begin with it
        assert_eq!(complete("act").first().copied(), Some("act"));
        assert_eq!(complete("conf"), ["confirm"]);
        assert!(complete("qq").is_empty());
        assert!(complete("zo1").is_empty());
        assert!(complete("зо").is_empty());
    }

    #[test]
    fn a_letter_and_a_word_are_taken_back() {
        assert_eq!(shorter("zon"), "zo");
        assert_eq!(shorter(""), "");
        assert_eq!(apart(" zone  zoo "), ["zone", "zoo"]);
        assert!(apart("").is_empty());
        assert_eq!(fewer("zone zoo act"), "zone zoo");
        assert_eq!(fewer("zone"), "");
        assert_eq!(fewer(""), "");
    }
}
