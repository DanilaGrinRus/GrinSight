//! The calls by name. An answer is `{"ok": …}` or `{"error": "<code>"}`; the
//! words are the window's.

use fly_safe_display::{address, address_of_key, amount, foreign_line, foreign_text, key_of_address, parse_amount, AddressError, AmountError, Shown, MESSAGE_CHARS, NAME_CHARS};
use fly_ui_rules::{commands, recognise, send};
use serde_json::{json, Value};

/// Why a call has no result: a fixed code.
pub(crate) type Answer = Result<Value, &'static str>;

pub(crate) fn answer(request: &[u8]) -> Vec<u8> {
    let out = match serde_json::from_slice::<Value>(request) {
        Ok(request) => {
            let args = request.get("args").cloned().unwrap_or(Value::Null);
            match request.get("call").and_then(Value::as_str) {
                Some(name) => dispatch(name, &args),
                None => Err("bad_call"),
            }
        }
        Err(_) => Err("bad_call"),
    };
    match out {
        Ok(value) => json!({ "ok": value }),
        Err(code) => json!({ "error": code }),
    }.to_string().into_bytes()
}

pub(crate) fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str, &'static str> {
    args.get(key).and_then(Value::as_str).ok_or("bad_call")
}

/// Nanogrin: a text of digits, never a number of JSON.
pub(crate) fn nano(args: &Value, key: &str) -> Result<u64, &'static str> {
    text(args, key)?.parse().map_err(|_| "bad_call")
}

pub(crate) fn flag(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool) == Some(true)
}

