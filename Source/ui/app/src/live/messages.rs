//! What the window says about host answers, refusals, Tor and invoices: the words only.
//! Moved out of live.rs unchanged (0.5.3 refactor).

use super::*;

/// The refusal after which the page of the password offers a new guard; that
/// page recognises it by these words.
pub(super) fn guard_refused() -> &'static str {
    tr("The rollback guard does not match this wallet or is damaged. The wallet was not opened.", "Защита от отката не подходит к этому кошельку или повреждена. Кошелёк не открыт.")
}

/// What a failed call means to a person. The core's names are stable
/// (`bridge/README.md`); its English reasons are never shown.
pub(super) fn say(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, message, .. } => match name.as_str() {
            "wrong_password" => tr("Could not unlock the profile. Check the wallet, keyboard layout and spaces. The profile file may also be damaged.", "Не удалось открыть профиль. Проверьте кошелёк, раскладку и пробелы в пароле. Возможно, файл профиля повреждён.").into(),
            "wrong_words" => tr("The words do not match this wallet's. Nothing was deleted.", "Слова не совпали со словами этого кошелька. Ничего не удалено.").into(),
            "words_first" => tr("First write down your recovery words: press “Receive”.", "Сначала запишите слова восстановления: нажмите «Получить».").into(),
            "no_profile" => tr("There is no wallet in this folder", "В этом каталоге нет кошелька").into(),
            "collection_anchor" => tr("Wallet 1 identifies this imported folder. Deleting or replacing it would prevent GrinSight from reopening the folder.", "По кошельку №1 GrinSight находит перенесённую папку. Его нельзя удалить или заменить, иначе папка перестанет открываться.").into(),
            "profile_exists" => tr("There is a wallet here already — a new one is not made over it", "Здесь уже есть кошелёк — поверх него новый не создаётся").into(),
            "already_unlocked" => tr("The wallet is already open", "Кошелёк уже открыт").into(),
            "guard" => guard_refused().into(),
            "bad_mnemonic" => tr("The words failed the check: check each word and their order", "Слова не прошли проверку: проверьте каждое слово и их порядок").into(),
            "profile_damaged" | "no_journal" => tr("The wallet's files are damaged", "Файлы кошелька повреждены").into(),
            "profile_io" => profile_io_words(message),
            "profile_busy" => profile_io_words("locked"),
            "busy_other_copy" => tr("The wallet is open in another copy of GrinSight, possibly an older version. Close it and try again.", "Кошелёк открыт в другой копии GrinSight, возможно прежней версии. Закройте её и повторите").into(),
            "new_password_too_short" => new_password_minimum().into(),
            "storage" => tr("The wallet could not write its file. Free some disk space and open the wallet again.", "Кошелёк не смог записать свой файл. Освободите место на диске и откройте кошелёк заново.").into(),
            "locked" => tr("The wallet is locked", "Кошелёк закрыт").into(),
            // the main screen accepts the payment of an order through the till
            "till_not_accepted" => tr("The payment was not accepted. Ask the buyer to send it again.", "Платёж не принят. Попросите покупателя отправить его ещё раз.").into(),
            "till_not_saved" => tr("The order could not be saved. Nothing was accepted.", "Заказ не удалось сохранить. Ничего не принято.").into(),
            "busy" => tr("The wallet is busy, try again in a minute", "Кошелёк занят, попробуйте через минуту").into(),
            "insufficient_funds" => tr("Not enough money with the fee", "Не хватает средств с учётом комиссии").into(),
            "fee_consumes_amount" => tr("The amount must be greater than the network fee", "Сумма должна быть больше комиссии сети").into(),
            "fee_shortfall" => message.parse::<u64>().ok().map_or_else(
                || tr("Not enough money with the fee", "Не хватает средств с учётом комиссии").into(),
                |missing| fill(tr("Need {} GRIN more to cover the amount and the fee", "Не хватает {} GRIN, чтобы покрыть сумму и комиссию"), &[&amount(missing)]),
            ),
            "send_quote_changed" => tr("The payment amounts changed. Review the new fee before sending.", "Суммы платежа изменились. Проверьте новую комиссию перед отправкой.").into(),
            "repeated_commitment" => tr("Stopped: this key and amount would repeat an output the wallet already has. Nothing was made or sent. This should not happen: please report it.", "Остановлено: этот ключ с этой суммой повторил бы выход, который у кошелька уже есть. Ничего не создано и не отправлено. Такого быть не должно — сообщите, пожалуйста.").into(),
            "bad_slate" => tr("The text failed the check: it is another payment or it is damaged", "Текст не прошёл проверку: это не тот платёж или он повреждён").into(),
            "codec" => tr("This is not Slatepack text this wallet can read", "Это не текст Slatepack, который может прочитать этот кошелёк").into(),
            "refused" => refused(message).into(),
            "not_found" => tr("No such payment", "Такого платежа нет").into(),
            "conflict" => tr("Another reply was already chosen for this payment", "На этот платёж уже выбран другой ответ").into(),
            "unknown_outcome" => tr("Reopen the wallet and open this payment in All payments. If available, close the interrupted signing or send the funds back to yourself.", "Откройте кошелёк заново и выберите платёж во «Всех операциях». Если доступно, закройте прерванную операцию или верните средства себе.").into(),
            "no_mailbox" => tr("Delivery over Tor is not set up — send by hand", "Доставка через Tor не настроена — отправьте вручную").into(),
            "transport_starting" => tr("Message delivery is starting", "Связь для сообщений поднимается").into(),
            "no_chain" => tr("No connection to the chain", "Нет связи с цепью").into(),
            "no_point" => no_point(message).into(),
            "own_point_save_unconfirmed" => tr("Could not confirm that the wallet saved its starting point. Check Details and try again.",
                "Сохранение своей точки не подтверждено. Проверьте «Подробнее» и повторите.").into(),
            _ => tr("The wallet refused", "Кошелёк отказал").into(),
        },
        CallError::Timeout => tr("The wallet did not answer in time", "Кошелёк не ответил вовремя").into(),
        CallError::Gone => tr("The wallet is not running", "Кошелёк не работает").into(),
    }
}

