//! Optional outbound-only boundary requests. Reuse the current explicit
//! source list, route and transfer budget, never the Grin peer roster.
use super::{client, wire, Session};
use crate::net::Route;
use std::{
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Permission {
    sources: Vec<String>,
    revoked: Arc<AtomicBool>,
}
impl Permission {
    pub(super) fn replace(&mut self, sources: Vec<String>) {
        self.revoked.store(true, Ordering::Release);
        *self = Self {
            sources,
            ..Self::default()
        };
    }
}

pub(in crate::node) struct Fetch {
    stop: Arc<AtomicBool>,
    revoked: Arc<AtomicBool>,
    worker: Option<JoinHandle<io::Result<wire::BoundaryReply>>>,
}
impl Drop for Fetch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl Fetch {
    pub(in crate::node) fn revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }
    pub(in crate::node) fn poll(&mut self) -> Option<io::Result<wire::BoundaryReply>> {
        if self.revoked() {
            self.stop.store(true, Ordering::Release);
            return Some(Err(io::ErrorKind::Interrupted.into()));
        }
        if !self.worker.as_ref()?.is_finished() {
            return None;
        }
        Some(
            self.worker
                .take()?
                .join()
                .unwrap_or_else(|_| Err(io::ErrorKind::Interrupted.into())),
        )
    }
}

impl Session {
    pub(in crate::node) fn request_boundary(
        &self,
        route: &Route,
        context: [u8; 32],
        coords: [u64; 5],
        ordinal: usize,
    ) -> Option<Fetch> {
        if !matches!(self.mode, Some("receive" | "share"))
            || self.edge.sources.is_empty()
            || self.edge.revoked.load(Ordering::Acquire)
            || ordinal >= 4
        {
            return None;
        }
        let sources = self.edge.sources.clone();
        let route = route.clone();
        let traffic = self.traffic.clone();
        let revoked = self.edge.revoked.clone();
        let off = revoked.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let worker = std::thread::Builder::new()
            .name("m6-boundary".into())
            .spawn(move || {
                let end = crate::node::later(Instant::now(), Duration::from_secs(12));
                let allowed = || !off.load(Ordering::Acquire) && !cancel.load(Ordering::Acquire);
                if !allowed() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let names = client::discover(&sources, &route, cancel.clone(), end, &traffic);
                let source = names.get(ordinal).ok_or(io::ErrorKind::NotFound)?;
                wire::fetch_boundary(
                    source,
                    context,
                    coords,
                    |name, within| {
                        if !allowed() {
                            return Err(io::ErrorKind::Interrupted.into());
                        }
                        client::connect(&route, name, within, &cancel)
                    },
                    &cancel,
                    &traffic,
                    end,
                )
            })
            .ok()?;
        Some(Fetch {
            stop,
            revoked,
            worker: Some(worker),
        })
    }
}
