//! Progress and retry for a payment delivered to a contact.
use super::{amount, cancel_op, clear_output_choice, fill, glaux, open_sign, payee, reopen_by_hand, show_signed, tr, when, App, CallError, ComponentHandle, Flow, SendFlow, SendRow, SigningWait, View};
use crate::ui::ContactPayment;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(super) struct Retry {
    pub op: String,
    pub key: String,
}

/// These errors can only arise before Prepare commits a new payment.
/// Loss of the response, storage errors and an encoding failure after
/// commit cannot tell the window whether a second payment already exists.
pub(super) fn prepare_definitely_refused(error: &CallError) -> bool {
    matches!(error, CallError::Rpc { name, .. } if matches!(name.as_str(),
        "invalid_params" | "refused" | "not_found" | "insufficient_funds"
        | "fee_consumes_amount" | "fee_shortfall" | "send_quote_changed" | "repeated_commitment"
        | "no_mailbox" | "transport_starting" | "rng" | "build" | "locked" | "busy"))
}

pub(super) struct Attempt {
    pub created: Instant,
    pub started_at: u64,
    pub rejected: bool,
    finished: Option<Instant>,
}

impl Attempt {
    pub(super) fn new() -> Self {
        Self { created: Instant::now(), started_at: super::unix_now(), rejected: false, finished: None }
    }

    fn reattached(seconds: u64, now: Instant, time: u64) -> Self {
        Self {
            created: now.checked_sub(Duration::from_secs(seconds)).unwrap_or(now),
            started_at: time.saturating_sub(seconds),
            rejected: false,
            finished: None,
        }
    }
}

const DELIVERY_WAIT: Duration = Duration::from_secs(60);
const COMPLETED_SHOW: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Progress {
    Queued,
    AwaitingReply,
    /// The request ran out with no reply; the money waits for a cancel.
    Lapsed,
    ReplyRouteDown,
    Signing,
    Broadcasting,
    InNetwork,
    InBlock,
    DeliveryTor,
    DeliveryIssue,
    BroadcastTor,
    CheckChain,
    Manual,
    Expired,
    Rejected,
}

impl Progress {
    fn of(row: &SendRow, attempt: &mut Attempt, view: &View, now: Instant, via_nostr: bool) -> Option<Self> {
        if row.replaced_by.is_some() { return None; }
        match row.state.as_str() {
            "prepared" if row.session_expired => Some(Self::Expired),
            "prepared" if row.locked => None,
            "prepared" if row.manual_reply => Some(Self::Manual),
            "prepared" if row.held && view.signing_wait != SigningWait::Ready => Some(Self::CheckChain),
            "prepared" if row.held => Some(Self::Signing),
            "prepared" if attempt.rejected => Some(Self::Rejected),
            "prepared" if row.delivery.as_deref() == Some("expired")
                || row.delivery_until.is_some_and(|until| until <= super::unix_now()) => Some(Self::Lapsed),
            "prepared" if row.delivery.as_deref() == Some("relay_accepted") => {
                // Relay acknowledgement only confirms publication. The route
                // can disappear while the recipient's answer is still pending.
                let disconnected = via_nostr && view.sync.answered && !view.transport_ready
                    && now.duration_since(attempt.created) >= DELIVERY_WAIT;
                Some(if disconnected { Self::ReplyRouteDown } else { Self::AwaitingReply })
            }
            "prepared" if matches!(row.delivery.as_deref(), Some("queued" | "waiting_relay" | "queue_busy" | "queue_full")) => {
                let delayed = now.duration_since(attempt.created) >= DELIVERY_WAIT;
                Some(if delayed && via_nostr && view.sync.tor_delivery_failed() {
                    Self::DeliveryTor
                } else if delayed && view.sync.answered && !view.transport_ready
                    && via_nostr {
                    Self::DeliveryIssue
                } else {
                    Self::Queued
                })
            }
            "awaiting_chain" => {
                Some(if view.signing_wait == SigningWait::Ready { Self::Signing } else { Self::CheckChain })
            }
            "finalized" => {
                attempt.finished = None;
                Some(if row.broadcast_accepted {
                    Self::InNetwork
                } else if row.broadcast_pending && !view.sync.tor_off && !row.direct
                    && crate::sync::not_sent(&view.sync).is_some()
                {
                    Self::BroadcastTor
                } else {
                    Self::Broadcasting
                })
            }
            "confirmed" => {
                let finished = *attempt.finished.get_or_insert(now);
                (now.duration_since(finished) < COMPLETED_SHOW).then_some(Self::InBlock)
            }
            _ => None,
        }
    }