/// Chat can use several routes. The payment fallback for a missing
/// transport does not apply to messages.
/// What went wrong with the message key, in the window's words.
pub(super) fn key_words(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, .. } if name == "invalid_params" => tr(
            "This is not a message key: it begins with nsec1",
            "Это не ключ сообщений: он начинается с nsec1",
        ).into(),
        CallError::Rpc { name, .. } if name == "conflict" => tr(
            "This wallet already uses this key",
            "Этот кошелёк уже пользуется этим ключом",
        ).into(),
        CallError::Rpc { name, .. } if name == "not_found" => tr(
            "This wallet has no message key yet",
            "У этого кошелька ещё нет ключа сообщений",
        ).into(),
        CallError::Rpc { name, message, .. } if name == "refused" && message.contains("waits for its reply") => tr(
            "A payment sent through messages still waits for its reply. Change the key when it has come back or was cancelled.",
            "Платёж, отправленный через сообщения, ещё ждёт ответа. Сменить ключ можно, когда ответ придёт или платёж будет отменён.",
        ).into(),
        CallError::Rpc { name, message, .. } if name == "refused" && message.contains("belongs to a contact") => tr(
            "This key belongs to one of your contacts",
            "Этот ключ принадлежит одному из ваших контактов",
        ).into(),
        _ => say(err),
    }
}

pub(super) fn say_chat(err: &CallError) -> String {
    if matches!(err, CallError::Rpc { name, .. } if name == "no_mailbox") {
        refused("the transport cannot seal now").into()
    } else {
        say(err)
    }
}

/// Only report failures of an approved command. Validation, a locked wallet
/// and a transport still starting are normal outcomes. Keep no RPC arguments
/// or error text, which may contain recipient or payment data.
pub(super) fn command_failed<T>(kind: crate::sync::Kind, result: &Result<T, CallError>) -> Option<bool> {
    use crate::sync::Kind;
    match result {
        Ok(_) => Some(false),
        Err(CallError::Gone | CallError::Timeout) => Some(true),
        Err(CallError::Rpc { name, message, .. }) => {
            let failed = matches!(name.as_str(),
                "storage" | "storage_open" | "profile_io" | "corrupt" | "rng" | "build" | "unknown_outcome")
                || (kind == Kind::PaymentCommand && name == "codec")
                || (kind == Kind::MessageSend && name == "refused" && message == "the transport cannot seal now");
            failed.then_some(true)
        }
    }
}

