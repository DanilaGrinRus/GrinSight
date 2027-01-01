//! Synthetic wallet data for previews and UI tests.
use super::{fill, fill_common, live, model, name, show_sync, sync, tr, ui};
use fly_safe_display::{address, amount, NANO};
use slint::{ComponentHandle, SharedString};
use ui::{App, ChatLine, Contact, Op, OpLine, Waiting};

pub(super) const SAMPLE_WORDS: [&str; 24] = [
    "sample", "not", "a", "wallet", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve",
    "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen", "twenty",
    "twenty1", "twenty2", "twenty3", "twenty4",
];

/// Fills the windows over the main screen with sample values, for snapshots.
pub(super) fn fill_sample_sheets(app: &App) {
    app.set_contact_names(model(vec![name(tr("Anna", "Аня")), name(tr("Paul", "Павел")), name(tr("“Coffee shop”", "«Кофейня»"))]));
    app.set_address_full(SAMPLE_ADDRESS.into());
    app.set_out_title(tr("Hand it to the recipient", "Передайте получателю").into());
    app.set_out_note(tr("Send this text to the recipient any way you like. They paste it into their wallet and send a reply back — paste the reply below.", "Отправьте этот текст получателю любым способом. Он вставит его в свой кошелёк и пришлёт ответ — вставьте ответ ниже.").into());
    app.set_out_text("BEGINSLATEPACK. 4H1qx1wHe668tFW yC2gfL8PPd8kSgv pcXQhyRkHbyKHZg GN75o7uWoT3dkib R2tj1fFGN2FoRLY GWmtgsneoXf7N4D uVWuyZSamPhfF1u AHRaYWvhF7jQvKx wNJAc7qmVm9JVcm NJLEw4k5BU7jY6S eb. ENDSLATEPACK.".into());
    app.set_out_wants_reply(true);
    app.set_sign_amount(amount(NANO / 2).into());
    app.set_sign_fee(amount(23_500_000).into());
    app.set_sign_total(amount((NANO / 2).saturating_add(23_500_000)).into());
    app.set_sign_who(name(tr("Anna", "Аня")));
    app.set_sign_who_note("".into());
    let groups: Vec<SharedString> = match address(SAMPLE_ADDRESS) {
        Ok(a) => a.groups.into_iter().map(SharedString::from).collect(),
        Err(_) => Vec::new(),
    };
    app.set_sign_who_groups(model(groups.clone()));
    app.set_sign_can_cancel(true);
    app.set_rel_note(tr("A payment of 0.50 GRIN was prepared before this wallet was restored from an older copy. The wallet no longer knows whether it was confirmed after that copy was taken, so it will not confirm it again and keeps the money in reserve.", "Платёж на 0.50 GRIN был подготовлен до того, как этот кошелёк восстановили из более старой копии. Кошелёк больше не знает, подтверждали ли его после той копии, поэтому не подтвердит его повторно и держит деньги в резерве.").into());
    app.set_inv_amount(amount(NANO.saturating_mul(3) / 2).into());
    app.set_inv_fee(amount(23_500_000).into());
    app.set_inv_total(amount((NANO.saturating_mul(3) / 2).saturating_add(23_500_000)).into());
    app.set_inv_until(tr("The invoice can be paid before block 4117000.", "Счёт можно оплатить до блока 4117000.").into());
    app.set_in_amount(amount(NANO).into());
    app.set_in_from(tr("An address that is not in your contacts", "Адрес не из ваших контактов").into());
    app.set_in_from_note(tr("Check the address with the sender some other way.", "Сверьте адрес с отправителем по другому каналу.").into());
    app.set_in_from_groups(model(groups));
    app.set_words(model(SAMPLE_WORDS.iter().map(|w| SharedString::from(*w)).collect()));
    app.set_words_line(SAMPLE_WORDS.join(" ").into());
    app.set_chat_name(name(tr("Anna", "Аня")));
    app.set_chat_picked_at_start(0);
    app.set_chat_can_write(true);
    let line = |mine: bool, text: &str, when: &str, state: &str, warn: bool| ChatLine {
        mine,
        text: fly_safe_display::foreign_text(text, fly_safe_display::MESSAGE_CHARS).text.into(),
        when: when.into(),
        state: state.into(),
        warn,
        kind: 0, link: Default::default(), mark: 0,
    };
    let mark = |kind: i32, text: &str, state: &str| ChatLine { mine: true, text: text.into(), when: SharedString::new(), state: state.into(), warn: false, kind, link: Default::default(), mark: 0 };
    app.set_chat_lines(model(vec![
        mark(2, tr("Today", "Сегодня"), ""),
        line(false, tr("Hi! Can you send 0.5 for lunch?\nhttps://example.com — a link is shown as text only", "Привет! Скинешь 0.5 за обед?\nhttps://example.com — ссылка только текстом"), tr("2 h ago", "2 ч назад"), "", false),
        line(true, tr("Sure, sending now", "Да, сейчас отправлю"), tr("2 h ago", "2 ч назад"), tr("Relay accepted the message", "Релей принял сообщение"), false),
        mark(1, &fill(tr("You sent {} GRIN", "Вы отправили {} GRIN"), &[&amount(NANO / 2)]), tr("in a block · confirmations: 10", "в блоке · подтверждений: 10")),
        line(false, tr("Got it, thanks 🙂", "Пришло, спасибо 🙂"), tr("1 h ago", "1 ч назад"), "", false),
        line(true, tr("Great", "Отлично"), tr("just now", "только что"), tr("waiting to be delivered", "ждёт доставки"), false),
        line(true, tr("This went out while the network was down", "Это ушло, когда сеть лежала"), "21.11.2026", tr("not sent: the delivery window closed", "не отправлено: окно доставки закрылось"), true),
    ]));
    app.set_all_ops(model(vec![
        OpLine { who: name(tr("Anna", "Аня")), sub: tr("waiting for you to confirm", "ждёт вашего подтверждения").into(), amount: format!("−{}", amount(NANO / 2)).into(), tone: 2, show: true, cancel: false, cancelled: false, block: "—".into(), incoming: false, contact: name(tr("Anna", "Аня")), ..Default::default() },
        OpLine { who: name(tr("Paul", "Павел")), sub: tr("in block 4 118 590", "в блоке 4 118 590").into(), amount: format!("+{}", amount(2 * NANO)).into(), tone: 1, show: false, cancel: false, cancelled: false, block: "4 118 590".into(), incoming: true, contact: SharedString::new(), ..Default::default() },
    ]));
    app.set_op_contacts(model(vec![name(tr("Anna", "Аня"))]));
    let out = |value: u64, block: &str, state: &str, free: bool, kept: bool, account: i32| ui::OutLine {
        amount: amount(value).into(), block: block.into(), state: state.into(), free, kept, picked: false, account, held: !free,
        // 0.5.2B-ref: a standard key shows its number
        key: if account == 1 { "7".into() } else { SharedString::new() },
    };
    app.set_outs(model(vec![
        out(20 * NANO, "4 117 902", "", true, true, 1),
        out(4 * NANO + 137_000_000, "4 118 590", "", true, false, 2),
        out(NANO / 2, "4 118 611", tr("held by a payment under way", "занят платежом в пути"), false, false, 0),
    ]));
    // 0.5.2B-ref: one output of the sample is seen only by GrinSight
    app.global::<ui::StandardKeys>().set_hidden(1);
    app.global::<ui::StandardKeys>().set_ready(true);
    app.set_identity_made(true);
}

