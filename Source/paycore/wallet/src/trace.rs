//! What the core shows about one payment, in the fields of the `expected`
//! object of the wallet model (`grinsight.wallet.trace.v1`, research report
//! `REPORT-wallet-model-check.md`) that the payment core decides itself:
//! `status`, `status_rule`, `known`, `spent`, `reserve`, `conflict`. Mode,
//! device, clock, claim, snapshot and archive fields belong to the Fly core
//! and are left out, never guessed. An observation contains no keys, slates,
//! commitments or signing contexts.
use crate::state::{Row, SendStatus};
use serde_json::{json, Map, Value};

/// What the core says about one payment at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    /// `confirmed`, `preliminary` or `not_confirmed`.
    pub status: &'static str,
    /// Row of the Level 5 table, if one applies.
    pub status_rule: Option<Row>,
    /// A local deal record exists.
    pub known: bool,
    /// The payment's output (incoming) or inputs (outgoing) are spent on chain.
    pub spent: bool,
    /// Inputs are held in reserve for this payment.
    pub reserve: bool,
    /// Another transaction spent one of its inputs (contested or dead).
    pub conflict: bool,
    /// State of an outgoing operation; not part of the model's schema.
    pub send_state: Option<SendStatus>,
}

/// Status word of a Level 5 row.
pub fn status_word(row: Row) -> &'static str {
    match row {
        Row::S8 => "confirmed",
        Row::S4 | Row::S7 => "not_confirmed",
        Row::S1 | Row::S2 | Row::S3 | Row::S6 | Row::S7a => "preliminary",
    }
}

impl Observation {
    /// The `expected` object of one step.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("status".into(), json!(self.status));
        m.insert(
            "status_rule".into(),
            match self.status_rule {
                Some(r) => json!(format!("{r:?}")),
                None => Value::Null,
            },
        );
        m.insert("known".into(), json!(self.known));
        m.insert("spent".into(), json!(self.spent));
        m.insert("reserve".into(), json!(self.reserve));
        m.insert("conflict".into(), json!(self.conflict));
        if let Some(s) = self.send_state {
            m.insert("x_send_state".into(), json!(format!("{s:?}")));
        }
        Value::Object(m)
    }
}
