//! Downloads the package of a release and checks it against the signed list
//! (ADR-081). It installs nothing, starts nothing and replaces no file of the
//! program: the owner does that. Called only when the owner asked for it.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use super::read_bridges;
use super::update::{regular, storage, Problem, Result, SIGNATURE, SUMS};
use fly_chain_headers::chain::redirected;
use fly_chain_tips::{
    ask::{
        release::{
            assets::{AssetError, AssetRequest},
            PRODUCT_VERSION as APP_VERSION,
        },
        v4_first,
    },
    Asker,
};
use fly_chain_tor::{own_program, Tor};
use fly_update::{self as signing, Asset, VerifiedAsset, MAX_ASSET_BYTES, MAX_SIGNATURE_BYTES, MAX_SUMS_BYTES};
use serde_json::{json, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    net::{SocketAddr, ToSocketAddrs},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant, SystemTime},
};
use tempfile::{NamedTempFile, TempDir};

const LOCK: &str = "download.lock";
const PART: &str = ".asset.part";
const IDENTITY: &str = ".asset.sha256";
const DNS_WAIT: Duration = Duration::from_secs(12);
const TOR_BOOT: Duration = Duration::from_secs(75);
const TOR_BRIDGE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(500);
/// A connection that breaks is gone on with by itself. Given up only after so
/// many in a row that brought nothing: about a minute of silence.
const IN_VAIN: u32 = 8;
/// How long all of it may take, with the new beginnings.
const WHOLE: Duration = Duration::from_secs(2 * 60 * 60);

type Sink<'a> = dyn FnMut(u64, u64, &[u8]) -> std::result::Result<(), AssetError> + 'a;

fn confirmed(active: &impl Fn() -> bool) -> Result<()> {
    if active() {
        Err(Problem::Cancelled)
    } else {
        Ok(())
    }
}

fn emit(event: Value) -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{event}")
        .and_then(|()| out.flush())
        .map_err(|_| Problem::Cancelled)
}

struct Update<'a> {
    directory: &'a Path,
    bridges: &'a Path,
    /// where Tor keeps its state: shared with the check for a
    /// new release, so that both use the same entry relays and directory
    tor: &'a Path,
    direct: bool,
    version: &'a str,
    asset: Asset,
}

fn options(args: &[String]) -> Result<Update<'_>> {
    let [_, directory, bridges, route, version, kind, tor] = args else { return Err(Problem::Refused) };
    // only the window's own folder for it: absolute and named `release-tor`
    if !Path::new(tor).is_absolute() || Path::new(tor).file_name().is_none_or(|name| name != "release-tor") {
        return Err(Problem::Refused);
    }
    let direct = match route.as_str() {
        "tor" => false,
        "direct" => true,
        _ => return Err(Problem::Refused),
    };
    let asset = Asset::parse_kind(kind).ok_or(Problem::Asset)?;
    if !matches!((signing::version(version), signing::version(APP_VERSION)), (Some(next), Some(current)) if next > current)
    {
        return Err(Problem::Version);
    }
    Ok(Update {
        direct,
        version,
        asset,
        directory: directory.as_ref(),
        bridges: bridges.as_ref(),
        tor: tor.as_ref(),
    })
}

enum Route {
    Tor(Arc<Tor>),
    Direct,
}

fn wait_for_route<T: Send + 'static>(
    name: &str,
    wait: Duration,
    cancelled: &impl Fn() -> bool,
    action: impl FnOnce() -> std::result::Result<T, AssetError> + Send + 'static,
) -> std::result::Result<T, AssetError> {
    if cancelled() {
        return Err(AssetError::Cancelled);
    }
    let deadline = Instant::now()
        .checked_add(wait)
        .ok_or(AssetError::Network)?;
    let (send, get) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let _ = send.send(action());
        })
        .map_err(|_| AssetError::Network)?;
    loop {
        if cancelled() {
            return Err(AssetError::Cancelled);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(AssetError::Network);
        }
        match get.recv_timeout(left.min(POLL)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(AssetError::Network),
        }
    }
}

impl Route {
    fn begin(config: &Update<'_>, cancelled: &impl Fn() -> bool) -> Result<Self> {
        if config.direct {
            return Ok(Self::Direct);
        }
        // An unreadable file is no way at all, and never a direct one.
        let bridges = read_bridges(config.bridges).ok_or(Problem::Network)?;
        safe_dir(config.tor)?;
        let directory = config.tor.to_owned();
        let tor = wait_for_route("update-tor", TOR_BOOT, cancelled, move || {
            Tor::start_through(&directory, TOR_BOOT, &bridges, &own_program())
                .map_err(|_| AssetError::Network)
        })?;
        Ok(Self::Tor(Arc::new(tor)))
    }