/// Made-up facts for the sample screens only.
pub(super) fn sample_facts() -> sync::Facts {
    let part = |phase: &str| sync::Part { configured: true, phase: phase.into(), starts: 1, ..sync::Part::default() };
    sync::Facts {
        peer_discovery: None,
        sync_phases: None,
        sync_steps: None,
        genesis: Default::default(),
        maturity: Default::default(),
        answered: true,
        history_read: Some(true),
        contacts_read: Some(true),
        wallet_info_answered: true,
        branch_budget_exceeded: false,
        keys_used_elsewhere: false,
        coin_returned: false,
        storage_stopped: false,
        copy_stopped: false,
        chain: sync::Part { problem: "headers verified to 4118626 from a release starting point: public nodes of two operators named it when it was made (4115520); blocks applied to the tip, 4118626; the tip is confirmed by public nodes".into(), ..part("ready") },
        checkpoint: Default::default(),
        transport: part("ready"),
        transport_notice: String::new(),
        problem_channel: String::new(),
        auto_receive_error: String::new(),
        onion: part("listening"),
        onion_failed: Vec::new(),
        state: Some("at_tip".into()),
        wallet_height: Some(4_118_626),
        selected_height: Some(4_118_626),
        status_answered: true,
        confirmed_time: Some(1_795_480_000),
        k_conf: Some(10),
        search: Some(sync::Search { state: "done".into(), next: None, pieces: 310, found: 3, gone: 1, ..Default::default() }),
        tor_off: false,
        nostr_off: false,
        direct_chat: false,
        socks_chat: false,
        payments_without_tor: false,
        legacy_bridges_unreadable: false,
    }
}

