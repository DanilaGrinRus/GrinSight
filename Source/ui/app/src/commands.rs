//! The line of plain commands on the main screen: the places a word opens
//! and what the line says it understood. The reading itself is shared with the
//! SwiftUI window (`ui/rules`).

use crate::tr;
pub(crate) use fly_ui_rules::commands::{named, parse, place_of, printable, Command};

/// What the line says it understood, in the owner's language.
pub(crate) fn describe(command: &Command, names: &[String], tr: impl Fn(&'static str, &'static str) -> String) -> String {
    let name = |i: &Option<usize>| i.and_then(|i| names.get(i).cloned());
    match command {
        Command::Pay { to, amount } => {
            let sum = amount.as_ref().map_or_else(|| tr("GRIN", "GRIN"), |a| format!("{a} GRIN"));
            match name(to) {
                Some(n) => format!("{} {sum} → {n}", tr("send", "отправить")),
                None => format!("{} {sum}", tr("send", "отправить")),
            }
        }
        Command::Invoice { from, amount } => {
            let sum = amount.as_ref().map_or_else(String::new, |a| format!(" {a} GRIN"));
            let to = name(from).map_or_else(String::new, |n| format!(" → {n}"));
            format!("{}{sum}{to}", tr("invoice for", "счёт на"))
        }
        Command::Receive => tr("show my address", "показать мой адрес"),
        Command::FindCoins => tr("find coins", "найти монеты"),
        Command::Board => tr("open the board", "открыть доску"),
        Command::Exchange => tr("open the exchange", "открыть биржу"),
        Command::Settings => tr("open settings", "открыть настройки"),
    }
}

/// A place of the wallet the line opens by a word: a window or a
/// part of the settings. `id` is what the line runs when it is picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) id: &'static str,
    pub(crate) title: &'static str,
    pub(crate) note: &'static str,
    words: &'static [&'static str],
}

