//! The copy of contacts, messages and history the wallet renews by itself in
//! a folder the owner chose once (ADR-080). It is sealed with a key made of
//! the 24 words, holds only what a restore gives back, and never takes the
//! place of a file this wallet did not write.
use super::{file, invalid, reader, reader::Refused, settings, LIMIT};
use crate::module_file::ModuleFile;
use crate::profile::{Network, Secrets};
use crate::session::{HostBridge, Places};
use crate::{bad_params, fail, HostFail};
use fly_paycore_wallet::transfer::WalletSnapshot;
use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{fs, io, io::Write};
use zeroize::{Zeroize, Zeroizing};

/// The version of the frame; 1 is the file with a password of its own.
pub(crate) const FRAME: u8 = 2;
const VERSION: &str = "0.6.9";
const DOMAIN: &[u8] = b"GrinSight copy by itself v1";
const SEAL: &[u8] = b"GrinSight copy seal v1";
const NAME: &[u8] = b"GrinSight copy name v1";
const HARDENED: u32 = 0x8000_0000;
/// The first look comes soon after the wallet was opened: it takes along what
/// the last opening left behind.
const FIRST: Duration = Duration::from_secs(10);
const EVERY: Duration = Duration::from_secs(10 * 60);
/// A folder may be away for a while. After so long without a good copy the
/// owner is told: what does not work must not look as if it did.
const STOPPED_AFTER: u64 = 24 * 60 * 60;
/// Copies without a known end that are remembered.
const BEGUN: usize = 64;
/// The newest writer. An older one, held up by a slow disk, puts nothing in place.
static TURN: AtomicU64 = AtomicU64::new(0);

/// Made of the words, for copies only. Wiped when the wallet is closed.
pub(crate) struct Key(Zeroizing<[u8; 32]>);

impl Key {
    /// A hardened path no output and no account uses.
    pub(crate) fn derive(seed: &[u8], network: Network) -> Option<Self> {
        fly_paycore_wallet::on_a_stack_of_its_own(|| Self::derive_here(seed, network)).flatten()
    }

    fn derive_here(seed: &[u8], network: Network) -> Option<Self> {
        let keychain = ExtKeychain::from_seed(seed, network != Network::Main).ok()?;
        let id = ExtKeychain::derive_key_id(2, HARDENED | 0x4753_4231, HARDENED | 0x434F_5059, 0, 0);
        let mut child = keychain.derive_key(0, &id, SwitchCommitmentType::None).ok()?;
        let key = Zeroizing::new(child.0);
        child.0.zeroize();
        Some(Self(key))
    }

    fn seal(&self, salt: &[u8]) -> Option<Zeroizing<[u8; 32]>> {
        let mut key = Zeroizing::new([0u8; 32]);
        Hkdf::<Sha256>::new(Some(salt), self.0.as_ref()).expand(SEAL, key.as_mut()).ok()?;
        Some(key)
    }