    fn card(self, row: &SendRow, who: &str, route: &str, time: &str, retry_available: bool) -> ContactPayment {
        let queued = fill(tr("Queued for {}", "В очереди для {}"), &[who]);
        let waiting = matches!(self, Self::AwaitingReply | Self::ReplyRouteDown);
        let sent = if waiting && route == "Nostr" {
            tr("Accepted by relay", "Релей принял запрос").to_owned()
        } else {
            fill(tr("Sent: {}", "Отправлено: {}"), &[who])
        };
        let replying = if waiting {
            fill(tr("Waiting for a reply from {}", "Ждём ответ от {}"), &[who])
        } else {
            tr("The recipient's reply", "Ответ получателя").to_owned()
        };
        let signing = if self == Self::Manual {
            tr("You need to confirm", "Нужно ваше подтверждение")
        } else {
            tr("The wallet will confirm it itself", "Кошелёк подтвердит сам")
        };
        let in_block = tr("In a block", "В блоке");
        let warning = match self {
            Self::Queued | Self::AwaitingReply => fill(
                tr("Keep the wallet unlocked until {} replies: otherwise the payment cannot be confirmed.",
                   "Не запирайте кошелёк, пока {} не ответит: иначе платёж не подтвердить."), &[who]),
            Self::Lapsed => format!("{who} {}", super::apply_view::sent_words(row.amount, row.delivery_until, super::unix_now())),
            Self::DeliveryIssue | Self::ReplyRouteDown => tr("Delivery is delayed. Check Nostr in Problems. The funds remain reserved.",
                                      "Доставка задерживается. Проверьте Nostr в «Неполадках». Сумма остаётся в резерве.").into(),
            Self::DeliveryTor => tr("Not delivered: Tor is not connecting. The payment waits in the queue, the money is reserved.",
                                     "Не доставлено: Tor не подключается. Платёж ждёт в очереди, деньги в резерве.").into(),
            Self::BroadcastTor => tr("Not sent to the network yet: Tor is not connecting. The wallet keeps trying.",
                                      "Платёж ещё не ушёл в сеть: Tor не подключается. Кошелёк пробует снова.").into(),
            Self::CheckChain => fill(
                tr("{}'s reply has arrived. The wallet will confirm it once it has checked the network.",
                   "Ответ {} получен. Кошелёк подтвердит платёж, когда проверит сеть."), &[who]),
            Self::Expired => fill(
                tr("The payment did not finish: the wallet was locked before {}'s reply was confirmed. The money is reserved.",
                   "Платёж не завершён: кошелёк запирался до подтверждения ответа {}. Деньги в резерве."), &[who]),
            Self::Rejected => tr("The reply did not match this payment. Ask the contact for the correct reply before confirming.",
                                  "Ответ не соответствует этому платежу. Попросите у контакта правильный ответ, прежде чем подтверждать.").into(),
            _ => String::new(),
        };
        let status = match self {
            Self::Broadcasting => tr("Ready · waiting for the network", "Готов · ждём сеть").to_owned(),
            Self::InNetwork => tr("On its way · in the network", "В пути · в сети").to_owned(),
            Self::InBlock => in_block.to_owned(),
            Self::Expired => tr("The exchange was cut short", "Обмен прервался").to_owned(),
            _ if !time.is_empty() => fill(tr("sending · {}", "отправка · {}"), &[time]),
            _ => tr("Payment", "Платёж").to_owned(),
        };
        let step = match self {
            Self::Queued | Self::DeliveryIssue => 1,
            Self::AwaitingReply | Self::ReplyRouteDown | Self::Lapsed => 2,
            Self::Signing | Self::Broadcasting | Self::InNetwork | Self::CheckChain | Self::Manual | Self::Rejected => 3,
            Self::InBlock => 4,
            _ => 0,
        };
        let can_cancel = row.state == "prepared" && !matches!(self, Self::Expired);
        ContactPayment {
            peer_key: row.to.as_deref().unwrap_or_default().into(),
            op: row.op.as_str().into(),
            who: who.into(),
            status: status.into(),
            amount: format!("−{} GRIN", amount(row.amount)).into(),
            sent: if matches!(self, Self::Queued | Self::DeliveryIssue) { queued } else { sent }.into(),
            route: route.into(),
            replying: replying.into(),
            signing: signing.into(),
            in_block: in_block.into(),
            step,
            warning: warning.into(),
            bridges: matches!(self, Self::DeliveryTor | Self::BroadcastTor | Self::CheckChain),
            nostr_direct: self == Self::DeliveryTor,
            pass_text: matches!(self, Self::DeliveryTor | Self::DeliveryIssue | Self::Rejected),
            send_direct: self == Self::BroadcastTor,
            sign: self == Self::Manual,
            retry: self == Self::Expired && retry_available,
            cancel_expired: self == Self::Expired,
            can_cancel,
            reserve_note: !matches!(self, Self::Expired | Self::Lapsed | Self::InBlock | Self::DeliveryTor | Self::DeliveryIssue | Self::ReplyRouteDown),
        }
    }
}

