//! Amount and Slatepack checks used by the OrkoSwap host workflows.
use crate::session::HostBridge;
use crate::{bad_params, HostFail};
use fly_paycore_exchange_pipe::{Amount, WithdrawalOffer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const NANOGRIN: u64 = 1_000_000_000;

/// The wallet as these workflows reach it. Tests answer in its place.
pub(super) trait Wallet {
    fn call(&mut self, request: &str) -> String;
    fn through(&mut self, method: &str, params: Value) -> Result<Value, HostFail>;
    /// Sums the exchange may pay to the wallet's address: each has a place of its own.
    fn expect_withdrawals(&mut self, _sums: std::collections::BTreeSet<u64>) {}
    /// An offer of the exchange is under way, which the wallet has to read and answer.
    fn expect_offer(&mut self, _expected: bool) {}
    /// Whether the chain and the owner let a payment be answered with nobody at the screen.
    fn may_answer(&self) -> bool { false }
}

impl Wallet for HostBridge {
    fn call(&mut self, request: &str) -> String {
        HostBridge::call(self, request)
    }

    fn through(&mut self, method: &str, params: Value) -> Result<Value, HostFail> {
        crate::board::through_bridge(self, method, params)
    }

    fn expect_withdrawals(&mut self, sums: std::collections::BTreeSet<u64>) {
        self.set_onion_withdrawals(sums);
    }

    fn expect_offer(&mut self, expected: bool) { self.set_offer_expected(expected); }

    fn may_answer(&self) -> bool {
        self.withdrawal_may_accept()
    }
}

pub(super) fn through_bridge(bridge: &mut dyn Wallet, method: &str, params: Value) -> Result<Value, HostFail> {
    bridge.through(method, params)
}

#[derive(Clone, Copy)]
pub(super) struct Deposit {
    pub amount: Amount,
    pub fee: u64,
    pub debit: u64,
    // The fee comes out of the entered sum (a deposit of everything)
    pub all: bool,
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
    Offered,
    AwaitingChain,
    Submitted,
    Confirmed,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawal_id: Option<u64>,
    // Durable before send.prepare. Cleared before the first external request.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preparing: bool,
    // Only while no signature could have been sent.
    #[serde(default)]
    pub unsigned_expires: Option<u64>,
}

impl Movement {
    pub fn awaiting(&self) -> bool {
        matches!(self.stage, Stage::Unknown | Stage::Starting | Stage::Offered)
    }

    pub fn public(&self) -> Value {
        json!({"kind":self.kind,"stage":self.stage,"amount":self.amount,"fee":self.fee,"receive":self.receive,
               "withdrawal_id":self.withdrawal_id,"unsigned_expires":self.unsigned_expires,
               "closed":self.closed_by_owner()})
    }

    /// The signed answer may have reached the exchange and no receipt came.
    /// Neither the exchange nor time alone ends this.
    pub fn in_doubt(&self) -> bool {
        self.kind == Kind::Withdrawal && matches!(self.stage, Stage::Unknown | Stage::Starting)
            && self.wallet_id.is_some() && self.unsigned_expires.is_none()
    }

    /// The owner may end the wait after a look at the exchange: no receipt came,
    /// or one came and no payment follows it.
    pub fn closable(&self) -> bool {
        self.in_doubt() || self.kind == Kind::Withdrawal && self.stage == Stage::Submitted && self.wallet_id.is_some()
    }

    /// Every other cancelled withdrawal with a wallet id keeps the end of its
    /// unsigned offer, so no stored field of its own is needed for this one.
    pub fn closed_by_owner(&self) -> bool {
        self.kind == Kind::Withdrawal && self.stage == Stage::Cancelled
            && self.wallet_id.is_some() && self.unsigned_expires.is_none()
    }

    pub fn unsigned_expired(&self, now: u64) -> bool {
        self.kind == Kind::Withdrawal && self.awaiting()
            && self.unsigned_expires.is_some_and(|end| now >= end)
    }

    pub fn reconcile(&self, bridge: &mut dyn Wallet, now: u64) -> Option<Stage> {
        // the exchange may still pay a withdrawal the owner closed
        if self.stage == Stage::Confirmed || (self.stage == Stage::Cancelled && !self.closed_by_owner()) {
            return None;
        }
        if self.kind == Kind::Withdrawal && self.awaiting() && self.unsigned_expires.is_some() {
            return self.unsigned_expired(now).then_some(Stage::Cancelled);
        }
        if self.preparing { return None; }
        let id = self.wallet_id.as_ref()?;
        let (method, params) = match self.kind {
            Kind::Deposit => ("paycore.send.status", json!({"op":id})),
            Kind::Withdrawal => ("paycore.receive.status", json!({"slate_id":id})),
        };
        let status = through_bridge(bridge, method, params).ok()?;
        reconcile_wallet_status(self.kind, &status)
    }
}

fn reconcile_wallet_status(kind: Kind, status: &Value) -> Option<Stage> {
    match kind {
        Kind::Deposit => match status.get("state")?.as_str()? {
            "confirmed" => Some(Stage::Confirmed),
            // The core refuses ordinary cancellation after signing. A manually
            // released reservation is inconclusive about the fate of its payment.
            "cancelled" => Some(Stage::Cancelled),
            "released" if status.get("proven_unsigned") == Some(&Value::Bool(true)) => Some(Stage::Cancelled),
            _ => None,
        },
        // or its block passed while the wallet was away, and the search found the money
        Kind::Withdrawal => (status.get("found_settled").and_then(Value::as_bool) == Some(true)
            || status.get("known").and_then(Value::as_bool) == Some(true)
            && status.get("status").and_then(Value::as_str) == Some("confirmed")).then_some(Stage::Confirmed),
    }
}

fn receive_status(bridge: &mut dyn Wallet, id: &str) -> Option<Value> {
    let request = json!({"jsonrpc":"2.0","id":1,"method":"paycore.receive.status","params":{"slate_id":id}});
    serde_json::from_str(&bridge.call(&request.to_string())).ok()
}

fn not_found(reply: &Value) -> bool {
    reply.pointer("/error/code").and_then(Value::as_i64) == Some(-32012)
}

fn never_received(bridge: &mut dyn Wallet, id: &str) -> bool {
    receive_status(bridge, id).is_some_and(|reply| not_found(&reply))
}

/// What the wallet knows now of a withdrawal the exchange never answered for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Incoming {
    Confirmed,
    /// Not in the chain the wallet has read to its tip, or no draft at all.
    Absent,
    /// The chain is behind, or the payment is there and not settled yet.
    Unsettled,
}

