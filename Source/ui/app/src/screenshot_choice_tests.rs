use super::{screenshots_choice, screenshots_word};

/// A phone allows screenshots until the owner switches them off, and the
/// choice is written down either way; a computer has no such switch.
#[test]
fn a_phone_allows_screenshots_until_the_owner_says_no() {
    assert!(screenshots_choice(None, true));
    assert!(screenshots_choice(Some("on"), true));
    assert!(!screenshots_choice(Some("off"), true));
    assert!(!screenshots_choice(None, false));
    assert!(!screenshots_choice(Some("on"), false));
    assert_eq!(screenshots_word(true, true), Some("on"));
    assert_eq!(screenshots_word(false, true), Some("off"));
    assert_eq!(screenshots_word(true, false), None);
    assert_eq!(screenshots_word(false, false), None);
}
