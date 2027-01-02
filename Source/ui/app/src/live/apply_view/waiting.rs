//! What waits for the owner on the main screen.

use super::*;

/// Returns the time the requests were counted at.
pub(super) fn show(app: &App, f: &mut Flow, view: &View, mut waits: Vec<Wait>) -> u64 {
    // what waits at the wallet's address is what the wallet says waits
    // there now: a payment whose sender gave up is gone from the list
    f.onion = view.sync.onion.configured;
    app.set_tor_address(f.onion);
    let now = chat::unix_now();
    f.incoming.retain(|i| i.active_at(now) && (tor_ask(&i.id).is_none() || view.onion_asks.iter().any(|(id, _)| id == &i.id)));
    for (id, slate) in &view.onion_asks {
        if !f.incoming.iter().any(|i| &i.id == id) && f.incoming.len() < 16 {
            f.incoming.push(Incoming { id: id.clone(), slate: slate.clone(), from: String::new(), expires_at: None });
        }
    }
    waits.extend(f.incoming.iter().cloned().map(Wait::Incoming));
    waits.extend(f.introductions.iter().map(|(id, reply, name)| Wait::Card { id: id.clone(), reply: *reply, name: name.clone() }));
    waits.extend(f.board_asks.iter().cloned().map(Wait::Ask));
    waits.extend(f.doubts.iter().map(|d| Wait::Doubt {
        id: d.id.clone(), names: d.people.iter().take(3).map(|p| p.name.as_str()).collect::<Vec<_>>().join(" · "),
    }));
    let words_due = app.global::<crate::ui::WordsFirst>().get_due();
    let rows: Vec<Waiting> = waits
        .iter()
        .map(|w| match w {
            Wait::Sign(op) => {
                let row = view.sends.iter().find(|s| &s.op == op);
                let who = row.map_or_else(|| tr("Recipient", "Получатель").into(), |row| payee(f, row));
                let value = row.map_or(0, |s| s.amount);
                Waiting { who: who.into(), what: fill(tr("replied to the payment of {} GRIN — you need to confirm", "ответ на платёж {} GRIN получен — нужно ваше подтверждение"), &[&amount(value)]).into(), action: tr("Look", "Посмотреть").into(), second: "".into(), ..Default::default() }
            }
            Wait::Reply(op) => {
                let value = view.sends.iter().find(|s| &s.op == op).map_or(0, |s| s.amount);
                Waiting { who: tr("Payment", "Платёж").into(), what: fill(tr("{} GRIN waits for the recipient's reply", "{} GRIN ждёт ответа получателя"), &[&amount(value)]).into(), action: tr("Paste the reply", "Вставить ответ").into(), second: tr("Cancel", "Отменить").into(), ..Default::default() }
            }
            Wait::Sent(op) => {
                let row = view.sends.iter().find(|s| &s.op == op);
                let who = row.map_or_else(|| tr("Payment", "Платёж").into(), |row| payee(f, row));
                let value = row.map_or(0, |s| s.amount);
                let what = if row.is_some_and(|row| row.state == "contested") {
                    fill(tr("The coin of the payment of {} GRIN is already spent, possibly by this same payment from another copy of the wallet. Ask the recipient before you pay again.", "монета платежа на {} GRIN уже потрачена, возможно, этим же платежом из другой копии кошелька. Прежде чем платить снова, спросите получателя."), &[&amount(value)])
                } else { sent_words(value, row.and_then(|row| row.delivery_until), now) };
                Waiting { who: who.into(), what: what.into(), action: tr("Cancel the payment", "Отменить платёж").into(), second: "".into(), ..Default::default() }
            }
            Wait::Locked { amount: value, session_expired, .. } => {
                let what = if *session_expired {
                    tr("The exchange for the payment of {} GRIN was cut short. Review the payment before starting a new exchange.", "Обмен по платежу на {} GRIN прервался. Проверьте операцию перед новым обменом.")
                } else {
                    tr("of {} GRIN was prepared before the wallet was restored from an older copy — it cannot be confirmed, the money is reserved", "{} GRIN подготовлен до восстановления кошелька из старой копии — подтвердить его нельзя, деньги в резерве")
                };
                Waiting { who: tr("Payment", "Платёж").into(), what: fill(what, &[&amount(*value)]).into(), action: tr("Review payment", "Проверить платёж").into(), second: "".into(), ..Default::default() }
            }
            Wait::Card { reply, name, .. } => Waiting {
                who: name.as_str().into(),
                what: if *reply { tr("answered your contact card", "ответ на вашу визитку") } else { tr("wants to be in your contacts", "просит добавить в контакты") }.into(),
                action: tr("Look", "Посмотреть").into(),
                second: "".into(), ..Default::default() },
            Wait::Ask(ask) => Waiting {
                who: ask.name.as_str().into(),
                what: if ask.again { tr("is in your list, but your contact may not have reached them", "уже в вашем списке, но ваш контакт мог не дойти") }
                    else if find_people::contact_named_alike(&f.contacts, &ask.name).is_some() {
                        tr("wants to add you. You already have a contact with such a name, and this may be another person: ask yours first",
                            "хочет добавить вас. Контакт с таким именем у вас уже есть, и это может быть другой человек: сначала спросите своего")
                    } else { tr("found you by name and wants to add you", "хочет добавить вас в контакты") }.into(),
                action: if ask.again { tr("Send again", "Отправить ещё раз") } else { tr("Accept", "Принять") }.into(),
                second: tr("Decline", "Отклонить").into(), ..Default::default() },
            Wait::Doubt { names, .. } => Waiting {
                who: names.as_str().into(),
                what: tr("came by one link — which of them is your person?", "пришли по одной ссылке — кто из них ваш человек?").into(),
                action: tr("Look", "Посмотреть").into(),
                second: "".into(), ..Default::default() },
            Wait::Point(gap) => Waiting { who: tr("Starting point", "Стартовая точка").into(), what: fill(tr("is {} blocks below the checked chain — with a new one the wallet opens faster next time", "на {} блоков ниже проверенной цепи — с новой кошелёк в следующий раз откроется быстрее"), &[&crate::sync::spaced(*gap)]).into(), action: tr("Make a new point", "Сделать новую точку").into(), second: "".into(), ..Default::default() },
            Wait::KernelHistory { op, bytes } => {
                let who = view.sends.iter().find(|row| &row.op == op).map_or_else(
                    || tr("Payment", "Платёж").into(),
                    |row| format!("{} · {} GRIN", payee(f, row), amount(row.amount)),
                );
                Waiting {
                    who: who.into(),
                    what: fill(tr("Confirming this payment requires about {} MB of history.", "Чтобы подтвердить платёж, нужно скачать около {} МБ истории."), &[&crate::sync::spaced(bytes.div_ceil(1_000_000))]).into(),
                    action: tr("Download history", "Скачать историю").into(),
                    second: "".into(), ..Default::default() }
            }
            Wait::Unsent(op) => {
                let value = view.sends.iter().find(|s| &s.op == op).map_or(0, |s| s.amount);
                Waiting { who: tr("Payment", "Платёж").into(), what: fill(tr("of {} GRIN is ready, but Tor did not come up and it has not gone to the network — choose what to do", "{} GRIN готов, но Tor не поднялся и в сеть платёж не ушёл — выберите, что делать"), &[&amount(value)]).into(), action: tr("What to do", "Что делать").into(), second: "".into(), ..Default::default() }
            }
            // read from its text: the amount is said, and one press takes it
            Wait::Incoming(inc) if f.incoming_amounts.get(&inc.id).copied().flatten().is_some() => {
                let value = f.incoming_amounts.get(&inc.id).copied().flatten().unwrap_or_default();
                let who = if tor_ask(&inc.id).is_some() { tr("Over Tor, sender unverified", "Через Tor, отправитель не подтверждён").into() }
                    else { contact_name(&f.contacts, &inc.from).unwrap_or_else(|| tr("Not one of your contacts", "Не из ваших контактов").into()) };
                Waiting {
                    who: who.into(), what: fill(tr("sent you {} GRIN", "переводит вам {} GRIN"), &[&amount(value)]).into(),
                    action: if words_due { tr("Look", "Посмотреть") } else { tr("Accept", "Принять") }.into(),
                    second: tr("Decline", "Отклонить").into(), ..Default::default() }
            }
            // through Tor nobody vouches for the sender, and their wallet
            // waits for the answer in an open connection: said in the row
            Wait::Incoming(inc) if tor_ask(&inc.id).is_some() => Waiting {
                who: tr("Over Tor, sender unverified", "Через Tor, отправитель не подтверждён").into(),
                what: fill(tr("a payment to your address — the sender's wallet waits {} s more: look and accept?", "платёж на ваш адрес — кошелёк отправителя ждёт ещё {} с: посмотреть и принять?"),
                    &[&view.onion_left.iter().find(|(id, _)| id == &inc.id).map_or(0, |(_, left)| *left).to_string()]).into(),
                action: tr("Look", "Посмотреть").into(),
                second: tr("Decline", "Отклонить").into(), ..Default::default() },
            Wait::Incoming(inc) => {
                let who = contact_name(&f.contacts, &inc.from).unwrap_or_else(|| tr("Not one of your contacts", "Не из ваших контактов").into());
                Waiting { who: who.into(), what: tr("sent a payment — look and accept?", "переводит вам монеты — посмотреть и принять?").into(), action: tr("Look", "Посмотреть").into(), second: tr("Decline", "Отклонить").into(), ..Default::default() }
            }
        })
        .zip(waits.iter())
        .map(|(row, wait)| {
            let peer = peer_of(view, wait);
            let other = f.links.get(&peer).cloned().unwrap_or_default();
            Waiting { token: token(wait).into(), person: about_a_person(wait), peer: peer.into(), other: other.into(), ..row }
        })
        .collect();
    f.waits = waits;
    let people = rows.iter().filter(|row| row.person).count();
    let decisions = app.global::<crate::ui::Decisions>();
    decisions.set_people(i32::try_from(people).unwrap_or(i32::MAX));
    decisions.set_money(i32::try_from(rows.len().saturating_sub(people)).unwrap_or(i32::MAX));
    publish(app.get_waiting(), rows, |rows| app.set_waiting(rows));
    apart::mirror_decisions(app);
    now
}

