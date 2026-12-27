//! One reading of a pasted or scanned text: what it is, before anything is
//! done with it. Only the shape is looked at. Whether the text is valid is
//! for the window that opens to say, by the reader that format already has.
//! Nothing is sent and nothing is stored here.

/// What a text is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// A wallet address, `grin1…` or `tgrin1…`.
    Address,
    /// A contact card in any of its forms, or a bare message key.
    Card,
    /// A payment to read: a Slatepack or a GrinSight payment request.
    PaymentText,
    /// The payer's reply to a GrinSight payment request.
    RequestReply,
    /// A GlauxMail invitation.
    MailInvite,
    /// A payment ask that lives in a conversation.
    Ask,
    /// An answer to such an ask.
    AskAnswer,
    /// A message of a group.
    GroupMessage,
    /// None of these.
    Nothing,
}

/// The web address of a contact card; the card follows the sign #.
pub const CONTACT_WEB: &str = "https://danilagrinrus.github.io/GrinSight/c/#";

/// The longest text looked at: more than any of the formats takes.
const LONGEST: usize = 64 * 1024;

/// The payment text without the words around it, as it comes out of a
/// messenger. A text with two of them is left whole: the wallet refuses it
/// rather than pick one for the owner.
pub fn pack(text: &str) -> &str {
    const BEGIN: &str = "BEGINSLATEPACK.";
    const END: &str = "ENDSLATEPACK.";
    let text = text.trim();
    let (Some(from), Some(to)) = (text.find(BEGIN), text.find(END)) else { return text };
    if from > to || text.matches(BEGIN).count() != 1 || text.matches(END).count() != 1 { return text; }
    text.get(from..to.saturating_add(END.len())).unwrap_or(text)
}

fn one_word(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// What `text` is, by its shape.
pub fn what(text: &str) -> What {
    let text = text.trim();
    if text.is_empty() || text.len() > LONGEST {
        return What::Nothing;
    }
    if text.contains("BEGINSLATEPACK.") && text.contains("ENDSLATEPACK.") {
        return What::PaymentText;
    }
    if text.starts_with("GRINSIGHT-REQUEST-S1-1:") {
        return What::RequestReply;
    }
    if text.starts_with("GRINSIGHT-REQUEST-1:") {
        return What::PaymentText;
    }
    if text.starts_with("grinsight:ask-answer?") {
        return What::AskAnswer;
    }
    if text.starts_with("grinsight:ask?") {
        return What::Ask;
    }
    if text.starts_with("grinsight:contact?") || text.starts_with("grinsight://contact?") || text.starts_with(CONTACT_WEB) {
        return What::Card;
    }
    if text.starts_with("grinsight-group 1 ") {
        return What::GroupMessage;
    }
    if let Some(rest) = text.strip_prefix("glaux") {
        let mut parts = rest.splitn(2, ':');
        let version = parts.next().unwrap_or_default();
        let body = parts.next().unwrap_or_default();
        if version.len() == 1 && version.bytes().all(|b| b.is_ascii_digit()) && !body.is_empty() && body.bytes().all(|b| b.is_ascii_graphic()) {
            return What::MailInvite;
        }
    }
    if one_word(text) {
        let lower = text.to_ascii_lowercase();
        if (lower.starts_with("grin1") || lower.starts_with("tgrin1")) && (60..=70).contains(&lower.len()) {
            return What::Address;
        }
        if lower.starts_with("npub1") && (60..=66).contains(&lower.len()) {
            return What::Card;
        }
    }
    What::Nothing
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDRESS: &str = "grin1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq7zyv4m";

    #[test]
    fn a_payment_text_is_taken_out_of_the_words_around_it() {
        let one = "BEGINSLATEPACK. abc def. ENDSLATEPACK.";
        assert_eq!(pack(&format!("sent to you:\n{one}\nthanks")), one);
        assert_eq!(pack(one), one);
        for whole in ["ENDSLATEPACK. a BEGINSLATEPACK.", "BEGINSLATEPACK. cut off", "GRINSIGHT-REQUEST-1:abc", ""] {
            assert_eq!(pack(whole), whole);
        }
        let two = format!("{one} {one}");
        assert_eq!(pack(&two), two);
    }

    #[test]
    fn every_format_is_told_by_its_shape() {
        let npub = format!("npub1{}", "q".repeat(58));
        for (text, expected) in [
            (ADDRESS, What::Address),
            ("  tgrin1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq\n", What::Address),
            ("grinsight:contact?n=Anna&k=npub1x", What::Card),
            ("grinsight://contact?v=2&d=AAAA", What::Card),
            ("https://danilagrinrus.github.io/GrinSight/c/#n=Anna", What::Card),
            (npub.as_str(), What::Card),
            ("BEGINSLATEPACK. abc def. ENDSLATEPACK.", What::PaymentText),
            ("sent to you: BEGINSLATEPACK. abc ENDSLATEPACK. thanks", What::PaymentText),
            ("GRINSIGHT-REQUEST-1:abc", What::PaymentText),
            ("GRINSIGHT-REQUEST-S1-1:abc", What::RequestReply),
            ("glaux3:abcDEF-123", What::MailInvite),
            ("grinsight:ask?v=1&id=1&a=5", What::Ask),
            ("grinsight:ask-answer?v=1&id=1&s=no", What::AskAnswer),
            ("grinsight-group 1 {}", What::GroupMessage),
        ] {
            assert_eq!(what(text), expected, "{text}");
        }
    }

    #[test]
    fn words_of_a_command_and_broken_texts_are_nothing() {
        let long = "a".repeat(LONGEST.saturating_add(1));
        for text in [
            "", "   ", "pay Anna 1.5", "Tor", "grin1", "grin1short", "send to grin1qqqq now",
            "BEGINSLATEPACK. cut off", "glaux:abc", "glauxx:abc", "glaux3:", "glaux3:two words",
            "grinsight:", "GRINSIGHT-REQUEST", "npub1short", long.as_str(),
        ] {
            assert_eq!(what(text), What::Nothing, "{}", text.chars().take(40).collect::<String>());
        }
        // an address among other words is not taken for the whole text
        assert_eq!(what(&format!("pay {ADDRESS} 2")), What::Nothing);
    }
}