pub(super) fn cards(f: &mut Flow, view: &View, time: u64) -> Vec<ContactPayment> {
    let now = Instant::now();
    let mut tracked = std::mem::take(&mut f.contact_payments);
    let mut cards = Vec::new();
    for row in &view.sends {
        let expired = row.state == "prepared" && row.session_expired;
        let Some(key) = &row.to else { continue };
        if let Some(seconds) = row.auto_finalizing_seconds {
            tracked.entry(row.op.clone()).or_insert_with(|| Attempt::reattached(seconds, now, time));
        }
        if !expired && !tracked.contains_key(&row.op) { continue; }
        let contact = f.contacts.iter().find(|contact| contact.key == *key);
        let (route, via_nostr) = if contact.is_some_and(|contact| contact.glaux) {
            ("GlauxMail", false)
        } else {
            ("Nostr", !view.sync.nostr_off)
        };
        let who = payee(f, row);
        if expired {
            cards.push(Progress::Expired.card(row, &who, route, "", contact.is_some()));
        } else if let Some(attempt) = tracked.get_mut(&row.op) {
            if let Some(progress) = Progress::of(row, attempt, view, now, via_nostr) {
                let time = when(attempt.started_at, time);
                cards.push(progress.card(row, &who, route, &time, false));
            } else {
                tracked.remove(&row.op);
            }
        }
    }
    f.contact_payments = tracked;
    cards
}

pub(super) fn attach(app: &App) {
    let weak = app.as_weak();
    app.on_contact_payment_action(move |op, action| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() != 0 || app.get_sheet_busy() { return; }
        let found = super::with(|f| f.contact_cards.iter().find(|card| card.op == op).cloned());
        let Some(card) = found else { return };
        app.set_wait_note("".into());
        super::with(|f| f.retry = None);
        let op = op.to_string();
        match action {
            1 if card.can_cancel || card.cancel_expired => cancel_op(&app, op, false, true),
            2 if card.retry => open_retry(&app, op),
            3 if card.bridges => app.invoke_sign_try_bridges(),
            4 if card.nostr_direct => {
                if super::connection::managed() {
                    super::connection::review_wallet_route_from_payment(&app);
                } else {
                    app.set_relay_draft_for_payment(true);
                    app.set_sheet(20);
                }
            }
            5 if card.pass_text => reopen_by_hand(&app, op),
            6 if card.send_direct => show_signed(&app, op, true),
            7 if card.sign => open_sign(&app, SendFlow { op, slate_id: None }, None),
            _ => {}
        }
    });
}

