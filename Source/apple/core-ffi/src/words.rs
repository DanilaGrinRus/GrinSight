//! The public list the recovery words are taken from. Only the list crosses
//! the border: the window looks a word up by itself, so that no word a person
//! types leaves the field.

use serde_json::{json, Value};

const LIST: &str = include_str!("../../../vendor/grin/keychain/src/wordlists/en.txt");

pub(crate) fn list() -> Value { json!(LIST.lines().map(str::trim).filter(|word| !word.is_empty()).collect::<Vec<_>>()) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_whole_and_in_order() {
        let list = list();
        let words: Vec<&str> = list.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        assert_eq!((words.len(), words.first(), words.last()), (2048, Some(&"abandon"), Some(&"zoo")));
        assert!(words.windows(2).all(|pair| pair[0] < pair[1]));
    }
}