    /// A connection to `host`: through Tor a stream already paired to this
    /// process: no listener another program could reach first.
    fn connect(
        &self,
        host: &str,
        deadline: Instant,
        cancelled: &impl Fn() -> bool,
    ) -> std::result::Result<(std::net::TcpStream, SocketAddr), AssetError> {
        let host = host.to_owned();
        match self {
            Self::Tor(tor) => {
                let tor = Arc::clone(tor);
                wait_for_route("update-tor-stream", TOR_BRIDGE, cancelled, move || {
                    let stream = tor
                        .stream(&host, 443, TOR_BRIDGE)
                        .map_err(|_| AssetError::Network)?;
                    let peer = stream.peer_addr().map_err(|_| AssetError::Network)?;
                    Ok((stream, peer))
                })
            }
            Self::Direct => {
                let addresses = wait_for_route("update-dns", DNS_WAIT, cancelled, move || {
                    let addresses = (host.as_str(), 443)
                        .to_socket_addrs()
                        .map_err(|_| AssetError::Network)?;
                    Ok(v4_first(
                        addresses
                            .filter(|addr| fly_chain_tor::public(addr.ip()))
                            .collect(),
                    ))
                })?;
                fly_chain_tips::ask::reach(&addresses, deadline).map_err(|_| AssetError::Network)
            }
        }
    }
}

trait Source {
    fn receive(
        &self,
        request: &AssetRequest<'_>,
        sink: &mut Sink<'_>,
    ) -> std::result::Result<(), AssetError>;
}

struct Connection<'a, C> {
    asker: Asker,
    route: Route,
    cancelled: &'a C,
}

impl<C: Fn() -> bool> Source for Connection<'_, C> {
    fn receive(
        &self,
        request: &AssetRequest<'_>,
        sink: &mut Sink<'_>,
    ) -> std::result::Result<(), AssetError> {
        self.asker.release_asset(
            request,
            &|host, deadline| self.route.connect(host, deadline, self.cancelled),
            self.cancelled,
            sink,
        )
    }
}

/// Goes on from the place where a connection broke. Over Tor a large file
/// seldom comes in one piece, and nobody has to press a button for that.
struct Steady<'a, S, C> {
    source: &'a S,
    cancelled: &'a C,
    /// Before the next try, by how many in a row were in vain.
    pause: fn(u32) -> Duration,
}

fn pause(in_vain: u32) -> Duration { Duration::from_secs(1u64.checked_shl(in_vain).unwrap_or(u64::MAX).min(15)) }

impl<S: Source, C: Fn() -> bool> Source for Steady<'_, S, C> {
    fn receive(&self, request: &AssetRequest<'_>, sink: &mut Sink<'_>) -> std::result::Result<(), AssetError> {
        let until = Instant::now().checked_add(WHOLE).ok_or(AssetError::Network)?;
        let (mut at, mut in_vain) = (request.offset, 0u32);
        loop {
            let before = at;
            let part = AssetRequest { version: request.version, filename: request.filename, limit: request.limit, offset: at };
            let error = match self.source.receive(&part, &mut |offset, total, bytes| {
                sink(offset, total, bytes)?;
                at = u64::try_from(bytes.len()).ok().and_then(|more| offset.checked_add(more)).ok_or(AssetError::Size)?;
                Ok(())
            }) {
                // the rest is refused now: the whole file is asked for again
                Err(AssetError::Response) if before != request.offset => {
                    at = 0;
                    AssetError::Interrupted
                }
                Err(error @ (AssetError::Interrupted | AssetError::Network)) => error,
                done => return done,
            };
            in_vain = if at > before { 0 } else { in_vain.saturating_add(1) };
            let wait = (self.pause)(in_vain);
            if in_vain >= IN_VAIN || Instant::now().checked_add(wait).is_none_or(|then| then >= until) {
                // what has come is kept for the next press
                return Err(if at == 0 { error } else { AssetError::Interrupted });
            }
            let then = Instant::now().checked_add(wait).ok_or(AssetError::Network)?;
            loop {
                if (self.cancelled)() { return Err(AssetError::Cancelled); }
                let left = then.saturating_duration_since(Instant::now());
                if left.is_zero() { break; }
                std::thread::sleep(left.min(POLL));
            }
        }
    }
}

fn metadata(source: &impl Source, version: &str, filename: &str, limit: usize) -> Result<Vec<u8>> {
    let limit = u64::try_from(limit).map_err(|_| Problem::Size)?;
    let mut bytes = Vec::new();
    source
        .receive(
            &AssetRequest {
                version,
                filename,
                limit,
                offset: 0,
            },
            &mut |at, _, more| {
                // begun anew, or gone on with from where it broke
                if at == 0 { bytes.clear(); }
                if u64::try_from(bytes.len()).ok() != Some(at) { return Err(AssetError::Response); }
                let size = bytes.len().saturating_add(more.len());
                if u64::try_from(size).map_err(|_| AssetError::Size)? > limit {
                    return Err(AssetError::Size);
                }
                bytes.extend_from_slice(more);
                Ok(())
            },
        )?;
    Ok(bytes)
}

