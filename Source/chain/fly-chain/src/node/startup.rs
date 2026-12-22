//! Keep the chain owner available for discovery while reading a saved archive.
use super::*;

pub(super) struct Replay<'a> {
    inbox: &'a Receiver<Event>,
    stop: &'a AtomicBool,
    // Never skip over a queued command, a header or any other chain mutation.
    pub(super) pending: Option<Event>,
}

impl<'a> Replay<'a> {
    pub(super) fn new(inbox: &'a Receiver<Event>, stop: &'a AtomicBool) -> Self {
        Self { inbox, stop, pending: None }
    }

    fn can_service(event: &Event) -> bool {
        match event {
            Event::Resolved { .. } | Event::Connected { .. } => true,
            Event::CheckpointControl { request, .. } =>
                serde_json::from_str::<serde_json::Value>(request).is_ok_and(|data| {
                    data["action"] == "status" && data["wallet_ready_at"].is_null()
                }),
            _ => false,
        }
    }

    fn next(&mut self, finished: impl Fn() -> bool) -> Option<Event> {
        while self.pending.is_none() && !self.stop.load(Ordering::Relaxed) && !finished() {
            match self.inbox.recv_timeout(Duration::from_millis(10)) {
                Ok(event) if Self::can_service(&event) => return Some(event),
                Ok(event) => self.pending = Some(event),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        None
    }

    pub(super) fn open(&mut self, node: &mut Node, dir: &Path, header: &BlockHeader) -> Result<Fetch, StoreError> {
        let net = node.chain.net();
        thread::scope(|scope| {
            let worker = thread::Builder::new().name("fly-chain-archive".into()).spawn_scoped(scope, || {
                net.enter();
                Fetch::open(dir, header.clone(), false)
            });
            let Ok(worker) = worker else {
                return Fetch::open(dir, header.clone(), false);
            };
            while let Some(event) = self.next(|| worker.is_finished()) {
                let resolved = matches!(event, Event::Resolved { .. });
                let peers = node.links.len();
                node.handle(event);
                if node.links.len() != peers {
                    node.publish();
                }
                if resolved && !self.stop.load(Ordering::Relaxed) {
                    let busy = node.candidates.iter().filter(|c| c.state != Try::Idle).count();
                    let slots = TARGET_PEERS.saturating_sub(busy);
                    let now = Instant::now();
                    for addr in node.book.select(&node.candidates, now, false, slots) {
                        if node.book.permitted(addr, &node.route) {
                            node.connect(addr);
                        }
                    }
                }
            }
            worker.join().unwrap_or_else(|error| std::panic::resume_unwind(error))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    fn request(json: &str) -> Event {
        Event::CheckpointControl { request: json.into(), reply: sync_channel(1).0 }
    }

    #[test]
    fn only_read_status_is_serviced_before_state_is_verified() {
        assert!(Replay::can_service(&request(r#"{"action":"status"}"#)));
        for body in [
            r#"{"action":"import_zerorisk"}"#,
            r#"{"action":"status","wallet_ready_at":[123,[]]}"#,
            r#"{"action":"export"}"#,
            "bad json",
        ] {
            assert!(!Replay::can_service(&request(body)));
        }
    }

    #[test]
    fn commands_keep_order_across_archive_open_and_shutdown() {
        let (tx, rx) = sync_channel(3);
        let stop = AtomicBool::new(false);
        let mut replay = Replay::new(&rx, &stop);
        let status = r#"{"action":"status"}"#;
        tx.send(request(status)).unwrap();
        tx.send(Event::Tor { off: true, reply: sync_channel(1).0 }).unwrap();
        tx.send(request(status)).unwrap();
        assert!(replay.next(|| true).is_none());
        assert!(matches!(replay.next(|| false), Some(Event::CheckpointControl { .. })));
        assert!(replay.next(|| false).is_none());
        assert!(replay.next(|| false).is_none());
        assert!(matches!(replay.pending.take(), Some(Event::Tor { off: true, .. })));
        stop.store(true, Ordering::Relaxed);
        assert!(replay.next(|| false).is_none());
        assert!(matches!(rx.try_recv(), Ok(Event::CheckpointControl { .. })));
    }
}
