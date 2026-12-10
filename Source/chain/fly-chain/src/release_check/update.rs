//! The native helper downloads and verifies an update. Installing it is the
//! wallet's job after the profile has been locked.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use super::read_bridges;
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
use fly_update::{
    self as signing, Asset, VerifiedAsset, MANIFEST_FILENAME as SUMS, MAX_ASSET_BYTES,
    MAX_SIGNATURE_BYTES, MAX_SUMS_BYTES, SIGNATURE_FILENAME as SIGNATURE,
};
use serde_json::{json, Value};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    net::{SocketAddr, ToSocketAddrs},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};
use tempfile::{NamedTempFile, TempDir};

const LOCK: &str = "download.lock";
const PART: &str = ".asset.part";
const IDENTITY: &str = ".asset.sha256";
const DNS_WAIT: Duration = Duration::from_secs(12);
const TOR_BOOT: Duration = Duration::from_secs(75);
const TOR_BRIDGE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    Unavailable,
    Refused,
    Version,
    Signature,
    Asset,
    /// 0.5.0: the release has the package, but not for this machine's processor.
    OtherMachine,
    Network,
    Redirect,
    Size,
    Interrupted,
    Cancelled,
    Storage,
    Busy,
    Hash,
}

type Result<T> = std::result::Result<T, Problem>;
type Sink<'a> = dyn FnMut(u64, u64, &[u8]) -> std::result::Result<(), AssetError> + 'a;

impl Problem {
    fn code(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Refused => "refused",
            Self::Version => "version",
            Self::Signature => "signature",
            Self::Asset => "asset",
            Self::OtherMachine => "other-machine",
            Self::Network => "network",
            Self::Redirect => "redirect",
            Self::Size => "size",
            Self::Interrupted => "interrupted",
            Self::Cancelled => "cancelled",
            Self::Storage => "storage",
            Self::Busy => "busy",
            Self::Hash => "hash",
        }
    }
}

impl From<AssetError> for Problem {
    fn from(err: AssetError) -> Self {
        match err {
            AssetError::Missing => Self::Asset,
            AssetError::Network | AssetError::Response => Self::Network,
            AssetError::Redirect => Self::Redirect,
            AssetError::Size => Self::Size,
            AssetError::Interrupted => Self::Interrupted,
            AssetError::Cancelled => Self::Cancelled,
            AssetError::Storage => Self::Storage,
        }
    }
}

impl From<signing::Error> for Problem {
    fn from(err: signing::Error) -> Self {
        match err {
            signing::Error::NoPublicKey => Self::Unavailable,
            signing::Error::Version | signing::Error::NotNewer => Self::Version,
            signing::Error::Manifest | signing::Error::Signature => Self::Signature,
            signing::Error::AssetMissing => Self::Asset,
            signing::Error::OtherMachine => Self::OtherMachine,
            signing::Error::AssetSize => Self::Size,
            signing::Error::Hash => Self::Hash,
            signing::Error::Read(_) => Self::Storage,
        }
    }
}

fn storage<T>(result: io::Result<T>) -> Result<T> {
    result.map_err(|_| Problem::Storage)
}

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

enum Phase {
    Check,
    Download,
}

struct Update<'a> {
    phase: Phase,
    directory: &'a Path,
    bridges: &'a Path,
    /// 0.5.3 (T4): where Tor keeps its state: shared with the check for a
    /// new release, so that both use the same entry relays and directory
    tor: &'a Path,
    direct: bool,
    version: &'a str,
    asset: Asset,
}

fn options(args: &[String]) -> Result<Update<'_>> {
    // 0.5.3 (T4): an eighth word names the shared folder of Tor; without
    // it Tor keeps its state in the folder of the updates, as before
    let (phase, directory, bridges, route, version, kind, tor) = match args {
        [_, phase, directory, bridges, route, version, kind] => (phase, directory, bridges, route, version, kind, directory),
        // only the window's own folder for it: absolute and named `release-tor`
        [_, phase, directory, bridges, route, version, kind, tor]
            if Path::new(tor).is_absolute() && Path::new(tor).file_name().is_some_and(|name| name == "release-tor") =>
        {
            (phase, directory, bridges, route, version, kind, tor)
        }
        _ => return Err(Problem::Refused),
    };
    let phase = match phase.as_str() {
        "check" => Phase::Check,
        "download" => Phase::Download,
        _ => return Err(Problem::Refused),
    };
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
        phase,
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
        let bridges = read_bridges(config.bridges)
            .filter(|bridges| !bridges.is_empty())
            .ok_or(Problem::Network)?;
        let directory = config.tor.to_owned();
        let tor = wait_for_route("update-tor", TOR_BOOT, cancelled, move || {
            Tor::start_through(&directory, TOR_BOOT, &bridges, &own_program())
                .map_err(|_| AssetError::Network)
        })?;
        Ok(Self::Tor(Arc::new(tor)))
    }

    /// A connection to `host`: through Tor a stream already paired to this
    /// process (0.5.3: no listener another program could reach first).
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
            &mut |_, _, more| {
                let size = bytes.len().saturating_add(more.len());
                if u64::try_from(size).map_err(|_| AssetError::Size)? > limit {
                    return Err(AssetError::Size);
                }
                bytes.extend_from_slice(more);
                Ok(())
            },
        )
        .map_err(|err| {
            if err == AssetError::Missing {
                Problem::Unavailable
            } else {
                err.into()
            }
        })?;
    Ok(bytes)
}