fn safe_dir(path: &Path) -> Result<()> {
    if !path.is_absolute() {
        return Err(Problem::Storage);
    }
    #[cfg(unix)]
    let made = {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    };
    #[cfg(not(unix))]
    let made = fs::create_dir(path);
    match made {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let meta = storage(fs::symlink_metadata(path))?;
            if meta.is_dir() && !redirected(&meta) {
                Ok(())
            } else {
                Err(Problem::Storage)
            }
        }
        Err(_) => Err(Problem::Storage),
    }
}

fn unlink(path: &Path) -> Result<()> {
    if regular(path)?.is_some() {
        storage(fs::remove_file(path))?;
    }
    Ok(())
}

fn publish(path: &Path, file: NamedTempFile) -> Result<()> {
    let _ = regular(path)?;
    storage(file.as_file().sync_all())?;
    file.persist(path).map_err(|_| Problem::Storage)?;
    Ok(())
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or(Problem::Storage)?;
    let mut file = storage(NamedTempFile::new_in(parent))?;
    storage(file.write_all(data))?;
    publish(path, file)
}

fn ready_directory(root: &Path, version: &str, asset: Asset) -> PathBuf {
    root.join(format!("verified-{version}-{}", asset.kind()))
}

fn clear_ready(path: &Path, filename: &str) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !redirected(&meta) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        _ => return Err(Problem::Storage),
    }
    for entry in storage(fs::read_dir(path))? {
        let entry = storage(entry)?;
        let name = entry.file_name();
        if !name
            .to_str()
            .is_some_and(|value| [filename, SUMS, SIGNATURE].contains(&value))
        {
            return Err(Problem::Storage);
        }
        let _ = regular(&entry.path())?;
    }
    for name in [filename, SUMS, SIGNATURE] {
        unlink(&path.join(name))?;
    }
    storage(fs::remove_dir(path))
}

struct Store<'a> {
    root: &'a Path,
    _lock: File,
}

impl<'a> Store<'a> {
    fn open(root: &'a Path) -> Result<Self> {
        safe_dir(root)?;
        let path = root.join(LOCK);
        let _ = regular(&path)?;
        let lock = storage(
            OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(path),
        )?;
        lock.try_lock().map_err(|_| Problem::Busy)?;
        let store = Self { root, _lock: lock };
        store.clear_forgotten(SystemTime::now());
        Ok(store)
    }

    /// What a helper that was killed left here, and a part nobody went on with.
    fn clear_forgotten(&self, now: SystemTime) {
        let older = |path: &Path, days: u64| fs::symlink_metadata(path).ok().filter(|meta| !redirected(meta))
            .and_then(|meta| Some((meta.is_dir(), now.duration_since(meta.modified().ok()?).ok()?)))
            .filter(|(_, age)| *age > Duration::from_secs(days.saturating_mul(24 * 60 * 60)));
        if older(&self.root.join(PART), 30).is_some() { let _ = self.clear_partial(); }
        let Ok(entries) = fs::read_dir(self.root) else { return };
        for path in entries.take(256).flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".tmp")).map(|e| e.path()) {
            match older(&path, 1) {
                Some((true, _)) => { let _ = fs::remove_dir_all(&path); }
                Some((false, _)) => { let _ = fs::remove_file(&path); }
                None => {}
            }
        }
    }

    fn clear_partial(&self) -> Result<()> {
        unlink(&self.root.join(IDENTITY))?;
        unlink(&self.root.join(PART))
    }

    fn resume(&self, data: &mut NamedTempFile, digest: &[u8; 32]) -> Result<u64> {
        let identity = self.root.join(IDENTITY);
        let meta = regular(&identity)?;
        if !meta.is_some_and(|entry| entry.len() == 32) {
            return Ok(0);
        }
        let mut found = [0u8; 32];
        storage(File::open(identity).and_then(|mut file| file.read_exact(&mut found)))?;
        if &found != digest {
            return Ok(0);
        }
        let part = self.root.join(PART);
        let Some(meta) = regular(&part)? else {
            return Ok(0);
        };
        if meta.len() == 0 || meta.len() > MAX_ASSET_BYTES {
            return Ok(0);
        }
        let prefix = storage(File::open(part))?;
        // Never append in place to a retained directory entry. The new
        // tempfile is ours even if local state was replaced accidentally.
        let copied = storage(io::copy(&mut prefix.take(meta.len()), data))?;
        (copied == meta.len())
            .then_some(copied)
            .ok_or(Problem::Storage)
    }

    fn keep_partial(&self, data: NamedTempFile, digest: &[u8; 32]) -> Result<()> {
        let identity = self.root.join(IDENTITY);
        unlink(&identity)?;
        publish(&self.root.join(PART), data)?;
        write_atomic(&identity, digest)
    }
}

struct Trusted {
    sums: Vec<u8>,
    signature: Vec<u8>,
    asset: VerifiedAsset,
}