/// It is asked at the people, not among the payments.
const fn about_a_person(wait: &Wait) -> bool {
    matches!(wait, Wait::Card { .. } | Wait::Ask(_) | Wait::Doubt { .. })
}

/// Whose conversation the question belongs to; nobody's for the wallet's own.
fn peer_of(view: &View, wait: &Wait) -> String {
    let sent_to = |op: &str| view.sends.iter().find(|row| row.op == op).and_then(|row| row.to.clone()).unwrap_or_default();
    match wait {
        Wait::Incoming(inc) => inc.from.clone(),
        Wait::Sign(op) | Wait::Sent(op) | Wait::Unsent(op) => sent_to(op),
        _ => String::new(),
    }
}

/// A name of the line for the window: the same while the question is the
/// same, and nothing of the payment can be read from it.
fn token(wait: &Wait) -> String {
    use std::hash::{BuildHasher, RandomState};
    thread_local! { static SEED: RandomState = RandomState::new(); }
    let id = match wait {
        Wait::Sign(op) => ("sign", op.clone()),
        Wait::Reply(op) => ("reply", op.clone()),
        Wait::Sent(op) => ("sent", op.clone()),
        Wait::Locked { op, .. } => ("locked", op.clone()),
        Wait::Incoming(inc) => ("incoming", inc.id.clone()),
        Wait::Unsent(op) => ("unsent", op.clone()),
        Wait::Card { id, .. } => ("card", id.clone()),
        Wait::Ask(ask) => ("ask", ask.thread.clone()),
        Wait::Doubt { id, .. } => ("doubt", id.clone()),
        Wait::Point(_) => ("point", String::new()),
        Wait::KernelHistory { op, .. } => ("history", op.clone()),
    };
    SEED.with(|seed| format!("{:016x}", seed.hash_one(id)))
}

