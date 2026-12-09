use super::password_problem;

#[test]
fn a_new_password_has_at_least_twelve_characters_and_at_most_1024_bytes() {
    assert_eq!(password_problem("1", "1", false), Some(super::new_password_minimum()));
    assert_eq!(password_problem(&"я".repeat(11), &"я".repeat(11), false), Some(super::new_password_minimum()));
    assert_eq!(password_problem(&"я".repeat(12), &"я".repeat(12), false), None);
    assert_eq!(password_problem(&"x".repeat(1024), &"x".repeat(1024), false), None);
    assert_eq!(password_problem("", "", false), Some("Enter a password"));
    assert_eq!(password_problem("a", "b", false), Some("The passwords differ"));
    assert_eq!(password_problem(&"x".repeat(1025), &"x".repeat(1025), false), Some("The password is too long"));
}

#[test]
fn short_password_approval_skips_only_the_minimum_character_count() {
    assert_eq!(password_problem("1", "1", true), None);
    assert_eq!(password_problem("", "", true), Some("Enter a password"));
    assert_eq!(password_problem("a", "b", true), Some("The passwords differ"));
    let long = "я".repeat(513);
    assert_eq!(password_problem(&long, &long, true), Some("The password is too long"));
}
