//! Independent of the contact list and of the payment and chat outboxes.
//! One task per configured chat relay. A slow relay holds at most one report
//! and the latest requested item, never a backlog of sends to old recipients.
use super::{Connecting, Connector, Keys, NostrMailbox, PublicKey, SharedNote};
use fly_nostr::nostr::contact_session::invitations::InvitationSession;
use fly_paycore_mailbox::{invitation_frame, Invitation, InvitationBatch, MAX_INVITATIONS};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

type Fingerprint = [u8; 32];

fn fingerprint((peer, text): &Invitation) -> Fingerprint {
    Sha256::new()
        .chain_update(peer)
        .chain_update(text.as_bytes())
        .finalize()
        .into()
}

struct Report {
    accepted: Option<Fingerprint>,
    incoming: Option<([u8; 32], String, u64)>,
}

struct Worker {
    task: JoinHandle<()>,
    request: watch::Sender<Option<Invitation>>,
    reports: mpsc::Receiver<Report>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub(super) struct Invitations {
    listening: bool,
    workers: BTreeMap<usize, Worker>,
    retry_at: BTreeMap<usize, (Instant, Duration)>,
    // Short-lived cross-relay deduplication. The host owns durable replay policy.
    seen: VecDeque<Fingerprint>,
    first: usize,
}

impl Invitations {
    pub(super) fn stop(&mut self) {
        self.workers.clear();
        self.retry_at.clear();
        self.seen.clear();
        self.listening = false;
    }
}

async fn run_relay(
    connect: Connecting,
    listen: bool,
    timeout: Duration,
    mut request: watch::Receiver<Option<Invitation>>,
    reports: mpsc::Sender<Report>,
) {
    let Ok(session) = connect.await else { return };
    let mut session = InvitationSession::new(session);
    let mut accepted = None;
    // Reserve first, so a repeated poll replaces the previous command until
    // the host has collected the result. Never repeat an acknowledged send.
    while let Ok(permit) = reports.reserve().await {
        if request.changed().await.is_err() {
            break;
        }
        let current = request.borrow_and_update().clone();
        let incoming = if listen {
            let Ok(next) = session.try_read().await else { break };
            next
        } else {
            None
        };
        if let Some(item) = current {
            let id = fingerprint(&item);
            if accepted != Some(id) {
                let Ok(recipient) = PublicKey::from_slice(&item.0) else {
                    break;
                };
                let ok = session.send(recipient, &item.1, timeout).await.unwrap_or(false);
                accepted = ok.then_some(id);
            }
        } else {
            accepted = None;
        }
        permit.send(Report { accepted, incoming });
    }
}

impl<C: Connector> NostrMailbox<C> {
    pub(super) fn poll_invitations(
        &mut self,
        listen: bool,
        outgoing: Option<Invitation>,
    ) -> Result<InvitationBatch, String> {
        if !listen && outgoing.is_none() {
            self.invitations.stop();
            return Ok((false, vec![]));
        }
        if let Some((peer, text)) = outgoing.as_ref() {
            if !invitation_frame(text)
                || text.contains("BEGINSLATEPACK.")
                || PublicKey::from_slice(peer).is_err()
                || *peer == self.keys.public_key().to_bytes()
            {
                return Err("invalid conversation request".into());
            }
        }

        let state = &mut self.invitations;
        if listen != state.listening {
            state.stop();
            state.listening = listen;
        }
        let wanted = outgoing.as_ref().map(fingerprint);
        let mut accepted = false;
        let mut incoming = Vec::new();
        // Rotate to ensure a fifth relay still gets a turn on a busy inbox.
        let count = self.chat_relays.len();
        for &relay in self.chat_relays.iter().cycle().skip(state.first).take(count) {
            let Some(worker) = state.workers.get_mut(&relay) else {
                continue;
            };
            if incoming.len() < MAX_INVITATIONS {
                if let Ok(report) = worker.reports.try_recv() {
                    state.retry_at.remove(&relay);
                    accepted |= wanted.is_some() && report.accepted == wanted;
                    if let Some((sender, text, deadline)) = report.incoming {
                        let item = (sender, text);
                        let id = fingerprint(&item);
                        if listen
                            && deadline > ::nostr::prelude::Timestamp::now().as_secs()
                            && invitation_frame(&item.1)
                            && !state.seen.contains(&id)
                        {
                            if state.seen.len() >= 256 {
                                state.seen.pop_front();
                            }
                            state.seen.push_back(id);
                            incoming.push(item);
                        }
                    }
                }
            }
            if worker.task.is_finished() {
                state.workers.remove(&relay);
                let pause = state.retry_at.get(&relay).map_or(self.timing.reconnect, |(_, last)| {
                    last.saturating_mul(2).min(self.timing.reconnect_max)
                });
                if let Some(at) = Instant::now().checked_add(pause) {
                    state.retry_at.insert(relay, (at, pause));
                }
            }
        }
        state.first = state.first.saturating_add(1).checked_rem(count).unwrap_or_default();
        if accepted && !listen {
            state.stop();
            return Ok((true, vec![]));
        }
        for &relay in &self.chat_relays {
            if state.retry_at.get(&relay).is_some_and(|(at, _)| Instant::now() < *at) {
                continue;
            }
            let worker = state.workers.entry(relay).or_insert_with(|| {
                // Connector pins an expected peer locally. Its subscription
                // always targets our own key. This throwaway pin is never
                // advertised, stored as a contact or used as a signer.
                let pin = Keys::generate().public_key();
                let connect = self.connector.connect(&self.keys, pin, relay, SharedNote::default());
                let (request, rx) = watch::channel(None);
                let (tx, reports) = mpsc::channel(1);
                let task = self
                    .rt
                    .spawn(run_relay(connect, listen, self.timing.publish_timeout, rx, tx));
                Worker { task, request, reports }
            });
            worker
                .request
                .send_replace(if accepted { None } else { outgoing.clone() });
        }
        Ok((accepted, incoming))
    }
}
