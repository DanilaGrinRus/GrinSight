//! The way of one payment as steps: what is done, what is happening now and
//! whose move it is, as codes: `payment_steps.rs` of the Slint window and the
//! SwiftUI window say them in words. Where the record cannot say a step is done, the
//! step is not shown as done; where the state asks for a check, there are no
//! steps at all.

use crate::payment::{IncomingRow, SendRow};

/// How far a step is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stand {
    /// Still ahead.
    Ahead,
    /// Done.
    Done,
    /// Under way, and the move is the owner's.
    Yours,
    /// Under way, and somebody else is waited for.
    Waiting,
    /// The payment stopped here.
    Stopped,
}

impl Stand {
    /// The name of the state for a window.
    pub fn code(self) -> &'static str {
        match self {
            Stand::Ahead => "ahead",
            Stand::Done => "done",
            Stand::Yours => "yours",
            Stand::Waiting => "waiting",
            Stand::Stopped => "stopped",
        }
    }
}

/// One step: what it is, how far it is, and a time in seconds or a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    /// What the step is.
    pub code: &'static str,
    /// How far it is.
    pub stand: Stand,
    /// Until when the reply is waited for, or the block; what `code` says.
    pub at: Option<u64>,
}

/// The steps of a payment and one line about its money.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Way {
    /// In the order they happen.
    pub steps: Vec<Step>,
    /// What is said under them; empty for nothing.
    pub note: &'static str,
}