impl Trusted {
    fn read(
        current: &str,
        config: &Update<'_>,
        source: &impl Source,
        verify: impl FnOnce(
            &str,
            &str,
            Asset,
            &[u8],
            &[u8],
        ) -> std::result::Result<VerifiedAsset, signing::Error>,
    ) -> Result<Self> {
        let signature = metadata(source, config.version, SIGNATURE, MAX_SIGNATURE_BYTES)?;
        let sums = metadata(source, config.version, SUMS, MAX_SUMS_BYTES)?;
        let asset = verify(current, config.version, config.asset, &sums, &signature)?;
        Ok(Self {
            sums,
            signature,
            asset,
        })
    }
}

fn stream(
    data: &mut NamedTempFile,
    source: &impl Source,
    request: &AssetRequest<'_>,
    cancelled: &impl Fn() -> bool,
    progress: &mut impl FnMut(u64, u64) -> Result<()>,
) -> std::result::Result<(), AssetError> {
    let mut announced = None::<Instant>;
    source.receive(request, &mut |offset, total, bytes| {
        if cancelled() {
            return Err(AssetError::Cancelled);
        }
        if offset == 0 {
            data.as_file_mut()
                .set_len(0)
                .map_err(|_| AssetError::Storage)?;
            data.as_file_mut()
                .rewind()
                .map_err(|_| AssetError::Storage)?;
        }
        let measured = data
            .as_file_mut()
            .stream_position()
            .map_err(|_| AssetError::Storage)?;
        if measured != offset {
            return Err(AssetError::Response);
        }
        data.write_all(bytes).map_err(|_| AssetError::Storage)?;
        let now = Instant::now();
        let done = data
            .as_file_mut()
            .stream_position()
            .map_err(|_| AssetError::Storage)?;
        if done == total
            || announced.is_none_or(|last| now.duration_since(last) >= Duration::from_millis(200))
        {
            announced = Some(now);
            progress(done, total).map_err(|_| AssetError::Cancelled)?;
        }
        Ok(())
    })
}

fn download(
    store: &Store<'_>,
    source: &impl Source,
    config: &Update<'_>,
    trusted: Trusted,
    cancelled: &impl Fn() -> bool,
    mut progress: impl FnMut(u64, u64) -> Result<()>,
) -> Result<PathBuf> {
    confirmed(cancelled)?;
    let digest = trusted.asset.sha256();
    let mut data = storage(NamedTempFile::new_in(store.root))?;
    let mut offset = store.resume(&mut data, &digest)?;
    loop {
        let request = AssetRequest {
            version: config.version,
            filename: trusted.asset.filename(),
            limit: MAX_ASSET_BYTES,
            offset,
        };
        let result = stream(&mut data, source, &request, cancelled, &mut progress);
        confirmed(cancelled)?;
        match result {
            // The Range may no longer be satisfiable. Try the whole file once.
            Err(AssetError::Response) if offset != 0 => {
                offset = 0;
                continue;
            }
            Err(AssetError::Interrupted) => {
                let bytes = storage(data.as_file().metadata())?.len();
                if bytes != 0 {
                    store.keep_partial(data, &digest)?;
                }
                return Err(Problem::Interrupted);
            }
            Err(err) => return Err(err.into()),
            Ok(()) => {}
        }
        storage(data.as_file_mut().seek(SeekFrom::Start(0)))?;
        let Err(error) = trusted.asset.verify_reader(data.as_file_mut()) else { break };
        store.clear_partial()?;
        // A part kept on this disk may be damaged: that says nothing about the
        // release. The whole file is asked for once.
        if offset == 0 {
            return Err(error.into());
        }
        offset = 0;
    }
    confirmed(cancelled)?;
    let ready = ready_directory(store.root, config.version, config.asset);
    let filename = trusted.asset.filename();
    let incoming = storage(TempDir::new_in(store.root))?;
    write_atomic(&incoming.path().join(SUMS), &trusted.sums)?;
    write_atomic(&incoming.path().join(SIGNATURE), &trusted.signature)?;
    publish(&incoming.path().join(filename), data)?;
    store.clear_partial()?;
    confirmed(cancelled)?;
    clear_ready(&ready, filename)?;
    storage(fs::rename(incoming.path(), &ready))?;
    if cancelled() {
        clear_ready(&ready, filename)?;
        return Err(Problem::Cancelled);
    }
    Ok(ready)
}

fn handle(current: &str, config: &Update<'_>, store: &Store<'_>, cancelled: &impl Fn() -> bool) -> Result<Value> {
    confirmed(cancelled)?;
    let route = Route::begin(config, cancelled);
    confirmed(cancelled)?;
    let source = Connection {
        asker: Asker::new().map_err(|_| Problem::Network)?,
        route: route?,
        cancelled,
    };
    let source = Steady { source: &source, cancelled, pause };
    let trusted = Trusted::read(current, config, &source, signing::verify_release)?;
    let directory = download(store, &source, config, trusted, cancelled, |downloaded, total| {
        emit(json!({"state": "progress", "downloaded": downloaded, "total": total}))
    })?;
    let directory = directory.to_str().ok_or(Problem::Storage)?;
    Ok(json!({"state": "downloaded", "directory": directory}))
}

