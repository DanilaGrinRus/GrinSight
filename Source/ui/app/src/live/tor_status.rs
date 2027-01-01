//! Present address payments in their original sheet and distinguish them from Nostr requests.
use slint::ComponentHandle;
use super::{open_sign, sheet_error, with, App, View};
use crate::{fill, tr};

/// Only the text following "refused:" originates at the remote wallet.
/// It has already passed through the display filter.
pub(super) fn tor_reason(reason: &str) -> String {
    if reason.starts_with("Tor did not reach the wallet at this address") {
        return tr("Tor did not reach the wallet at this address: it is closed, offline, or its Tor is not up yet", "Tor не дошёл до кошелька по этому адресу: он закрыт, не в сети или его Tor ещё не поднялся").into();
    }
    if let Some(said) = reason.strip_prefix("the wallet at this address refused: ") {
        return fill(tr("The wallet at this address refused: {}", "Кошелёк по этому адресу отказал: {}"), &[said]);
    }
    if let Some((status @ ("429" | "503"), hint)) = reason
        .strip_prefix("The recipient wallet is busy (HTTP ")
        .and_then(|tail| tail.split_once("). "))
    {
        if let Some(seconds) = hint.strip_prefix("Try again in ").and_then(|tail| tail.strip_suffix(" s."))
            .and_then(|value| value.parse::<u64>().ok())
        {
            return fill(tr("The recipient wallet is busy (HTTP {}). Try again in {} s.", "Кошелёк получателя занят (HTTP {}). Попробуйте снова через {} с."), &[status, &seconds.to_string()]);
        }
        return fill(tr("The recipient wallet is busy (HTTP {}). Try again later.", "Кошелёк получателя занят (HTTP {}). Попробуйте позже."), &[status]);
    }
    match reason {
        "the wallet at this address did not answer in time" => tr("The wallet at this address did not answer in time", "Кошелёк по этому адресу не ответил вовремя").into(),
        "the wallet at this address refused the request" => tr("The wallet at this address does not take payments this way", "Кошелёк по этому адресу не принимает платежи таким способом").into(),
        "the connection to the wallet was lost" => tr("The connection to the wallet at this address was lost", "Связь с кошельком по этому адресу оборвалась").into(),
        "the answer is not a wallet's answer" | "the answer is not a reply to a payment" => tr("What answered at this address is not a Grin wallet's reply", "То, что ответило по этому адресу, — не ответ кошелька Grin").into(),
        "the reply does not match the payment" => tr("The reply does not match this payment and was not taken", "Ответ не подходит к этому платежу и не принят").into(),
        other if other.starts_with("Tor gave no outcome") => tr("Tor gave no outcome: whether the wallet at this address got the payment is not known", "Tor не сообщил исход: получил ли кошелёк по этому адресу платёж, неизвестно").into(),
        other => other.to_string(),
    }
}

/// What became of the payment the open text window sent over Tor.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum TorOutcome {
    /// Nothing yet.
    Wait,
    /// The window is closed or shows another payment: the outcome will be
    /// in the lists, not here.
    Gone,
    /// The reply is here: the window to sign opens.
    Sign,
    /// It did not get through, and why.
    Failed(String),
}

/// `shown`: the text window is open for this very payment. `held`: the
/// wallet holds the reply to it. `failed`: why its sending failed, if it did.
pub(super) fn tor_outcome(shown: bool, held: bool, failed: Option<&str>) -> TorOutcome {
    if !shown {
        return TorOutcome::Gone;
    }
    // a reply that is here matters more than an earlier failure
    if held {
        return TorOutcome::Sign;
    }
    match failed {
        Some(why) => TorOutcome::Failed(why.to_string()),
        None => TorOutcome::Wait,
    }
}

/// Whether a new way to Tor would cut a payment off: one sent and not answered
/// yet, or one that came and waits for the owner.
fn under_way(view: &View) -> bool {
    !view.onion_asks.is_empty() || view.onion_sends.iter().any(|(_, failed, _)| !failed)
}

/// Shows the outcome of a payment sent over Tor in the window it was sent
/// from, as soon as the wallet knows it.
pub(super) fn tor_step(app: &App, view: &View) {
    let open = app.get_sheet() == 2;
    let step = with(|f| {
        f.tor_under_way = under_way(view);
        let op = f.tor_wait.clone()?;
        let mine = f.send.as_ref().filter(|s| s.op == op).cloned();
        let held = view.sends.iter().any(|s| s.op == op && s.held);
        let failed = view.onion_sends.iter().find(|(sent, failed, _)| sent == &op && *failed).map(|(_, _, why)| why.as_str());
        let outcome = tor_outcome(open && mine.is_some(), held, failed);
        if outcome != TorOutcome::Wait {
            f.tor_wait = None;
        }
        Some((outcome, mine))
    });
    match step {
        Some((TorOutcome::Sign, Some(flow))) => {
            app.set_out_waiting(false);
            open_sign(app, flow, None);
        }
        Some((TorOutcome::Failed(why), _)) => {
            app.set_out_waiting(false);
            app.global::<crate::ui::Scene>().set_plane(false);
            app.set_out_title(tr("The payment did not get through Tor", "Платёж не дошёл через Tor").into());
            app.set_out_note(tr("The payment is still prepared and the money reserved. Send it over Tor again with the button below, pass this text on by hand and paste the reply, or cancel the payment under “Waiting for you”.", "Платёж по-прежнему подготовлен, деньги в резерве. Отправьте его через Tor ещё раз кнопкой ниже, передайте этот текст вручную и вставьте ответ или отмените платёж в «Ждут вас».").into());
            app.set_out_can_tor(true);
            sheet_error(app, why);
        }
        _ => {}
    }
}

/// How the window names a payment that arrived at the wallet's address
/// through Tor: this, then the number the wallet gave it.
pub(super) const TOR_ASK: &str = "tor:";

/// The number of such a payment, if `id` names one.
pub(super) fn tor_ask(id: &str) -> Option<u64> {
    id.strip_prefix(TOR_ASK)?.parse().ok()
}

#[cfg(test)]
#[test]
fn a_payment_under_way_is_one_without_an_outcome() {
    let sent = |failed| View { onion_sends: vec![("op".into(), failed, String::new())], ..View::default() };
    assert!(!under_way(&View::default()));
    assert!(under_way(&sent(false)));
    assert!(!under_way(&sent(true)), "it did not get through and waits for nothing");
    assert!(under_way(&View { onion_asks: vec![("tor:1".into(), String::new())], ..View::default() }));
}
