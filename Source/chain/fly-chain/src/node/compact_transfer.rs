//! Explicit desktop opt-in. Dedicated compact endpoints never share a Grin
//! or a GSZKR socket. Ordinary PIBD remains available on any failure.
use super::Node;
use crate::net::Route;
use fly_chain_headers::{chain::sync_directory, hash_bytes, Net};
use fly_chain_state::{archive::State, compact};
use grin_core::core::BlockHeader;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
};
mod wire;

const CACHE: &str = "compact-v1.bin";

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn local(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    let len = usize::try_from(meta.len()).map_err(|_| invalid())?;
    if !meta.is_file() || len == 0 || len > limit {
        return Err(invalid());
    }
    let mut file = File::open(path)?;
    let mut bytes = vec![0u8; len];
    file.read_exact(&mut bytes)?;
    if file.read(&mut [0])? != 0 {
        return Err(invalid());
    }
    Ok(bytes)
}

pub(super) fn cached(dir: &Path, header: &BlockHeader) -> Option<State> {
    let bytes = local(&dir.join(CACHE), compact::MAX_BYTES).ok()?;
    compact::decode(header, &bytes, &|| false).ok()
}

#[derive(Default)]
struct Config {
    sources: Vec<SocketAddr>,
    share: Option<SocketAddr>,
}

impl Config {
    fn dedicated_sources(
        &self,
        ordinary: impl Iterator<Item = SocketAddr> + Clone,
    ) -> Vec<SocketAddr> {
        self.sources
            .iter()
            .copied()
            .filter(|source| {
                let is_same = |peer: SocketAddr| {
                    peer.port() == source.port()
                        && peer.ip().to_canonical() == source.ip().to_canonical()
                };
                !self.share.is_some_and(is_same) && !ordinary.clone().any(is_same)
            })
            .collect()
    }
}

fn parse(data: &[u8]) -> Option<Config> {
    let mut result = Config::default();
    for line in std::str::from_utf8(data).ok()?.lines() {
        let (mode, endpoint) = line.split_once(' ')?;
        let endpoint = endpoint.parse::<SocketAddr>().ok()?;
        let ip = endpoint.ip().to_canonical();
        if endpoint.port() < 1024
            || ip.is_unspecified()
            || ip.is_multicast()
            || ip == std::net::Ipv4Addr::BROADCAST
        {
            return None;
        }
        match mode {
            "receive" if result.sources.len() < 8 && !result.sources.contains(&endpoint) => {
                result.sources.push(endpoint)
            }
            "share" if result.share.is_none() => result.share = Some(endpoint),
            _ => return None,
        }
    }
    Some(result)
}

struct Candidate {
    state: State,
    size: u64,
    staged: Option<tempfile::NamedTempFile>,
}

fn acquire(
    dir: &Path,
    header: &BlockHeader,
    net: Net,
    route: &Route,
    sources: &[SocketAddr],
    stop: &AtomicBool,
) -> io::Result<Candidate> {
    net.enter();
    let cancelled = || stop.load(Ordering::Acquire);
    if let Ok(data) = local(&dir.join(CACHE), compact::MAX_BYTES) {
        if let Ok(state) = compact::decode(header, &data, &cancelled) {
            return Ok(Candidate {
                state,
                size: u64::try_from(data.len()).map_err(|_| invalid())?,
                staged: None,
            });
        }
    }
    let data = wire::fetch(route, sources, &wire::context(net, header)?, stop)?;
    let state = compact::decode(header, &data, &cancelled)?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged.write_all(&data)?;
    staged.as_file().sync_all()?;
    Ok(Candidate {
        state,
        size: u64::try_from(data.len()).map_err(|_| invalid())?,
        staged: Some(staged),
    })
}

fn share(
    dir: &Path,
    header: &BlockHeader,
    net: Net,
    listen: SocketAddr,
    stop: &AtomicBool,
) -> io::Result<()> {
    net.enter();
    let cancelled = || stop.load(Ordering::Acquire);
    let bytes = match local(&dir.join(CACHE), compact::MAX_BYTES) {
        Ok(data) if compact::decode(header, &data, &cancelled).is_ok() => data,
        _ => compact::pack_archive(dir, header, &cancelled)?,
    };
    if cancelled() {
        return Ok(());
    }
    let bundle = wire::Bundle::new(&wire::context(net, header)?, bytes)?;
    wire::serve(TcpListener::bind(listen)?, bundle, stop)
}

