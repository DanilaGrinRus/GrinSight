//! Only direct, public catalogs race. File transfers, verification and cache
//! decisions always stay on the single owner of the round.
use super::{
    check, AtomicBool, Duration, Instant, Offer, Ordering, Peer, TcpStream, Traffic,
    MAX_CONNECTIONS, MAX_SOURCES, POLL,
};
use std::{
    collections::VecDeque,
    io,
    net::{IpAddr, SocketAddr},
    sync::{mpsc, Arc},
    thread,
};

type Connect = dyn Fn(&str, Duration, &AtomicBool) -> io::Result<TcpStream> + Send + Sync;
type Answer = (String, Duration, io::Result<Offer>);

pub(in crate::node::gszkr) struct Round {
    pub(super) end: Instant,
    direct: Option<Arc<Connect>>,
    pub(in crate::node::gszkr) cancel_probes: Arc<AtomicBool>,
}

impl Round {
    #[cfg(test)]
    pub(in crate::node::gszkr) fn has_direct_probe(&self) -> bool {
        self.direct.is_some()
    }

    pub(in crate::node::gszkr) fn serial(end: Instant) -> Self {
        Self {
            end,
            direct: None,
            cancel_probes: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(in crate::node::gszkr) fn direct(
        end: Instant,
        connect: impl Fn(&str, Duration, &AtomicBool) -> io::Result<TcpStream> + Send + Sync + 'static,
    ) -> Self {
        Self {
            direct: Some(Arc::new(connect)),
            ..Self::serial(end)
        }
    }
}

#[derive(PartialEq)]
enum Prefix {
    V4([u8; 3]),
    V6([u16; 3]),
}

fn public_prefix(source: &str) -> Option<Prefix> {
    let ip = source.parse::<SocketAddr>().ok()?.ip().to_canonical();
    if !fly_chain_tor::public(ip) {
        return None;
    }
    Some(match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            Prefix::V4([a, b, c])
        }
        IpAddr::V6(v) => {
            let [a, b, c, ..] = v.segments();
            Prefix::V6([a, b, c])
        }
    })
}

fn canonical(source: &str) -> String {
    match source.parse::<SocketAddr>() {
        Ok(addr) if addr.ip().to_canonical() != addr.ip() => {
            SocketAddr::new(addr.ip().to_canonical(), addr.port()).to_string()
        }
        // Preserve the scope ID of explicitly approved link-local addresses.
        Ok(addr) => addr.to_string(),
        Err(_) => source.to_owned(),
    }
}

// The resolver yields up to eight results per approved name. Rank only
// canonical candidates, then admit distinct public prefixes before backups.
// Explicit LAN, loopback and onion addresses are exempt from prefix quotas.
pub(in crate::node::gszkr) fn ordered(sources: &[String], traffic: &Traffic) -> Vec<String> {
    let mut unique = Vec::new();
    for source in sources.iter().take(MAX_SOURCES * MAX_SOURCES) {
        if source.is_empty() || source.len() > 255 {
            continue;
        }
        let name = canonical(source);
        if !unique.contains(&name) {
            unique.push(name);
        }
    }
    let mut ranked: Vec<_> = unique.iter().collect();
    traffic.prioritize(&mut ranked);
    let mut first = Vec::new();
    let mut backups = Vec::new();
    let mut prefixes = Vec::new();
    let mut repeated = Vec::new();
    for name in ranked {
        if let Some(key) = public_prefix(name) {
            if prefixes.contains(&key) {
                if !repeated.contains(&key) {
                    repeated.push(key);
                    backups.push(name.clone());
                }
                continue;
            }
            prefixes.push(key);
        }
        first.push(name.clone());
        if first.len() == MAX_SOURCES {
            break;
        }
    }
    first.into_iter().chain(backups).take(MAX_SOURCES).collect()
}

pub(super) struct Probes<'a> {
    round: Round,
    traffic: &'a Traffic,
    queue: VecDeque<String>,
    send: mpsc::Sender<Answer>,
    answers: mpsc::Receiver<Answer>,
    pending: usize,
}

impl Drop for Probes<'_> {
    fn drop(&mut self) {
        self.round.cancel_probes.store(true, Ordering::Release);
    }
}

impl<'a> Probes<'a> {
    pub(super) fn new(round: Round, sources: &[String], traffic: &'a Traffic) -> Self {
        let (send, answers) = mpsc::channel();
        Self {
            round,
            traffic,
            queue: ordered(sources.get(..MAX_SOURCES).unwrap_or(sources), traffic).into(),
            send,
            answers,
            pending: 0,
        }
    }

    pub(super) fn next(
        &mut self,
        stop: &AtomicBool,
        dial: &mut impl FnMut(&str, Duration) -> io::Result<TcpStream>,
    ) -> io::Result<Option<Answer>> {
        let end = self.round.end;
        check(stop, end)?;
        while self.pending < MAX_CONNECTIONS {
            let Some(source) = self.queue.front() else {
                break;
            };
            let Some(connect) = self
                .round
                .direct
                .as_ref()
                .filter(|_| public_prefix(source).is_some())
            else {
                if self.pending > 0 {
                    break;
                }
                let since = Instant::now();
                let answer = Peer {
                    source,
                    dial,
                    stop,
                    traffic: self.traffic,
                    end,
                }
                .probe();
                return Ok(Some((
                    self.queue
                        .pop_front()
                        .ok_or_else(|| io::Error::other("GSZKR empty queue"))?,
                    since.elapsed(),
                    answer,
                )));
            };
            check(stop, end)?;
            let source = source.clone();
            let send = self.send.clone();
            let traffic = self.traffic.clone();
            let connect = connect.clone();
            let cancel = self.round.cancel_probes.clone();
            let started = thread::Builder::new()
                .name("gszkr-catalog".into())
                .spawn(move || {
                    let since = Instant::now();
                    let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        Peer {
                            source: &source,
                            dial: |name: &str, within| connect(name, within, &cancel),
                            stop: &cancel,
                            traffic: &traffic,
                            end,
                        }
                        .probe()
                    }))
                    .unwrap_or_else(|_| Err(io::Error::other("GSZKR catalog task failed")));
                    // Results belong only to this round. No cache or policy callback
                    // survives cancellation, even if a native connect finishes late.
                    let _ = send.send((source, since.elapsed(), answer));
                });
            if let Err(e) = started {
                if self.pending == 0 {
                    return Err(e);
                }
                break;
            }
            self.queue.pop_front();
            self.pending = self.pending.saturating_add(1);
        }
        if self.pending == 0 {
            return Ok(None);
        }
        loop {
            check(stop, end)?;
            match self
                .answers
                .recv_timeout(POLL.min(end.saturating_duration_since(Instant::now())))
            {
                Ok(result) => {
                    self.pending = self.pending.saturating_sub(1);
                    return Ok(Some(result));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::ErrorKind::BrokenPipe.into())
                }
            }
        }
    }
}
