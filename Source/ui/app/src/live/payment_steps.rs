//! The way of one payment as steps: what is done, what is
//! happening now and whose move it is. Worked out anew from the wallet's own
//! record at every refresh; nothing here is stored and nothing is decided on
//! it. Where the record cannot say a step is done, the step is not shown as
//! done; where the usual words already say "check this payment", no steps
//! are shown at all.
use super::*;

/// A step still ahead.
pub(super) const AHEAD: i32 = 0;
/// A step that is done.
pub(super) const DONE: i32 = 1;
/// The step under way, and the move is the owner's.
pub(super) const YOURS: i32 = 2;
/// The step under way, and the wallet, the recipient or the network is waited for.
pub(super) const WAITING: i32 = 3;
/// The step the payment stopped at.
pub(super) const STOPPED: i32 = 4;

/// The steps of a payment and one line about its money.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Way {
    pub steps: Vec<(String, i32)>,
    pub note: String,
}

/// The words of the last step: the plain phrase, and in the detailed view the block too.
fn almost_done(height: u64, detailed: bool) -> String {
    if detailed {
        fill(tr("Almost done · block {}", "Почти готово · блок {}"), &[&crate::sync::spaced(height)])
    } else {
        tr("Almost done", "Почти готово").to_string()
    }
}

/// The words of a block that holds the payment for good.
fn in_block(height: Option<u64>, detailed: bool) -> String {
    match height.filter(|_| detailed) {
        Some(height) => fill(tr("In block {}", "В блоке {}"), &[&crate::sync::spaced(height)]),
        None => tr("In a block", "В блоке").to_string(),
    }
}