pub(crate) fn note_command<T>(app: &App, kind: crate::sync::Kind, result: &Result<T, CallError>) {
    if let Some(failed) = command_failed(kind, result) {
        let journal = with(|f| {
            f.journal.operation(unix_now(), kind, failed);
            f.journal.clone()
        });
        crate::show_problems(app, &journal);
    }
}

/// Why no starting point was made (K188, O38). The reason is the chain
/// program's own; it is matched here and never shown as it came.
pub(super) fn no_point(reason: &str) -> &'static str {
    if reason.contains("only when the tip is confirmed") {
        tr(
            "A point can be made once the wallet stands at the confirmed tip. Wait until synchronisation is over. Nothing was changed.",
            "Точку можно сделать, когда кошелёк стоит у подтверждённой вершины. Дождитесь конца синхронизации. Ничего не изменено.",
        )
    } else if reason.contains("provisional") {
        tr(
            "No point can be made now: the tip is confirmed only with a caveat. Try later. Nothing was changed.",
            "Сейчас точку сделать нельзя: вершина подтверждена с оговоркой. Попробуйте позже. Ничего не изменено.",
        )
    } else if reason.contains("no new starting point can be made yet") {
        tr(
            "A new point would be too close to the one the wallet started from. Try again in about half a day. Nothing was changed.",
            "Новая точка оказалась бы слишком близко к той, с которой кошелёк начал. Попробуйте примерно через полдня. Ничего не изменено.",
        )
    } else if reason.contains("busy") || reason.contains("did not answer") || reason.contains("not running") {
        tr(
            "The network check is busy. Try again in a minute. Nothing was changed.",
            "Проверка сети занята. Попробуйте ещё раз через минуту. Ничего не изменено.",
        )
    } else {
        tr("The point could not be made. Nothing was changed.", "Точку сделать не удалось. Ничего не изменено.")
    }
}

/// Why the wallet will not do something now, where its own reason tells
/// the user what to wait for or do. The reasons are fixed words of the
/// wallet (`CoreError::Refused`); anything else gets the general line.
/// O54: why the wallet's files did not open. A journal held by another
/// process is said as that, with what to do; anything else names the step
/// the wallet process gave - its own words, never a secret.
pub(super) fn profile_io_words(step: &str) -> String {
    if step.contains("WouldBlock") || step.contains("locked") {
        return tr(
            "The wallet's files are held by another GrinSight process: this wallet is open in another window, or a process of the last run has not ended. Close the other window, or end the processes grinsight-host and grinsight-chain, and open the wallet again.",
            "Файлы кошелька заняты другим процессом GrinSight: кошелёк открыт в другом окне или не завершился процесс прошлого запуска. Закройте другое окно или завершите процессы grinsight-host и grinsight-chain и откройте кошелёк снова.",
        )
        .into();
    }
    let said = tr("The wallet's files could not be read or written", "Не удалось прочитать или записать файлы кошелька");
    let step: String = step.chars().filter(|c| c.is_ascii_graphic() || *c == ' ').take(120).collect();
    if step.trim().is_empty() {
        said.into()
    } else {
        format!("{said} ({})", step.trim())
    }
}