/// What is said of a payment sent to a contact who has not replied: until
/// when the request waits, or that it no longer does. The reserve stays in
/// both cases, and the row's action gives it back.
pub(in crate::live) fn sent_words(value: u64, until: Option<u64>, now: u64) -> String {
    match until {
        Some(until) if now < until => fill(
            tr("has not replied to the payment of {} GRIN yet — the request waits until {}, the money is reserved", "пока нет ответа на платёж {} GRIN — запрос ждёт до {}, деньги в резерве"),
            &[&amount(value), &chat::chat_time(until, now)],
        ),
        Some(until) => fill(
            tr("has not replied to the payment of {} GRIN — the request expired on {}, the money stays reserved; cancel the payment to free it", "нет ответа на платёж {} GRIN — запрос истёк {}, деньги остаются в резерве; отмените платёж, чтобы их освободить"),
            &[&amount(value), &chat::chat_time(until, now)],
        ),
        None => fill(tr("has not replied to the payment of {} GRIN yet — the money is reserved", "пока нет ответа на платёж {} GRIN — деньги в резерве"), &[&amount(value)]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_keeps_its_name_and_stands_where_it_belongs() {
        let incoming = |id: &str| Wait::Incoming(Incoming { id: id.into(), slate: String::new(), from: "boris".into(), expires_at: None });
        assert_eq!(token(&incoming("a")), token(&incoming("a")));
        assert_ne!(token(&incoming("a")), token(&incoming("b")));
        assert_ne!(token(&Wait::Sign("a".into())), token(&Wait::Sent("a".into())), "another question about the same payment is another line");
        assert!(!token(&incoming("secret")).contains("secret"));
        let view = View { sends: vec![SendRow { op: "op".into(), to: Some("vera".into()), ..SendRow::default() }], ..View::default() };
        assert_eq!(peer_of(&view, &incoming("a")), "boris");
        assert_eq!(peer_of(&view, &Wait::Sign("op".into())), "vera");
        assert_eq!(peer_of(&view, &Wait::Point(1)), "");
        assert!(about_a_person(&Wait::Doubt { id: "d".into(), names: String::new() }));
        assert!(!about_a_person(&incoming("a")) && !about_a_person(&Wait::Point(1)));
    }

    #[test]
    fn a_sent_payment_says_until_when_its_request_waits() {
        let now: u64 = 1_800_000_000;
        let week = now.saturating_add(7 * 24 * 60 * 60);
        let waiting = sent_words(1_500_000_000, Some(week), now);
        assert!(waiting.contains(&chat::chat_time(week, now)), "{waiting}");
        assert!(waiting.contains("waits until") || waiting.contains("ждёт до"), "{waiting}");
        let over = sent_words(1_500_000_000, Some(now), now);
        assert!(over.contains("expired") || over.contains("истёк"), "{over}");
        assert!(over.contains(&chat::chat_time(now, now)), "{over}");
        // an older host gives no deadline: the row keeps its earlier words
        let plain = sent_words(1_500_000_000, None, now);
        assert!(!plain.contains("until") && !plain.contains("expired"), "{plain}");
        for words in [&waiting, &over, &plain] {
            assert!(words.contains("1.5"), "{words}");
        }
    }
}
