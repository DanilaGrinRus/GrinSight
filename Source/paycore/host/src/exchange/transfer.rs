//! Offline transfer. Never carry an authenticated session or a request to replay.
use super::*;
use crate::profile::is_lower_hex;
use funding::{Kind, Stage};
use std::collections::BTreeSet;

const INVALID: &str = "exchange:state";
/// Only this refusal may be answered with a file without the exchange.
pub(crate) const UNREADABLE: &str = "exchange:unreadable";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExchangeSnapshot {
    enabled: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    token: Option<Secret>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    remembered_owner: Option<String>,
    history: Vec<Entry>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    movement: Option<Movement>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    wallet_id: String,
    kind: Kind,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Movement {
    kind: Kind,
    stage: Stage,
    amount: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    fee: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    receive: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    wallet_id: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    owner: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    withdrawal_id: Option<u64>,
}

fn finished(stage: Stage) -> bool {
    matches!(stage, Stage::Confirmed | Stage::Cancelled)
}

fn order_reason(id: Option<&str>) -> String {
    id.and_then(|s| s.parse::<u64>().ok())
        .map_or_else(|| "exchange:order".into(), |n| format!("order:{n}"))
}

impl TryFrom<&funding::Movement> for Movement {
    type Error = String;
    fn try_from(src: &funding::Movement) -> Result<Self, String> {
        if src.preparing || !finished(src.stage) {
            let id = src
                .wallet_id
                .as_deref()
                .filter(|s| is_lower_hex(s, 32))
                .unwrap_or("movement");
            return Err(format!("exchange:{id}"));
        }
        let nano = |amount| funding::nano(amount).ok_or(INVALID);
        Ok(Self {
            kind: src.kind,
            stage: src.stage,
            amount: nano(src.amount)?,
            fee: src.fee.map(nano).transpose()?,
            receive: src.receive.map(nano).transpose()?,
            wallet_id: src.wallet_id.clone(),
            owner: src.owner.clone(),
            withdrawal_id: src.withdrawal_id,
        })
    }
}

impl Service {
    /// The exchange part of a transfer file. `without`: the owner confirmed a
    /// file without it. That counts only for a state which cannot be read at
    /// all, as after a move without its guard: no later opening would read it
    /// either. The state itself is left as it is, and a known pending
    /// operation still refuses.
    pub(crate) fn transfer_section(&self, without: bool) -> Result<Option<ExchangeSnapshot>, String> {
        if !self.damaged {
            return self.transfer_snapshot().map(Some);
        }
        // Known only when the storage failed after a good opening.
        ExchangeSnapshot::from_saved(&self.saved)?;
        let file = self.file.as_ref().ok_or(INVALID)?;
        match file.check_readable::<Saved>() {
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                if without { Ok(None) } else { Err(UNREADABLE.into()) }
            }
            // The next opening may read it: a busy file, or a write to finish.
            _ => Err(INVALID.into()),
        }
    }

    fn transfer_snapshot(&self) -> Result<ExchangeSnapshot, String> {
        if self.damaged {
            return Err(INVALID.into());
        }
        if self.work.is_some_and(|work| {
            work.funding()
                || matches!(
                    work,
                    Work::Order | Work::OrderCancel | Work::Login(_) | Work::Logout | Work::Restore
                )
        }) {
            return Err("exchange:active".into());
        }
        let pending_refresh =
            self.orders.is_none() || self.reread_orders || matches!(self.work, Some(Work::Orders));
        let just_placed = self.placed.as_ref().is_some_and(|p| {
            p.get("state").and_then(Value::as_str) == Some("placed")
                && p.get("resting")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<Amount>().ok())
                    .is_none_or(Amount::is_positive)
        });
        if pending_refresh && just_placed {
            return Err(order_reason(
                self.placed.as_ref().and_then(|p| p.get("id")?.as_str()),
            ));
        }
        if let Some(list) = &self.orders {
            let rows = list
                .get("list")
                .and_then(Value::as_array)
                .ok_or("exchange:order")?;
            if let Some(first) = rows.first() {
                return Err(order_reason(first.get("id").and_then(Value::as_str)));
            }
        }
        let snapshot = ExchangeSnapshot::from_saved(&self.saved)?;
        self.file
            .as_ref()
            .ok_or(INVALID)?
            .check_current(&self.saved)
            .map_err(|_| INVALID)?;
        Ok(snapshot)
    }
}

