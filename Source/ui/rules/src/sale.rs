//! Orders of the till and deals of the board: what each one's payment came to.
//! "Paid" is said of confirmations in the chain and of nothing less: not of a
//! message, not of a delivery. A record of another sum pays nothing here.
#![allow(missing_docs)]

use crate::payment::{confirmations, IncomingRow, SendRow};
use crate::text;
use fly_safe_display::foreign_line;
use serde_json::Value;

/// Where an order or a deal stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// No payment yet.
    Open,
    /// The wallet's list does not hold the payment now: nothing is claimed.
    Reading,
    /// It is known and in no block.
    OnItsWay,
    /// In a block, and more than that is not known.
    Checking,
    /// So many confirmations of so many.
    Gaining(u64, u64),
    /// Paid, in this block.
    Paid(u64),
    /// Paid, in the chain by this block.
    PaidBy(u64),
    /// Closed with no payment.
    Closed,
    /// Its payment did not come through.
    Failed,
    /// The payment may have gone out while the wallet was away.
    Contested,
}

impl Standing {
    /// 0 open, 1 on its way, 2 in a block, 3 paid, 4 closed, 5 failed.
    pub fn state(self) -> i32 {
        match self {
            Self::Open => 0,
            Self::Reading | Self::OnItsWay => 1,
            Self::Checking | Self::Gaining(..) => 2,
            Self::Paid(_) | Self::PaidBy(_) => 3,
            Self::Closed => 4,
            Self::Failed | Self::Contested => 5,
        }
    }

    /// Its name and its numbers for a window.
    pub fn code(self) -> (&'static str, Option<u64>, Option<u64>) {
        match self {
            Self::Open => ("open", None, None),
            Self::Reading => ("reading", None, None),
            Self::OnItsWay => ("on_its_way", None, None),
            Self::Checking => ("checking", None, None),
            Self::Gaining(have, need) => ("gaining", Some(have), Some(need)),
            Self::Paid(block) => ("paid", Some(block), None),
            Self::PaidBy(block) => ("paid_by", Some(block), None),
            Self::Closed => ("closed", None, None),
            Self::Failed => ("failed", None, None),
            Self::Contested => ("contested", None, None),
        }
    }
}

/// An order of the till, as the host keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Order {
    pub id: String,
    pub number: u32,
    pub amount: u64,
    /// The sum the seller typed; a tiny part may be added to tell orders apart.
    pub asked: u64,
    pub comment: String,
    pub at: u64,
    pub worth: String,
    pub slate_id: Option<String>,
    pub cancelled: bool,
    /// Payments the order was given up on; each may still have come.
    pub earlier: Vec<String>,
}

impl Order {
    pub fn read(v: &Value) -> Option<Self> {
        Some(Self {
            id: text(v, "id")?,
            number: u32::try_from(v.get("number")?.as_u64()?).ok()?,
            amount: v.get("amount")?.as_str()?.parse().ok()?,
            asked: v.get("asked")?.as_str()?.parse().ok()?,
            comment: foreign_line(&text(v, "comment").unwrap_or_default(), 200).text,
            at: v.get("at")?.as_u64()?,
            worth: foreign_line(&text(v, "worth").unwrap_or_default(), 200).text,
            slate_id: text(v, "slate_id"),
            cancelled: v.get("cancelled")?.as_bool()?,
            earlier: v.get("earlier").and_then(Value::as_array).into_iter().flatten().filter_map(|id| id.as_str().map(str::to_owned)).collect(),
        })
    }

    pub fn standing(&self, incoming: &[IncomingRow], tip: Option<u64>, k_conf: u64) -> Standing {
        if self.cancelled { return Standing::Closed; }
        let Some(slate_id) = &self.slate_id else { return Standing::Open };
        let Some(row) = incoming.iter().find(|row| &row.slate_id == slate_id) else { return Standing::Reading };
        if row.value != self.amount { return Standing::Failed; }
        let Some(height) = row.kernel_height else {
            // its block passed while the wallet was away, and the search found the money
            if let Some(by) = row.found_by { return if row.found_settled { Standing::PaidBy(by) } else { Standing::Checking }; }
            return if row.abandoned || row.key_reused || row.session_expired || row.signature_unknown { Standing::Failed } else { Standing::OnItsWay };
        };
        // a payment that was given up and came late is settled without that word
        if row.status == "confirmed" || row.found_settled { return Standing::Paid(height); }
        match confirmations(Some(height), tip) {
            Some(have) if have < k_conf => Standing::Gaining(have, k_conf),
            Some(_) if row.unjudged => Standing::Gaining(k_conf, k_conf),
            _ => Standing::Checking,
        }
    }