pub(super) fn incoming(bridge: &mut dyn Wallet, id: &str) -> Incoming {
    let Some(reply) = receive_status(bridge, id) else { return Incoming::Unsettled };
    if not_found(&reply) {
        return Incoming::Absent;
    }
    let Some(status) = reply.get("result") else { return Incoming::Unsettled };
    if reconcile_wallet_status(Kind::Withdrawal, status).is_some() {
        return Incoming::Confirmed;
    }
    let absent = status.get("known").and_then(Value::as_bool) == Some(true)
        && status.get("status").and_then(Value::as_str) == Some("not_confirmed")
        // the search for earlier coins may still bring it
        && status.get("rechecking").and_then(Value::as_bool) != Some(true);
    if absent { Incoming::Absent } else { Incoming::Unsettled }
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

pub(super) fn quote(bridge: &mut dyn Wallet, entered: Amount, all: bool) -> Result<Deposit, HostFail> {
    let request = nano(entered)
        .filter(|amount| *amount > 0)
        .ok_or_else(|| bad_params("amount"))?;
    let params = if all {
        json!({"amount":request.to_string(),"amount_includes_fee":true})
    } else {
        json!({"amount":request.to_string()})
    };
    let quote = through_bridge(bridge, "paycore.send.quote", params)?;
    let read = |field| {
        quote
            .get(field)
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| bad_params("quote"))
    };
    let fee = read("fee")?;
    let debit = read("debit")?;
    let sent = read("amount")?;
    if all {
        if debit != request || sent.checked_add(fee) != Some(debit) || sent == 0 {
            return Err(bad_params("quote"));
        }
        return Ok(Deposit { amount: amount(sent).ok_or_else(|| bad_params("quote"))?, fee, debit, all });
    }
    if sent != request || request.checked_add(fee) != Some(debit) {
        return Err(bad_params("quote"));
    }
    Ok(Deposit {
        amount: entered,
        fee,
        debit,
        all,
    })
}

pub(super) fn intent(bridge: &mut dyn Wallet) -> Result<String, HostFail> {
    through_bridge(bridge, "paycore.send.intent", json!({}))?
        .get("intent_id").and_then(Value::as_str).filter(|id| valid_id(id))
        .map(str::to_owned).ok_or_else(|| super::error("exchange_deposit_unavailable"))
}

// Only a locally recorded preparation intent can take this path. The network
// request cannot begin until preparing=false has been saved successfully.
pub(super) fn recover_preparation(bridge: &mut dyn Wallet, id: &str) -> Option<Stage> {
    let request = json!({"jsonrpc":"2.0","id":1,"method":"paycore.send.status","params":{"op":id}});
    let reply: Value = serde_json::from_str(&bridge.call(&request.to_string())).ok()?;
    if reply.pointer("/error/code").and_then(Value::as_i64) == Some(-32012) {
        return Some(Stage::Cancelled);
    }
    let status = reply.get("result")?;
    through_bridge(bridge, "paycore.send.ack", json!({"op":id})).ok()?;
    reconcile_wallet_status(Kind::Deposit, status).or(Some(Stage::Unknown))
}