pub(super) fn sample_journal() -> sync::Journal {
    let mut journal = sync::Journal::default();
    let trouble = sync::Trouble { kind: sync::Kind::DeliveryProblem, detail: "relay wss://relay.floonet.dev: no answer".into() };
    let now = live::unix_now();
    journal.note(now.saturating_sub(1500), std::slice::from_ref(&trouble));
    journal.note(now.saturating_sub(900), &[]);
    journal
}

/// A made-up address of the right form, for the sample screens only.
pub(crate) const SAMPLE_ADDRESS: &str = "grin16ftxnj66xzq76xgk2958h5jy0qjgmwafcchw2ujts6thug24msxj6pathw";

pub(super) fn fill_sample(app: &App) {
    fill_common(app);
    // The sample screens offer every delivery route.
    app.global::<crate::ui::Glaux>().set_available(true);
    app.set_tor_address(true);
    app.set_send_to(-2);
    app.set_wallet_name(name("55555"));
    app.set_network("MAINNET".into());
    app.set_balance(amount(24_137_000_000).into());
    app.set_balance_note(fill(tr("can be spent · in reserve {} · in all {}", "можно тратить · в резерве {} · всего {}"), &[&amount(NANO / 2), &amount(24_697_000_000)]).into());
    app.set_incoming(fill(tr("Coming in: {} GRIN · waiting for a block", "Входит {} GRIN · ждёт блока"), &[&amount(60_000_000)]).into());
    app.set_verified(tr("to the tip, 4 118 626 · confirmed by Grincoin.org and Grin.money", "до вершины 4 118 626 · её подтвердили Grincoin.org и Grin.money").into());
    live::show_gauge(app, Some(live::gauge(4_090_000, 4_118_626, 4_118_626)), true);
    live::show_money(app, Some((24_137_000_000, NANO / 2, 0, 0, false)));
    let groups: Vec<SharedString> = match address(SAMPLE_ADDRESS) {
        Ok(a) => a.groups.into_iter().map(SharedString::from).collect(),
        Err(_) => vec![tr("address with a mistake", "адрес с ошибкой").into()],
    };
    app.set_address_groups(model(groups));
    app.set_phrase_label(tr("Message key", "Ключ Nostr").into());
    app.set_phrase("npub1…".into());

    app.set_waiting(model(vec![
        Waiting { who: name(tr("Anna", "Аня")), what: fill(tr("replied to the payment of {} GRIN — you need to confirm", "ответ на платёж {} GRIN получен — нужно ваше подтверждение"), &[&amount(NANO / 2)]).into(), action: tr("Confirm", "Подтвердить").into(), second: "".into(), ..Default::default() },
        Waiting { who: tr("Incoming", "Входящий").into(), what: fill(tr("{} GRIN from grin18z5…9h2ykv — accept?", "{} GRIN от grin18z5…9h2ykv — принять?"), &[&amount(NANO)]).into(), action: tr("Accept", "Принять").into(), second: tr("Decline", "Отклонить").into(), ..Default::default() },
    ]));
    app.set_contacts(model(vec![
        Contact { initial: tr("A", "А").into(), name: name(tr("Anna", "Аня")), last: tr("waiting to be confirmed", "ждёт подтверждения").into(), attention: true, traded: false, checked: false, mismatch: false, phrase: 0, peer_check_hint: false, time: tr("2 h ago", "2 ч назад").into(), unread: 0 },
        Contact { initial: tr("P", "П").into(), name: name(tr("Paul", "Павел")), last: tr("Thanks, it arrived", "Спасибо, дошло").into(), attention: false, traded: true, checked: true, mismatch: false, phrase: 0, peer_check_hint: false, time: tr("1 h ago", "1 ч назад").into(), unread: 2 },
        Contact { initial: tr("C", "К").into(), name: name(tr("“Coffee shop”", "«Кофейня»")), last: tr("invoice paid", "счёт оплачен").into(), attention: false, traded: false, checked: false, mismatch: false, phrase: 0, peer_check_hint: false, time: "21.11.2026".into(), unread: 0 },
    ]));
    app.set_ops(model(vec![
        Op { who: name(tr("Anna", "Аня")), sub: tr("waiting for you to confirm", "ждёт вашего подтверждения").into(), amount: format!("−{}", amount(NANO / 2)).into(), tone: 2, show: true, cancel: false, cancelled: false },
        Op { who: tr("Incoming", "Входящий").into(), sub: tr("in the network, waiting for a block", "в сети, ждёт блока").into(), amount: format!("+{}", amount(60_000_000)).into(), tone: 2, show: false, cancel: false, cancelled: false },
        Op { who: name(tr("Paul", "Павел")), sub: tr("in block 4 118 590 · proof", "в блоке 4 118 590 · доказательство").into(), amount: format!("+{}", amount(2_000_000_000)).into(), tone: 1, show: false, cancel: false, cancelled: false },
        Op { who: name(tr("“Coffee shop”", "«Кофейня»")), sub: tr("invoice paid · in block 4 118 402", "счёт оплачен · в блоке 4 118 402").into(), amount: format!("−{}", amount(120_000_000)).into(), tone: 0, show: false, cancel: false, cancelled: false },
    ]));
    app.set_files_path(tr("C:\\Users\\you\\AppData\\Local\\GrinSight\\data", "C:\\Users\\вы\\AppData\\Local\\GrinSight\\data").into());
    app.set_guard_path(tr("C:\\Users\\you\\AppData\\Local\\GrinSight\\guard", "C:\\Users\\вы\\AppData\\Local\\GrinSight\\guard").into());
    app.set_tor_line(tr("Tor is connected · messages and transactions go through it", "Tor подключён · сообщения и транзакции идут через него").into());
    show_sync(app, &sample_facts(), &sample_journal());
    crate::center::settle(app);
    app.set_auto_known(true);
    app.set_auto_on(true);
    app.set_auto_receive(tr("Verified Nostr contacts are accepted automatically. Direct Tor payments require your approval.", "Платежи от подтверждённых контактов Nostr принимаются автоматически. Входящие напрямую по Tor требуют вашего согласия.").into());
    let weak = app.as_weak();
    app.on_enter(move |_| {
        if let Some(app) = weak.upgrade() {
            app.set_page(1);
        }
    });
    let weak = app.as_weak();
    app.on_leave(move || {
        if let Some(app) = weak.upgrade() {
            app.set_page(0);
        }
    });
}