fn try_run(args: &[String]) -> Result<Value> {
    if !signing::public_key_configured() {
        return Err(Problem::Unavailable);
    }
    let config = options(args)?;
    let store = Store::open(config.directory)?;
    let interrupted = Arc::new(AtomicBool::new(false));
    let control = interrupted.clone();
    std::thread::Builder::new()
        .name("update-control".into())
        .spawn(move || {
            let _ = io::stdin().lock().read(&mut [0u8; 1]);
            control.store(true, Ordering::Release);
        })
        .map_err(|_| Problem::Storage)?;
    let active = || interrupted.load(Ordering::Acquire);
    let result = handle(APP_VERSION, &config, &store, &active);
    let cancelled = active();
    if result.is_ok() && cancelled {
        let ready = ready_directory(store.root, config.version, config.asset);
        // the package under the name this release carries it for this machine
        let names = config.asset.filenames(config.version)?;
        let name = names.iter().find(|name| ready.join(name).exists()).or(names.last()).ok_or(Problem::Storage)?;
        clear_ready(&ready, name)?;
    }
    clean_on_cancel(&store, &|| cancelled, result)
}

fn clean_on_cancel<T>(
    store: &Store<'_>,
    cancelled: &impl Fn() -> bool,
    result: Result<T>,
) -> Result<T> {
    match result {
        result if cancelled() || matches!(result, Err(Problem::Cancelled)) => {
            store.clear_partial()?;
            Err(Problem::Cancelled)
        }
        result => result,
    }
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    match try_run(args) {
        Ok(event) => {
            if emit(event).is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            let _ = emit(json!({"state": "error", "code": error.code()}));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LATEST: &str = "0.4.8";
    const GOOD: &[u8] = b"abcdef";
    const DIGEST: &str = "bef57ec7f53a6d40beb640a780a639c83bc29ac8a9816f1fc6c5c6dcd93c4721";

    fn trusted() -> Result<Trusted> {
        let name = Asset::WindowsPortable.filename(LATEST)?;
        let sums = format!("{DIGEST}  {name}\n").into_bytes();
        let signed = storage(signing::testkit::sign_manifest(&sums))?;
        let signature = signed.as_ref().to_vec();
        let asset = signing::testkit::verify_test_release(
            "0.4.7A",
            LATEST,
            Asset::WindowsPortable,
            &sums,
            &signature,
        )?;
        Ok(Trusted {
            asset,
            sums,
            signature,
        })
    }

    fn wanted() -> Update<'static> {
        Update { directory: Path::new(""), bridges: Path::new(""), tor: Path::new(""), direct: false, version: LATEST, asset: Asset::WindowsPortable }
    }

    struct MetadataReply<'a> {
        sums: &'a [u8],
        signature: Option<&'a [u8]>,
    }

    impl Source for MetadataReply<'_> {
        fn receive(
            &self,
            request: &AssetRequest<'_>,
            sink: &mut Sink<'_>,
        ) -> std::result::Result<(), AssetError> {
            let bytes = match request.filename {
                SUMS => self.sums,
                SIGNATURE => self.signature.ok_or(AssetError::Missing)?,
                _ => return Err(AssetError::Response),
            };
            let length = u64::try_from(bytes.len()).map_err(|_| AssetError::Size)?;
            sink(0, length, bytes)
        }
    }

    #[test]
    fn a_missing_or_invalid_signature_never_makes_release_metadata_ready() -> Result<()> {
        let fixture = trusted()?;
        let config = Update {
            directory: Path::new(""),
            bridges: Path::new(""),
            tor: Path::new(""),
            direct: false,
            version: LATEST,
            asset: Asset::WindowsPortable,
        };
        let verify = |signature| {
            Trusted::read(
                "0.4.7A",
                &config,
                &MetadataReply {
                    sums: &fixture.sums,
                    signature,
                },
                signing::testkit::verify_test_release,
            )
        };
        assert!(matches!(verify(None), Err(Problem::Unsigned)), "no signature is a warning, not a missing package");
        assert!(matches!(
            verify(Some(&[0; MAX_SIGNATURE_BYTES])),
            Err(Problem::Signature)
        ));
        assert_eq!(
            verify(Some(&fixture.signature))?.asset.sha256(),
            fixture.asset.sha256()
        );
        Ok(())
    }

    #[test]
    fn update_helper_args_do_not_allow_server_or_key_overrides() -> Result<()> {
        let shared = std::env::temp_dir().join("release-tor").to_string_lossy().into_owned();
        let good: Vec<String> = ["release-update", "updates", "bridges", "tor", "999.0.0", "android-arm64", &shared]
            .into_iter().map(str::to_owned).collect();
        assert!(!options(&good)?.direct);
        // each place takes only its own word, and nothing may follow
        for (at, word) in [(3, "https://localhost/"), (3, "Direct"), (4, "0.0.1"), (5, "any"), (6, "release-tor"), (6, "/tmp/other")] {
            let mut wrong = good.clone();
            *wrong.get_mut(at).ok_or(Problem::Refused)? = word.into();
            assert!(options(&wrong).is_err(), "{word}");
        }
        let mut longer = good.clone();
        longer.push("--public-key".into());
        assert!(matches!(options(&longer), Err(Problem::Refused)));
        Ok(())
    }

    #[test]
    fn no_compiled_key_refuses_before_creating_download_state() -> Result<()> {
        if !signing::public_key_configured() {
            let dir = storage(tempfile::tempdir())?;
            let absent = dir.path().join("updates");
            let args = vec![
                "release-update".into(),
                absent.to_string_lossy().into_owned(),
                "bridges".into(),
                "tor".into(),
                "999.0.0".into(),
                "android-arm64".into(),
                dir.path().join("release-tor").to_string_lossy().into_owned(),
            ];
            assert_eq!(try_run(&args), Err(Problem::Unavailable));
            assert!(!absent.exists());
        }
        Ok(())
    }

    #[test]
    fn an_unreadable_route_is_refused_and_never_becomes_direct() -> Result<()> {
        let dir = storage(tempfile::tempdir())?;
        let bridges = dir.path().join("tor-bridges.txt");
        storage(fs::write(&bridges, "not a bridge\n"))?;
        let mut config = Update {
            directory: dir.path(), bridges: &bridges, tor: dir.path(), direct: false, version: LATEST, asset: Asset::WindowsPortable,
        };
        assert!(matches!(Route::begin(&config, &|| true), Err(Problem::Network)));
        config.direct = true;
        assert!(matches!(Route::begin(&config, &|| true), Ok(Route::Direct)));
        Ok(())
    }

    struct Reply {
        offset: u64,
        bytes: &'static [u8],
        cut: bool,
    }

    impl Source for Reply {
        fn receive(
            &self,
            request: &AssetRequest<'_>,
            sink: &mut Sink<'_>,
        ) -> std::result::Result<(), AssetError> {
            assert_eq!(request.offset, self.offset);
            sink(self.offset, 6, self.bytes)?;
            if self.cut {
                Err(AssetError::Interrupted)
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn interruption_resumes_only_the_signed_asset_and_checks_the_whole_hash() -> Result<()> {
        let dir = storage(tempfile::tempdir())?;
        let store = Store::open(dir.path())?;
        let cut = Reply {
            offset: 0,
            bytes: b"abc",
            cut: true,
        };
        assert_eq!(
            download(&store, &cut, &wanted(), trusted()?, &|| false, |_, _| Ok(())),
            Err(Problem::Interrupted)
        );
        assert_eq!(storage(fs::read(dir.path().join(PART)))?, b"abc");
        assert!(matches!(Store::open(dir.path()), Err(Problem::Busy)));

        let tail = Reply {
            offset: 3,
            bytes: b"def",
            cut: false,
        };
        let staged = download(&store, &tail, &wanted(), trusted()?, &|| false, |_, _| Ok(()))?;
        assert_eq!(staged, dir.path().join("verified-0.4.8-windows-portable"));
        let expected = trusted()?;
        assert_eq!(
            storage(fs::read(staged.join(expected.asset.filename())))?,
            GOOD
        );
        assert_eq!(storage(fs::read(staged.join(SUMS)))?, expected.sums);
        assert_eq!(
            storage(fs::read(staged.join(SIGNATURE)))?,
            expected.signature
        );
        assert!(regular(&dir.path().join(PART))?.is_none());
        Ok(())
    }

    /// Answers as it is told, one line of the list for each request.
    struct Told {
        answers: std::cell::RefCell<std::collections::VecDeque<(u64, &'static [u8], std::result::Result<(), AssetError>)>>,
        asked: std::cell::RefCell<Vec<u64>>,
    }

    impl Told {
        fn new(answers: &[(u64, &'static [u8], std::result::Result<(), AssetError>)]) -> Self {
            Self { answers: std::cell::RefCell::new(answers.iter().copied().collect()), asked: std::cell::RefCell::default() }
        }
    }

    impl Source for Told {
        fn receive(&self, request: &AssetRequest<'_>, sink: &mut Sink<'_>) -> std::result::Result<(), AssetError> {
            self.asked.borrow_mut().push(request.offset);
            let (at, bytes, end) = self.answers.borrow_mut().pop_front().unwrap_or((0, b"", Err(AssetError::Network)));
            if !bytes.is_empty() { sink(at, 6, bytes)?; }
            end
        }
    }

    #[test]
    fn a_broken_connection_is_gone_on_with_without_a_press() -> Result<()> {
        const CUT: std::result::Result<(), AssetError> = Err(AssetError::Interrupted);
        const AWAY: std::result::Result<(), AssetError> = Err(AssetError::Network);
        // what came of it, and the part that was kept
        type Seen = (Result<Vec<u8>>, Option<Vec<u8>>);
        let run = |told: &Told| -> Result<Seen> {
            let dir = storage(tempfile::tempdir())?;
            let store = Store::open(dir.path())?;
            let steady = Steady { source: told, cancelled: &|| false, pause: |_| Duration::ZERO };
            let name = trusted()?.asset.filename().to_owned();
            let done = download(&store, &steady, &wanted(), trusted()?, &|| false, |_, _| Ok(()));
            let whole = match done {
                Ok(ready) => Ok(storage(fs::read(ready.join(name)))?),
                Err(error) => Err(error),
            };
            Ok((whole, fs::read(dir.path().join(PART)).ok()))
        };
        let told = Told::new(&[(0, b"", AWAY), (0, b"ab", CUT), (0, b"", AWAY), (2, b"cd", CUT), (4, b"ef", Ok(()))]);
        assert_eq!(run(&told)?, (Ok(GOOD.to_vec()), None));
        assert_eq!(*told.asked.borrow(), [0, 0, 2, 2, 4]);
        // the server gives the whole file instead of the rest, or refuses the rest
        for answers in [[(0, &b"abc"[..], CUT), (0, GOOD, Ok(())), (0, b"", AWAY)], [(0, b"abc", CUT), (0, b"", Err(AssetError::Response)), (0, GOOD, Ok(()))]] {
            assert_eq!(run(&Told::new(&answers))?, (Ok(GOOD.to_vec()), None));
        }
        // nobody answers: it ends, and what has come is kept for the next press
        let silent = Told::new(&[(0, b"abc", CUT)]);
        assert_eq!(run(&silent)?, (Err(Problem::Interrupted), Some(b"abc".to_vec())));
        assert_eq!(silent.asked.borrow().len(), usize::try_from(IN_VAIN).map_err(|_| Problem::Size)?.saturating_add(1));
        assert_eq!(run(&Told::new(&[]))?, (Err(Problem::Network), None));
        // what is no broken connection is not tried again
        let refused = Told::new(&[(0, b"", Err(AssetError::Missing))]);
        assert_eq!((run(&refused)?.0, refused.asked.borrow().len()), (Err(Problem::Unsigned), 1));
        // the signed list may break as well
        let list = Told::new(&[(0, b"abc", CUT), (3, b"def", Ok(()))]);
        assert_eq!(metadata(&Steady { source: &list, cancelled: &|| false, pause: |_| Duration::ZERO }, LATEST, SUMS, 6)?, GOOD);
        Ok(())
    }

    #[test]
    fn a_stop_ends_the_wait_between_two_tries() {
        let stopped = AtomicBool::new(false);
        let told = Told::new(&[]);
        let steady = Steady { source: &told, cancelled: &|| stopped.swap(true, Ordering::AcqRel), pause: |_| Duration::from_secs(3600) };
        let began = Instant::now();
        let request = AssetRequest { version: LATEST, filename: SUMS, limit: 6, offset: 0 };
        // the whole time is shorter than this pause would be with what is left
        assert_eq!(steady.receive(&request, &mut |_, _, _| Ok(())), Err(AssetError::Cancelled));
        assert!(began.elapsed() < Duration::from_secs(30));
        assert_eq!((pause(1), pause(3), pause(40)), (Duration::from_secs(2), Duration::from_secs(8), Duration::from_secs(15)));
    }

    #[test]
    fn corrupt_bytes_are_not_published_as_an_update() -> Result<()> {
        let dir = storage(tempfile::tempdir())?;
        let store = Store::open(dir.path())?;
        let bad = Reply {
            offset: 0,
            bytes: b"badbad",
            cut: false,
        };
        assert_eq!(
            download(&store, &bad, &wanted(), trusted()?, &|| false, |_, _| Ok(())),
            Err(Problem::Hash)
        );
        assert!(!dir.path().join("verified-0.4.8-windows-portable").exists());
        Ok(())
    }

    /// Gives what is asked for, from the good file.
    struct Whole;

    impl Source for Whole {
        fn receive(&self, request: &AssetRequest<'_>, sink: &mut Sink<'_>) -> std::result::Result<(), AssetError> {
            let at = usize::try_from(request.offset).map_err(|_| AssetError::Size)?;
            sink(request.offset, 6, GOOD.get(at..).ok_or(AssetError::Response)?)
        }
    }

    #[test]
    fn a_part_damaged_on_this_disk_is_not_a_forged_release() -> Result<()> {
        let dir = storage(tempfile::tempdir())?;
        let store = Store::open(dir.path())?;
        let digest = trusted()?.asset.sha256();
        storage(fs::write(dir.path().join(PART), b"abX"))?;
        storage(fs::write(dir.path().join(IDENTITY), digest))?;
        let staged = download(&store, &Whole, &wanted(), trusted()?, &|| false, |_, _| Ok(()))?;
        assert_eq!(storage(fs::read(staged.join(trusted()?.asset.filename())))?, GOOD);
        Ok(())
    }

    #[test]
    fn what_a_killed_helper_left_goes_after_a_day() -> Result<()> {
        let dir = storage(tempfile::tempdir())?;
        let store = Store::open(dir.path())?;
        storage(fs::write(dir.path().join(".tmpAbC"), b"x"))?;
        storage(fs::create_dir(dir.path().join(".tmpDir")))?;
        storage(fs::write(dir.path().join(".tmpDir").join(SUMS), b"x"))?;
        storage(fs::write(dir.path().join(PART), b"abc"))?;
        let later = |days: u64| SystemTime::now().checked_add(Duration::from_secs(days * 86_400 + 60)).ok_or(Problem::Storage);
        store.clear_forgotten(SystemTime::now());
        assert!(dir.path().join(".tmpAbC").exists());
        store.clear_forgotten(later(1)?);
        assert!(!dir.path().join(".tmpAbC").exists() && !dir.path().join(".tmpDir").exists() && dir.path().join(PART).exists());
        store.clear_forgotten(later(30)?);
        assert!(!dir.path().join(PART).exists());
        Ok(())
    }

    #[test]
    fn a_cancelled_download_clears_the_retained_prefix() -> Result<()> {
        let dir = storage(tempfile::tempdir())?;
        let store = Store::open(dir.path())?;
        let cut = Reply {
            offset: 0,
            bytes: b"abc",
            cut: true,
        };
        assert_eq!(
            download(&store, &cut, &wanted(), trusted()?, &|| false, |_, _| Ok(())),
            Err(Problem::Interrupted)
        );
        assert_eq!(
            clean_on_cancel(
                &store,
                &|| true,
                Err::<(), _>(Problem::Interrupted)
            ),
            Err(Problem::Cancelled)
        );
        assert!(regular(&dir.path().join(PART))?.is_none());
        assert!(regular(&dir.path().join(IDENTITY))?.is_none());
        Ok(())
    }

    /// A published release, from GitHub, with the key of this program: stopped
    /// halfway, gone on with, and checked whole. No wallet and no key is used.
    #[test]
    #[ignore = "downloads about 60 MB from GitHub twice; GRINSIGHT_LIVE_ROUTE is tor or direct"]
    fn a_published_release_is_downloaded_after_an_interruption_and_checked() -> Result<()> {
        let route = std::env::var("GRINSIGHT_LIVE_ROUTE").map_err(|_| Problem::Refused)?;
        let dir = storage(tempfile::tempdir())?;
        let (bridges, tor) = (dir.path().join("bridges"), dir.path().join("release-tor"));
        storage(fs::write(&bridges, ""))?;
        let config = Update {
            directory: dir.path(), bridges: &bridges, tor: &tor, direct: route == "direct", version: "0.6.6", asset: Asset::WindowsSetup,
        };
        let store = Store::open(dir.path())?;
        let began = Instant::now();
        // an installed release that is not older refuses it before anything large is asked for
        assert_eq!(handle("0.6.6", &config, &store, &|| false), Err(Problem::Version));
        let source = Connection {
            asker: Asker::new().map_err(|_| Problem::Network)?, route: Route::begin(&config, &|| false)?, cancelled: &|| false,
        };
        let trusted = || Trusted::read("0.6.5", &config, &source, signing::verify_release);
        struct Cut<'a, S>(&'a S);
        impl<S: Source> Source for Cut<'_, S> {
            fn receive(&self, request: &AssetRequest<'_>, sink: &mut Sink<'_>) -> std::result::Result<(), AssetError> {
                self.0.receive(request, &mut |at, total, bytes| {
                    sink(at, total, bytes)?;
                    if at > 5_000_000 { Err(AssetError::Interrupted) } else { Ok(()) }
                })
            }
        }
        assert_eq!(download(&store, &Cut(&source), &config, trusted()?, &|| false, |_, _| Ok(())), Err(Problem::Interrupted));
        let kept = storage(fs::metadata(dir.path().join(PART)))?.len();
        assert!(kept > 5_000_000);
        let mut first = None;
        let ready = download(&store, &source, &config, trusted()?, &|| false, |done, _| { first.get_or_insert(done); Ok(()) })?;
        assert!(first.is_some_and(|done| done >= kept), "it goes on from what was kept: {first:?}, {kept}");
        let trusted = trusted()?;
        let package = ready.join(trusted.asset.filename());
        trusted.asset.verify_file(&package)?;
        println!("{route}: {} bytes, checked, {} s", storage(fs::metadata(&package))?.len(), began.elapsed().as_secs());
        Ok(())
    }
}