pub(super) fn prepare(
    bridge: &mut dyn Wallet,
    quote: Deposit,
    intent: &str,
) -> Result<String, HostFail> {
    let request = nano(quote.amount)
        .ok_or_else(|| bad_params("amount"))?
        .to_string();
    let params = if quote.all {
        json!({
            "intent_id":intent, "amount":quote.debit.to_string(), "amount_includes_fee":true,
            "expected_amount":request, "expected_fee":quote.fee.to_string(),
        })
    } else {
        json!({
            "intent_id":intent, "amount":request, "expected_amount":request, "expected_fee":quote.fee.to_string(),
        })
    };
    let reply = through_bridge(bridge, "paycore.send.prepare", params)?;
    let op = reply
        .get("op")
        .and_then(Value::as_str)
        .filter(|op| valid_id(op))
        .ok_or_else(|| bad_params("payment operation"))?;
    let slate = reply
        .get("slate")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_params("Slatepack"))?;
    if op != intent || reply.get("replayed") == Some(&Value::Bool(true)) {
        return Err(super::error("exchange_review_required"));
    }
    through_bridge(bridge, "paycore.send.ack", json!({"op":op}))?;
    Ok(slate.into())
}

pub(super) fn finalize_deposit(
    bridge: &mut dyn Wallet,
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
    bridge: &mut dyn Wallet,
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
    // An earlier payment with the same sum would later answer for this one.
    if !never_received(bridge, &id) {
        return Err(bad_params("exchange withdrawal repeated"));
    }
    Ok(id)
}

pub(super) fn receive(
    bridge: &mut dyn Wallet,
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
    #[test]
    fn only_a_definite_wallet_observation_completes_an_uncertain_transfer() {
        use super::{reconcile_wallet_status as check, Kind, Stage};
        use serde_json::json;
        assert!(check(Kind::Deposit, &json!({"state":"cancelled"})) == Some(Stage::Cancelled));
        assert!(check(Kind::Deposit, &json!({"state":"confirmed"})) == Some(Stage::Confirmed));
        assert!(check(Kind::Deposit, &json!({"state":"released","proven_unsigned":true})) == Some(Stage::Cancelled));
        assert!(check(Kind::Deposit, &json!({"state":"prepared","proven_unsigned":true})).is_none());
        for state in ["released", "prepared", "broadcast", "failed"] {
            assert!(check(Kind::Deposit, &json!({"state":state})).is_none());
        }
        assert!(check(Kind::Withdrawal, &json!({"known":true,"status":"confirmed"})) == Some(Stage::Confirmed));
        assert!(check(Kind::Withdrawal, &json!({"known":false,"status":"confirmed"})).is_none());
        assert!(check(Kind::Withdrawal, &json!({"known":true,"status":"pending"})).is_none());
        // the search found the money of a block the wallet never read
        for status in ["not_confirmed", "preliminary"] {
            assert!(check(Kind::Withdrawal, &json!({"known":true,"status":status,"found_settled":true})) == Some(Stage::Confirmed));
            assert!(check(Kind::Withdrawal, &json!({"known":true,"status":status,"found_settled":false})).is_none());
        }
    }

    /// While earlier coins are looked for, a payment that is not seen may come yet.
    #[test]
    fn a_payment_is_not_called_absent_before_the_search_ends() {
        use super::{incoming, Incoming};
        struct Told(serde_json::Value);
        impl super::Wallet for Told {
            fn call(&mut self, _: &str) -> String { serde_json::json!({"jsonrpc":"2.0","id":1,"result":self.0}).to_string() }
            fn through(&mut self, _: &str, _: serde_json::Value) -> Result<serde_json::Value, crate::HostFail> { Ok(serde_json::Value::Null) }
            fn expect_withdrawals(&mut self, _: std::collections::BTreeSet<u64>) {}
            fn may_answer(&self) -> bool { true }
        }
        let ask = |searching: bool| incoming(&mut Told(serde_json::json!({"known":true,"status":"not_confirmed","rechecking":searching})), "id");
        assert_eq!((ask(true), ask(false)), (Incoming::Unsettled, Incoming::Absent));
    }

    use super::*;

    #[test]
    fn unsigned_timeout_is_not_a_signature_timeout() -> Result<(), Box<dyn std::error::Error>> {
        let mut movement: Movement = serde_json::from_value(json!({
            "kind":"withdrawal","stage":"unknown","amount":"1","wallet_id":null,
            "unsigned_expires":700
        }))?;
        assert!(!movement.unsigned_expired(699));
        assert!(movement.unsigned_expired(700));
        movement.stage = Stage::Submitted;
        assert!(!movement.unsigned_expired(701));
        movement.stage = Stage::Unknown;
        movement.unsigned_expires = None;
        assert!(!movement.unsigned_expired(u64::MAX));
        Ok(())
    }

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
