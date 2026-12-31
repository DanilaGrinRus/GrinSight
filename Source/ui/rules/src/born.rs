//! When the words of a wallet were made, as its owner types it: a restored
//! wallet does not look at what is older (ADR-088).

/// Why the month cannot be taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    /// Neither a year nor a month with a year.
    Unread,
    /// Before the network began.
    Early,
    /// After today.
    Late,
}

/// The month Mainnet and Testnet began in.
fn launch(testnet: bool) -> u32 { if testnet { 201_812 } else { 201_901 } }

/// The month this version was made in: today is no earlier, whatever a clock
/// that went back shows (ADR-093). The host has the same.
const MADE: u32 = 202_612;

/// The month of a Unix time, as 202503.
pub fn month_of(time: u64) -> u32 {
    // whole years of 365 and 366 days from 1970, then the months of that year
    let (mut days, mut year) = (time / 86_400, 1970u32);
    let leap = |year: u32| year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    loop {
        let long = if leap(year) { 366 } else { 365 };
        if days < long || year >= 9_999 { break; }
        days = days.saturating_sub(long);
        year = year.saturating_add(1);
    }
    let february = if leap(year) { 29 } else { 28 };
    let mut month = 1u32;
    for long in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30] {
        if days < long { break; }
        days = days.saturating_sub(long);
        month = month.saturating_add(1);
    }
    year.saturating_mul(100).saturating_add(month)
}

/// The years a wallet of this network may have been made in, oldest first. A
/// clock far ahead adds no more than ten to the year of this version.
pub fn years(testnet: bool, now: u64) -> Vec<u32> {
    let made = MADE / 100;
    let last = (month_of(now) / 100).clamp(made, made.saturating_add(10));
    (launch(testnet) / 100..=last).collect()
}

/// `2025`, `03.2025`, `3/2025`, `2025-03` as 202503; a year alone is its
/// January. `None` for an empty line: everything is searched.
pub fn month(typed: &str, testnet: bool, now: u64) -> Result<Option<u32>, Wrong> {
    let typed = typed.trim();
    if typed.is_empty() { return Ok(None); }
    let parts: Vec<&str> = typed.split(['.', '/', '-', ' ']).filter(|part| !part.is_empty()).collect();
    if parts.iter().any(|part| part.len() > 4 || !part.bytes().all(|b| b.is_ascii_digit())) { return Err(Wrong::Unread); }
    let (year, month) = match parts.as_slice() {
        [year] if year.len() == 4 => (*year, "1"),
        [year, month] if year.len() == 4 && month.len() <= 2 => (*year, *month),
        [month, year] if year.len() == 4 && month.len() <= 2 => (*year, *month),
        _ => return Err(Wrong::Unread),
    };
    let (Ok(year), Ok(month)) = (year.parse::<u32>(), month.parse::<u32>()) else { return Err(Wrong::Unread) };
    if !(1..=12).contains(&month) { return Err(Wrong::Unread); }
    let whole = parts.len() == 1;
    let mut asked = year.checked_mul(100).and_then(|year| year.checked_add(month)).ok_or(Wrong::Unread)?;
    // the first year named alone is the network's first month
    if whole && year == launch(testnet) / 100 { asked = asked.max(launch(testnet)); }
    if asked < launch(testnet) { return Err(Wrong::Early); }
    if asked > month_of(now).max(MADE) { return Err(Wrong::Late); }
    Ok(Some(asked))
}

/// `02.2025` for 202502: the same in every language.
pub fn shown(month: u32) -> String {
    format!("{:02}.{}", month.checked_rem(100).unwrap_or_default(), month.checked_div(100).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_year_offered_can_be_taken() {
        for testnet in [false, true] {
            for now in [0, 1_580_000_000, 1_798_700_000, 1_830_000_000] {
                let offered = years(testnet, now);
                assert_eq!(offered.first(), Some(&(launch(testnet) / 100)));
                for year in offered { assert!(matches!(month(&year.to_string(), testnet, now), Ok(Some(_))), "{year}"); }
            }
        }
        assert_eq!(years(false, 1_798_700_000), (2019..=2026).collect::<Vec<_>>());
        assert_eq!(years(false, 1_830_000_000).last(), Some(&2027));
        assert_eq!(years(false, u64::MAX).last(), Some(&2036), "a clock far ahead does not fill the page");
    }

    #[test]
    fn a_month_is_read_as_people_write_it() {
        let now = 1_798_700_000; // December 2026
        for (typed, month_) in [("", None), ("  ", None), ("2025", Some(202_501)), ("03.2025", Some(202_503)), ("3/2025", Some(202_503)),
            ("2025-03", Some(202_503)), (" 3 2025 ", Some(202_503)), ("12.2026", Some(202_612)), ("2019", Some(201_901)), ("01.2019", Some(201_901))] {
            assert_eq!(month(typed, false, now), Ok(month_), "{typed}");
        }
        for (typed, why) in [("march", Wrong::Unread), ("13.2025", Wrong::Unread), ("0.2025", Wrong::Unread), ("25", Wrong::Unread), ("03.25", Wrong::Unread),
            ("1.3.2025", Wrong::Unread), ("20255", Wrong::Unread), ("2018", Wrong::Early), ("12.2018", Wrong::Early), ("2027", Wrong::Late), ("9999", Wrong::Late)] {
            assert_eq!(month(typed, false, now), Err(why), "{typed}");
        }
        assert_eq!(month("03.2025", false, 1_580_000_000), Ok(Some(202_503)), "the clock says January 2020");
        assert_eq!((month("12.2018", true, now), month("2018", true, now)), (Ok(Some(201_812)), Ok(Some(201_812))));
        assert_eq!((shown(202_502), month_of(now)), ("02.2025".to_owned(), 202_612));
    }
}
