//! Use only the current history snapshot. A reorg can take a payment out
//! of a block again, and a relay receipt never proves recipient delivery.
use super::{IncomingRow, SendRow, SigningWait};
pub(super) use crate::ui::PaymentPhase as Phase;

pub(super) fn outgoing(
    row: &SendRow,
    tor_failed: bool,
    catching_up: bool,
    signing_wait: SigningWait,
) -> Phase {
    match row.state.as_str() {
        "cancelled" => Phase::Cancelled,
        "confirmed" if catching_up && !row.settled => Phase::Syncing,
        "confirmed" => Phase::Recorded,
        _ if row.kernel_history_uncovered || row.replaced_by.is_some() => Phase::Review,
        "prepared" if row.session_expired || row.locked => Phase::Review,
        "prepared" if row.manual_reply => Phase::Sign,
        "prepared" if row.held && signing_wait != SigningWait::Ready => Phase::Syncing,
        "prepared" if row.held => Phase::Signing,
        "prepared" if tor_failed => Phase::TorFailed,
        // The wire names cover both Nostr and GlauxMail. They do not identify
        // a specific route, and the contact may have changed routes since.
        "prepared" => match row.delivery.as_deref() {
            Some("expired") => Phase::Review,
            Some("relay_accepted") => Phase::Relayed,
            Some("queued" | "waiting_relay" | "queue_busy" | "queue_full") => Phase::Queued,
            _ => Phase::Reply,
        },
        "awaiting_chain" => Phase::Syncing,
        // For invoices the issuer completes the transaction.
        "finalized" if row.invoice => Phase::Issuer,
        "finalized" if row.broadcast_accepted => Phase::Accepted,
        "finalized" => Phase::Broadcast,
        _ => Phase::Review,
    }
}

pub(super) fn incoming(row: &IncomingRow, catching_up: bool) -> Phase {
    if row.in_chain() {
        return if catching_up && !row.settled {
            Phase::Syncing
        } else if row.status == "confirmed" || row.found_settled {
            Phase::Recorded
        } else {
            Phase::Confirming
        };
    }
    if row.signature_unknown || row.session_expired {
        Phase::Review
    } else if row.key_reused {
        Phase::Cancelled
    } else if row.abandoned {
        Phase::Abandoned
    } else if row.rechecking {
        Phase::Syncing
    } else if row.invoice {
        Phase::Invoice
    } else if row.reply_kept {
        Phase::ReplySaved
    } else {
        Phase::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_signature_broadcast_and_reorg_are_distinct() {
        let phase = |row: &SendRow| outgoing(row, false, false, SigningWait::Ready);
        let mut row = SendRow {
            state: "prepared".into(),
            delivery: Some("queued".into()),
            ..Default::default()
        };
        assert_eq!(phase(&row), Phase::Queued);
        row.delivery = Some("relay_accepted".into());
        assert_eq!(phase(&row), Phase::Relayed);
        row.held = true;
        assert_eq!(phase(&row), Phase::Signing);
        row.manual_reply = true;
        assert_eq!(phase(&row), Phase::Sign);
        row.state = "finalized".into();
        assert_eq!(phase(&row), Phase::Broadcast);
        row.broadcast_accepted = true;
        assert_eq!(phase(&row), Phase::Accepted);
        row.state = "confirmed".into();
        row.kernel_height = Some(100);
        assert_eq!(phase(&row), Phase::Recorded);
        assert_eq!(outgoing(&row, false, true, SigningWait::Ready), Phase::Syncing);
        row.kernel_height = None;
        row.state = "finalized".into();
        row.broadcast_accepted = false;
        assert_eq!(phase(&row), Phase::Broadcast);
        row.invoice = true;
        assert_eq!(phase(&row), Phase::Issuer);
        row.state = "unknown".into();
        assert_eq!(phase(&row), Phase::Review);
        row.state = "cancelled".into();
        assert_eq!(phase(&row), Phase::Cancelled);
    }

    #[test]
    fn a_delivery_timeout_is_not_a_pending_reply() {
        let mut row = SendRow {
            state: "prepared".into(),
            delivery: Some("expired".into()),
            ..Default::default()
        };
        let phase = |row: &SendRow| outgoing(row, false, false, SigningWait::Ready);
        assert_eq!(phase(&row), Phase::Review);
        row.manual_reply = true;
        assert_eq!(phase(&row), Phase::Sign, "an actual reply wins over the delivery timeout");
    }

    #[test]
    fn chain_evidence_overrides_an_abandoned_receive() {
        let mut row = IncomingRow { reply_kept: true, ..Default::default() };
        assert_eq!(incoming(&row, false), Phase::ReplySaved);
        row.abandoned = true;
        assert_eq!(incoming(&row, false), Phase::Abandoned);
        row.kernel_height = Some(101);
        row.status = "preliminary".into();
        assert_eq!(incoming(&row, false), Phase::Confirming);
        row.status = "confirmed".into();
        assert_eq!(incoming(&row, true), Phase::Syncing);
        assert_eq!(incoming(&row, false), Phase::Recorded);
        // found by the search for old outputs, its own block never seen
        row = IncomingRow { abandoned: true, reply_kept: true, status: "not_confirmed".into(), found_by: Some(120), ..Default::default() };
        assert_eq!(incoming(&row, false), Phase::Confirming);
        row.found_settled = true;
        assert_eq!(incoming(&row, true), Phase::Syncing);
        assert_eq!(incoming(&row, false), Phase::Recorded);
    }
}