pub(super) fn refused(reason: &str) -> &'static str {
    match reason {
        "signing session ended; start a new exchange" => tr("The exchange for this payment was cut short. Check the original payment before starting a new Slatepack.", "Обмен по этому платежу прервался. Проверьте исходный платёж перед новым обменом Slatepack."),
        "the search for old outputs is not over" => tr(
            "The wallet is still searching the chain for your old money (see Connection → Search for old money). Sending opens when the search is over: until then the balance is not final.",
            "Кошелёк ещё ищет в цепи ваши давние деньги (см. «Связь» → «Поиск старых монет»). Отправка откроется, когда поиск закончится: до тех пор баланс не окончательный.",
        ),
        "chain state unknown" => tr(
            "The wallet has not taken its first block yet. Wait until the main screen says “Verified”.",
            "Кошелёк ещё не принял первый блок. Дождитесь слова «Проверено» на главном экране.",
        ),
        "a contested operation exists: replace it or confirm this is not a repeat" => tr(
            "An earlier payment is contested. If it stands under “Waiting for you”, decide about it there. Otherwise sending opens by itself in about 12 hours.",
            "Один из прежних платежей оспорен. Если он есть в «Ждут вас», решите там, что с ним делать. Если нет, отправка откроется сама примерно через 12 часов.",
        ),
        "the invoice needs too many small outputs" => tr(
            "This invoice would take too many small outputs at once. Collect them into one first (“Manage coins”), then pay.",
            "Для этого счёта понадобилось бы слишком много мелких монет сразу. Сначала соберите их в одну («Управлять монетами»), потом оплатите.",
        ),
        "this payment is already being replaced" => tr(
            "This payment is already being replaced by another one. Wait for its outcome, or cancel it while the wallet still allows it.",
            "Этот платёж уже заменяется другим. Дождитесь его исхода или отмените его, пока кошелёк это ещё позволяет.",
        ),
        "unattended receive is off" => tr("Auto-receive is off", "Автоприём выключен"),
        "the chosen outputs do not cover the amount and its fee" => tr("The chosen outputs do not cover the amount and its fee: choose more, or let the wallet choose", "Выбранных выходов не хватает на сумму и комиссию: выберите ещё или отдайте выбор кошельку"),
        "a chosen output is marked not to be spent" => tr("One of the chosen outputs is marked “not to be spent”", "Один из выбранных выходов помечен «не тратить»"),
        "a chosen output cannot be spent now" => tr("One of the chosen outputs cannot be spent now: it is held by another payment or is not mature yet", "Один из выбранных выходов сейчас тратить нельзя: он занят другим платежом или ещё не созрел"),
        // the reasons a message is not taken (O52): each has its own words
        "the wallet has no transport identity" => tr("This wallet has no message key yet: make it under “Message key” on the main page, then give it to your contact", "У этого кошелька ещё нет ключа для сообщений: создайте его в «Ключ для сообщений» на главной и передайте контакту"),
        "not a contact" | "the recipient is not a contact" => tr("This contact is no longer in the list: add it again", "Этого контакта уже нет в списке: добавьте его заново"),
        "message is not usable" => tr("The message is empty or too long", "Сообщение пустое или слишком длинное"),
        "too many messages are waiting for this contact" => tr("Too many messages to this contact are still waiting to be delivered: wait until they are", "Слишком много сообщений этому контакту ещё ждут доставки: подождите, пока они дойдут"),
        "the transport cannot seal now" => tr("Could not prepare the message. Check “Problems” and the chat connection settings, then try again.", "Не удалось подготовить сообщение. Проверьте «Неполадки» и настройки подключения чата, затем попробуйте снова."),

        "this payment is being taken back already" | "this payment is being taken back" => tr("This payment is being taken back already: the wallet does not send it again", "Этот платёж уже отзывается: кошелёк его больше не отправляет"),

        "the contact has no address to check" => tr("There is nothing to check yet: save the contact's wallet address first", "Сверять пока нечего: сначала сохраните адрес кошелька контакта"),
        "there are not two outputs to collect" => tr("There is nothing to collect: fewer than two outputs can be spent now", "Собирать нечего: сейчас можно потратить меньше двух выходов"),
        "the outputs would not pay the fee of collecting them" => tr("These outputs hold less than the fee of collecting them", "В этих выходах меньше, чем комиссия за их сбор"),
        "a chosen output is not an unspent output of this wallet" => tr("One of the chosen outputs is no longer in the wallet: open the list again", "Одного из выбранных выходов в кошельке уже нет: откройте список заново"),
        "too many open drafts" => tr("16 incoming payments or invoices are not finished, and the wallet takes no more. Cancel one you no longer need in “All payments” and try again.", "Не завершено 16 входящих платежей или счетов, больше кошелёк не берёт. Отмените ненужный во «Всех операциях» и повторите."),
        "invoice was abandoned" => tr("You cancelled this invoice here. No payment was made on it. Issue a new one.", "Этот счёт вы здесь отменили. Платежа по нему не было. Выставьте новый."),
        "a payment to this contact still waits for its reply" => tr("A payment to this contact still waits for the reply. Wait for it or cancel the payment first.", "Платёж этому контакту ещё ждёт ответа. Дождитесь его или сначала отмените платёж."),
        "contact is not usable" => tr("This contact cannot be saved: the name is too long or the key is damaged. Shorten the name and check the key.", "Контакт не сохранить: имя слишком длинное или ключ повреждён. Сократите имя и проверьте ключ."),
        "that is this wallet's own key" => tr("This is the key of this wallet, not of a contact.", "Это ключ этого кошелька, а не контакта."),
        "too many contacts" => tr("The contact list is full. Delete a contact you no longer need.", "Список контактов заполнен. Удалите ненужный контакт."),
        "the mark belongs to the signed card" => tr("This mark comes from the signed card. Take it off in “Saved cards”: compare the words there and answer that they differ.", "Эта отметка — от подписанной визитки. Снимите её в «Визитках»: сверьте там слова и ответьте, что они не совпали."),
        _ => tr("The wallet will not do this now: for example, the chain is not verified yet or the payment is closed", "Кошелёк сейчас этого не делает: например, цепь ещё не проверена или платёж уже закрыт"),
    }
}

