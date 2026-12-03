//! The phone's own keys for wallet words.
//!
//! The 24 words are the wallet. A phone's keyboard is another program: it
//! may suggest, correct and remember what is typed, and it shows its own
//! suggestions even when asked not to. On the phone the words are therefore
//! typed on keys the window draws itself, and the word is offered from the
//! same list the wallet makes its words from. The window still holds no
//! keys: these are letters on their way to the wallet process.

use crate::ui::{App, Words};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::rc::Rc;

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

fn lines(items: Vec<SharedString>) -> ModelRc<SharedString> {
    ModelRc::from(Rc::new(VecModel::from(items)))
}

pub(crate) fn wire(app: &App) {
    let words = app.global::<Words>();
    words.on_complete(|typed| lines(complete(&typed).into_iter().map(SharedString::from).collect()));
    words.on_shorter(|text| shorter(&text).into());
    words.on_apart(|text| lines(apart(&text).into_iter().map(SharedString::from).collect()));
    words.on_fewer(|text| fewer(&text).into());
}

#[cfg(test)]
mod tests {
    use super::*;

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
