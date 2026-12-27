//! The form of a payment: what may be typed as a sum, a share of the balance,
//! the MEMO of an exchange, and whether the wallet's price answers the form
//! that asked for it. The wallet process works the fee out; this only holds
//! its answer to the question.

use fly_safe_display::NANO;
use serde_json::Value;

/// The whole balance as a share: a hundred per cent, each in as many parts as
/// a grin has nanogrin, so that a typed share is read like a typed sum.
pub const FULL_SHARE: u64 = 100 * NANO;

/// The price of a payment, as the wallet gave it for one form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quote {
    /// The sum the price is for; smaller than typed when the wallet lowered it.
    pub entered: u64,
    /// What the recipient gets.
    pub amount: u64,
    /// The network fee.
    pub fee: u64,
    /// What leaves the wallet.
    pub debit: u64,
}

impl Quote {
    /// Reads the wallet's answer. `None` when its numbers do not add up or are
    /// for another form: `typed` nanogrin, with the fee taken out of them
    /// (`includes_fee`), lowered to what the wallet has only if `auto_fee`.
    pub fn read(value: &Value, typed: u64, includes_fee: bool, auto_fee: bool) -> Option<Self> {
        let number = |key| value.get(key).and_then(Value::as_str)?.parse::<u64>().ok();
        let quote = Self { entered: number("entered")?, amount: number("amount")?, fee: number("fee")?, debit: number("debit")? };
        let entered = if includes_fee { quote.debit } else { quote.amount };
        if quote.amount == 0
            || quote.amount.checked_add(quote.fee) != Some(quote.debit)
            || entered != quote.entered
            || entered > typed
            || (entered != typed && !auto_fee)
        {
            return None;
        }
        Some(quote)
    }
}

/// What was typed, without digits finer than a nanogrin.
pub fn limit_precision(typed: &str) -> String {
    let mut after_separator = false;
    let mut digits = 0u8;
    typed.chars().filter(|ch| {
        if matches!(*ch, '.' | ',') {
            after_separator = true;
        }
        if after_separator && ch.is_ascii_digit() {
            digits = digits.saturating_add(1);
            return digits <= 9;
        }
        true
    }).collect()
}

/// A MEMO of an exchange such as Gate: the decimals of the amount,
/// one to nine digits (GRIN has nine places).
fn memo_digits(memo: &str) -> Option<&str> {
    let memo = memo.trim();
    (1..=9).contains(&memo.len()).then_some(memo).filter(|m| m.bytes().all(|b| b.is_ascii_digit()))
}

/// The amount with the whole GRIN as typed and the MEMO as its decimals;
/// empty when the MEMO cannot be decimals of a GRIN amount.
pub fn memo_amount(amount: &str, memo: &str) -> String {
    let Some(memo) = memo_digits(memo) else { return String::new() };
    let whole = amount.trim().split(['.', ',']).next().unwrap_or("")
        .replace([' ', '\u{00A0}', '\u{202F}'], "");
    if !whole.bytes().all(|b| b.is_ascii_digit()) { return String::new(); }
    let whole = whole.trim_start_matches('0');
    format!("{}.{memo}", if whole.is_empty() { "0" } else { whole })
}

/// Whether the decimals of the amount are exactly the MEMO, digit for digit.
pub fn memo_matches(amount: &str, memo: &str) -> bool {
    let Some(memo) = memo_digits(memo) else { return false };
    let mut parts = amount.trim().splitn(2, ['.', ',']);
    let whole = parts.next().unwrap_or("");
    let decimals = parts.next().unwrap_or("");
    !whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit()) && decimals == memo
}

/// `share` of `available`, rounded down to a nanogrin; `None` above the whole.
pub fn share_amount(available: u64, share: u64) -> Option<u64> {
    if share > FULL_SHARE { return None; }
    let product = u128::from(available).checked_mul(u128::from(share))?;
    u64::try_from(product.checked_div(u128::from(FULL_SHARE))?).ok()
}

/// Whether a refusal with this name can only come before the wallet has
/// recorded a new payment. Anything else leaves the result unknown: a second
/// attempt could make a second payment.
pub fn nothing_was_prepared(refusal: &str) -> bool {
    matches!(refusal, "invalid_params" | "refused" | "not_found" | "insufficient_funds"
        | "fee_consumes_amount" | "fee_shortfall" | "send_quote_changed" | "repeated_commitment"
        | "no_mailbox" | "transport_starting" | "rng" | "build" | "locked" | "busy")
}

/// Whether the wallet refused because it waits for the checked chain, and
/// not because of the payment itself.
pub fn waits_for_chain(refusal: &str, reason: &str) -> bool {
    refusal == "refused" && matches!(reason,
        "waiting for a verified chain before signing" | "wallet state is not on the selected chain tip"
            | "the selected chain changed" | "the search for old outputs is not over")
}

/// What an invoice takes to pay, as the wallet worked it out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvoiceNumbers {
    /// What the invoice asks for.
    pub amount: u64,
    /// The network fee.
    pub fee: u64,
    /// Both together.
    pub total: u64,
    /// The last block it can be paid in; zero for none.
    pub cutoff: u64,
    /// The operation that has already paid it.
    pub paid_op: Option<String>,
}