struct Worker<T> {
    stop: Arc<AtomicBool>,
    job: Option<JoinHandle<io::Result<T>>>,
}
impl<T> Drop for Worker<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl<T: Send + 'static> Worker<T> {
    fn spawn(task: impl FnOnce(&AtomicBool) -> io::Result<T> + Send + 'static) -> Option<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let job = thread::Builder::new()
            .name("compact-state".into())
            .spawn(move || task(&signal))
            .ok()?;
        Some(Self {
            stop,
            job: Some(job),
        })
    }
    fn busy(&self) -> bool {
        self.job.as_ref().is_some_and(|j| !j.is_finished())
    }
    fn finish(mut self) -> Option<T> {
        self.job.take()?.join().ok()?.ok()
    }
}

#[derive(PartialEq)]
struct Key {
    dir: PathBuf,
    net: Net,
    header: BlockHeader,
}

pub(super) struct Session {
    config: Config,
    requested: Option<Key>,
    download: Option<Worker<Candidate>>,
    offered: Option<Key>,
    upload: Option<Worker<()>>,
}

impl Session {
    pub(super) fn new(root: &Path) -> Self {
        let config = if cfg!(any(target_os = "android", target_os = "ios")) {
            Config::default()
        } else {
            local(&root.join("compact-v1.txt"), 2048)
                .ok()
                .and_then(|d| parse(&d))
                .unwrap_or_default()
        };
        Self {
            config,
            requested: None,
            download: None,
            offered: None,
            upload: None,
        }
    }
}

impl Node {
    fn compact_key(&self) -> Option<Key> {
        let fetch = self.fetch.as_ref()?;
        let header = fetch.header();
        if self.chain.switch_pending()
            || self.chain.hash_at(header.height) != Some(hash_bytes(header))
            || self.chain.header_at(header.height).ok()?? != *header
        {
            return None;
        }
        Some(Key {
            dir: fetch.directory().to_owned(),
            net: self.chain.net(),
            header: header.clone(),
        })
    }

    pub(super) fn maintain_compact_share(&mut self) {
        if self.compact.download.is_some()
            && (self.compact_key() != self.compact.requested
                || self
                    .fetch
                    .as_ref()
                    .is_none_or(|f| f.complete() || f.file_trouble() || f.fault()))
        {
            self.compact.download = None;
        }
        let Some(listen) = self.compact.config.share else {
            return;
        };
        let selected = self.at_tip()
            && self.fresh_selection(std::time::Instant::now()).is_some_and(|tip| {
                tip.height == self.chain.tip().height && tip.hash == self.chain.tip().hash
            });
        let key =
            if selected && !self.route.is_tor() && self.route.allowed(listen.ip().to_canonical()) {
                self.compact_key()
            } else {
                None
            };
        if self.compact.offered != key {
            self.compact.upload = None;
            if let Some(key) = key {
                let (dir, header, net) = (key.dir.clone(), key.header.clone(), key.net);
                self.compact.offered = Some(key);
                self.compact.upload =
                    Worker::spawn(move |stop| share(&dir, &header, net, listen, stop));
            } else {
                self.compact.offered = None;
            }
        }
    }

    // Called before the first ordinary request. The attempt never refreshes
    // itself on failure. A subsequent tick takes the existing PIBD path.
    pub(super) fn tend_compact(&mut self) -> bool {
        if self.compact.config.sources.is_empty()
            || self.fetch.as_ref().is_none_or(|f| {
                f.complete() || f.fault() || f.file_trouble() || f.progress().1 != 0
            })
        {
            return false;
        }
        let Some(key) = self.compact_key() else {
            return false;
        };
        if self.compact.requested.as_ref() != Some(&key) {
            let (dir, header, net) = (key.dir.clone(), key.header.clone(), key.net);
            let route = self.route.clone();
            // Discard accidental overlaps, including IPv4-mapped IPv6.
            // A connection to a known Grin peer must only speak Grin.
            let sources = self.compact.config.dedicated_sources(
                self.candidates
                    .iter()
                    .map(|peer| peer.addr)
                    .chain(self.links.iter().map(|link| link.addr)),
            );
            self.compact.requested = Some(key);
            self.compact.download =
                Worker::spawn(move |stop| acquire(&dir, &header, net, &route, &sources, stop));
            return self.compact.download.is_some();
        }
        if self.compact.download.as_ref().is_some_and(Worker::busy) {
            return true;
        }
        let Some(candidate) = self.compact.download.take().and_then(Worker::finish) else {
            return false;
        };
        if candidate.state.header != key.header {
            return false;
        }
        if let Some(file) = candidate.staged {
            if file.persist(key.dir.join(CACHE)).is_err() || sync_directory(&key.dir).is_err() {
                return false;
            }
        }
        self.fetch
            .as_mut()
            .is_some_and(|fetch| fetch.accept_compact(candidate.state, candidate.size))
    }
}

#[cfg(test)]
mod tests;
