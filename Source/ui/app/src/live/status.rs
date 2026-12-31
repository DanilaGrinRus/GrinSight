//! The one set of words for where a payment is. The feed, the conversation,
//! the card of a payment and its details all take them from here, so that a
//! payment is called the same everywhere. What is rare and needs care (an
//! unknown outcome, a broken exchange) keeps its own exact words in `live`.
use super::{fill, tr};

pub(super) fn sending() -> &'static str { tr("Being sent", "Отправляется") }
pub(super) fn awaits_reply() -> &'static str { tr("Waiting for a reply", "Ждём ответа") }
pub(super) fn no_reply() -> &'static str { tr("No reply came", "Ответа не было") }
/// Our answer is given; whether the money comes is up to the one who pays.
pub(super) fn awaits_sender() -> &'static str { tr("Waiting for the sender", "Ждём отправителя") }
pub(super) fn yours() -> &'static str { tr("Needs your decision", "Нужно ваше решение") }
pub(super) fn under_way() -> &'static str { tr("On its way", "В пути") }
pub(super) fn sent() -> &'static str { tr("Sent", "Отправлено") }
pub(super) fn received() -> &'static str { tr("Received", "Получено") }
pub(super) fn cancelled() -> &'static str { tr("Cancelled", "Отменён") }
/// In a block, and how deep is not known now.
pub(super) fn settling() -> &'static str { tr("Confirming", "Подтверждается") }

/// In a block that is not deep enough yet.
pub(super) fn confirming(have: u64, need: u64) -> String {
    let need = need.max(1);
    fill(tr("Confirming: {} of {}", "Подтверждается: {} из {}"),
        &[&crate::sync::spaced(have.min(need)), &crate::sync::spaced(need)])
}