    /// Each installation of a wallet has a file of its own: one restored from
    /// the words alone must not write over the copy of the one before it.
    fn name(&self, instance: &[u8; 16]) -> Option<String> {
        let mut tail = [0u8; 4];
        Hkdf::<Sha256>::new(Some(instance), self.0.as_ref()).expand(NAME, &mut tail).ok()?;
        Some(format!("GrinSight-copy-{}.gst", hex::encode(tail)))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Copy {
    pub(super) version: String,
    pub(super) network: String,
    pub(super) created: u64,
    /// Payments that were not finished then: they are not in the copy.
    pub(super) unfinished: usize,
    pub(super) wallet: WalletSnapshot,
    pub(super) window: Vec<String>,
}

impl Copy {
    fn validate(&self, network: Network) -> Result<(), String> {
        if self.version.is_empty() || self.version.len() > 32 || self.network != network.name() || self.created == 0
            || !settings::window_valid(&self.window)
        {
            return Err("invalid:copy".into());
        }
        self.wallet.validate()
    }

    /// The same for the same contents, whenever they were written down.
    fn digest(&self) -> Option<String> {
        struct Into(Sha256);
        impl Write for Into {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.update(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        let mut into = Into(Sha256::new());
        serde_json::to_writer(&mut into, &(&self.version, self.unfinished, &self.wallet, &self.window)).ok()?;
        Some(hex::encode(into.0.finalize()))
    }
}

pub(super) fn is(bytes: &[u8]) -> bool {
    reader::version(bytes) == Some(FRAME)
}

fn sealed(copy: &Copy, network: Network, key: &Key) -> Result<Zeroizing<Vec<u8>>, &'static str> {
    let mut count = file::Count(0);
    if serde_json::to_writer(&mut count, copy).is_err() {
        return Err(if count.0 > LIMIT { "copy_too_large" } else { "copy_contents" });
    }
    file::encrypt(count.0, network, FRAME, |salt| key.seal(salt), |out| {
        serde_json::to_writer(out, copy).map_err(|_| invalid())
    }).map_err(|_| "copy_contents")
}

/// Open a copy with the key of the words.
pub(super) fn open(bytes: &[u8], network: Network, key: &Key) -> Result<Copy, Refused> {
    let body = reader::body(bytes, network, FRAME, |salt| key.seal(salt).ok_or(Refused::Sealed))?;
    let copy: Copy = serde_json::from_slice(&body).map_err(|_| Refused::Contents)?;
    copy.validate(network).map_err(|_| Refused::Contents)?;
    Ok(copy)
}

/// What the interface says when a copy does not open: here it is the words,
/// not a password, that do not fit.
pub(super) fn refused(why: Refused) -> HostFail {
    fail(-32056, if why == Refused::Sealed { "transfer_words_or_damaged" } else { why.kind() }, "")
}

/// The file in the place of the copy, if it is one this wallet wrote: when it
/// was made. 0: that cannot be read, but the seal is ours.
fn ours(path: &Path, network: Network, key: &Key) -> Result<Option<u64>, &'static str> {
    #[derive(Deserialize)]
    struct Made { created: u64 }
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("copy_folder"),
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err("copy_foreign"),
    }
    // One that is held by another program for a moment, or is not here but in
    // a cloud, is not somebody else's
    let bytes = Zeroizing::new(file::source(path).map_err(|e| if e.kind == "transfer_read" { "copy_folder" } else { "copy_foreign" })?);
    // An older copy may hold what this version does not read: the seal is enough.
    match reader::body(bytes.as_slice(), network, FRAME, |salt| key.seal(salt).ok_or(Refused::Sealed)) {
        Ok(body) => Ok(Some(serde_json::from_slice::<Made>(&body).map_or(0, |made| made.created))),
        Err(_) => Err("copy_foreign"),
    }
}

/// A copy newer than any this profile knows of was made by the same wallet
/// before its folder was put back from a backup: it holds more. It keeps its
/// contents under a name of its own, and the new one takes the place.
fn aside(path: &Path, made: u64) -> Result<String, &'static str> {
    let stem = path.file_stem().and_then(|s| s.to_str()).ok_or("copy_write")?;
    for number in 0..100u32 {
        let name = if number == 0 { format!("{stem}-{made}.gst") } else { format!("{stem}-{made}-{number}.gst") };
        let kept = path.with_file_name(&name);
        match kept.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => continue,
        }
        fs::rename(path, &kept).map_err(|_| "copy_write")?;
        return Ok(name);
    }
    Err("copy_write")
}