impl InvoiceNumbers {
    /// `None` if anything is missing or does not add up: the window shows all
    /// of it or nothing.
    pub fn read(review: &Value) -> Option<Self> {
        let number = |key: &str| review.get(key).and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
        let amount = number("amount").filter(|asked| *asked > 0)?;
        let fee = number("fee")?;
        Some(Self {
            amount,
            fee,
            total: amount.checked_add(fee)?,
            cutoff: review.get("ttl_cutoff_height")?.as_u64()?,
            paid_op: match review.get("paid_op")? {
                Value::Null => None,
                Value::String(op) if op.len() == 32 && op.bytes().all(|b| b.is_ascii_hexdigit()) => Some(op.clone()),
                _ => return None,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quote_rejects_numbers_that_do_not_match_the_form() {
        let result = json!({"entered": "1000", "amount": "850", "fee": "150", "debit": "1000"});
        assert_eq!(Quote::read(&result, 1_000, true, true), Some(Quote { entered: 1_000, amount: 850, fee: 150, debit: 1_000 }));
        assert_eq!(Quote::read(&result, 1_000, false, true), None);
        assert_eq!(Quote::read(&result, 2_000, true, false), None);
        // lowered to what the wallet has, only when the form allows it
        assert!(Quote::read(&result, 2_000, true, true).is_some());
        assert_eq!(Quote::read(&result, 999, true, true), None, "never more than was typed");
        assert_eq!(Quote::read(&json!({"entered": 1000, "amount": 850, "fee": 150, "debit": 1000}), 1_000, true, true), None);
    }

    #[test]
    fn limits_only_the_fraction_of_a_typed_or_pasted_amount() {
        assert_eq!(limit_precision("05"), "05");
        assert_eq!(limit_precision("0005"), "0005");
        assert_eq!(limit_precision("0,1325124855"), "0,132512485");
        // Gate's MEMO is the decimals of the amount
        assert_eq!(memo_amount("10", "722413"), "10.722413");
        assert_eq!(memo_amount("10.5", "722413"), "10.722413");
        assert_eq!(memo_amount("", "722413"), "0.722413");
        assert_eq!(memo_amount("010", "1598438"), "10.1598438");
        assert_eq!(memo_amount("10", "1234567890"), "", "ten digits do not fit nine places");
        assert_eq!(memo_amount("10", "72a413"), "");
        assert_eq!(memo_amount("1a2", "123"), "");
        assert_eq!(memo_amount("10\u{202F}001.00", "03"), "10001.03");
        assert!(memo_matches("10.722413", "722413"));
        assert!(memo_matches("10,722413", "722413"));
        assert!(!memo_matches("10.7224130", "722413"), "a zero more is another amount to the exchange's eye");
        assert!(!memo_matches("10.72241", "722413"));
        assert!(!memo_matches(".722413", "722413"));
        assert!(!memo_matches("10.722413", ""));
        assert_eq!(limit_precision("12 345.12345678961"), "12 345.123456789");
        assert_eq!(limit_precision("123456789012"), "123456789012");
        assert_eq!(limit_precision("1.1234567890e3"), "1.123456789e");
    }

    #[test]
    fn balance_shares_round_down_to_a_nanogrin() {
        let balance = 8_312_879_942;
        assert_eq!(share_amount(balance, 10 * NANO), Some(831_287_994));
        assert_eq!(share_amount(balance, 25 * NANO), Some(2_078_219_985));
        assert_eq!(share_amount(11, 37_500_000_000), Some(4));
        assert_eq!(share_amount(u64::MAX, FULL_SHARE), Some(u64::MAX));
        assert_eq!(share_amount(balance, FULL_SHARE.saturating_add(1)), None);
    }

    #[test]
    fn an_answer_that_was_lost_is_never_a_refusal() {
        for cause in ["send_quote_changed", "no_mailbox", "transport_starting", "insufficient_funds", "refused"] {
            assert!(nothing_was_prepared(cause), "{cause}");
        }
        for cause in ["codec", "storage", "unknown_outcome", "timeout", "gone", ""] {
            assert!(!nothing_was_prepared(cause), "{cause}");
        }
        assert!(waits_for_chain("refused", "the selected chain changed"));
        assert!(!waits_for_chain("busy", "the selected chain changed") && !waits_for_chain("refused", ""));
    }

    #[test]
    fn an_invoice_is_read_whole_or_not_at_all() {
        let op = "00112233445566778899aabbccddeeff";
        let review = json!({"amount":"100", "fee":"2", "ttl_cutoff_height":7, "paid_op":null});
        assert_eq!(InvoiceNumbers::read(&review), Some(InvoiceNumbers { amount: 100, fee: 2, total: 102, cutoff: 7, paid_op: None }));
        let with = |key: &str, value: Value| {
            let mut other = review.clone();
            if let Some(fields) = other.as_object_mut() { fields.insert(key.into(), value); }
            InvoiceNumbers::read(&other)
        };
        assert_eq!(with("paid_op", json!(op)).and_then(|n| n.paid_op).as_deref(), Some(op));
        for (key, bad) in [("amount", json!("0")), ("amount", json!(100)), ("fee", json!(u64::MAX.to_string())), ("fee", Value::Null),
            ("ttl_cutoff_height", Value::Null), ("paid_op", json!("")), ("paid_op", json!("zz112233445566778899aabbccddeeff"))] {
            assert_eq!(with(key, bad.clone()), None, "{key} {bad}");
        }
    }
}