pub(crate) fn list<'a>(args: &'a Value, key: &str) -> &'a [Value] {
    args.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn testnet(args: &Value) -> Result<bool, &'static str> {
    match args.get("network").and_then(Value::as_str) {
        Some("main") => Ok(false),
        Some("test") => Ok(true),
        _ => Err("network_unknown"),
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn hex32(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 { return None; }
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(bytes.chunks(2)) {
        *slot = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

pub(crate) fn shown(said: Shown) -> Value {
    json!({ "text": said.text, "changed": said.changed, "mixed": said.mixed_scripts, "cut": said.cut })
}

fn amount_error(why: AmountError) -> &'static str {
    match why {
        AmountError::Empty => "empty",
        AmountError::Characters => "characters",
        AmountError::TooPrecise => "too_precise",
        AmountError::TooLarge => "too_large",
        AmountError::Zero => "zero",
    }
}

/// A checked address as the window shows it and as the wallet is told it.
pub(crate) fn address_view(full: &str) -> Value {
    match address(full) {
        Ok(a) => {
            // ASCII after the check: the ends are whole characters
            let (head, tail) = (a.full.get(..9).unwrap_or(&a.full), a.full.get(a.full.len().saturating_sub(6)..).unwrap_or(""));
            json!({ "full": a.full, "testnet": a.testnet, "groups": a.groups, "short": format!("{head}…{tail}") })
        }
        Err(_) => Value::Null,
    }
}

fn check_address(args: &Value) -> Answer {
    let testnet = testnet(args)?;
    let checked = address(text(args, "text")?.trim()).map_err(|why| match why {
        AddressError::Prefix => "prefix",
        AddressError::Length => "length",
        AddressError::Characters => "characters",
        AddressError::Checksum => "checksum",
    })?;
    if checked.testnet != testnet { return Err("other_network"); }
    let key = key_of_address(&checked).ok_or("not_a_wallet")?;
    let mut view = address_view(&checked.full);
    if let Some(fields) = view.as_object_mut() { fields.insert("key".into(), json!(hex(&key))); }
    Ok(view)
}

fn what(kind: recognise::What) -> &'static str {
    use recognise::What;
    match kind {
        What::Address => "address",
        What::Card => "card",
        What::PaymentText => "payment",
        What::RequestReply => "request_reply",
        What::MailInvite => "mail_invite",
        What::Ask => "ask",
        What::AskAnswer => "ask_answer",
        What::GroupMessage => "group",
        What::Nothing => "nothing",
    }
}

fn command(args: &Value) -> Answer {
    use commands::Command;
    let names: Vec<String> = list(args, "names").iter().filter_map(Value::as_str).map(str::to_owned).collect();
    let Some(read) = commands::parse(text(args, "text")?, &names) else { return Ok(Value::Null) };
    let (contact, sum) = match &read {
        Command::Pay { to, amount } => (*to, amount.clone()),
        Command::Invoice { from, amount } => (*from, amount.clone()),
        _ => (None, None),
    };
    Ok(json!({ "place": commands::place_of(&read), "contact": contact, "amount": sum }))
}

fn quote(args: &Value) -> Answer {
    let typed = nano(args, "typed")?;
    let read = args.get("quote").and_then(|quote| send::Quote::read(quote, typed, flag(args, "includes_fee"), flag(args, "auto_fee")))
        .ok_or("quote_mismatch")?;
    Ok(json!({
        "amount": read.amount.to_string(), "fee": read.fee.to_string(), "entered": read.entered.to_string(),
        "lowered": read.entered < typed,
        "entered_text": amount(read.entered), "amount_text": amount(read.amount), "fee_text": amount(read.fee), "debit_text": amount(read.debit),
    }))
}

fn dispatch(name: &str, args: &Value) -> Answer {
    match name {
        "amount.parse" => parse_amount(text(args, "text")?).map(|n| json!({ "nano": n.to_string(), "text": amount(n) })).map_err(amount_error),
        "amount.format" => Ok(json!(amount(nano(args, "nano")?))),
        "amount.limit" => Ok(json!(send::limit_precision(text(args, "text")?))),
        "amount.memo_matches" => Ok(json!(send::memo_matches(text(args, "text")?, text(args, "memo")?))),
        // the coins the owner ticked, together
        "amount.sum" => {
            let mut sum = 0_u64;
            for nano in list(args, "nano") { sum = nano.as_str().and_then(|n| n.parse::<u64>().ok()).and_then(|n| sum.checked_add(n)).ok_or("bad_call")?; }
            Ok(json!(amount(sum)))
        }
        "table.csv" => {
            let plain: Vec<usize> = list(args, "sums").iter().filter_map(Value::as_u64).filter_map(|n| usize::try_from(n).ok()).collect();
            Ok(json!(fly_ui_rules::table::csv(list(args, "rows").iter().map(|row| {
                row.as_array().into_iter().flatten().enumerate().map(|(at, cell)| {
                    let said = cell.as_str().unwrap_or_default();
                    if plain.contains(&at) { fly_ui_rules::table::plain(said) } else { said.to_owned() }
                }).collect::<Vec<_>>()
            }))))
        }
        "amount.memo" => Ok(json!(send::memo_amount(text(args, "text")?, text(args, "memo")?))),
        // the month the words were made in, as the owner types it
        "words.made" => {
            use fly_ui_rules::born;
            let now = args.get("now").and_then(Value::as_u64).ok_or("bad_call")?;
            born::month(text(args, "text")?, testnet(args)?, now)
                .map(|month| json!({ "month": month, "shown": month.map(born::shown) }))
                .map_err(|wrong| match wrong { born::Wrong::Unread => "month", born::Wrong::Early => "month_early", born::Wrong::Late => "month_late" })
        }
        // the years to choose from, oldest first
        "words.years" => {
            let now = args.get("now").and_then(Value::as_u64).ok_or("bad_call")?;
            Ok(json!(fly_ui_rules::born::years(testnet(args)?, now).iter().map(ToString::to_string).collect::<Vec<_>>()))
        }
        "amount.share" => {
            let share = parse_amount(text(args, "percent")?).map_err(amount_error)?;
            let part = send::share_amount(nano(args, "available")?, share).filter(|n| *n > 0).ok_or("zero")?;
            Ok(json!({ "nano": part.to_string(), "text": amount(part), "whole": share == send::FULL_SHARE }))
        }
        "address.check" => check_address(args),
        "address.of_key" => {
            let key = hex32(text(args, "key")?).ok_or("bad_call")?;
            Ok(address_view(&address_of_key(&key, testnet(args)?)))
        }
        "text.clean" => Ok(Value::Array(list(args, "texts").iter().map(|said| {
            let said = said.as_str().unwrap_or_default();
            shown(match args.get("kind").and_then(Value::as_str) {
                Some("name") => foreign_line(said, NAME_CHARS),
                Some("message") => foreign_text(said, MESSAGE_CHARS),
                _ => foreign_line(said, 200),
            })
        }).collect())),
        "recognise" => {
            let given = text(args, "text")?;
            Ok(json!({ "kind": what(recognise::what(given)), "text": recognise::pack(given) }))
        }
        "command.read" => command(args),
        // `titles`: the name of each place in the owner's language, by its id
        "command.places" => {
            let titles: Vec<(&str, &str)> = args.get("titles").and_then(Value::as_object).into_iter().flatten()
                .filter_map(|(id, title)| Some((id.as_str(), title.as_str()?))).collect();
            Ok(json!(commands::places(text(args, "text")?, &titles)))
        }
        "command.named" => {
            let names: Vec<String> = list(args, "names").iter().filter_map(Value::as_str).map(str::to_owned).collect();
            Ok(json!(commands::named(text(args, "text")?, &names)))
        }
        // the word this version writes for a saved theme; the present one before the old one
        "tint" => Ok(json!(["tint", "look"].iter().find_map(|key| args.get(*key).and_then(Value::as_str).and_then(fly_ui_rules::launch::tint)).unwrap_or("aurora"))),
        "send.quote" => quote(args),
        "send.failure" => {
            let (name, reason) = (text(args, "name")?, args.get("reason").and_then(Value::as_str).unwrap_or_default());
            Ok(json!({ "nothing_prepared": send::nothing_was_prepared(name), "waits_for_chain": send::waits_for_chain(name, reason) }))
        }
        "review.payment" => crate::view::payment(args, testnet(args)?),
        "review.incoming" => crate::view::incoming(args, testnet(args)?),
        "review.invoice" => crate::view::invoice(args),
        "review.request" => crate::view::request(args, testnet(args)?),
        "view.home" => crate::view::home(args),
        "view.history" => crate::view::history(args),
        "view.contacts" => crate::view::contacts(args, testnet(args)?),
        "view.collect" => crate::view::collect(args),
        "view.outputs" => crate::view::outputs(args),
        "words.list" => Ok(crate::words::list()),
        "approvals.update" => crate::view::approvals(args),
        _ => match name.strip_prefix("place.") {
            Some(place) => crate::place::answer(place, args),
            None => match name.split_once('.') {
                Some(("group", rest)) => crate::group::answer(rest, args),
                Some(("board", rest)) => crate::board::answer(rest, args),
                Some(("book", rest)) => crate::book::answer(rest, args),
                Some(("point", rest)) => crate::point::answer(rest, args),
                Some(("sale", rest)) => crate::sale::answer(rest, args),
                Some(("mail", rest)) => crate::mail::answer(rest, args),
                Some(("peers", rest)) => crate::peers::answer(rest, args),
                Some(("trouble", rest)) => crate::trouble::answer(rest, args),
                Some(("network", rest)) => crate::network::answer(rest, args),
                Some(("exchange", rest)) => crate::exchange::answer(rest, args),
                Some(("card", rest)) => crate::card::answer(rest, args),
                Some(("release", rest)) => crate::release::answer(rest, args),
                Some(("tor", rest)) => crate::tor_check::answer(rest, args),
                _ => Err("unknown_call"),
            },
        },
    }
}

#[cfg(test)]
pub(crate) fn ask(name: &str, args: Value) -> Answer { dispatch(name, &args) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_goes_in_and_out_as_text() {
        assert_eq!(ask("amount.parse", json!({"text":" 12 345,000000001 "})), Ok(json!({"nano":"12345000000001", "text":"12\u{202F}345.000000001"})));
        for (typed, why) in [("", "empty"), ("1e3", "characters"), ("0.0000000001", "too_precise"), ("0", "zero"), ("99999999999", "too_large")] {
            assert_eq!(ask("amount.parse", json!({"text":typed})), Err(why), "{typed}");
        }
        assert_eq!(ask("amount.format", json!({"nano":"1500000000"})), Ok(json!("1.50")));
        assert_eq!(ask("amount.format", json!({"nano":1500000000})), Err("bad_call"), "a JSON number is not money");
        assert_eq!(ask("amount.share", json!({"available":"8312879942", "percent":"25"})), Ok(json!({"nano":"2078219985", "text":"2.078219985", "whole":false})));
        assert_eq!(ask("amount.share", json!({"available":"8312879942", "percent":"100"})).map(|v| v["whole"].clone()), Ok(json!(true)));
        assert_eq!(ask("amount.share", json!({"available":"8312879942", "percent":"101"})), Err("zero"));
    }

    #[test]
    fn the_month_of_the_words_is_read_or_refused_by_a_code() {
        let made = |typed: &str| ask("words.made", json!({"text": typed, "network": "main", "now": 1_798_700_000u64}));
        assert_eq!(made(""), Ok(json!({"month": null, "shown": null})));
        assert_eq!(made("3/2025"), Ok(json!({"month": 202_503, "shown": "03.2025"})));
        let years = ask("words.years", json!({"network": "main", "now": 1_798_700_000u64}));
        assert_eq!(years.map(|all| (all[0].clone(), all[7].clone(), all[8].clone())), Ok((json!("2019"), json!("2026"), json!(null))));
        assert_eq!((made("march"), made("2018"), made("2030")), (Err("month"), Err("month_early"), Err("month_late")));
    }

    #[test]
    fn an_address_is_checked_with_its_network() {
        let own = address_of_key(&[7; 32], true);
        let checked = ask("address.check", json!({"text":format!(" {own}\n"), "network":"test"}));
        assert_eq!(checked.as_ref().map(|v| (v["key"].clone(), v["full"].clone())), Ok((json!("07".repeat(32)), json!(own))));
        assert_eq!(ask("address.check", json!({"text":own, "network":"main"})), Err("other_network"));
        assert_eq!(ask("address.check", json!({"text":own})), Err("network_unknown"));
        assert_eq!(ask("address.check", json!({"text":"grin1short", "network":"main"})), Err("length"));
        assert_eq!(ask("address.of_key", json!({"key":"07".repeat(32), "network":"test"})).map(|v| v["full"].clone()), Ok(json!(own)));
        assert_eq!(ask("address.of_key", json!({"key":"07", "network":"test"})), Err("bad_call"));
    }

    #[test]
    fn a_text_is_told_and_cleaned() {
        let pack = "BEGINSLATEPACK. abc def. ENDSLATEPACK.";
        assert_eq!(ask("recognise", json!({"text":format!("for you: {pack} bye")})), Ok(json!({"kind":"payment", "text":pack})));
        assert_eq!(ask("command.read", json!({"text":"pay Anna 1.5", "names":["Anna"]})), Ok(json!({"place":"send", "contact":0, "amount":"1.5"})));
        assert_eq!(ask("command.read", json!({"text":"hello", "names":[]})), Ok(Value::Null));
        assert_eq!(ask("command.places", json!({"text":"tor bridges", "titles":{}})), Ok(json!(["tor"])));
        assert_eq!(ask("command.places", json!({"text":"Kasse", "titles":{"till":"Kasse"}})), Ok(json!(["till"])));
        assert_eq!(ask("command.named", json!({"text":"Anna", "names":["Bob", "Anna"]})), Ok(json!(1)));
        for (saved, is) in [(json!({"tint":"honey", "look":"ice"}), "honey"), (json!({"look":"ice"}), "forest"), (json!({}), "aurora"), (json!({"tint":"new"}), "aurora")] {
            assert_eq!(ask("tint", saved), Ok(json!(is)));
        }
        let cleaned = ask("text.clean", json!({"kind":"name", "texts":["An\u{202E}na", 7]}));
        assert_eq!(cleaned.map(|v| (v[0]["text"].clone(), v[0]["changed"].clone(), v[1]["text"].clone())), Ok((json!("Anna"), json!(true), json!(""))));
    }

    #[test]
    fn a_price_must_answer_the_form() {
        let quote = json!({"entered":"1000", "amount":"850", "fee":"150", "debit":"1000"});
        let ask_for = |typed: &str, auto| ask("send.quote", json!({"quote":quote, "typed":typed, "includes_fee":true, "auto_fee":auto}));
        assert_eq!(ask_for("1000", false).map(|v| v["lowered"].clone()), Ok(json!(false)));
        assert_eq!(ask_for("2000", true).map(|v| v["lowered"].clone()), Ok(json!(true)));
        assert_eq!(ask_for("2000", false), Err("quote_mismatch"));
        assert_eq!(ask("send.quote", json!({"typed":"1"})), Err("quote_mismatch"));
        assert_eq!(ask("send.failure", json!({"name":"timeout"})), Ok(json!({"nothing_prepared":false, "waits_for_chain":false})));
    }
}