/// [`say`] for a payment to an address through Tor, where a refusal has a
/// reason worth telling.
pub(super) fn say_tor(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, message, .. } if name == "refused" => {
            if message.contains("Tor is not ready yet") {
                tr("Tor is still connecting. Try again in a minute or pass the text by hand", "Tor ещё подключается. Попробуйте через минуту или передайте текст вручную").into()
            } else if message.contains("the sender no longer waits") {
                tr("The sender's wallet no longer waits for the answer. No payment was made; ask them to send again", "Кошелёк отправителя уже не ждёт ответа. Платёж не состоялся; попросите отправить ещё раз").into()
            } else if message.contains("has left this address") {
                tr("This person moved to another identity and left this address. Pay the new contact, or put the new address into this one.", "Этот человек переехал и оставил этот адрес. Платите новому контакту или впишите новый адрес в этот.").into()
            } else if message.contains("names no address") {
                tr("This payment names no address: it goes by hand", "В этом платеже нет адреса: он передаётся вручную").into()
            } else if message.contains("a reply is already here") {
                tr("The reply is already here — confirm the payment under “Waiting for you”", "Ответ уже пришёл — подтвердите платёж в «Ждут вас»").into()
            } else {
                say(err)
            }
        }
        CallError::Rpc { name, .. } if name == "no_onion" => tr("Tor for payments to an address is not set up — pass the text by hand", "Tor для платежей на адрес не настроен — передайте текст вручную").into(),
        _ => say(err),
    }
}

/// [`say`] for an invoice, where the same names mean something narrower.
pub(super) fn say_invoice(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, message, .. } if name == "refused" && matches!(message.as_str(),
            "signing session ended; start a new exchange" | "the invoice needs too many small outputs" | "invoice was abandoned" | "too many open drafts") => say(err),
        CallError::Rpc { name, .. } => match name.as_str() {
            "bad_slate" => tr("The invoice failed the check: it is damaged, of a kind this wallet does not pay, or its time has run out", "Счёт не прошёл проверку: он повреждён, такие счета кошелёк не оплачивает или его срок истёк").into(),
            "conflict" => tr("This wallet already prepared a reply to a different invoice with this number", "Кошелёк уже подготовил ответ на другой счёт с тем же номером").into(),
            "refused" => tr("The wallet will not pay now: the chain is not verified yet, a payment is contested, or the fee has changed. Read the invoice again", "Кошелёк сейчас не платит: цепь ещё не проверена, есть спорный платёж или изменилась комиссия. Прочитайте счёт ещё раз").into(),
            "unknown_outcome" => tr("Check the operation before paying again. The payment may already have gone out.", "Требуется проверка операции. Платёж мог уйти. Проверьте его, прежде чем платить снова.").into(),
            _ => say(err),
        },
        _ => say(err),
    }
}

pub(super) fn amount_error(err: AmountError) -> &'static str {
    match err {
        AmountError::Empty => tr("Type an amount", "Впишите сумму"),
        AmountError::Characters => tr("Only digits and one point or comma in an amount", "В сумме только цифры и одна точка или запятая"),
        AmountError::TooPrecise => tr("No more than nine digits after the point", "Не больше девяти знаков после точки"),
        AmountError::TooLarge => tr("Too large an amount", "Слишком большая сумма"),
        AmountError::Zero => tr("The amount must be more than zero", "Сумма должна быть больше нуля"),
    }
}

// ----- what the main screen shows
