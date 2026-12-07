//! 0.5.2A «Лента»: the line of plain commands on the main screen. The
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
    text.to_lowercase()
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
    name.to_lowercase().replace('ё', "е").chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The contact a word names: the whole name, or its stem when a Russian
/// ending changed it ("Ане" for "Аня"). Two that fit name nobody.
fn contact(word: &str, names: &[String]) -> Option<usize> {
    let word = plain(word);
    if word.chars().count() < 2 {
        return None;
    }
    let exact: Vec<usize> = names.iter().enumerate().filter(|(_, n)| plain(n) == word).map(|(i, _)| i).collect();
    if exact.len() == 1 {
        return exact.first().copied();
    }
    let fits: Vec<usize> = names.iter().enumerate().filter(|(_, n)| {
        let name = plain(n);
        let length = name.chars().count();
        if length < 3 { return false; }
        let stem: String = name.chars().take(length.saturating_sub(1)).collect();
        word.starts_with(&stem) || name.starts_with(&word) && word.chars().count() >= 3
    }).map(|(i, _)| i).collect();
    (fits.len() == 1).then(|| fits.first().copied()).flatten()
}

pub(crate) fn parse(text: &str, names: &[String]) -> Option<Command> {
    let all = words(text);
    let line = all.join(" ");
    if all.is_empty() {
        return None;
    }
    let sum = all.iter().find_map(|w| amount(w));
    let named = all.iter().find_map(|w| contact(w, names));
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
        Command::Invoice { amount, .. } => {
            let sum = amount.as_ref().map_or_else(String::new, |a| format!(" {a} GRIN"));
            format!("{}{sum}", tr("invoice for", "счёт на"))
        }
        Command::Receive => tr("show my address", "показать мой адрес"),
        Command::FindCoins => tr("find coins", "найти монеты"),
        Command::Board => tr("open the board", "открыть доску"),
        Command::Exchange => tr("open the exchange", "открыть биржу"),
        Command::Settings => tr("open settings", "открыть настройки"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
