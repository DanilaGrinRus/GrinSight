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
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{fs, io, io::Write};
use zeroize::{Zeroize, Zeroizing};

/// The version of the frame; 1 is the file with a password of its own.
pub(crate) const FRAME: u8 = 2;
const VERSION: &str = "0.6.7";
const DOMAIN: &[u8] = b"GrinSight copy by itself v1";
const SEAL: &[u8] = b"GrinSight copy seal v1";
const NAME: &[u8] = b"GrinSight copy name v1";
const HARDENED: u32 = 0x8000_0000;
/// The first look comes soon after the wallet was opened: it takes along what
/// the last opening left behind.
const FIRST: Duration = Duration::from_secs(10);
const EVERY: Duration = Duration::from_secs(10 * 60);

/// Made of the words, for copies only. Wiped when the wallet is closed.
pub(crate) struct Key(Zeroizing<[u8; 32]>);

impl Key {
    /// A hardened path no output and no account uses.
    pub(crate) fn derive(seed: &[u8], network: Network) -> Option<Self> {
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

/// Whether the file in the place of the copy is one this wallet wrote.
fn ours(path: &Path, network: Network, key: &Key) -> Result<bool, &'static str> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("copy_folder"),
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err("copy_foreign"),
    }
    let bytes = Zeroizing::new(file::source(path).map_err(|_| "copy_foreign")?);
    // An older copy may hold what this version does not read: the seal is enough.
    match reader::body(bytes.as_slice(), network, FRAME, |salt| key.seal(salt).ok_or(Refused::Sealed)) {
        Ok(_) => Ok(true),
        Err(_) => Err("copy_foreign"),
    }
}

/// Beside its place, to the disk, read back and opened, and only then into its place.
fn write(path: &Path, bytes: &[u8], network: Network, key: &Key) -> Result<(), &'static str> {
    let failed = |_| "copy_write";
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    match part.symlink_metadata() {
        Ok(meta) if meta.is_file() => fs::remove_file(&part).map_err(failed)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        _ => return Err("copy_foreign"),
    }
    let written = (|| {
        let mut out = fs::OpenOptions::new().write(true).create_new(true).open(&part).map_err(failed)?;
        out.write_all(bytes).and_then(|()| out.sync_all()).map_err(failed)?;
        drop(out);
        let back = fs::read(&part).map_err(failed)?;
        open(&back, network, key).map_err(|_| "copy_write")?;
        fs::rename(&part, path).map_err(failed)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    written
}

/// What the thread that writes was given. It never touches the wallet.
struct Task {
    copy: Copy,
    unchanged: bool,
    folder: PathBuf,
    name: String,
    network: Network,
    key: Arc<Key>,
    places: Places,
}

impl Task {
    fn run(self) -> Result<(), &'static str> {
        let folder = file::folder(&self.folder, &self.places).map_err(|_| "copy_folder")?;
        let path = folder.join(&self.name);
        if ours(&path, self.network, &self.key)? && self.unchanged {
            return Ok(());
        }
        let bytes = sealed(&self.copy, self.network, &self.key)?;
        write(&path, &bytes, self.network, &self.key)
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
}

struct Writing {
    done: Receiver<Result<(), &'static str>>,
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
    problem: Option<&'static str>,
}

impl Service {
    pub(crate) fn new(places: &Places, secrets: &Secrets) -> Self {
        let directory = places.profile.join(format!("copies-{}", hex::encode(secrets.instance)));
        let file = ModuleFile::new(directory, &secrets.root, DOMAIN, 64 * 1024).ok();
        let (file, saved) = match file.as_ref().map(ModuleFile::load::<Saved>) {
            Some(Ok(saved)) => (file, saved),
            _ => (None, Saved::default()),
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
            next: Instant::now().checked_add(FIRST).unwrap_or_else(Instant::now),
            writing: None,
            problem: None,
        }
    }

    fn told(&self) -> Value {
        json!({
            "available": self.file.is_some() && self.key.is_some(),
            "folder": self.saved.folder, "file": self.name, "at": self.saved.at, "unfinished": self.saved.unfinished,
            "working": self.writing.is_some(), "problem": self.problem,
        })
    }

    fn keep(&mut self, next: Saved) -> Result<(), HostFail> {
        let unavailable = || fail(-32056, "copy_unavailable", "");
        self.file.as_ref().ok_or_else(unavailable)?.save(&next).map_err(|_| unavailable())?;
        self.saved = next;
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
                self.keep(Saved { folder, ..Saved::default() })?;
                self.writing = None;
                self.problem = None;
                self.next = Instant::now();
            }
            "now" => self.next = Instant::now(),
            _ => return Err(bad_params("method")),
        }
        Ok(self.told())
    }

    pub(crate) fn poll(&mut self, bridge: &HostBridge, senders: &crate::senders::Service, now: u64) {
        self.finish();
        if self.writing.is_some() || Instant::now() < self.next || self.saved.folder.is_none()
            || bridge.core().may_receive().is_err()
        {
            return;
        }
        self.next = Instant::now().checked_add(EVERY).unwrap_or(self.next);
        if let Err(why) = self.begin(bridge, senders, now) {
            self.problem = Some(why);
        }
    }

    fn begin(&mut self, bridge: &HostBridge, senders: &crate::senders::Service, now: u64) -> Result<(), &'static str> {
        let contents = "copy_contents";
        let (Some(folder), Some(key), Some(name)) = (&self.saved.folder, &self.key, &self.name) else { return Err(contents) };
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
        let task = Task {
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

    fn finish(&mut self) {
        let Some(writing) = &self.writing else { return };
        let done = match writing.done.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("copy_write"),
            Ok(done) => done,
        };
        let Some(writing) = self.writing.take() else { return };
        self.problem = match done {
            Ok(()) => {
                let next = Saved { at: Some(writing.at), digest: Some(writing.digest), unfinished: writing.unfinished, ..self.saved.clone() };
                self.keep(next).err().map(|_| "copy_contents")
            }
            Err(why) => Some(why),
        };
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
        assert_eq!(ours(&path, net, &own), Ok(false));
        let first = sealed(&copy("Bob"), net, &own).checked()?;
        write(&path, &first, net, &own).checked()?;
        assert_eq!(ours(&path, net, &own), Ok(true));
        assert_eq!(ours(&path, net, &other), Err("copy_foreign"));
        // a leftover of a cut write does not stay in the way
        let part = path.with_extension("gst.part");
        fs::write(&part, b"half").checked()?;
        write(&path, &sealed(&copy("Eve"), net, &own).checked()?, net, &own).checked()?;
        let now = open(&fs::read(&path).checked()?, net, &own).ok().checked()?;
        assert_eq!(now.wallet.contacts.first().checked()?.name, "Eve");
        assert!(!part.exists());
        // bytes that do not open are not put there
        assert_eq!(write(&path, b"not a copy", net, &own), Err("copy_write"));
        assert!(!part.exists() && ours(&path, net, &own) == Ok(true));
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
