//! What a miner brings, by the network's difficulty, and what came from a pool.
//! The income is an estimate to look at: nothing is paid by it, and the wallet
//! itself never mines.

use crate::payment::{confirmations, FoundRow};

/// Blocks of a day: one a minute.
pub const DAY: u64 = 1440;

/// What a device brings and costs, as text; empty for what is not known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Income {
    /// A field cannot be read.
    pub wrong: bool,
    /// GRIN in a day.
    pub grin_day: String,
    /// GRIN in thirty days.
    pub grin_month: String,
    /// What the electricity of a day costs.
    pub power_day: String,
    /// The price of one GRIN at which nothing is left.
    pub break_even: String,
    /// What is left of a day, or lacking.
    pub result: String,
    /// It costs more than it brings.
    pub loss: bool,
}

/// A number as people type it: digits with a point or a comma.
pub fn number(typed: &str) -> Option<f64> {
    let typed = typed.trim();
    // "2,800" and "2.800" may be two thousand eight hundred or less than three: not guessed
    if typed.split_once([',', '.']).is_some_and(|(whole, rest)| rest.len() == 3 && !matches!(whole, "" | "0")) {
        return None;
    }
    digits(typed)
}

/// A number whose point is known to be a point: the rate of the exchange.
fn digits(typed: &str) -> Option<f64> {
    let typed = typed.trim().replace(',', ".").replace([' ', '\u{202f}', '\u{a0}'], "");
    let plain = !typed.is_empty() && typed.len() <= 16 && typed.bytes().any(|b| b.is_ascii_digit())
        && typed.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    typed.parse::<f64>().ok().filter(|n| plain && n.is_finite())
}

/// The device as it is kept in the settings: three numbers or empty places.
pub fn rig_kept(text: &str) -> Option<String> {
    let parts: Vec<_> = text.split(';').map(str::trim).collect();
    (parts.len() == 3 && parts.iter().any(|p| !p.is_empty()) && parts.iter().all(|p| p.is_empty() || number(p).is_some()))
        .then(|| parts.join(";"))
}

/// Graphs one block takes on average: a graph holds a cycle of 42 edges once
/// in 42, and a cycle found in Cuckatoo32 counts for its weight of 16384
/// (`consensus::C32_GRAPH_WEIGHT`).
pub fn graphs_a_block(difficulty: f64) -> f64 {
    difficulty * 42.0 / 16384.0
}

/// A sum of money or coins: two places, four for a small one, and three
/// digits that say something for a very small one (a price in BTC).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // bounded below
pub fn sum(n: f64) -> String {
    if n != 0.0 && n.abs() < 0.01 {
        let places = (2.0 - n.abs().log10().floor()).clamp(4.0, 12.0) as usize;
        return format!("{n:.places$}");
    }
    if n.abs() < 1.0 { format!("{n:.4}") } else { format!("{n:.2}") }
}

/// What a device brings in a day of 86,400 seconds with 60 GRIN a block, and
/// what its electricity costs. Empty fields leave their lines out.
pub fn income(speed: &str, watts: &str, kwh: &str, price: &str, difficulty: f64) -> Income {
    let mut told = Income::default();
    let mut read = |typed: &str, as_number: fn(&str) -> Option<f64>| {
        let n = as_number(typed);
        told.wrong |= n.is_none() && !typed.trim().is_empty();
        n
    };
    let (speed, watts, kwh, price) = (read(speed, number), read(watts, number), read(kwh, number), read(price, digits));
    let Some(speed) = speed.filter(|n| *n > 0.0 && !told.wrong && difficulty > 0.0) else { return told };
    let coins = speed * 86_400.0 / graphs_a_block(difficulty) * 60.0;
    told.grin_day = sum(coins);
    told.grin_month = sum(coins * 30.0);
    let Some(power) = watts.zip(kwh).map(|(watts, kwh)| watts * 24.0 / 1000.0 * kwh) else { return told };
    told.power_day = sum(power);
    if power > 0.0 { told.break_even = sum(power / coins); }
    if let Some(price) = price {
        let left = coins * price - power;
        told.loss = left < 0.0;
        told.result = sum(left.abs());
    }
    told
}

/// When a payout came. One found by the search is known only to be older than
/// the block it is told with, so it has no day and is in no sum.
pub fn came(row: &FoundRow, tip: Option<u64>, now: u64) -> Option<u64> {
    (!row.by_search).then(|| moment(row.height, tip, now)).flatten()
}

/// The moment of a block, counted back from the tip by a block a minute.
pub fn moment(height: u64, tip: Option<u64>, now: u64) -> Option<u64> {
    now.checked_sub(tip?.checked_sub(height)?.checked_mul(60)?)
}

/// What came in the blocks of the last `days`.
pub fn within(rows: &[FoundRow], tip: Option<u64>, days: u64) -> u64 {
    let Some(tip) = tip else { return 0 };
    rows.iter().filter(|row| !row.by_search && tip.saturating_sub(row.height) < days.saturating_mul(DAY))
        .fold(0, |sum, row| sum.saturating_add(row.value))
}

/// Whether a payout is final as far as the wallet has read.
pub fn settled(row: &FoundRow, tip: Option<u64>, k_conf: u64, current: bool) -> bool {
    row.by_search || row.settled.unwrap_or_else(|| current && confirmations(Some(row.height), tip).is_some_and(|have| have >= k_conf))
}