fn open_retry(app: &App, op: String) {
    let Some((to, key, value, available)) = super::with(|f| {
        let row = f.expired_contacts.get(&op)?;
        let (index, contact) = f.contacts.iter().enumerate().find(|(_, c)| c.key == row.0)?;
        Some((i32::try_from(index).ok()?, row.0.clone(), row.1, glaux::can_deliver(app, contact)))
    }) else { return };
    if !available {
        return app.set_wait_note(
            tr("Contact delivery is unavailable. Choose manual Slatepack or review the contact's connection.",
               "Доставка этому контакту недоступна. Выберите ручной Slatepack или проверьте соединение с контактом.").into()
        );
    }
    clear_output_choice(app);
    super::send_fee::close(app);
    app.set_sheet_error("".into());
    app.set_wait_note("".into());
    app.set_send_to(to);
    app.set_send_amount(amount(value).into());
    super::with(|f| f.retry = Some(Retry { op, key }));
    app.set_send_contact_retry(true);
    app.set_sheet(1);
    super::send_fee::update(app, true);
}

pub(super) type Attempts = BTreeMap<String, Attempt>;

#[cfg(any(test, feature = "qa-tools"))]
pub(super) fn sample(shot: usize) -> ContactPayment {
    let (progress, state) = match shot {
        1 => (Progress::InNetwork, "finalized"),
        2 => (Progress::Expired, "prepared"),
        3 => (Progress::DeliveryTor, "prepared"),
        _ => (Progress::AwaitingReply, "prepared"),
    };
    let row = SendRow { op: "sample".into(), state: state.into(), amount: 1_500_000_000, ..SendRow::default() };
    progress.card(&row, tr("Anna", "Аня"), "Nostr", tr("just now", "только что"), true)
}

#[test]
fn only_preparation_errors_before_commit_allow_a_second_try() {
    let rpc = |name: &str| CallError::Rpc { code: 0, name: name.into(), message: String::new() };
    for cause in ["send_quote_changed", "no_mailbox", "transport_starting", "insufficient_funds", "refused"] {
        assert!(prepare_definitely_refused(&rpc(cause)), "{cause}");
    }
    for cause in [CallError::Timeout, CallError::Gone, rpc("codec"), rpc("storage"), rpc("unknown_outcome"), rpc("")] {
        assert!(!prepare_definitely_refused(&cause), "{cause:?}");
    }
}

#[test]
fn reopening_the_window_recovers_the_queued_payment_and_its_wait_time() -> crate::checked::TestResult {
    use crate::checked::Checked;
    let mut f = Flow::default();
    let view = View {
        sends: vec![SendRow {
            op: "auto-op".into(), to: Some("contact".into()), state: "prepared".into(),
            delivery: Some("waiting_relay".into()), auto_finalizing_seconds: Some(61), ..SendRow::default()
        }, SendRow {
            op: "manual-op".into(), to: Some("contact".into()), state: "prepared".into(),
            delivery: Some("waiting_relay".into()), ..SendRow::default()
        }],
        sync: crate::sync::Facts { answered: true, ..crate::sync::Facts::default() },
        ..View::default()
    };
    let restored = cards(&mut f, &view, 100);
    assert_eq!(restored.len(), 1);
    let card = restored.first().checked()?;
    assert_eq!(card.op.as_str(), "auto-op");
    assert!(!card.bridges && !card.nostr_direct && card.pass_text);
    assert!(!card.warning.is_empty());
    Ok(())
}