fn place(id: &'static str, title: &'static str, note: &'static str, words: &'static [&'static str]) -> Place {
    Place { id, title, note, words }
}

/// Every place, in the order the line shows them when they fit alike. The
/// words are beginnings, in Russian and English; the titles count too.
fn every_place() -> Vec<Place> {
    vec![
        place("send", tr("Send", "Отправить"), tr("a payment to a contact or by Slatepack", "платёж контакту или через Slatepack"),
            &["отправ", "заплат", "оплат", "перевед", "перевод", "платеж", "send", "pay", "transfer"]),
        place("receive", tr("Receive", "Получить"), tr("your address and an invoice", "ваш адрес и счёт"),
            &["получ", "принят", "адрес", "receive", "address", "qr"]),
        place("invoice", tr("Invoice", "Выставить счёт"), tr("ask for a sum", "попросить сумму"),
            &["счет", "выстав", "запрос", "invoice", "request", "bill"]),
        place("contacts", tr("Contacts", "Контакты"), tr("the people you pay and write to", "кому вы платите и пишете"),
            &["контакт", "люди", "друз", "contact", "people", "friend"]),
        place("my-contact", tr("My contact card", "Моя визитка"), tr("what you give to others", "что вы даёте другим"),
            &["визит", "карточ", "реквизит", "card", "details"]),
        place("message-key", tr("Message key", "Ключ сообщений"), tr("the key of your conversations", "ключ вашей переписки"),
            &["ключ", "key", "шифр", "encrypt"]),
        place("till", tr("Point of sale", "Касса"), tr("take payments for orders", "принимать оплату заказов"),
            &["касс", "till", "point of sale", "pos", "checkout", "cashier", "продаж", "sale", "заказ", "order", "магазин", "shop"]),
        place("miner", tr("Miner payouts", "Выплаты майнера"), tr("receive payouts from a mining pool", "принимать выплаты от пула"),
            &["майн", "выплат", "пул", "miner", "mining", "payout", "pool", "asic"]),
        place("glaux", tr("GlauxMail", "GlauxMail"), tr("how messages are delivered", "как доставляются сообщения"),
            &["glaux", "глаукс", "почт", "mail", "достав", "deliver"]),
        place("relays", tr("Relays", "Релеи"), tr("servers for messages and the board", "серверы для сообщений и доски"),
            &["реле", "релей", "relay", "nostr", "ностр", "сервер", "server"]),
        place("tor", tr("Tor and bridges", "Tor и мосты"), tr("obfs4, snowflake, your own Tor", "obfs4, snowflake, свой Tor"),
            &["tor", "тор", "мост", "bridge", "obfs", "snowflake", "webtunnel", "meek", "onion", "онион", "аноним", "anonym"]),
        place("connection", tr("Connection", "Подключение"), tr("Tor or direct, blocked networks", "Tor или напрямую, блокировки"),
            &["подключ", "соедин", "связь", "connect", "сеть", "network", "напрям", "direct", "прокси", "proxy", "интернет", "internet", "блокиров"]),
        place("sync", tr("Sync and checks", "Синхронизация и проверка"), tr("headers, the ZeroRisk receipt, nodes", "заголовки, квитанция ZeroRisk, узлы"),
            &["синхр", "sync", "провер", "check", "verif", "цепоч", "chain", "узел", "узлы", "node", "заголов", "header", "блок", "block", "zerorisk", "квитанц", "receipt", "статус", "status", "догоня"]),
        place("view", tr("Wallet view", "Вид кошелька"), tr("simple or detailed", "простой или подробный"),
            &["прост", "simple", "подробн", "detail", "вид кош", "wallet view"]),
        place("appearance", tr("Appearance", "Внешний вид"), tr("theme, colour, language, font", "тема, цвет, язык, шрифт"),
            &["тема", "темн", "theme", "цвет", "color", "colour", "язык", "language", "шрифт", "font", "вид", "appear", "оформ", "dark", "светл", "light"]),
        place("security", tr("Security", "Безопасность"), tr("screenshots and protection", "скриншоты и защита"),
            &["безопас", "security", "скрин", "screenshot", "защит", "protect"]),
        place("password", tr("Password and words", "Пароль и слова"), tr("change the password, show the words", "сменить пароль, показать слова"),
            &["парол", "password", "слова", "words", "seed", "сид", "фраз", "phrase", "мнемон", "mnemonic", "backup", "бэкап", "резерв"]),
        place("payments", tr("Payments", "Платежи"), tr("by hand, confirming replies by itself", "вручную, автоподтверждение ответов"),
            &["платеж", "payment", "вручн", "hand", "slatepack", "слейтпак", "автопод", "auto", "подпис", "sign"]),
        place("recovery", tr("Recovery", "Восстановление"), tr("the message key and the contact book", "ключ сообщений и книга контактов"),
            &["восстанов", "recover", "restore", "книг", "book", "экспорт", "export", "импорт", "import"]),
        place("updates", tr("Updates", "Обновления"), tr("the version and new releases", "версия и новые выпуски"),
            &["обнов", "update", "верси", "version", "выпуск", "release"]),
        place("coins", tr("My coins", "Мои монеты"), tr("the outputs of the wallet", "выходы кошелька"),
            &["монет", "coin", "output", "выход", "utxo"]),
        place("find-coins", tr("Find coins", "Найти монеты"), tr("look through the chain for lost coins", "поиск потерянных монет в цепочке"),
            &["найти", "найди", "монет", "поиск", "искать", "scan", "скан", "find", "потер", "lost"]),
        place("board", tr("Board", "Доска объявлений"), tr("listings and the address book", "объявления и адресная книга"),
            &["доск", "объявл", "board", "listing", "classified", "продат", "купит", "sell", "buy"]),
        place("exchange", tr("Exchange", "Биржа"), tr("GRIN for BTC and USDT", "GRIN за BTC и USDT"),
            &["бирж", "exchange", "orko", "орко", "обмен", "swap", "своп", "btc", "usdt", "биткоин", "bitcoin"]),
        place("problems", tr("Problems", "Проблемы"), tr("what went wrong and how to fix it", "что не так и как исправить"),
            &["проблем", "problem", "ошибк", "error", "issue", "сбой", "неполад"]),
        place("settings", tr("All settings", "Все настройки"), tr("every setting in one window", "все настройки в одном окне"),
            &["настро", "settings", "параметр", "option", "prefer"]),
        place("lock", tr("Lock the wallet", "Заблокировать кошелёк"), tr("or switch to another one", "или перейти на другой"),
            &["заблок", "lock", "выйти", "logout", "закры", "кошел", "wallet"]),
    ]
}

fn fits(word: &str, keys: &[&str]) -> bool {
    keys.iter().any(|key| key.starts_with(word) || (key.chars().count() >= 3 && word.starts_with(key)))
}

/// The places a few words point to, the best first; a sum or a lone
/// letter points to nothing.
pub(crate) fn places(text: &str) -> Vec<Place> {
    let asked = fly_ui_rules::commands::search_words(text);
    if asked.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(usize, usize, Place)> = every_place().into_iter().enumerate().filter_map(|(i, p)| {
        let title = fly_paycore_board_pipe::lower(p.title).replace('ё', "е");
        let score = asked.iter().filter(|w| fits(w, p.words) || (w.chars().count() >= 3 && title.contains(*w))).count();
        (score > 0).then_some((score, i, p))
    }).collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    found.into_iter().map(|(_, _, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(text: &str) -> Vec<&'static str> {
        places(text).into_iter().map(|p| p.id).collect()
    }

    #[test]
    fn the_line_finds_the_places_of_the_wallet_by_a_word() {
        assert_eq!(ids("tor").first(), Some(&"tor"));
        assert_eq!(ids("мосты").first(), Some(&"tor"));
        assert_eq!(ids("релеи").first(), Some(&"relays"));
        assert_eq!(ids("relays").first(), Some(&"relays"));
        assert_eq!(ids("тема").first(), Some(&"appearance"));
        assert_eq!(ids("подробный").first(), Some(&"view"));
        assert_eq!(ids("simple").first(), Some(&"view"));
        assert_eq!(ids("сменить пароль").first(), Some(&"password"));
        assert_eq!(ids("слова").first(), Some(&"password"));
        assert_eq!(ids("синхронизация").first(), Some(&"sync"));
        assert_eq!(ids("найти монеты").first(), Some(&"find-coins"));
        assert!(ids("найти монеты").contains(&"coins"));
        assert_eq!(ids("открыть настройки").first(), Some(&"settings"));
    }

    #[test]
    fn a_sum_or_a_little_word_finds_nothing() {
        assert!(ids("1.5").is_empty());
        assert!(ids("на").is_empty());
        assert!(ids("").is_empty());
        assert!(ids("ж").is_empty());
    }

    #[test]
    fn every_place_has_its_own_id() {
        let all = every_place();
        let mut seen: Vec<&str> = all.iter().map(|p| p.id).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), all.len());
        assert_eq!(named("Ане", &names()), Some(0));
        assert_eq!(place_of(&Command::Board), "board");
    }

    fn names() -> Vec<String> {
        ["Аня", "Павел", "Борис", "«Кофейня»"].iter().map(|s| s.to_string()).collect()
    }
}