/// The steps of an ordinary outgoing payment. `None` for payments whose way
/// is another one (an invoice paid, a payment to an exchange) and for those
/// whose state needs the owner's check: there the usual words say it.
pub(super) fn outgoing(row: &SendRow, now: u64, detailed: bool) -> Option<Way> {
    if row.invoice || row.orkoswap || row.locked || row.session_expired || row.replaced_by.is_some() || row.replaces.is_some()
        || row.kernel_history_uncovered || row.kernel_history_reading || row.kernel_height_bound || row.can_close_signing
    {
        return None;
    }
    if !matches!(row.state.as_str(), "prepared" | "awaiting_chain" | "finalized" | "confirmed") {
        return None;
    }
    let confirmed = row.state == "confirmed";
    let in_network = row.broadcast_accepted || confirmed;
    let signed = row.signed || in_network || row.state == "finalized";
    let replied = row.held || signed || row.state == "awaiting_chain";
    let delivery = row.delivery.as_deref().unwrap_or_default();
    let handed = replied || delivery == "relay_accepted";
    let expired = !replied && (delivery == "expired" || row.delivery_until.is_some_and(|until| until <= now));
    let until = row.delivery_until.map(|until| chat::chat_time(until, now));

    let mut steps = Vec::with_capacity(5);
    // 1: the request on its way to the recipient
    steps.push(if handed {
        (tr("Sent to the recipient", "Отправлено получателю").to_string(), DONE)
    } else if expired {
        (tr("The request did not reach the recipient in time", "Запрос не дошёл до получателя в срок").to_string(), STOPPED)
    } else if row.to.is_some() {
        (tr("Being sent to the recipient", "Отправляется получателю").to_string(), WAITING)
    } else {
        (tr("The payment text is on its way to the recipient", "Текст платежа передаётся получателю").to_string(), WAITING)
    });
    // 2: the recipient's reply
    steps.push(if replied {
        (tr("The recipient replied", "Получатель ответил").to_string(), DONE)
    } else if expired && handed {
        (match &until {
            Some(until) => fill(tr("The recipient did not reply by {}", "Получатель не ответил до {}"), &[until]),
            None => tr("The recipient did not reply in time", "Получатель не ответил в срок").to_string(),
        }, STOPPED)
    } else if handed {
        (match &until {
            Some(until) => fill(tr("Waiting for a reply until {}. The recipient has to open their wallet", "Ждём ответа до {}. Получателю нужно открыть кошелёк"), &[until]),
            None => tr("Waiting for the recipient's reply", "Ждём ответ получателя").to_string(),
        }, WAITING)
    } else {
        (tr("The recipient's reply", "Ответ получателя").to_string(), AHEAD)
    });
    // 3: the confirmation of the reply: the owner's or, for contacts, the wallet's own.
    // The record does not say whose it was, so a done step does not name anyone
    steps.push(if signed {
        (tr("Reply confirmed", "Ответ подтверждён").to_string(), DONE)
    } else if !replied {
        (tr("Confirming the reply", "Подтверждение ответа").to_string(), AHEAD)
    } else if row.state == "awaiting_chain" {
        (tr("The wallet is checking the chain and will then finish", "Кошелёк проверяет цепь, затем закончит сам").to_string(), WAITING)
    } else if row.manual_reply {
        (tr("You need to confirm", "Нужно ваше подтверждение").to_string(), YOURS)
    } else {
        (tr("The wallet will confirm it itself", "Кошелёк подтвердит сам").to_string(), WAITING)
    });
    // 4: the Grin network
    steps.push(if in_network {
        (tr("Handed to the Grin network", "Передано в сеть Grin").to_string(), DONE)
    } else if signed {
        (tr("Going to the Grin network", "Уходит в сеть Grin").to_string(), WAITING)
    } else {
        (tr("The Grin network", "Сеть Grin").to_string(), AHEAD)
    });
    // 5: a block
    steps.push(if confirmed {
        (in_block(row.exact_kernel_height(), detailed), DONE)
    } else if in_network {
        (tr("On its way. It usually takes a few minutes", "В пути. Обычно это несколько минут").to_string(), WAITING)
    } else {
        (tr("In a block", "В блоке").to_string(), AHEAD)
    });

    let reserved = row.reserved.filter(|held| *held > 0);
    let can_cancel = row.state == "prepared" && !signed;
    let note = match (reserved, can_cancel) {
        (Some(held), true) => fill(tr("{} GRIN is in reserve. Until the payment is confirmed by you or by the wallet, you can cancel it.", "В резерве {} GRIN. Пока платёж не подтвердили вы или сам кошелёк, его можно отменить."), &[&amount(held)]),
        (Some(held), false) => fill(tr("{} GRIN is in reserve until the payment is in a block.", "В резерве {} GRIN, пока платёж не попадёт в блок."), &[&amount(held)]),
        (None, true) => tr("Until the payment is confirmed by you or by the wallet, you can cancel it.", "Пока платёж не подтвердили вы или сам кошелёк, его можно отменить.").to_string(),
        (None, false) if signed && !confirmed => tr("This payment can no longer be cancelled.", "Этот платёж уже нельзя отменить.").to_string(),
        (None, false) => String::new(),
    };
    Some(Way { steps, note })
}