    /// A payment the order was given up on that is in the chain after all. The
    /// seller has to know of it to give the money back.
    pub fn late<'a>(&self, incoming: &'a [IncomingRow]) -> Option<&'a IncomingRow> {
        self.earlier.iter().find_map(|id| incoming.iter().find(|row| &row.slate_id == id && (row.kernel_height.is_some() || row.found_by.is_some())))
    }

    /// The payment waiting at the address for exactly this order: its number.
    pub fn ask(&self, waiting: &[(u64, u64)]) -> Option<u64> {
        (self.slate_id.is_none() && !self.cancelled).then(|| waiting.iter().find(|(_, sum)| *sum == self.amount).map(|(id, _)| *id)).flatten()
    }
}

/// A price in another money as GRIN, by the last trade of the exchange. The
/// sum is rounded up to what a buyer can type by hand: 0.01 GRIN, or 0.0001
/// for less than one GRIN.
pub fn in_grin(typed: &str, rate: &str) -> Option<u64> {
    let part = |text: &str| -> Option<(u128, u32)> {
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
        if (whole.is_empty() && fraction.is_empty()) || whole.len() > 12 || fraction.len() > 12
            || !whole.bytes().chain(fraction.bytes()).all(|b| b.is_ascii_digit()) { return None; }
        Some((format!("0{whole}{fraction}").parse().ok()?, u32::try_from(fraction.len()).ok()?))
    };
    let (price, price_places) = part(&typed.trim().replace(',', ".").replace([' ', '\u{202f}', '\u{a0}'], ""))?;
    let (rate, rate_places) = part(rate)?;
    if price == 0 || rate == 0 { return None; }
    let above = price.checked_mul(1_000_000_000)?.checked_mul(10u128.checked_pow(rate_places)?)?;
    let nano = above.div_ceil(rate.checked_mul(10u128.checked_pow(price_places)?)?);
    let step = if nano >= 1_000_000_000 { 10_000_000 } else { 100_000 };
    u64::try_from(nano.div_ceil(step).checked_mul(step)?).ok()
}

/// A deal agreed on in a conversation of the board, as the host keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Deal {
    pub id: String,
    pub number: u32,
    pub listing: String,
    pub thread: String,
    pub title: String,
    pub terms: String,
    pub amount: u64,
    /// The owner pays; otherwise the owner is paid.
    pub pays: bool,
    pub at: u64,
    pub payment: Option<String>,
    pub closed: bool,
}

/// A payment that could be the one of a deal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub id: String,
    /// The block it was made at.
    pub made: Option<u64>,
    /// The block it is in.
    pub block: Option<u64>,
}

/// More payments than this are not offered for one deal.
const OFFERED: usize = 6;

pub fn given_up(row: &SendRow) -> bool { matches!(row.state.as_str(), "cancelled" | "dead" | "released" | "contested" | "stopped") }

impl Deal {
    pub fn read(v: &Value) -> Option<Self> {
        Some(Self {
            id: text(v, "id")?,
            number: u32::try_from(v.get("number")?.as_u64()?).ok()?,
            listing: text(v, "listing")?,
            thread: text(v, "thread")?,
            title: foreign_line(&text(v, "title").unwrap_or_default(), 200).text,
            terms: foreign_line(&text(v, "terms").unwrap_or_default(), 500).text,
            amount: v.get("amount")?.as_str()?.parse().ok()?,
            pays: v.get("pays")?.as_bool()?,
            at: v.get("at").and_then(Value::as_u64).unwrap_or_default(),
            payment: text(v, "payment"),
            closed: v.get("closed")?.as_bool()?,
        })
    }