impl ExchangeSnapshot {
    fn from_saved(src: &Saved) -> Result<Self, String> {
        if let Some(sent) = &src.pending_order {
            return Err(order_reason(sent.exchange_id.as_deref()));
        }
        if src.by_tor.iter().any(|one| one.holds_transfer(now())) {
            return Err("exchange:active".into());
        }
        let movement = src.movement.as_ref().map(Movement::try_from).transpose()?;
        // Older files have a map without an order. Match Saved::remember's
        // deterministic fallback only for these, never discard a partial list.
        let ids: Vec<_> = if src.history_order.is_empty() {
            src.history.keys().collect()
        } else {
            src.history_order.iter().collect()
        };
        if ids.len() != src.history.len() {
            return Err(INVALID.into());
        }
        let history = ids
            .into_iter()
            .map(|id| {
                let kind = *src.history.get(id).ok_or(INVALID)?;
                Ok(Entry {
                    wallet_id: id.clone(),
                    kind,
                })
            })
            .collect::<Result<Vec<_>, &'static str>>()?;
        let result = Self {
            enabled: src.enabled,
            token: src
                .token
                .as_ref()
                .map(|secret| Secret::new(secret.expose().into())),
            remembered_owner: src.remembered_owner.clone(),
            history,
            movement,
        };
        result.validate()?;
        Ok(result)
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        let mut seen = BTreeSet::new();
        if self.history.len() > 1000
            || self
                .history
                .iter()
                .any(|entry| !is_lower_hex(&entry.wallet_id, 32) || !seen.insert(&entry.wallet_id))
            || self.token.as_ref().is_some_and(|token| {
                let text = token.expose();
                text.is_empty() || text.len() > 8192 || text.chars().any(char::is_control)
            })
            || self
                .remembered_owner
                .as_deref()
                .is_some_and(|id| !is_lower_hex(id, 64))
            || self.movement.as_ref().is_some_and(|item| {
                !finished(item.stage)
                    || item.amount == 0
                    || item.owner.as_deref().is_some_and(|id| !is_lower_hex(id, 64))
                    || item.wallet_id.as_deref().is_some_and(|id| !is_lower_hex(id, 32))
                    || (item.kind == Kind::Deposit && item.withdrawal_id.is_some())
            })
        {
            return Err(INVALID.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Service {
        pub(crate) fn seed_transfer_test(&mut self) -> Result<(), String> {
            let mut saved = Saved {
                token: Some(Secret::new("local-test-token".into())),
                ..Saved::default()
            };
            saved.history.insert("01".repeat(16), Kind::Withdrawal);
            self.save(saved).map_err(|_| INVALID.to_string())
        }

        pub(crate) fn pending_transfer_test(&mut self) -> Result<(), String> {
            let saved = Saved {
                pending_order: Some(SentOrder {
                    owner: "cd".repeat(32),
                    submitted_at: 1,
                    order: LimitOrder {
                        market: "GRIN-USDT".into(),
                        side: Side::Buy,
                        price: "1".parse().map_err(|_| INVALID)?,
                        qty: "2".parse().map_err(|_| INVALID)?,
                    },
                    exchange_id: None,
                }),
                ..Saved::default()
            };
            self.save(saved).map_err(|_| INVALID.to_string())
        }
    }

    #[test]
    fn transfer_blocks_pending_and_known_open_orders() -> crate::checked::TestResult {
        use crate::checked::Checked;
        let (_home, places, secrets) =
            crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        assert!(service.transfer_snapshot().is_ok());
        service.work = Some(Work::OrderCancel);
        assert_eq!(
            service.transfer_snapshot().err().as_deref(),
            Some("exchange:active")
        );
        service.work = None;
        service.orders = Some(json!({"list":[{"id":"42"}]}));
        assert_eq!(
            service.transfer_snapshot().err().as_deref(),
            Some("order:42")
        );
        assert_eq!(order_reason(Some("not-an-id")), "exchange:order");
        service.orders = None;
        service.placed = Some(json!({"state":"placed","resting":"0.1"}));
        assert_eq!(
            service.transfer_snapshot().err().as_deref(),
            Some("exchange:order")
        );
        service.orders = Some(json!({"list":[]}));
        assert!(service.transfer_snapshot().is_ok());
        service.saved.pending_order = Some(SentOrder {
            owner: "cd".repeat(32),
            submitted_at: 1,
            order: LimitOrder {
                market: "GRIN-USDT".into(),
                side: Side::Buy,
                price: "1".parse().checked()?,
                qty: "2".parse().checked()?,
            },
            exchange_id: None,
        });
        assert_eq!(
            service.transfer_snapshot().err().as_deref(),
            Some("exchange:order")
        );
        Ok(())
    }

    #[test]
    fn only_an_unreadable_exchange_can_be_left_out_of_a_transfer() -> crate::checked::TestResult {
        use crate::checked::Checked;
        let (_home, places, secrets) =
            crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.pending_transfer_test()?;
        for without in [false, true] {
            assert_eq!(service.transfer_section(without).err().as_deref(), Some("exchange:order"));
        }
        // a failed write keeps what is known of the order
        service.damaged = true;
        assert_eq!(service.transfer_section(true).err().as_deref(), Some("exchange:order"));
        service.damaged = false;
        service.seed_transfer_test()?;
        assert!(service.transfer_section(true)?.is_some(), "a good state is never left out");
        service.damaged = true;
        assert_eq!(service.transfer_section(true).err().as_deref(), Some(INVALID), "the next opening reads it");
        let file = service.file.as_ref().checked()?;
        let state = file.directory().join("state.bin");
        let witness = file.witness.directory().join("state.bin");
        drop(service);
        let before = std::fs::read(&state).checked()?;
        std::fs::remove_file(&witness).checked()?;
        let moved = Service::new(&places, &secrets);
        assert!(moved.damaged);
        assert_eq!(moved.transfer_section(false).err().as_deref(), Some(UNREADABLE));
        assert!(moved.transfer_section(true)?.is_none());
        assert!(std::fs::read(&state).checked()? == before && !witness.exists(), "nothing is pinned again");
        Ok(())
    }

    #[test]
    fn transfer_rejects_all_nonterminal_movements_and_uncommitted_preparation() -> Result<(), String>
    {
        for stage in [
            Stage::Starting,
            Stage::Offered,
            Stage::AwaitingChain,
            Stage::Submitted,
            Stage::Unknown,
            Stage::Confirmed,
            Stage::Cancelled,
        ] {
            let mut src = funding::Movement {
                stage,
                kind: Kind::Deposit,
                amount: funding::amount(101).ok_or("amount")?,
                fee: None,
                receive: None,
                wallet_id: Some("cd".repeat(16)),
                owner: None,
                withdrawal_id: None,
                preparing: false,
                unsigned_expires: None,
            };
            assert_eq!(
                Movement::try_from(&src).is_ok(),
                matches!(stage, Stage::Confirmed | Stage::Cancelled)
            );
            src.preparing = true;
            assert!(Movement::try_from(&src).is_err());
        }
        Ok(())
    }

    #[test]
    fn transfer_keeps_legacy_history_and_rejects_duplicates() -> Result<(), String> {
        let mut src = Saved {
            token: Some(Secret::new("fixture".into())),
            ..Saved::default()
        };
        src.history.insert("01".repeat(16), Kind::Withdrawal);
        src.history.insert("02".repeat(16), Kind::Deposit);
        let encoded =
            serde_json::to_string(&ExchangeSnapshot::from_saved(&src)?).map_err(|_| INVALID)?;
        assert!(!encoded.contains("direct_allowed"));
        let mut snapshot: ExchangeSnapshot = serde_json::from_str(&encoded).map_err(|_| INVALID)?;
        snapshot.validate()?;
        assert_eq!(snapshot.history.len(), 2);
        assert!(snapshot
            .token
            .as_ref()
            .is_some_and(|v| v.expose() == "fixture"));
        snapshot.history.push(Entry {
            wallet_id: "01".repeat(16),
            kind: Kind::Deposit,
        });
        assert!(snapshot.validate().is_err());
        Ok(())
    }
}