fn non_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        !meta.file_type().is_symlink()
    }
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
            if meta.is_dir() && non_reparse(&meta) {
                Ok(())
            } else {
                Err(Problem::Storage)
            }
        }
        Err(_) => Err(Problem::Storage),
    }
}

fn regular(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && non_reparse(&meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => Err(Problem::Storage),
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
        Ok(meta) if meta.is_dir() && non_reparse(&meta) => {}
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
        Ok(Self { root, _lock: lock })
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
    trusted: Trusted,
    cancelled: &impl Fn() -> bool,
    mut progress: impl FnMut(u64, u64) -> Result<()>,
) -> Result<PathBuf> {
    confirmed(cancelled)?;
    let digest = trusted.asset.sha256();
    let mut data = storage(NamedTempFile::new_in(store.root))?;
    let offset = store.resume(&mut data, &digest)?;
    let request = AssetRequest {
        version: trusted.asset.version(),
        filename: trusted.asset.filename(),
        limit: MAX_ASSET_BYTES,
        offset,
    };
    let mut result = stream(&mut data, source, &request, cancelled, &mut progress);
    if result == Err(AssetError::Response) && offset != 0 && !cancelled() {
        // The Range may no longer be satisfiable. Try the whole file once.
        let complete = AssetRequest {
            offset: 0,
            ..request
        };
        result = stream(&mut data, source, &complete, cancelled, &mut progress);
    }
    confirmed(cancelled)?;
    match result {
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
    if let Err(error) = trusted.asset.verify_reader(data.as_file_mut()) {
        store.clear_partial()?;
        return Err(error.into());
    }
    confirmed(cancelled)?;
    let ready = ready_directory(store.root, trusted.asset.version(), trusted.asset.asset());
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

fn handle(config: &Update<'_>, store: &Store<'_>, cancelled: &impl Fn() -> bool) -> Result<Value> {
    confirmed(cancelled)?;
    let route = Route::begin(config, cancelled);
    confirmed(cancelled)?;
    let source = Connection {
        asker: Asker::new().map_err(|_| Problem::Network)?,
        route: route?,
        cancelled,
    };
    let trusted = Trusted::read(APP_VERSION, config, &source, signing::verify_release)?;
    match config.phase {
        Phase::Check => {
            confirmed(cancelled)?;
            Ok(json!({"state": "ready"}))
        }
        Phase::Download => {
            let directory = download(store, &source, trusted, cancelled, |downloaded, total| {
                emit(json!({"state": "progress", "downloaded": downloaded, "total": total}))
            })?;
            let directory = directory.to_str().ok_or(Problem::Storage)?;
            Ok(json!({"state": "downloaded", "directory": directory}))
        }
    }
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
    let result = handle(&config, &store, &active);
    let cancelled = active();
    if result.is_ok() && cancelled && matches!(config.phase, Phase::Download) {
        let ready = ready_directory(store.root, config.version, config.asset);
        // the package under the name this release carries it for this machine
        let names = config.asset.filenames(config.version)?;
        let name = names.iter().find(|name| ready.join(name).exists()).or(names.last()).ok_or(Problem::Storage)?;
        clear_ready(&ready, name)?;
    }
    clean_on_cancel(&store, &config.phase, &|| cancelled, result)
}

fn clean_on_cancel<T>(
    store: &Store<'_>,
    phase: &Phase,
    cancelled: &impl Fn() -> bool,
    result: Result<T>,
) -> Result<T> {
    match result {
        result if cancelled() || matches!(result, Err(Problem::Cancelled)) => {
            if matches!(phase, Phase::Download) {
                store.clear_partial()?;
            }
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

fn local_metadata(directory: &Path, filename: &str, limit: usize) -> Result<Vec<u8>> {
    let path = directory.join(filename);
    let max = u64::try_from(limit).map_err(|_| Problem::Size)?;
    let info = regular(&path)?.ok_or(Problem::Storage)?;
    if info.len() > max {
        return Err(Problem::Size);
    }
    let mut bytes = Vec::new();
    let file = storage(File::open(path))?;
    storage(file.take(max.saturating_add(1)).read_to_end(&mut bytes))?;
    if bytes.len() > limit {
        return Err(Problem::Size);
    }
    Ok(bytes)
}

/// Read-only release acceptance with the updater's trust anchor and checks.
pub(crate) fn verify_local(args: &[String]) -> ExitCode {
    if matches!(args, [_, flag] if flag == "--key-configured") {
        let configured = signing::public_key_configured();
        println!("UPDATE_PUBLIC_KEY_CONFIGURED={configured}");
        return if configured { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    let [_, current, latest, kind, directory] = args else {
        eprintln!("usage: verify-update INSTALLED_VERSION RELEASE_VERSION ASSET_KIND RELEASE_DIRECTORY");
        return ExitCode::from(2);
    };
    let Some(asset) = Asset::parse_kind(kind) else {
        eprintln!("unknown update asset kind");
        return ExitCode::from(2);
    };
    let directory = Path::new(directory);
    let read = |filename, limit| {
        local_metadata(directory, filename, limit).inspect_err(|problem| {
            eprintln!("update verification failed: {} ({filename})", problem.code());
        })
    };
    let Ok(manifest) = read(SUMS, MAX_SUMS_BYTES) else {
        return ExitCode::FAILURE;
    };
    let Ok(signature) = read(SIGNATURE, MAX_SIGNATURE_BYTES) else {
        return ExitCode::FAILURE;
    };
    let result: Result<VerifiedAsset> = (|| {
        let verified = signing::verify_release(current, latest, asset, &manifest, &signature)?;
        let path = directory.join(verified.filename());
        let _ = regular(&path)?.ok_or(Problem::Storage)?;
        verified.verify_file(&path)?;
        Ok(verified)
    })();
    match result {
        Ok(verified) => {
            println!("Update signature and SHA-256 verified: {}", verified.filename());
            ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("update verification failed: {}", problem.code());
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
            phase: Phase::Check,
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
        assert!(matches!(verify(None), Err(Problem::Unavailable)));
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
        let mut args = [
            "release-update",
            "check",
            "updates",
            "bridges",
            "tor",
            "999.0.0",
            "android-arm64",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        assert!(!options(&args)?.direct);
        args.push("https://localhost/".into());
        assert!(matches!(options(&args), Err(Problem::Refused)));
        args.pop();
        // 0.5.3 (T4): the shared folder of Tor, and nothing else, as an eighth word
        let shared = std::env::temp_dir().join("release-tor");
        args.push(shared.to_string_lossy().into_owned());
        assert_eq!(options(&args)?.tor, shared.as_path());
        args.pop();
        args.push("release-tor".into());
        assert!(matches!(options(&args), Err(Problem::Refused)), "not a relative path");
        args.pop();
        args.push("--public-key".into());
        args.push("test".into());
        assert!(matches!(options(&args), Err(Problem::Refused)));
        Ok(())
    }

    #[test]
    fn no_compiled_key_refuses_before_creating_download_state() -> Result<()> {
        if !signing::public_key_configured() {
            let dir = storage(tempfile::tempdir())?;
            let absent = dir.path().join("updates");
            let args = vec![
                "release-update".into(),
                "download".into(),
                absent.to_string_lossy().into_owned(),
                "bridges".into(),
                "tor".into(),
                "999.0.0".into(),
                "android-arm64".into(),
            ];
            assert_eq!(try_run(&args), Err(Problem::Unavailable));
            assert!(!absent.exists());
        }
        Ok(())
    }

    #[test]
    fn update_tor_requires_a_configured_bridge_and_never_falls_back() -> Result<()> {
        let dir = storage(tempfile::tempdir())?;
        let bridges = dir.path().join("tor-bridges.txt");
        let mut config = Update {
            phase: Phase::Check,
            directory: dir.path(),
            bridges: &bridges,
            tor: dir.path(),
            direct: false,
            version: LATEST,
            asset: Asset::WindowsPortable,
        };
        assert!(matches!(
            Route::begin(&config, &|| true),
            Err(Problem::Network)
        ));
        storage(fs::write(&bridges, "# no bridges\n"))?;
        assert!(matches!(
            Route::begin(&config, &|| true),
            Err(Problem::Network)
        ));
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
            download(&store, &cut, trusted()?, &|| false, |_, _| Ok(())),
            Err(Problem::Interrupted)
        );
        assert_eq!(storage(fs::read(dir.path().join(PART)))?, b"abc");
        assert!(matches!(Store::open(dir.path()), Err(Problem::Busy)));

        let tail = Reply {
            offset: 3,
            bytes: b"def",
            cut: false,
        };
        let staged = download(&store, &tail, trusted()?, &|| false, |_, _| Ok(()))?;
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
            download(&store, &bad, trusted()?, &|| false, |_, _| Ok(())),
            Err(Problem::Hash)
        );
        assert!(!dir.path().join("verified-0.4.8-windows-portable").exists());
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
            download(&store, &cut, trusted()?, &|| false, |_, _| Ok(())),
            Err(Problem::Interrupted)
        );
        assert_eq!(
            clean_on_cancel(
                &store,
                &Phase::Download,
                &|| true,
                Err::<(), _>(Problem::Interrupted)
            ),
            Err(Problem::Cancelled)
        );
        assert!(regular(&dir.path().join(PART))?.is_none());
        assert!(regular(&dir.path().join(IDENTITY))?.is_none());
        Ok(())
    }
}
