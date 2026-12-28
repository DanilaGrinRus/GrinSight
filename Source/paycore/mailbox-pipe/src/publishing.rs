//! One in-flight IPC command, without a second queue or a second writer.
use super::{published, wire, PipeMailbox, Published};
use fly_paycore_pipe_link::Exchange;
use std::collections::VecDeque;
use std::time::Duration;

type Key = (u8, [u8; 32]);
const FIRST_WAIT: Duration = Duration::from_millis(25);
// Completed chat/answer results have no payload. A contact may have been
// deleted or a temporary signal expired before the caller asks again.
const MAX_RESULTS: usize = 1024;

#[derive(Default)]
pub(super) struct Split {
    active: Option<Key>,
    payment: Option<([u8; 32], Published)>,
    results: VecDeque<(Key, Option<Published>)>,
    stored: Option<([u8; 32], Option<u64>)>,
}

impl Split {
    pub(super) fn payment(&self) -> Option<[u8; 32]> {
        self.payment.map(|(id, _)| id)
            .or_else(|| self.active.filter(|(tag, _)| *tag == wire::PUBLISH).map(|(_, id)| id))
    }

    fn take(&mut self, key: Key) -> Option<Option<Published>> {
        if key.0 == wire::PUBLISH {
            if self.payment.is_some_and(|(id, _)| id == key.1) {
                return self.payment.take().map(|(_, result)| Some(result));
            }
            return None;
        }
        let at = self.results.iter().position(|(target, _)| *target == key)?;
        self.results.remove(at).map(|(_, response)| response)
    }
}

impl PipeMailbox {
    /// Opt into short publication polls on a live wallet's profile worker.
    pub fn split_publications(&mut self) {
        self.publishing.get_or_insert_with(Box::default);
    }

    /// Reap a finished command without waiting. False means the channel is
    /// still occupied or disconnected. The original IPC deadline is fixed.
    pub fn poll_publication(&mut self) -> bool {
        self.advance_offer(Duration::ZERO)
    }

    /// Local storage confirmed before handing this reply to a relay.
    /// Never infer durability from the pending status of a network call.
    pub fn stored_during_publication(&self, id: &[u8; 32]) -> Option<(bool, Option<u64>)> {
        self.publishing.as_ref()?.stored.filter(|(saved, _)| saved == id)
            .map(|(_, deadline)| (true, deadline))
    }

    pub(super) fn send_stored(&mut self, id: &[u8; 32], deadline: Option<u64>) -> Published {
        let result = self.offer(wire::RESEND, *id, id).unwrap_or(Published::Busy);
        if let Some(split) = self.publishing.as_mut() {
            if split.active == Some((wire::RESEND, *id)) {
                split.stored = Some((*id, deadline));
            }
        }
        result
    }

    fn advance_offer(&mut self, wait: Duration) -> bool {
        let Some(split) = self.publishing.as_mut() else { return self.link.alive() };
        let Some(key) = split.active else { return self.link.alive() };
        let Exchange::Complete(answer) = self.link.wait_exchange(wait) else { return false };
        split.active = None;
        split.stored = None;
        let result = match answer {
            Some((wire::NO_REPLY, body)) if key.0 == wire::RESEND && body.is_empty() => None,
            Some((wire::PUBLISHED, body)) => match body.as_slice() {
                [one] => match published(*one) {
                    Some(answer) => Some(answer),
                    None => return self.confused(false),
                },
                _ => return self.confused(false),
            },
            _ => return self.confused(false),
        };
        if key.0 == wire::PUBLISH {
            split.payment = result.map(|outcome| (key.1, outcome));
        } else {
            if split.results.len() >= MAX_RESULTS { split.results.pop_front(); }
            split.results.push_back((key, result));
        }
        true
    }

    pub(super) fn offer(&mut self, tag: u8, id: [u8; 32], payload: &[u8]) -> Option<Published> {
        let key = (tag, id);
        let idle = self.poll_publication();
        let Some(split) = self.publishing.as_mut() else { return Some(Published::Busy) };
        if let Some(result) = split.take(key) { return result; }
        if !idle || (tag == wire::PUBLISH && split.payment.is_some()) {
            return Some(Published::Busy);
        }
        if !self.link.begin_exchange(tag, payload, self.timeout) {
            return Some(Published::Busy);
        }
        split.active = Some(key);
        self.advance_offer(FIRST_WAIT);
        self.publishing.as_mut().and_then(|s| s.take(key)).unwrap_or(Some(Published::Busy))
    }

    pub(super) fn stop_offer(&mut self, id: &[u8; 32]) -> Option<Published> {
        self.poll_publication();
        let split = self.publishing.as_mut()?;
        let key = (wire::PUBLISH, *id);
        if split.active == Some(key) {
            self.link.hang_up();
            split.active = None;
        }
        split.take(key).flatten()
    }

    pub(super) fn stop_resend(&mut self, incoming: &[u8; 32]) {
        self.poll_publication();
        let Some(split) = self.publishing.as_mut() else { return };
        let key = (wire::RESEND, *incoming);
        if split.active == Some(key) {
            self.link.hang_up();
            split.active = None;
            split.stored = None;
        }
        split.take(key);
    }
}

impl Drop for PipeMailbox {
    fn drop(&mut self) {
        // Do not give an ongoing publication the normal graceful shutdown
        // interval after a revocation, route change or profile lock.
        if self.publishing.as_ref().is_some_and(|s| s.active.is_some()) {
            self.link.hang_up();
        }
    }
}