    pub fn standing(&self, sends: &[SendRow], incoming: &[IncomingRow], tip: Option<u64>, k_conf: u64) -> Standing {
        if self.closed { return Standing::Closed; }
        let Some(payment) = &self.payment else { return Standing::Open };
        let (height, failed) = if self.pays {
            let Some(row) = sends.iter().find(|row| &row.op == payment) else { return Standing::Reading };
            // it may have been paid while the wallet was away
            if row.kernel_height.is_none() && matches!(row.state.as_str(), "contested" | "stopped") { return Standing::Contested; }
            (row.kernel_height, given_up(row))
        } else {
            let Some(row) = incoming.iter().find(|row| &row.slate_id == payment) else { return Standing::Reading };
            if let (None, Some(by)) = (row.kernel_height, row.found_by) { return if row.found_settled { Standing::PaidBy(by) } else { Standing::Checking }; }
            if let (true, false, Some(_)) = (row.unjudged, row.settled, row.kernel_height) {
                // the block that makes it enough is read and not yet checked
                return confirmations(row.kernel_height, tip).map_or(Standing::Checking, |have| Standing::Gaining(have.min(k_conf), k_conf));
            }
            (row.kernel_height, row.abandoned || row.key_reused || row.session_expired)
        };
        let Some(height) = height else { return if failed { Standing::Failed } else { Standing::OnItsWay } };
        match confirmations(Some(height), tip) {
            Some(have) if k_conf > 0 && have >= k_conf => Standing::Paid(height),
            Some(have) => Standing::Gaining(have, k_conf),
            None => Standing::Checking,
        }
    }

    /// The payments of this wallet that could be the one of the deal: the same
    /// direction, exactly the same sum, not given up and of no other deal. The
    /// newest first.
    pub fn offers(&self, deals: &[Deal], sends: &[SendRow], incoming: &[IncomingRow]) -> Vec<Offer> {
        let free = |id: &str| !id.is_empty() && !deals.iter().any(|other| other.payment.as_deref() == Some(id));
        let mut found: Vec<(u64, Offer)> = if self.pays {
            sends.iter().filter(|row| row.amount == self.amount && free(&row.op) && !given_up(row))
                .map(|row| (row.made.or(row.kernel_height).unwrap_or(u64::MAX), Offer { id: row.op.clone(), made: row.made, block: row.kernel_height })).collect()
        } else {
            incoming.iter().filter(|row| row.value == self.amount && free(&row.slate_id) && (row.in_chain() || !row.abandoned && !row.key_reused))
                .map(|row| (row.made.or(row.kernel_height).unwrap_or(u64::MAX), Offer { id: row.slate_id.clone(), made: row.made, block: row.kernel_height.or(row.found_by) })).collect()
        };
        found.sort_by_key(|(made, _)| std::cmp::Reverse(*made));
        found.into_iter().take(OFFERED).map(|(_, offer)| offer).collect()
    }
}

/// Who pays by the kind of the listing: the side that offers goods or work for
/// GRIN is paid. For a trade the owner chooses.
pub fn pays_by(category: &str, own: bool) -> bool {
    match category {
        // "work" is how the board itself writes it
        "buy" | "jobs" | "work" => own,
        _ => !own,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_chain_pays_an_order_or_a_deal() {
        let order = Order { amount: 5, slate_id: Some("s".into()), ..Order::default() };
        let row = |status: &str, height| IncomingRow { slate_id: "s".into(), value: 5, status: status.into(), kernel_height: height, ..IncomingRow::default() };
        let at = |row: IncomingRow| order.standing(&[row], Some(100), 10);
        assert_eq!((at(row("waiting", None)), at(row("preliminary", Some(98))), at(row("confirmed", Some(90)))), (Standing::OnItsWay, Standing::Gaining(3, 10), Standing::Paid(90)));
        assert_eq!(at(IncomingRow { value: 4, ..row("confirmed", Some(90)) }), Standing::Failed);
        let deal = Deal { amount: 5, pays: true, payment: Some("o".into()), ..Deal::default() };
        let send = |state: &str, height| SendRow { op: "o".into(), amount: 5, state: state.into(), kernel_height: height, ..SendRow::default() };
        let of = |row: SendRow| deal.standing(&[row], &[], Some(100), 10);
        assert_eq!((of(send("finalized", None)), of(send("confirmed", Some(91))), of(send("contested", None))), (Standing::OnItsWay, Standing::Paid(91), Standing::Contested));
        assert_eq!(deal.standing(&[], &[], Some(100), 10), Standing::Reading, "a list without the payment says nothing against it");
    }

    #[test]
    fn a_payment_of_another_deal_or_sum_is_not_offered() {
        let send = |op: &str, amount| SendRow { op: op.into(), amount, state: "finalized".into(), ..SendRow::default() };
        let deal = Deal { amount: 5, pays: true, ..Deal::default() };
        let other = Deal { payment: Some("a".into()), ..Deal::default() };
        let offers = deal.offers(&[deal.clone(), other], &[send("a", 5), send("b", 5), send("c", 6)], &[]);
        assert_eq!(offers.iter().map(|offer| offer.id.as_str()).collect::<Vec<_>>(), ["b"]);
    }
}