/// Beside its place, to the disk, read back and opened, and only then into its place.
fn write(path: &Path, bytes: &[u8], network: Network, key: &Key, newest: &dyn Fn() -> bool, room: &mut dyn FnMut() -> Result<(), &'static str>) -> Result<(), &'static str> {
    let failed = |_| "copy_write";
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".");
    clear_parts(path, &name);
    // a name of its own: an older writer may still hold the one before it
    let mut random = [0u8; 4];
    getrandom::getrandom(&mut random).map_err(|_| "copy_write")?;
    name.push(format!("{}.part", hex::encode(random)));
    let part = path.with_file_name(name);
    let written = (|| {
        let mut out = fs::OpenOptions::new().write(true).create_new(true).open(&part).map_err(failed)?;
        out.write_all(bytes).and_then(|()| out.sync_all()).map_err(failed)?;
        drop(out);
        let back = fs::read(&part).map_err(failed)?;
        open(&back, network, key).map_err(|_| "copy_write")?;
        if !newest() { return Err("copy_write"); }
        // whole and ready: only now the one in its place makes way
        room()?;
        fs::rename(&part, path).map_err(failed)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    written
}

/// What a write that was cut off left behind, an hour old and more.
fn clear_parts(path: &Path, begins: &std::ffi::OsStr) {
    let (Some(begins), Some(Ok(entries))) = (begins.to_str(), path.parent().map(fs::read_dir)) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str().is_some_and(|name| name.starts_with(begins) && name.ends_with(".part"))
            && entry.metadata().is_ok_and(|meta| meta.is_file() && meta.modified().ok()
                .and_then(|at| at.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(60 * 60)))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// What the thread that writes was given. It never touches the wallet.
struct Task {
    copy: Copy,
    unchanged: bool,
    /// The newest copy this profile knows of.
    known: u64,
    /// Copies it began and has no word of: one of them can be the one that is there.
    begun: Vec<u64>,
    turn: u64,
    folder: PathBuf,
    name: String,
    network: Network,
    key: Arc<Key>,
    places: Places,
}

impl Task {
    /// The name a newer copy was put aside under, if there was one.
    fn run(self) -> Result<Option<String>, &'static str> {
        let folder = file::folder(&self.folder, &self.places).map_err(|_| "copy_folder")?;
        let path = folder.join(&self.name);
        let there = ours(&path, self.network, &self.key)?;
        if there.is_some_and(|made| made <= self.known) && self.unchanged {
            return Ok(None);
        }
        let bytes = sealed(&self.copy, self.network, &self.key)?;
        let newest = || TURN.load(Ordering::SeqCst) == self.turn;
        if !newest() { return Err("copy_write"); }
        let fuller = there.filter(|made| *made > self.known && !self.begun.contains(made));
        let mut kept = None;
        let written = write(&path, &bytes, self.network, &self.key, &newest, &mut || {
            if let Some(made) = fuller { kept = Some(aside(&path, made)?); }
            Ok(())
        });
        if let (Err(_), Some(name)) = (&written, &kept) {
            // back in its place: the next attempt finds it there and names it
            let _ = fs::rename(path.with_file_name(name), &path);
        }
        written.map(|()| kept)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    folder: Option<PathBuf>,
    /// The last copy that is in its place, and what it held.
    #[serde(default)]
    at: Option<u64>,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    unfinished: usize,
    /// When the newest copy was made that this profile knows of, in any folder.
    #[serde(default)]
    known: u64,
    /// When copies were begun whose end this profile has not learned: the wallet
    /// was closed first. They are its own, not newer ones of another wallet.
    #[serde(default)]
    begun: Vec<u64>,
    /// The name of a newer copy that was found and kept.
    #[serde(default)]
    kept: Option<String>,
    /// Since when no copy could be written, and why.
    #[serde(default)]
    failing: Option<(u64, String)>,
}

struct Writing {
    done: Receiver<Result<Option<String>, &'static str>>,
    at: u64,
    digest: String,
    unfinished: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choose {
    /// `null` stops the copies; the file that is there stays.
    folder: Option<PathBuf>,
}

pub(crate) struct Service {
    file: Option<ModuleFile>,
    saved: Saved,
    key: Option<Arc<Key>>,
    name: Option<String>,
    network: Network,
    places: Places,
    own: PathBuf,
    next: Instant,
    writing: Option<Writing>,
    /// What was chosen cannot be read any more: there is no copy, and no word of it.
    lost: bool,
    /// The owner is to be told; `host.status` says it.
    stopped: Arc<AtomicBool>,
}

/// Where this wallet keeps what was chosen for its copies.
pub(crate) fn directory(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("copies-{}", hex::encode(instance)))
}

impl Service {
    pub(crate) fn new(places: &Places, secrets: &Secrets, stopped: Arc<AtomicBool>) -> Self {
        let directory = directory(&places.profile, &secrets.instance);
        let file = ModuleFile::new(directory, &secrets.root, DOMAIN, 64 * 1024).ok();
        let (saved, lost) = match file.as_ref().map(ModuleFile::load::<Saved>) {
            Some(Ok(saved)) => (saved, false),
            Some(Err(_)) => (Saved::default(), true),
            None => (Saved::default(), false),
        };
        let key = Key::derive(&secrets.seed, secrets.network).map(Arc::new);
        Self {
            file,
            saved,
            name: key.as_ref().and_then(|key| key.name(&secrets.instance)),
            key,
            network: secrets.network,
            places: places.clone(),
            own: places.profile.join(crate::session::ui_directory(&secrets.instance))
                .join(if secrets.network == Network::Main { "main.txt" } else { "test.txt" }),
            next: places.clock.now().checked_add(FIRST).unwrap_or_else(|| places.clock.now()),
            writing: None,
            lost,
            stopped,
        }
    }

    fn problem(&self) -> Option<&str> { self.saved.failing.as_ref().map(|(_, why)| why.as_str()) }

    /// Written down when it begins and when it changes, not at every attempt.
    fn failed(&mut self, now: u64, why: &str) {
        let since = self.saved.failing.as_ref().map_or(now, |(since, _)| (*since).min(now));
        let failing = Some((since, why.to_owned()));
        if self.saved.failing == failing { return; }
        let next = Saved { failing, ..self.saved.clone() };
        if self.keep(next.clone()).is_err() { self.saved = next; }
    }

    fn told(&self) -> Value {
        json!({
            "available": self.file.is_some() && self.key.is_some(),
            "folder": self.saved.folder, "file": self.name, "at": self.saved.at, "unfinished": self.saved.unfinished,
            "working": self.writing.is_some(), "problem": self.problem(),
            "kept": self.saved.kept, "stopped": self.stopped.load(Ordering::SeqCst),
        })
    }

    fn keep(&mut self, next: Saved) -> Result<(), HostFail> {
        let unavailable = || fail(-32056, "copy_unavailable", "");
        self.file.as_ref().ok_or_else(unavailable)?.save(&next).map_err(|_| unavailable())?;
        self.saved = next;
        self.lost = false;
        Ok(())
    }

    pub(crate) fn call(&mut self, bridge: &HostBridge, method: &str, params: &str) -> Result<Value, HostFail> {
        match method {
            "status" => {}
            "choose" => {
                let asked: Choose = serde_json::from_str(params).map_err(|_| bad_params("params"))?;
                let folder = match asked.folder {
                    // without the words written down nothing could open it (ADR-079)
                    Some(_) if bridge.core().may_receive().is_err() => return Err(fail(-32026, "words_first", "")),
                    Some(folder) => Some(file::folder(&folder, &self.places)?),
                    None => None,
                };
                // a copy in another folder says nothing about this one
                self.keep(Saved { folder, known: self.saved.known, begun: self.saved.begun.clone(), ..Saved::default() })?;
                // a copy still being written to the folder before does not take its place
                TURN.fetch_add(1, Ordering::SeqCst);
                self.writing = None;
                self.stopped.store(false, Ordering::SeqCst);
                self.next = self.places.clock.now();
            }
            "now" => self.next = self.places.clock.now(),
            _ => return Err(bad_params("method")),
        }
        Ok(self.told())
    }

    pub(crate) fn poll(&mut self, bridge: &HostBridge, senders: &crate::senders::Service, now: u64) {
        self.finish(now);
        self.stopped.store(self.lost || (self.saved.folder.is_some()
            && self.saved.failing.as_ref().is_some_and(|(since, _)| now.saturating_sub(*since) >= STOPPED_AFTER)), Ordering::SeqCst);
        if self.writing.is_some() || self.places.clock.now() < self.next || self.saved.folder.is_none()
            || bridge.core().may_receive().is_err()
        {
            return;
        }
        self.next = self.places.clock.now().checked_add(EVERY).unwrap_or(self.next);
        if let Err(why) = self.begin(bridge, senders, now) {
            self.failed(now, why);
        }
    }

    fn begin(&mut self, bridge: &HostBridge, senders: &crate::senders::Service, now: u64) -> Result<(), &'static str> {
        let contents = "copy_contents";
        if self.saved.folder.is_none() || self.key.is_none() || self.name.is_none() { return Err(contents); }
        let (mut wallet, unfinished) = bridge.copy_snapshot().map_err(|_| contents)?;
        // Only names beside payments: without them the copy is still whole.
        let _ = senders.name_senders(&mut wallet);
        let copy = Copy {
            version: VERSION.into(),
            network: self.network.name().into(),
            created: now,
            unfinished,
            wallet,
            window: settings::window(&self.places.profile, Some(&self.own)).unwrap_or_default(),
        };
        copy.validate(self.network).map_err(|_| contents)?;
        let digest = copy.digest().ok_or(contents)?;
        let before = self.saved.begun.clone();
        let mut begun = before.clone();
        begun.push(now);
        begun.drain(..begun.len().saturating_sub(BEGUN));
        self.keep(Saved { begun, ..self.saved.clone() }).map_err(|_| contents)?;
        let (Some(folder), Some(key), Some(name)) = (&self.saved.folder, &self.key, &self.name) else { return Err(contents) };
        let task = Task {
            known: self.saved.known,
            begun: before,
            turn: TURN.fetch_add(1, Ordering::SeqCst).saturating_add(1),
            unchanged: self.saved.digest.as_deref() == Some(digest.as_str()),
            copy,
            folder: folder.clone(),
            name: name.clone(),
            network: self.network,
            key: Arc::clone(key),
            places: self.places.clone(),
        };
        let (tell, done) = mpsc::channel();
        std::thread::Builder::new().name("copy".into())
            .spawn(move || { let _ = tell.send(task.run()); }).map_err(|_| "copy_write")?;
        self.writing = Some(Writing { done, at: now, digest, unfinished });
        Ok(())
    }

    fn finish(&mut self, now: u64) {
        let Some(writing) = &self.writing else { return };
        let done = match writing.done.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("copy_write"),
            Ok(done) => done,
        };
        let Some(writing) = self.writing.take() else { return };
        match done {
            Ok(kept) => {
                let next = Saved {
                    at: Some(writing.at), digest: Some(writing.digest), unfinished: writing.unfinished, known: self.saved.known.max(writing.at),
                    begun: Vec::new(),
                    kept: kept.or_else(|| self.saved.kept.clone()), failing: None, folder: self.saved.folder.clone(),
                };
                if self.keep(next).is_err() { self.failed(now, "copy_contents"); }
            }
            Err(why) => {
                // before that step nothing was put in the folder
                if why != "copy_write" { self.saved.begun.retain(|at| *at != writing.at); }
                self.failed(now, why);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    fn copy(name: &str) -> Copy {
        Copy {
            version: VERSION.into(), network: Network::Automated.name().into(), created: 7, unfinished: 0,
            wallet: serde_json::from_value(json!({
                "address": "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a", "nostr": null,
                "contacts": [{"key": "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", "name": name,
                    "address": null, "glaux_invite": null, "chat_only": false, "checked": false}],
                "contact_links": [], "messages": [], "groups": [], "payments": [], "unrecorded": [], "kept": []
            })).unwrap_or_else(|e| panic!("{e}")),
            window: vec!["lang=ru".into()],
        }
    }

    fn key(byte: u8) -> TestResult<Key> {
        Key::derive(&[byte; 32], Network::Automated).checked()
    }

    #[test]
    fn a_copy_opens_with_its_words_only_and_is_no_file_of_a_password() -> TestResult {
        let (own, other) = (key(1)?, key(2)?);
        let bytes = sealed(&copy("Bob"), Network::Automated, &own).checked()?;
        assert!(is(&bytes));
        assert_eq!(open(&bytes, Network::Automated, &own).ok().checked()?.wallet.contacts.len(), 1);
        assert_eq!(open(&bytes, Network::Automated, &other).err(), Some(Refused::Sealed));
        assert_eq!(open(&bytes, Network::Main, &own).err(), Some(Refused::OtherNetwork));
        assert_eq!(reader::read(bytes.as_slice(), Network::Automated, "a password long enough").err(), Some(Refused::Format));
        assert!(!bytes.windows(3).any(|w| w == b"Bob"));
        for at in [16, 17, 20, 40, 60, 100, bytes.len() - 1] {
            let mut damaged = bytes.to_vec();
            *damaged.get_mut(at).checked()? ^= 1;
            assert!(open(&damaged, Network::Automated, &own).is_err(), "{at}");
        }
        assert!(open(bytes.get(..bytes.len() - 1).checked()?, Network::Automated, &own).is_err());
        // two installations of one wallet never share a file
        assert_ne!(own.name(&[1; 16]), own.name(&[2; 16]));
        assert_ne!(own.name(&[1; 16]), other.name(&[1; 16]));
        Ok(())
    }

    #[test]
    fn a_copy_takes_the_place_of_its_own_file_only() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let path = dir.path().canonicalize().checked()?.join("GrinSight-copy-00000000.gst");
        let (own, other) = (key(1)?, key(2)?);
        let net = Network::Automated;
        let write = |path: &Path, bytes: &[u8]| write(path, bytes, net, &own, &|| true, &mut || Ok(()));
        let alone = || fs::read_dir(dir.path()).map(|all| all.count() == 1).unwrap_or(false);
        assert_eq!(ours(&path, net, &own), Ok(None));
        let first = sealed(&copy("Bob"), net, &own).checked()?;
        write(&path, &first).checked()?;
        assert_eq!(ours(&path, net, &own), Ok(Some(7)));
        assert_eq!(ours(&path, net, &other), Err("copy_foreign"));
        // a leftover of a cut write does not stay in the way
        let part = path.with_extension("gst.0a1b2c3d.part");
        fs::write(&part, b"half").checked()?;
        fs::File::options().write(true).open(&part).checked()?
            .set_modified(std::time::SystemTime::now().checked_sub(Duration::from_secs(7200)).checked()?).checked()?;
        write(&path, &sealed(&copy("Eve"), net, &own).checked()?).checked()?;
        let now = open(&fs::read(&path).checked()?, net, &own).ok().checked()?;
        assert_eq!(now.wallet.contacts.first().checked()?.name, "Eve");
        assert!(alone());
        // bytes that do not open are not put there, nor those of an older writer
        assert_eq!(write(&path, b"not a copy"), Err("copy_write"));
        assert_eq!(super::write(&path, &first, net, &own, &|| false, &mut || Ok(())), Err("copy_write"));
        assert!(alone() && open(&fs::read(&path).checked()?, net, &own).ok().checked()?.wallet.contacts.first().checked()?.name == "Eve");
        // one that is put aside keeps its contents, and nothing is written over
        let kept = aside(&path, 7).checked()?;
        assert_eq!(kept, "GrinSight-copy-00000000-7.gst");
        write(&path, &first).checked()?;
        assert_eq!(aside(&path, 7).checked()?, "GrinSight-copy-00000000-7-1.gst");
        assert_eq!(open(&fs::read(path.with_file_name(kept)).checked()?, net, &own).ok().checked()?.wallet.contacts.first().checked()?.name, "Eve");
        for foreign in [b"notes of the owner".as_slice(), b""] {
            fs::write(&path, foreign).checked()?;
            assert_eq!(ours(&path, net, &own), Err("copy_foreign"));
        }
        Ok(())
    }

    #[test]
    fn the_time_alone_is_no_change() -> TestResult {
        let (one, mut later) = (copy("Bob"), copy("Bob"));
        later.created = 9;
        assert_eq!(one.digest().checked()?, later.digest().checked()?);
        assert_ne!(one.digest(), copy("Eve").digest());
        Ok(())
    }
}
