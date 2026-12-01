//! Amount and Slatepack checks used by the OrkoSwap host workflows.
use crate::board::through_bridge;
use crate::session::HostBridge;
use crate::{bad_params, HostFail};
use fly_paycore_exchange_pipe::{Amount, WithdrawalOffer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const NANOGRIN: u64 = 1_000_000_000;

#[derive(Clone, Copy)]
pub(super) struct Deposit {
    pub amount: Amount,
    pub fee: u64,
    pub debit: u64,
}

#[derive(Clone, Copy, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Deposit,
    Withdrawal,
}

#[derive(Clone, Copy, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stage {
    Starting,
    AwaitingChain,
    Submitted,
    Cancelled,
    Unknown,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Movement {
    pub kind: Kind,
    pub stage: Stage,
    pub amount: Amount,
    pub fee: Option<Amount>,
    pub receive: Option<Amount>,
    pub wallet_id: Option<String>,
}

impl Movement {
    pub fn awaiting(&self) -> bool {
        matches!(self.stage, Stage::Unknown | Stage::Starting)
    }

    pub fn public(&self) -> Value {
        json!({"kind":self.kind,"stage":self.stage,"amount":self.amount,"fee":self.fee,"receive":self.receive})
    }
}

pub(super) fn nano(value: Amount) -> Option<u64> {
    let text = value.to_string();
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    if fraction.len() > 9 {
        return None;
    }
    let factor = 10u64.checked_pow(u32::try_from(9usize.checked_sub(fraction.len())?).ok()?)?;
    let fraction = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<u64>().ok()?.checked_mul(factor)?
    };
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(NANOGRIN)?
        .checked_add(fraction)
}

pub(super) fn amount(nano: u64) -> Option<Amount> {
    let whole = nano.checked_div(NANOGRIN)?;
    let tail = nano.checked_rem(NANOGRIN)?;
    format!("{whole}.{tail:09}").parse().ok()
}

pub(super) fn quote(bridge: &mut HostBridge, entered: Amount) -> Result<Deposit, HostFail> {
    let request = nano(entered)
        .filter(|amount| *amount > 0)
        .ok_or_else(|| bad_params("amount"))?;
    let quote = through_bridge(
        bridge,
        "paycore.send.quote",
        json!({"amount":request.to_string()}),
    )?;
    let read = |field| {
        quote
            .get(field)
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| bad_params("quote"))
    };
    let fee = read("fee")?;
    let debit = read("debit")?;
    if read("amount")? != request || request.checked_add(fee) != Some(debit) {
        return Err(bad_params("quote"));
    }
    Ok(Deposit {
        amount: entered,
        fee,
        debit,
    })
}

pub(super) fn prepare(
    bridge: &mut HostBridge,
    quote: Deposit,
) -> Result<(String, String), HostFail> {
    let request = nano(quote.amount)
        .ok_or_else(|| bad_params("amount"))?
        .to_string();
    let reply = through_bridge(
        bridge,
        "paycore.send.prepare",
        json!({
            "amount":request, "expected_amount":request, "expected_fee":quote.fee.to_string(),
        }),
    )?;
    let op = reply
        .get("op")
        .and_then(Value::as_str)
        .filter(|op| valid_id(op))
        .ok_or_else(|| bad_params("payment operation"))?;
    let slate = reply
        .get("slate")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_params("Slatepack"))?;
    Ok((op.into(), slate.into()))
}

pub(super) fn finalize_deposit(
    bridge: &mut HostBridge,
    movement: &Movement,
    claimed: Amount,
    slate: &str,
) -> Result<(), HostFail> {
    let op = movement
        .wallet_id
        .as_deref()
        .ok_or_else(|| bad_params("payment operation"))?;
    if claimed != movement.amount {
        return Err(bad_params("exchange amount"));
    }
    let decoded = through_bridge(bridge, "paycore.slate.read", json!({"slate":slate}))?;
    let prepared = through_bridge(bridge, "paycore.send.review", json!({"op":op}))?;
    if decoded.get("stage").and_then(Value::as_str) != Some("S2")
        || decoded.get("slate_id") != prepared.get("slate_id")
        || decoded
            .get("amount")
            .and_then(Value::as_str)
            .is_some_and(|a| a.parse::<u64>().ok() != nano(claimed))
    {
        return Err(bad_params("exchange Slatepack"));
    }
    // Finalize validates the reply and rechecks the verified tip before the
    // wallet's only signature that spends the selected inputs.
    through_bridge(
        bridge,
        "paycore.send.finalize",
        json!({"op":op,"slate":slate}),
    )
    .map(|_| ())
}

pub(super) fn check_offer(
    bridge: &mut HostBridge,
    offer: &WithdrawalOffer,
    expected: Amount,
    fee_limit: Amount,
    now: u64,
) -> Result<String, HostFail> {
    if !offer.matches(expected, fee_limit, now) {
        return Err(bad_params("exchange withdrawal terms"));
    }
    let decoded = through_bridge(
        bridge,
        "paycore.slate.read",
        json!({"slate":offer.slatepack.expose()}),
    )?;
    let id = offer.slate_id.replace('-', "").to_ascii_lowercase();
    let amount = decoded
        .get("amount")
        .and_then(Value::as_str)
        .and_then(|a| a.parse::<u64>().ok());
    if !valid_id(&id)
        || decoded.get("slate_id").and_then(Value::as_str) != Some(id.as_str())
        || decoded.get("stage").and_then(Value::as_str) != Some("S1")
        || amount.is_none()
        || amount != nano(offer.receive)
    {
        return Err(bad_params("exchange withdrawal Slatepack"));
    }
    Ok(id)
}

pub(super) fn receive(
    bridge: &mut HostBridge,
    offer: &WithdrawalOffer,
) -> Result<String, HostFail> {
    let result = through_bridge(
        bridge,
        "paycore.receive.draft",
        json!({"slate":offer.slatepack.expose()}),
    )?;
    result
        .get("slate")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| bad_params("Slatepack"))
}

fn valid_id(op: &str) -> bool {
    op.len() == 32 && op.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchange_amounts_require_exact_nanogrin() -> Result<(), Box<dyn std::error::Error>> {
        for (input, expected) in [
            ("0", Some(0)),
            ("1.000000001", Some(1_000_000_001)),
            ("2.000000000001", None),
            ("9999999999999999", None),
        ] {
            let input: Amount = input.parse().map_err(std::io::Error::other)?;
            assert_eq!(nano(input), expected);
            if let Some(expected) = expected {
                assert_eq!(amount(expected), Some(input));
            }
        }
        Ok(())
    }
}
