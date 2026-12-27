//! The line of plain commands on the main screen. The
//! words are read here; what they ask for opens the window that checks it.
//! Nothing is sent from the line itself.

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    /// Send: to one of the contacts (its place in the list) or to nobody yet.
    Pay { to: Option<usize>, amount: Option<String> },
    /// Ask for a sum: an invoice, from a contact if one is named.
    Invoice { from: Option<usize>, amount: Option<String> },
    Receive,
    FindCoins,
    Board,
    Exchange,
    Settings,
}

const PAY: &[&str] = &["заплатить", "заплати", "оплатить", "оплати", "отправить", "отправь", "перевести", "переведи", "pay", "send"];
const INVOICE: &[&str] = &["счёт", "счет", "выставить", "запросить", "запроси", "invoice", "request", "bill"];
const RECEIVE: &[&str] = &["получить", "получи", "принять", "receive", "address", "адрес"];

fn words(text: &str) -> Vec<String> {
    fly_paycore_board_pipe::lower(text)
        .replace('ё', "е")
        .split(|c: char| c.is_whitespace() || c == '«' || c == '»' || c == '"' || c == '→')
        .filter(|w| !w.is_empty())
        .map(|w| w.trim_matches(|c: char| c == ',' || c == '!' || c == '?').to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

/// A sum as the wallet writes it: digits with at most one point (a comma is
/// taken for one) and at most nine places after it.
fn amount(word: &str) -> Option<String> {
    let word = word.trim_end_matches("grin").trim_end_matches('ツ').replace(',', ".");
    if word.is_empty() || word.starts_with('.') || word.ends_with('.') {
        return None;
    }
    let mut parts = word.splitn(2, '.');
    let whole = parts.next()?;
    let part = parts.next().unwrap_or("");
    if !whole.chars().all(|c| c.is_ascii_digit()) || !part.chars().all(|c| c.is_ascii_digit()) || part.len() > 9 {
        return None;
    }
    let value = if part.is_empty() { whole.to_string() } else { format!("{whole}.{part}") };
    (!value.trim_start_matches('0').trim_start_matches('.').trim_matches('0').is_empty()).then_some(value)
}

fn plain(name: &str) -> String {
    fly_paycore_board_pipe::lower(name).replace('ё', "е").chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The contacts whose name a word may be with another ending ("Ане" for "Аня").
fn stems(word: &str, names: &[String]) -> Vec<usize> {
    names.iter().enumerate().filter(|(_, n)| {
        let name = plain(n);
        let length = name.chars().count();
        if length < 3 || word.chars().count() < 3 { return false; }
        let stem: String = name.chars().take(length.saturating_sub(1)).collect();
        // a name may change its ending, not become a whole other name ("Annika" is not "Anna")
        let same = word.chars().zip(name.chars()).take_while(|(a, b)| a == b).count();
        word.starts_with(&stem) && word.chars().count().saturating_sub(same) <= 2 || name.starts_with(word)
    }).map(|(i, _)| i).collect()
}

/// The contact of a whole line and the words that name it. A full name is
/// looked for first, the longest one ("Anna Smith" before "Anna"); then the
/// stems of the words that mean nothing else here. Words that fit two
/// contacts choose nobody: the owner picks in the window.
fn contact_in(all: &[String], names: &[String]) -> Option<(usize, std::ops::Range<usize>)> {
    // The first command word says what to do; a later one may be a name ("pay Bill 5").
    let verb = (all.len() > 1).then(|| all.iter().position(|w| !STOP.contains(&w.as_str()) && is_command(w))).flatten();
    // Word by word: "Contact 1" and the sum 5 are not "Contact 15".
    let split: Vec<Vec<String>> = names.iter().map(|n| words(n).iter().map(|w| plain(w)).filter(|w| !w.is_empty()).collect()).collect();
    for length in (1..=all.len()).rev() {
        let mut found: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
        for (at, run) in all.windows(length).enumerate() {
            // a sum alone is no name, and neither is the word of the command
            if length == 1 && (verb == Some(at) || run.iter().any(|w| amount(w).is_some() || STOP.contains(&w.as_str()))) { continue; }
            found.extend(split.iter().enumerate()
                .filter(|(_, name)| name.len() == length && name.iter().zip(run).all(|(part, word)| *part == plain(word)))
                .map(|(i, _)| (i, at..at.saturating_add(length))));
        }
        match found.len() {
            0 => {}
            1 => return found.pop(),
            _ => return None,
        }
    }
    let mut found: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
    for (at, word) in all.iter().enumerate() {
        if amount(word).is_some() || is_command(word) { continue; }
        for i in stems(&plain(word), names) {
            if !found.iter().any(|(known, _)| *known == i) { found.push((i, at..at.saturating_add(1))); }
        }
    }
    (found.len() == 1).then(|| found.pop()).flatten()
}

fn is_command(word: &str) -> bool {
    [PAY, INVOICE, RECEIVE, STOP, &["grin"]].iter().any(|list| list.contains(&word))
}

/// The one sum of the words. Thousands may be set apart by spaces
/// ("1 500.5"); two numbers that are not one sum leave the field empty.
fn sum_in(all: &[String], name: Option<&std::ops::Range<usize>>) -> Option<String> {
    let numbers: Vec<(usize, &str)> = all.iter().enumerate()
        .filter(|(at, w)| name.is_none_or(|name| !name.contains(at)) && w.starts_with(|c: char| c.is_ascii_digit()))
        .map(|(at, w)| (at, w.as_str())).collect();
    let (first, rest) = numbers.split_first()?;
    if rest.is_empty() { return amount(first.1); }
    let digits = |w: &str, among: std::ops::RangeInclusive<usize>| among.contains(&w.len()) && w.bytes().all(|b| b.is_ascii_digit());
    let (last, middle) = rest.split_last()?;
    let end = last.1.trim_end_matches("grin");
    let grouped = digits(first.1, 1..=3) && middle.iter().all(|(_, w)| digits(w, 3..=3))
        && end.split(['.', ',']).next().is_some_and(|whole| digits(whole, 3..=3))
        && numbers.iter().zip(numbers.iter().skip(1)).all(|(a, b)| a.0.checked_add(1) == Some(b.0));
    grouped.then(|| amount(&numbers.iter().map(|(_, w)| *w).collect::<String>())).flatten()
}

pub(crate) fn parse(text: &str, names: &[String]) -> Option<Command> {
    let all = words(text);
    let line = all.join(" ");
    if all.is_empty() {
        return None;
    }
    let found = contact_in(&all, names);
    let sum = sum_in(&all, found.as_ref().map(|(_, at)| at));
    // "Anna Jones" is not the Anna of the list: a word beside the name that
    // means nothing here belongs to it, and the owner picks in the window.
    let named = found.filter(|(_, run)| {
        let other = |at: Option<usize>| at.and_then(|at| all.get(at))
            .is_some_and(|w| !is_command(w) && !w.starts_with(|c: char| c.is_ascii_digit()) && !plain(w).is_empty());
        !other(run.start.checked_sub(1)) && !other(Some(run.end))
    }).map(|(i, _)| i);
    let has = |list: &[&str]| all.iter().any(|w| list.contains(&w.as_str()));
    if has(PAY) {
        return Some(Command::Pay { to: named, amount: sum });
    }
    if has(INVOICE) {
        return Some(Command::Invoice { from: named, amount: sum });
    }
    if line.contains("монет") || line.contains("coins") || line.contains("outputs") {
        return Some(Command::FindCoins);
    }
    if line.contains("доск") || line.contains("объявлен") || line.contains("board") {
        return Some(Command::Board);
    }
    if line.contains("бирж") || line.contains("exchange") || line.contains("orkoswap") {
        return Some(Command::Exchange);
    }
    if line.contains("настройк") || line.contains("settings") {
        return Some(Command::Settings);
    }
    if has(RECEIVE) {
        return Some(if sum.is_some() { Command::Invoice { from: named, amount: sum } } else { Command::Receive });
    }
    None
}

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

use crate::tr;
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

/// Little words that point to nothing on their own.
const STOP: &[&str] = &["на", "в", "во", "и", "к", "по", "с", "со", "за", "для", "мой", "мои", "моя", "мне", "я", "где", "как",
    "открыть", "открой", "показать", "покажи", "to", "for", "the", "a", "an", "my", "me", "of", "open", "show", "where", "how"];

fn fits(word: &str, keys: &[&str]) -> bool {
    keys.iter().any(|key| key.starts_with(word) || (key.chars().count() >= 3 && word.starts_with(key)))
}

/// The places a few words point to, the best first; a sum or a lone
/// letter points to nothing.
pub(crate) fn places(text: &str) -> Vec<Place> {
    let all = words(text);
    let asked: Vec<&str> = all.iter().map(String::as_str)
        .filter(|w| w.chars().count() >= 2 && amount(w).is_none() && !STOP.contains(w)).collect();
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

/// The contact the words name, when one of them names exactly one.
pub(crate) fn named(text: &str, names: &[String]) -> Option<usize> {
    contact_in(&words(text), names).map(|(i, _)| i)
}

/// The place a command read from the line stands for: the line shows it once.
pub(crate) fn place_of(command: &Command) -> &'static str {
    match command {
        Command::Pay { .. } => "send",
        Command::Invoice { .. } => "invoice",
        Command::Receive => "receive",
        Command::FindCoins => "find-coins",
        Command::Board => "board",
        Command::Exchange => "exchange",
        Command::Settings => "settings",
    }
}

/// A key that types a letter, a digit or a sign, not a key of its own
/// (arrows, F-keys and the like come as private characters): the line
/// takes it when nothing else is being written.
pub(crate) fn printable(text: &str) -> bool {
    let mut chars = text.chars();
    matches!((chars.next(), chars.next()), (Some(c), None)
        if !c.is_control() && !c.is_whitespace() && !('\u{E000}'..='\u{F8FF}').contains(&c))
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

    #[test]
    fn only_a_typed_sign_goes_to_the_line() {
        assert!(printable("a") && printable("л") && printable("7") && printable("?"));
        assert!(!printable("") && !printable(" ") && !printable("\u{1b}") && !printable("\t") && !printable("\u{f700}") && !printable("ab"));
    }

    fn names() -> Vec<String> {
        ["Аня", "Павел", "Борис", "«Кофейня»"].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_payment_names_the_contact_and_the_sum_in_any_order() {
        assert_eq!(parse("заплатить Ане 1.5", &names()), Some(Command::Pay { to: Some(0), amount: Some("1.5".into()) }));
        assert_eq!(parse("send 2,25 to Павел", &names()), Some(Command::Pay { to: Some(1), amount: Some("2.25".into()) }));
        assert_eq!(parse("отправить 3 кофейне", &names()), Some(Command::Pay { to: Some(3), amount: Some("3".into()) }));
        assert_eq!(parse("отправить 1.5", &names()), Some(Command::Pay { to: None, amount: Some("1.5".into()) }));
    }

    #[test]
    fn a_word_of_the_command_never_names_a_contact() {
        let list = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let pay = |text: &str, names: &[&str]| match parse(text, &list(names)) {
            Some(Command::Pay { to, amount }) => (to, amount),
            other => panic!("{other:?}"),
        };
        let five = || Some("5".to_string());
        assert_eq!(pay("send 5 to Anna", &["Tom", "Anna"]), (Some(1), five()));
        assert_eq!(pay("pay Anna 5", &["Payton", "Anna"]), (Some(1), five()));
        assert_eq!(pay("pay Anna Smith 5", &["Anna", "Anna Smith"]), (Some(1), five()));
        assert_eq!(pay("pay Anna 5", &["Anna", "Anna Smith"]), (Some(0), five()));
        assert_eq!(pay("send 5 to Tomas", &["Tom", "Tomas"]), (Some(1), five()));
        assert_eq!(pay("send 5 to Bob", &["Tom", "Anna"]), (None, five()));
        assert_eq!(pay("pay Contact 1 5", &["Contact 1", "Contact 15"]), (Some(0), five()));
        assert_eq!(pay("pay Contact 15 5", &["Contact 1", "Contact 15"]), (Some(1), five()));
        assert_eq!(pay("pay Bill 5", &["Bill", "Anna"]), (Some(0), five()));
        assert_eq!(named("Bill", &list(&["Bill"])), Some(0));
        // both fit: nobody is chosen for the owner
        assert_eq!(pay("pay Ann 5", &["Anna", "Anneke"]), (None, five()));
        assert_eq!(pay("pay Anna Jones 5", &["Anna Smith"]), (None, five()));
        assert_eq!(pay("pay Anna Smith 5", &["Anna"]), (None, five()));
        assert_eq!(pay("pay Annika 5", &["Anna"]), (None, five()));
        assert_eq!(pay("pay Anna 5 for coffee", &["Anna"]), (Some(0), five()));
        assert_eq!(pay("заплати 5 Иваном", &["Иван"]), (Some(0), five()));
        assert_eq!(pay("pay Anna and Pavel 5", &["Anna", "Pavel"]), (None, five()));
    }

    #[test]
    fn a_sum_is_never_cut_to_its_first_digits() {
        let names = vec!["Anna".to_string(), "Contact 3".to_string()];
        let sum = |text: &str| match parse(text, &names) {
            Some(Command::Pay { to, amount }) => (to, amount),
            other => panic!("{other:?}"),
        };
        for (text, to, want) in [("pay Anna 1 000", 0, Some("1000")), ("pay Anna 1 500.5", 0, Some("1500.5")), ("pay Anna 12 345 678 GRIN", 0, Some("12345678")),
            ("pay Contact 3 1.5", 1, Some("1.5")), ("pay Anna 1 50", 0, None), ("pay Anna 1000 200", 0, None), ("pay Anna 1.2.3", 0, None)] {
            assert_eq!(sum(text), (Some(to), want.map(str::to_owned)), "{text}");
        }
    }

    #[test]
    fn an_invoice_a_place_or_nothing() {
        assert_eq!(parse("счёт на 2 GRIN", &names()), Some(Command::Invoice { from: None, amount: Some("2".into()) }));
        assert_eq!(parse("найти монеты", &names()), Some(Command::FindCoins));
        assert_eq!(parse("биржа", &names()), Some(Command::Exchange));
        assert_eq!(parse("привет", &names()), None);
        assert_eq!(parse("", &names()), None);
    }

    #[test]
    fn a_sum_is_digits_with_one_point() {
        assert_eq!(amount("0.000000001").as_deref(), Some("0.000000001"));
        assert_eq!(amount("0.0000000001"), None);
        assert_eq!(amount("1.2.3"), None);
        assert_eq!(amount("0"), None);
        assert_eq!(amount("12grin").as_deref(), Some("12"));
    }
}