/// The steps of an ordinary incoming payment: the reply is made, the sender
/// signs, a block takes it. `None` for invoices, for payments to an exchange
/// and wherever the usual words ask for a check. The wallet cannot know
/// whether a reply handed over by hand has reached the sender, so no step
/// claims it.
pub(super) fn incoming(row: &IncomingRow, catching_up: bool, detailed: bool) -> Option<Way> {
    if catching_up || row.invoice || row.orkoswap || row.abandoned || row.key_reused || row.rechecking
        || row.session_expired || row.signature_unknown || row.can_close_signing
    {
        return None;
    }
    let confirmed = row.status == "confirmed";
    if row.kernel_height.is_some() && !confirmed && row.status != "preliminary" {
        return None;
    }
    let mut steps = Vec::with_capacity(3);
    steps.push((tr("You replied to the payment", "Вы ответили на платёж").to_string(), DONE));
    steps.push(if row.in_chain() {
        (tr("The sender confirmed the payment", "Отправитель подтвердил платёж").to_string(), DONE)
    } else {
        (tr("Waiting for the sender to confirm the payment and hand it to the network", "Ждём, пока отправитель подтвердит платёж и передаст его в сеть").to_string(), WAITING)
    });
    steps.push(match row.kernel_height {
        Some(height) if confirmed => (in_block(Some(height), detailed), DONE),
        Some(height) => (almost_done(height, detailed), WAITING),
        // found by the search: in a block, but in which one is not known
        None if row.found_by.is_some() => (tr("In a block", "В блоке").to_string(), if row.found_settled { DONE } else { WAITING }),
        None => (tr("In a block", "В блоке").to_string(), AHEAD),
    });
    let note = match row.kernel_height.or(row.found_by) {
        None if row.reply_kept && row.from.is_none() => tr(
            "If the sender does not have your reply yet, hand its text to them. The money arrives when the payment is in a block.",
            "Если отправитель ещё не получил ваш ответ, передайте ему текст ответа. Деньги придут, когда платёж попадёт в блок.",
        ).to_string(),
        None => tr("The money arrives when the payment is in a block.", "Деньги придут, когда платёж попадёт в блок.").to_string(),
        Some(_) if !confirmed && !row.found_settled => tr("The payment is in a block and becomes final after its confirmations.", "Платёж уже в блоке и станет окончательным после подтверждений.").to_string(),
        Some(_) => String::new(),
    };
    Some(Way { steps, note })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn states(way: &Way) -> Vec<i32> {
        way.steps.iter().map(|(_, state)| *state).collect()
    }

    fn row(state: &str) -> SendRow {
        SendRow { state: state.into(), amount: 1_500_000_000, fee: 12_000_000, to: Some("anna".into()), reserved: Some(2_000_000_000), ..SendRow::default() }
    }

    #[test]
    fn the_steps_follow_the_payment_from_the_request_to_the_block() -> Result<(), Box<dyn std::error::Error>> {
        let now: u64 = 1_800_000_000;
        let mut pay = row("prepared");
        pay.delivery = Some("queued".into());
        pay.delivery_until = Some(now.saturating_add(86_400));
        let way = outgoing(&pay, now, true).ok_or("queued")?;
        assert_eq!(states(&way), [WAITING, AHEAD, AHEAD, AHEAD, AHEAD]);
        assert!(way.note.contains("you can cancel it") && way.note.contains("2"));

        pay.delivery = Some("relay_accepted".into());
        let way = outgoing(&pay, now, true).ok_or("accepted")?;
        assert_eq!(states(&way), [DONE, WAITING, AHEAD, AHEAD, AHEAD]);
        assert!(way.steps.get(1).is_some_and(|(text, _)| text.starts_with("Waiting for a reply until ") && text.ends_with("The recipient has to open their wallet")));

        // the reply is held: the wallet signs by itself, or the owner is asked
        pay.held = true;
        assert_eq!(states(&outgoing(&pay, now, true).ok_or("held")?), [DONE, DONE, WAITING, AHEAD, AHEAD]);
        pay.manual_reply = true;
        let way = outgoing(&pay, now, true).ok_or("manual")?;
        assert_eq!(states(&way), [DONE, DONE, YOURS, AHEAD, AHEAD]);
        assert!(way.note.contains("you can cancel it"), "a held reply that is not signed can still be cancelled");

        let mut waiting = pay.clone();
        waiting.state = "awaiting_chain".into();
        let way = outgoing(&waiting, now, true).ok_or("chain")?;
        assert_eq!(states(&way), [DONE, DONE, WAITING, AHEAD, AHEAD]);
        assert!(!way.note.contains("cancel it"));

        pay.state = "finalized".into();
        pay.signed = true;
        let way = outgoing(&pay, now, true).ok_or("signed")?;
        assert_eq!(states(&way), [DONE, DONE, DONE, WAITING, AHEAD]);
        assert!(way.note.contains("until the payment is in a block"));
        pay.broadcast_accepted = true;
        assert_eq!(states(&outgoing(&pay, now, true).ok_or("sent")?), [DONE, DONE, DONE, DONE, WAITING]);

        pay.state = "confirmed".into();
        pay.kernel_height = Some(4_134_300);
        pay.reserved = Some(0);
        let way = outgoing(&pay, now, true).ok_or("confirmed")?;
        assert_eq!(states(&way), [DONE; 5]);
        assert!(way.steps.last().is_some_and(|(text, _)| text == "In block 4 134 300") && way.note.is_empty());
        // a reorganisation takes the block back: the steps are worked out anew
        pay.state = "finalized".into();
        pay.kernel_height = None;
        assert_eq!(states(&outgoing(&pay, now, true).ok_or("reorg")?), [DONE, DONE, DONE, DONE, WAITING]);
        Ok(())
    }

    #[test]
    fn a_request_past_its_time_stops_and_a_late_reply_starts_it_again() -> Result<(), Box<dyn std::error::Error>> {
        let now: u64 = 1_800_000_000;
        let mut pay = row("prepared");
        pay.delivery = Some("relay_accepted".into());
        pay.delivery_until = Some(now.saturating_sub(60));
        let way = outgoing(&pay, now, true).ok_or("expired")?;
        assert_eq!(states(&way), [DONE, STOPPED, AHEAD, AHEAD, AHEAD]);
        assert!(way.note.contains("you can cancel it"));
        let mut unsent = pay.clone();
        unsent.delivery = Some("expired".into());
        assert_eq!(states(&outgoing(&unsent, now, true).ok_or("unsent")?), [STOPPED, AHEAD, AHEAD, AHEAD, AHEAD]);
        // the recipient took the request before its time and replies after it
        pay.held = true;
        assert_eq!(states(&outgoing(&pay, now, true).ok_or("late")?), [DONE, DONE, WAITING, AHEAD, AHEAD]);
        Ok(())
    }

    #[test]
    fn a_payment_by_hand_claims_nothing_until_the_reply_is_here() -> Result<(), Box<dyn std::error::Error>> {
        let mut pay = row("prepared");
        pay.to = None;
        let way = outgoing(&pay, 1, true).ok_or("by hand")?;
        assert_eq!(states(&way), [WAITING, AHEAD, AHEAD, AHEAD, AHEAD]);
        assert!(way.steps.first().is_some_and(|(text, _)| text.contains("on its way")));
        pay.held = true;
        pay.manual_reply = true;
        assert_eq!(states(&outgoing(&pay, 1, true).ok_or("replied")?), [DONE, DONE, YOURS, AHEAD, AHEAD]);
        Ok(())
    }

    #[test]
    fn an_incoming_payment_goes_from_the_reply_to_the_block() -> Result<(), Box<dyn std::error::Error>> {
        let mut pay = IncomingRow { value: 1_500_000_000, slate_id: "s".into(), reply_kept: true, ..IncomingRow::default() };
        let way = incoming(&pay, false, true).ok_or("replied")?;
        assert_eq!(states(&way), [DONE, WAITING, AHEAD]);
        assert!(way.note.starts_with("If the sender does not have your reply yet"), "a reply by hand may still lie with the owner");
        // a contact's delivery carried the reply: nothing is left to hand over
        pay.from = Some("anna".into());
        let way = incoming(&pay, false, true).ok_or("delivered")?;
        assert_eq!(way.note, "The money arrives when the payment is in a block.");
        pay.kernel_height = Some(4_134_300);
        pay.status = "preliminary".into();
        let way = incoming(&pay, false, true).ok_or("in a block")?;
        assert_eq!(states(&way), [DONE, DONE, WAITING]);
        assert!(way.steps.last().is_some_and(|(text, _)| text == "Almost done · block 4 134 300") && way.note.contains("final after"));
        pay.status = "confirmed".into();
        let way = incoming(&pay, false, true).ok_or("confirmed")?;
        assert_eq!(states(&way), [DONE; 3]);
        assert!(way.note.is_empty());
        // the wallet was away when the block came: the search found the money
        let mut found = IncomingRow { kernel_height: None, status: "not_confirmed".into(), found_by: Some(4_134_350), ..pay.clone() };
        let way = incoming(&found, false, true).ok_or("found")?;
        assert_eq!(states(&way), [DONE, DONE, WAITING]);
        assert!(way.steps.last().is_some_and(|(text, _)| text == "In a block") && way.note.contains("final after"), "no exact block is claimed");
        found.found_settled = true;
        let way = incoming(&found, false, true).ok_or("found, deep")?;
        assert_eq!(states(&way), [DONE; 3]);
        assert!(way.note.is_empty());
        // a state of a block the window does not know says nothing in steps
        pay.status = "something_new".into();
        assert!(incoming(&pay, false, true).is_none());
        pay.status = "confirmed".into();
        assert!(incoming(&pay, true, true).is_none(), "the wallet is catching up: the usual words say so");
        let changed: [fn(&mut IncomingRow); 8] = [
            |r| r.invoice = true, |r| r.orkoswap = true, |r| r.abandoned = true, |r| r.key_reused = true,
            |r| r.rechecking = true, |r| r.session_expired = true, |r| r.signature_unknown = true, |r| r.can_close_signing = true,
        ];
        for change in changed {
            let mut other = IncomingRow { slate_id: "s".into(), ..IncomingRow::default() };
            change(&mut other);
            assert!(incoming(&other, false, true).is_none());
        }
        Ok(())
    }

    #[test]
    fn payments_that_need_a_check_or_go_another_way_show_no_steps() {
        for state in ["cancelled", "dead", "released", "contested", "unknown", "something_new"] {
            assert!(outgoing(&row(state), 1, true).is_none(), "{state}");
        }
        let changed: [fn(&mut SendRow); 8] = [
            |r| r.invoice = true, |r| r.orkoswap = true, |r| r.locked = true, |r| r.session_expired = true,
            |r| r.replaced_by = Some("x".into()), |r| r.replaces = Some("x".into()),
            |r| r.kernel_history_uncovered = true, |r| r.can_close_signing = true,
        ];
        for change in changed {
            let mut pay = row("prepared");
            change(&mut pay);
            assert!(outgoing(&pay, 1, true).is_none());
        }
    }

    #[test]
    fn the_simple_view_says_the_same_without_the_height() -> Result<(), Box<dyn std::error::Error>> {
        let mut pay = IncomingRow { value: 1, slate_id: "s".into(), kernel_height: Some(4_134_300), status: "preliminary".into(), ..IncomingRow::default() };
        let last = |way: Way| way.steps.last().map(|(text, _)| text.clone()).unwrap_or_default();
        assert_eq!(last(incoming(&pay, false, false).ok_or("simple")?), "Almost done");
        assert_eq!(last(incoming(&pay, false, true).ok_or("detailed")?), "Almost done · block 4 134 300");
        pay.status = "confirmed".into();
        assert_eq!(last(incoming(&pay, false, false).ok_or("simple, done")?), "In a block");
        let mut sent = row("confirmed");
        sent.kernel_height = Some(4_134_300);
        let (simple, detailed) = (outgoing(&sent, 1, false).ok_or("simple")?, outgoing(&sent, 1, true).ok_or("detailed")?);
        assert_eq!(states(&simple), states(&detailed), "the view changes words, never the state");
        assert_eq!((last(simple).as_str(), last(detailed).as_str()), ("In a block", "In block 4 134 300"));
        Ok(())
    }
}