fn step(code: &'static str, stand: Stand) -> Step { Step { code, stand, at: None } }

/// The steps of an ordinary outgoing payment; `now` in seconds.
///
/// `None` for payments whose way is another one (an invoice paid, a payment to
/// an exchange) and for those whose state needs the owner's check.
pub fn outgoing(row: &SendRow, now: u64) -> Option<Way> {
    if row.invoice || row.orkoswap || row.locked || row.session_expired || row.replaced_by.is_some() || row.replaces.is_some()
        || row.kernel_history_uncovered || row.kernel_history_reading || row.kernel_height_bound || row.can_close_signing
    {
        return None;
    }
    if !matches!(row.state.as_str(), "prepared" | "awaiting_chain" | "finalized" | "confirmed") { return None; }
    let confirmed = row.state == "confirmed";
    let in_network = row.broadcast_accepted || confirmed;
    let signed = row.signed || in_network || row.state == "finalized";
    let replied = row.held || signed || row.state == "awaiting_chain";
    let delivery = row.delivery.as_deref().unwrap_or_default();
    let handed = replied || delivery == "relay_accepted";
    let expired = !replied && (delivery == "expired" || row.delivery_until.is_some_and(|until| until <= now));
    let steps = vec![
        // the request on its way to the recipient
        if handed { step("sent", Stand::Done) }
        else if expired { step("not_reached", Stand::Stopped) }
        else if row.to.is_some() { step("sending", Stand::Waiting) }
        else { step("handing_over", Stand::Waiting) },
        // the recipient's reply
        if replied { step("replied", Stand::Done) }
        else if expired && handed { Step { code: "no_reply", stand: Stand::Stopped, at: row.delivery_until } }
        else if handed { Step { code: "awaiting_reply", stand: Stand::Waiting, at: row.delivery_until } }
        else { step("reply", Stand::Ahead) },
        // the confirmation of the reply. The record does not say whether the
        // owner or the wallet gave it, so a done step names nobody
        if signed { step("reply_confirmed", Stand::Done) }
        else if !replied { step("confirmation", Stand::Ahead) }
        else if row.state == "awaiting_chain" { step("checking_chain", Stand::Waiting) }
        else if row.manual_reply { step("confirm", Stand::Yours) }
        else { step("wallet_confirms", Stand::Waiting) },
        // the Grin network
        if in_network { step("handed_to_network", Stand::Done) }
        else if signed { step("going_to_network", Stand::Waiting) }
        else { step("network", Stand::Ahead) },
        // a block
        if confirmed { Step { code: "in_block", stand: Stand::Done, at: row.exact_kernel_height() } }
        else if in_network { step("on_its_way", Stand::Waiting) }
        else { step("in_block", Stand::Ahead) },
    ];
    let reserved = row.reserved.is_some_and(|held| held > 0);
    let can_cancel = row.state == "prepared" && !signed;
    let note = match (reserved, can_cancel) {
        (true, true) => "reserved_cancel",
        (true, false) => "reserved",
        (false, true) => "cancel",
        (false, false) if signed && !confirmed => "no_cancel",
        (false, false) => "",
    };
    Some(Way { steps, note })
}

/// The steps of an ordinary incoming payment. `None` for invoices, for
/// payments to an exchange and wherever the state asks for a check.
pub fn incoming(row: &IncomingRow, catching_up: bool) -> Option<Way> {
    if (catching_up && !row.settled) || row.invoice || row.orkoswap || row.abandoned || row.key_reused || row.rechecking
        || row.session_expired || row.signature_unknown || row.can_close_signing
    {
        return None;
    }
    let confirmed = row.status == "confirmed" || row.settled;
    if row.kernel_height.is_some() && !confirmed && row.status != "preliminary" { return None; }
    let steps = vec![
        step("you_replied", Stand::Done),
        if row.in_chain() { step("sender_confirmed", Stand::Done) } else { step("awaiting_sender", Stand::Waiting) },
        match row.kernel_height {
            Some(_) if confirmed => Step { code: "in_block", stand: Stand::Done, at: row.kernel_height },
            Some(_) => Step { code: "almost_done", stand: Stand::Waiting, at: row.kernel_height },
            // found by the search: in a block, but in which one is not known
            None if row.found_by.is_some() => step("in_block", if row.found_settled { Stand::Done } else { Stand::Waiting }),
            None => step("in_block", Stand::Ahead),
        },
    ];
    let note = match row.kernel_height.or(row.found_by) {
        None if row.reply_kept && row.from.is_none() => "hand_reply",
        None => "comes_with_block",
        Some(_) if !confirmed && !row.found_settled => "gaining",
        Some(_) => "",
    };
    Some(Way { steps, note })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Stand::{Ahead, Done, Stopped, Waiting, Yours};

    fn stands(way: Option<Way>) -> Vec<Stand> { way.map(|way| way.steps.iter().map(|step| step.stand).collect()).unwrap_or_default() }

    fn row(state: &str) -> SendRow {
        SendRow { state: state.into(), amount: 1_500_000_000, fee: 12_000_000, to: Some("anna".into()), reserved: Some(2_000_000_000), ..SendRow::default() }
    }

    #[test]
    fn a_payment_goes_from_the_request_to_the_block() {
        let mut pay = row("prepared");
        pay.delivery_until = Some(200);
        assert_eq!(stands(outgoing(&pay, 100)), [Waiting, Ahead, Ahead, Ahead, Ahead]);
        pay.delivery = Some("relay_accepted".into());
        assert_eq!(stands(outgoing(&pay, 100)), [Done, Waiting, Ahead, Ahead, Ahead]);
        assert_eq!(stands(outgoing(&pay, 200)), [Done, Stopped, Ahead, Ahead, Ahead]);
        pay.held = true;
        assert_eq!(stands(outgoing(&pay, 200)), [Done, Done, Waiting, Ahead, Ahead], "a late reply starts it again");
        pay.manual_reply = true;
        assert_eq!(stands(outgoing(&pay, 100)), [Done, Done, Yours, Ahead, Ahead]);
        assert_eq!(outgoing(&pay, 100).map(|way| way.note), Some("reserved_cancel"));
        pay.state = "finalized".into();
        pay.signed = true;
        assert_eq!(stands(outgoing(&pay, 100)), [Done, Done, Done, Waiting, Ahead]);
        assert_eq!(outgoing(&pay, 100).map(|way| way.note), Some("reserved"));
        pay.broadcast_accepted = true;
        assert_eq!(stands(outgoing(&pay, 100)), [Done, Done, Done, Done, Waiting]);
        pay.state = "confirmed".into();
        pay.kernel_height = Some(7);
        pay.reserved = Some(0);
        let way = outgoing(&pay, 100);
        assert_eq!(way.as_ref().and_then(|way| way.steps.last()).and_then(|step| step.at), Some(7));
        assert_eq!(way.as_ref().map(|way| way.note), Some(""));
        assert_eq!(stands(way), [Done; 5]);
    }

    /// The wallet may have confirmed the reply by itself.
    #[test]
    fn a_done_confirmation_names_nobody() {
        for manual in [true, false] {
            let pay = SendRow { signed: true, manual_reply: manual, ..row("finalized") };
            assert_eq!(outgoing(&pay, 1).and_then(|way| way.steps.get(2).map(|step| step.code)), Some("reply_confirmed"));
        }
    }

    #[test]
    fn a_payment_in_goes_from_the_reply_to_the_block() {
        let mut pay = IncomingRow { value: 1, slate_id: "s".into(), reply_kept: true, ..IncomingRow::default() };
        assert_eq!(stands(incoming(&pay, false)), [Done, Waiting, Ahead]);
        assert_eq!(incoming(&pay, false).map(|way| way.note), Some("hand_reply"));
        pay.kernel_height = Some(5);
        pay.status = "preliminary".into();
        assert_eq!(stands(incoming(&pay, false)), [Done, Done, Waiting]);
        pay.status = "confirmed".into();
        assert_eq!(stands(incoming(&pay, false)), [Done; 3]);
        assert!(incoming(&pay, true).is_none(), "the wallet is catching up");
        pay.status = "a_state_of_tomorrow".into();
        assert!(incoming(&pay, false).is_none());
    }

    #[test]
    fn a_payment_that_needs_a_check_has_no_steps() {
        for state in ["cancelled", "released", "contested", "unknown", "a_state_of_tomorrow"] { assert!(outgoing(&row(state), 1).is_none(), "{state}"); }
        let changed: [fn(&mut SendRow); 5] = [|r| r.invoice = true, |r| r.locked = true, |r| r.session_expired = true,
            |r| r.replaced_by = Some("x".into()), |r| r.kernel_history_uncovered = true];
        for change in changed {
            let mut pay = row("prepared");
            change(&mut pay);
            assert!(outgoing(&pay, 1).is_none());
        }
    }
}