#[test]
fn progress_distinguishes_the_relay_tip_and_chain_receipts() -> crate::checked::TestResult {
    use crate::checked::Checked;
    let mut row = SendRow { state: "prepared".into(), delivery: Some("queued".into()), ..SendRow::default() };
    let mut attempt = Attempt::new();
    let time = attempt.created.checked_add(DELIVERY_WAIT).checked()?;
    let mut view = View { sync: crate::sync::Facts { answered: true, ..crate::sync::Facts::default() }, ..View::default() };
    view.sync.transport.configured = true;
    view.sync.transport.phase = "ready".into();
    view.sync.transport.problem = "Payments: relay refused".into();
    view.sync.problem_channel = "payments".into();
    assert_eq!(Progress::of(&row, &mut attempt, &view, time, true), Some(Progress::DeliveryIssue));
    let failed = Progress::DeliveryIssue.card(&row, "A", "Nostr", "", false);
    assert!(!failed.bridges && !failed.nostr_direct && failed.pass_text);
    view.sync.transport.phase = "down".into();
    view.sync.transport.problem.clear();
    view.sync.onion.phase = "failed".into();
    assert_eq!(Progress::of(&row, &mut attempt, &view, time, true), Some(Progress::DeliveryTor));
    assert_eq!(Progress::of(&row, &mut attempt, &view, time, false), Some(Progress::Queued));
    row.delivery = Some("relay_accepted".into());
    let down = Progress::of(&row, &mut attempt, &view, time, true).checked()?;
    assert_eq!(down, Progress::ReplyRouteDown);
    let card = down.card(&row, "DB", "Nostr", "", false);
    assert_eq!(card.step, 2);
    assert!(card.warning.contains("Nostr") && !card.nostr_direct && !card.pass_text);
    assert_eq!(Progress::of(&row, &mut attempt, &view, time, false), Some(Progress::AwaitingReply));
    view.transport_ready = true;
    assert_eq!(Progress::of(&row, &mut attempt, &view, time, true), Some(Progress::AwaitingReply));
    row.delivery_until = Some(super::unix_now().saturating_sub(1));
    let lapsed = Progress::of(&row, &mut attempt, &view, time, true).checked()?;
    assert_eq!(lapsed, Progress::Lapsed);
    let card = lapsed.card(&row, "DB", "Nostr", "", false);
    assert!(card.can_cancel && !card.reserve_note && card.warning.starts_with("DB "));
    row.held = true;
    view.signing_wait = SigningWait::CatchUp;
    assert_eq!(Progress::of(&row, &mut attempt, &view, time, true), Some(Progress::CheckChain));
    view.signing_wait = SigningWait::Ready;
    assert_eq!(Progress::of(&row, &mut attempt, &view, time, true), Some(Progress::Signing));
    row.state = "finalized".into();
    assert_eq!(Progress::of(&row, &mut attempt, &view, time, true), Some(Progress::Broadcasting));
    view.sync.chain.problem = "a transaction is not sent: Tor failed".into();
    assert_eq!(Progress::of(&row, &mut attempt, &view, time, true), Some(Progress::Broadcasting));
    row.broadcast_pending = true;
    assert_eq!(Progress::of(&row, &mut attempt, &view, time, true), Some(Progress::BroadcastTor));
    let superseded = SendRow { replaced_by: Some("legacy-return".into()), ..row.clone() };
    assert_eq!(Progress::of(&superseded, &mut attempt, &view, time, true), None);
    row.broadcast_accepted = true;
    assert_eq!(Progress::of(&row, &mut attempt, &view, time, true), Some(Progress::InNetwork));
    row.state = "confirmed".into();
    assert_eq!(Progress::of(&row, &mut attempt, &view, time, true), Some(Progress::InBlock));
    let finished = time.checked_add(COMPLETED_SHOW).checked()?;
    assert_eq!(Progress::of(&row, &mut attempt, &view, finished, true), None);
    Ok(())
}
