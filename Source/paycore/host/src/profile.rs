//! The profile file: what the wallet cannot be opened without, sealed under
//! the user's password.
//!
//! `profile.json` holds the seed, the root key of the journal, the wallet
//! instance and the key that wraps the tail guard's key where the operating
//! system offers nothing better. All of it is one sealed blob
//! (XChaCha20-Poly1305); the key comes from the password through scrypt.
//! The parameters, the salt and the network are in the clear and are bound
//! to the blob, so none of them can be swapped without the password.
//!
//! The file is written whole to a temporary name, flushed, and renamed.
#[cfg(test)]
#[path = "../../../test-support/checked.rs"]
mod checked;
#[cfg(test)]
use checked::{Checked, TestResult};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// Name of the profile file inside the profile directory.
pub const FILE: &str = "profile.json";
const TMP: &str = "profile.json.tmp";
const LOCK: &str = "profile.publish.lock";
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FORMAT: &str = "grinsight-fly-profile";
const VERSION: u32 = 1;
/// Nothing we write comes near this; anything larger is not ours.
const MAX_FILE_LEN: u64 = 8 * 1024;
const PLAIN_VERSION: u8 = 1;
/// Highest cost accepted from a file: 2^20 blocks is 1 GB of memory.
pub const MAX_LOG_N: u8 = 20;
const SCRYPT_R: u32 = 8;
const SCRYPT_P: u32 = 1;
/// Longest password, in bytes.
pub const MAX_PASSWORD_LEN: usize = 1024;
/// Short passwords from previous releases still unlock their existing vaults.
pub const MIN_NEW_PASSWORD_CHARS: usize = 12;

/// The chain a profile belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    /// The main network.
    Main,
    /// The public test network.
    Test,
    /// The chain of automated tests; only a test program accepts it.
    Automated,
}

impl Network {
    /// The name used in requests and in the profile file.
    pub fn name(self) -> &'static str {
        match self {
            Network::Main => "main",
            Network::Test => "test",
            Network::Automated => "automated",
        }
    }
    /// The network of that name.
    pub fn from_name(name: &str) -> Option<Network> {
        match name {
            "main" => Some(Network::Main),
            "test" => Some(Network::Test),
            "automated" => Some(Network::Automated),
            _ => None,
        }
    }
    /// The tag the journal is bound to.
    pub fn tag(self) -> u8 {
        match self {
            Network::Main => 1,
            Network::Test => 2,
            Network::Automated => 3,
        }
    }
}

/// What the sealed blob holds.
pub struct Secrets {
    /// The chain.
    pub network: Network,
    /// Seed of the wallet: the entropy the recovery phrase stands for.
    pub seed: Zeroizing<Vec<u8>>,
    /// Root key of the journal.
    pub root: Zeroizing<[u8; 32]>,
    /// Wraps the tail guard's key where the operating system has no keeper
    /// of its own.
    pub guard_wrap: Zeroizing<[u8; 32]>,
    /// Random identifier of this wallet instance.
    pub instance: [u8; 16],
    /// Account of the wallet.
    pub account: u32,
    /// A wallet created in the UI cannot be unlocked until its backup is checked.
    pub backup_pending: bool,
}

/// Why the profile could not be read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileError {
    /// There is no profile file.
    Missing,
    /// There already is one; it is never overwritten by a new profile.
    Exists,
    /// Another application process owns this profile.
    Busy,
    /// The password does not open the blob (or the blob was altered: the
    /// two cannot be told apart).
    WrongPassword,
    /// The file is not a profile this program can read.
    Damaged(&'static str),
    /// The password is empty or too long, or the seed has no valid length.
    BadInput(&'static str),
    /// The file system refused.
    Io(io::ErrorKind),
    /// The random generator of the operating system failed.
    Rng,
}

impl From<io::Error> for ProfileError {
    fn from(e: io::Error) -> Self {
        ProfileError::Io(e.kind())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OnDisk {
    format: String,
    version: u32,
    network: String,
    kdf: String,
    log_n: u8,
    r: u32,
    p: u32,
    salt: String,
    nonce: String,
    sealed: String,
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub(crate) fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    <[u8; N]>::try_from(unhex_vec(text, N)?).ok()
}

fn unhex_vec(text: &str, max: usize) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() & 1 == 1 || bytes.len() / 2 > max {
        return None;
    }
    let digit = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => c.checked_sub(b'0'),
            b'a'..=b'f' => c.checked_sub(b'a').and_then(|d| d.checked_add(10)),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let (hi, lo) = (digit(*pair.first()?)?, digit(*pair.get(1)?)?);
        out.push(hi.checked_mul(16)?.checked_add(lo)?);
    }
    Some(out)
}

/// What is in the clear and bound to the blob.
fn bound(network: Network, log_n: u8, salt: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(FORMAT.as_bytes());
    out.push(0);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.push(network.tag());
    out.push(log_n);
    out.extend_from_slice(&SCRYPT_R.to_le_bytes());
    out.extend_from_slice(&SCRYPT_P.to_le_bytes());
    out.extend_from_slice(salt);
    out
}

fn derive(password: &[u8], salt: &[u8; 32], log_n: u8) -> Result<Zeroizing<[u8; 32]>, ProfileError> {
    if password.is_empty() || password.len() > MAX_PASSWORD_LEN {
        return Err(ProfileError::BadInput("password length"));
    }
    let params = scrypt::Params::new(log_n, SCRYPT_R, SCRYPT_P)
        .map_err(|_| ProfileError::Damaged("key derivation parameters"))?;
    let mut key = Zeroizing::new([0u8; 32]);
    scrypt::scrypt(password, salt, &params, key.as_mut())
        .map_err(|_| ProfileError::Damaged("key derivation parameters"))?;
    Ok(key)
}

fn encode(s: &Secrets) -> Result<Zeroizing<Vec<u8>>, ProfileError> {
    if ![16, 20, 24, 28, 32].contains(&s.seed.len()) {
        return Err(ProfileError::BadInput("seed length"));
    }
    let seed_len = u8::try_from(s.seed.len()).map_err(|_| ProfileError::BadInput("seed length"))?;
    let mut out = Zeroizing::new(Vec::with_capacity(128));
    out.push(PLAIN_VERSION);
    out.push(s.network.tag());
    out.extend_from_slice(&s.account.to_le_bytes());
    out.extend_from_slice(&s.instance);
    out.extend_from_slice(s.root.as_ref());
    out.extend_from_slice(s.guard_wrap.as_ref());
    out.push(seed_len);
    out.extend_from_slice(&s.seed);
    if s.backup_pending {
        out.push(1);
    }
    Ok(out)
}

fn decode(plain: &[u8], network: Network) -> Option<Secrets> {
    let (head, rest) = plain.split_first_chunk::<2>()?;
    if *head != [PLAIN_VERSION, network.tag()] {
        return None;
    }
    let (account, rest) = rest.split_first_chunk::<4>()?;
    let (instance, rest) = rest.split_first_chunk::<16>()?;
    let (root, rest) = rest.split_first_chunk::<32>()?;
    let (guard_wrap, rest) = rest.split_first_chunk::<32>()?;
    let (seed_len, rest) = rest.split_first()?;
    if ![16, 20, 24, 28, 32].contains(seed_len) {
        return None;
    }
    let (seed, flags) = rest.split_at_checked(usize::from(*seed_len))?;
    // Completed profiles retain the original encoding and can be opened by older builds.
    let backup_pending = match flags {
        [] => false,
        [1] if *seed_len == 32 => true,
        _ => return None,
    };
    Some(Secrets {
        network,
        seed: Zeroizing::new(seed.to_vec()),
        root: Zeroizing::new(*root),
        guard_wrap: Zeroizing::new(*guard_wrap),
        instance: *instance,
        account: u32::from_le_bytes(*account),
        backup_pending,
    })
}

/// Seal `secrets` under `password` and return the text of the profile file.
pub fn seal(secrets: &Secrets, password: &[u8], log_n: u8) -> Result<String, ProfileError> {
    let mut salt = [0u8; 32];
    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut salt).map_err(|_| ProfileError::Rng)?;
    getrandom::getrandom(&mut nonce).map_err(|_| ProfileError::Rng)?;
    let key = derive(password, &salt, log_n)?;
    let plain = encode(secrets)?;
    let aad = bound(secrets.network, log_n, &salt);
    let sealed = XChaCha20Poly1305::new(key.as_ref().into())
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: plain.as_slice(),
                aad: &aad,
            },
        )
        .map_err(|_| ProfileError::Damaged("sealing"))?;
    let disk = OnDisk {
        format: FORMAT.to_string(),
        version: VERSION,
        network: secrets.network.name().to_string(),
        kdf: "scrypt".to_string(),
        log_n,
        r: SCRYPT_R,
        p: SCRYPT_P,
        salt: hex(&salt),
        nonce: hex(&nonce),
        sealed: hex(&sealed),
    };
    serde_json::to_string_pretty(&disk).map_err(|_| ProfileError::Damaged("encoding"))
}

pub(crate) fn file_kind(path: &Path) -> io::Result<bool> {
    let found = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if found.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(false);
        }
    }
    Ok(found.file_type().is_file())
}

fn check_file(path: &Path) -> Result<(), ProfileError> {
    match file_kind(path) {
        Ok(true) => Ok(()),
        Ok(false) => Err(ProfileError::Damaged("expected an ordinary file")),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Err(ProfileError::Missing),
        Err(err) => Err(err.into()),
    }
}

fn read(dir: &Path) -> Result<OnDisk, ProfileError> {
    let path = dir.join(FILE);
    check_file(&path)?;
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ProfileError::Missing),
        Err(e) => return Err(e.into()),
    };
    let mut text = String::new();
    file.take(MAX_FILE_LEN.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(|e| match e.kind() {
            io::ErrorKind::InvalidData => ProfileError::Damaged("not text"),
            kind => ProfileError::Io(kind),
        })?;
    if u64::try_from(text.len()).map_or(true, |n| n > MAX_FILE_LEN) {
        return Err(ProfileError::Damaged("too large"));
    }
    let disk: OnDisk = serde_json::from_str(&text).map_err(|_| ProfileError::Damaged("not a profile"))?;
    if disk.format != FORMAT || disk.version != VERSION || disk.kdf != "scrypt" {
        return Err(ProfileError::Damaged("unknown format"));
    }
    Ok(disk)
}

/// Whether the directory has a profile file at all.
pub fn exists(dir: &Path) -> bool {
    match fs::symlink_metadata(dir.join(FILE)) {
        Ok(_) => true,
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    }
}

/// The network a profile says it belongs to, without the password. It is
/// confirmed only by [`open`].
pub fn network(dir: &Path) -> Result<Network, ProfileError> {
    Network::from_name(&read(dir)?.network).ok_or(ProfileError::Damaged("network"))
}

/// Open the profile with `password`. A file that asks for less work than
/// `min_log_n` or for more than [`MAX_LOG_N`] is refused before any work.
pub fn open(dir: &Path, password: &[u8], min_log_n: u8) -> Result<Secrets, ProfileError> {
    let disk = read(dir)?;
    let network = Network::from_name(&disk.network).ok_or(ProfileError::Damaged("network"))?;
    if disk.log_n < min_log_n || disk.log_n > MAX_LOG_N || disk.r != SCRYPT_R || disk.p != SCRYPT_P {
        return Err(ProfileError::Damaged("key derivation parameters"));
    }
    let salt = unhex::<32>(&disk.salt).ok_or(ProfileError::Damaged("salt"))?;
    let nonce = unhex::<24>(&disk.nonce).ok_or(ProfileError::Damaged("nonce"))?;
    let sealed = unhex_vec(&disk.sealed, 512).ok_or(ProfileError::Damaged("blob"))?;
    let key = derive(password, &salt, disk.log_n)?;
    let aad = bound(network, disk.log_n, &salt);
    let plain = Zeroizing::new(
        XChaCha20Poly1305::new(key.as_ref().into())
            .decrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: sealed.as_slice(),
                    aad: &aad,
                },
            )
            .map_err(|_| ProfileError::WrongPassword)?,
    );
    decode(&plain, network).ok_or(ProfileError::Damaged("content"))
}

/// Exclusive use of the profile path, including its guard and journal.
/// The existing lock file is kept across removal and creation of wallets.
pub(crate) struct Lease {
    dir: PathBuf,
    _file: File,
}

// On the single-threaded browser host, the virtual filesystem provides no
// OS file locks. Keep the lease within the worker, like the journal lock.
#[cfg(target_os = "emscripten")]
thread_local! {
    static LEASED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(target_os = "emscripten")]
impl Drop for Lease {
    fn drop(&mut self) {
        LEASED.with(|paths| paths.borrow_mut().retain(|p| p != &self.dir));
    }
}

impl Lease {
    pub(crate) fn acquire(dir: &Path) -> Result<Self, ProfileError> {
        #[cfg(target_os = "emscripten")]
        let dir = &dir.canonicalize()?;
        let path = dir.join(LOCK);
        match check_file(&path) {
            Ok(()) | Err(ProfileError::Missing) => {}
            Err(err) => return Err(err),
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        #[cfg(not(target_os = "emscripten"))]
        file.try_lock().map_err(|err| match err {
            fs::TryLockError::WouldBlock => ProfileError::Busy,
            fs::TryLockError::Error(error) => error.into(),
        })?;
        #[cfg(target_os = "emscripten")]
        LEASED.with(|paths| {
            let mut paths = paths.borrow_mut();
            if paths.iter().any(|p| p == dir) {
                return Err(ProfileError::Busy);
            }
            paths.push(dir.to_path_buf());
            Ok(())
        })?;
        Ok(Self {
            dir: dir.to_path_buf(),
            _file: file,
        })
    }

    pub(crate) fn write_new(&self, text: &str) -> Result<(), ProfileError> {
        if exists(&self.dir) {
            return Err(ProfileError::Exists);
        }
        self.write(text, false)
    }

    pub(crate) fn replace(&self, text: &str) -> Result<(), ProfileError> {
        check_file(&self.dir.join(FILE))?;
        self.write(text, true)
    }

    fn write(&self, text: &str, replace: bool) -> Result<(), ProfileError> {
        // tempfile calls MoveFileExW directly, so both paths must already
        // use Windows's extended spelling to support deep portable folders.
        #[cfg(windows)]
        let directory = self.dir.canonicalize()?;
        #[cfg(not(windows))]
        let directory = &self.dir;
        let mut tmp = tempfile::Builder::new().prefix(".profile-").tempfile_in(&directory)?;
        tmp.write_all(text.as_bytes())?;
        tmp.as_file().sync_all()?;
        let path = directory.join(FILE);
        if replace || cfg!(target_os = "emscripten") {
            tmp.persist(path).map_err(|err| err.error)?;
        } else {
            tmp.persist_noclobber(path).map_err(|err| match err.error.kind() {
                io::ErrorKind::AlreadyExists => ProfileError::Exists,
                _ => err.error.into(),
            })?;
        }
        if let Ok(d) = File::open(&self.dir) {
            let _ = d.sync_all();
        }
        Ok(())
    }

    /// Finish a removal after the owning worker has stopped and its files
    /// have been removed. The old temporary name may remain after upgrade.
    pub(crate) fn remove(&self) -> Result<(), ProfileError> {
        for name in [TMP, FILE] {
            match fs::remove_file(self.dir.join(name)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
}

/// Publish a new encrypted profile file without replacing an existing file.
pub fn write_new(dir: &Path, text: &str) -> Result<(), ProfileError> {
    Lease::acquire(dir)?.write_new(text)
}

/// Replace an existing encrypted profile file under the profile lock.
pub fn replace(dir: &Path, text: &str) -> Result<(), ProfileError> {
    Lease::acquire(dir)?.replace(text)
}

/// Remove the encrypted profile file after the caller has removed its state.
pub fn remove(dir: &Path) -> Result<(), ProfileError> {
    Lease::acquire(dir)?.remove()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn vault_publication_and_replacement_support_deep_windows_paths() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("a".repeat(130)).join("b".repeat(130));
        fs::create_dir_all(&dir)?;
        write_new(&dir, "synthetic vault").map_err(|_| io::Error::other("publish"))?;
        replace(&dir, "replacement").map_err(|_| io::Error::other("replace"))?;
        assert_eq!(fs::read_to_string(dir.join(FILE))?, "replacement");
        Ok(())
    }

    fn secrets(network: Network, seed_len: usize) -> Secrets {
        Secrets {
            network,
            seed: Zeroizing::new((0..seed_len).map(|i| { let [byte, ..] = i.to_le_bytes(); byte }).collect()),
            root: Zeroizing::new([0x11; 32]),
            guard_wrap: Zeroizing::new([0x22; 32]),
            instance: [0x33; 16],
            account: 7,
            backup_pending: false,
        }
    }
    fn temp(tag: &str) -> TestResult<std::path::PathBuf> {
        let mut r = [0u8; 8];
        getrandom::getrandom(&mut r).checked()?;
        let p = std::env::temp_dir().join(format!("fly-profile-{tag}-{}", u64::from_le_bytes(r)));
        fs::create_dir_all(&p).checked()?;
        Ok(p)
    }
    fn same(a: &Secrets, b: &Secrets) -> bool {
        a.network == b.network
            && a.seed == b.seed
            && a.root == b.root
            && a.guard_wrap == b.guard_wrap
            && a.instance == b.instance
            && a.account == b.account
    }

    #[test]
    fn one_profile_wins_concurrent_creation() -> TestResult {
        use std::sync::Barrier;
        for _ in 0..16 {
            let dir = temp("single-winner")?;
            let gate = Barrier::new(8);
            let results = std::thread::scope(|scope| {
                let mut jobs = Vec::new();
                for n in 0..8 {
                    let gate = &gate;
                    let dir = &dir;
                    jobs.push(scope.spawn(move || {
                        let contents = format!("fixture-{n}");
                        gate.wait();
                        (write_new(dir, &contents), contents)
                    }));
                }
                jobs.into_iter().map(|job| job.join().map_err(|_| io::Error::other("fixture thread")))
                    .collect::<io::Result<Vec<_>>>()
            }).checked()?;
            let actual = fs::read_to_string(dir.join(FILE)).checked()?;
            fs::remove_dir_all(dir).checked()?;
            let winners: Vec<_> = results.iter().filter(|(result, _)| result.is_ok()).collect();
            assert_eq!(winners.len(), 1);
            assert!(winners.first().is_some_and(|(_, written)| written == &actual));
            assert!(results.iter().all(|(result, _)| matches!(result,
                Ok(()) | Err(ProfileError::Exists | ProfileError::Busy))));
        }
        Ok(())
    }

    #[test]
    fn a_profile_opens_with_its_password_only() -> TestResult {
        let dir = temp("open")?;
        assert_eq!(open(&dir, b"pw", 10).err(), Some(ProfileError::Missing));
        for len in [16, 20, 24, 28, 32] {
            let s = secrets(Network::Test, len);
            let text = seal(&s, b"correct horse", 10).checked()?;
            let _ = fs::remove_file(dir.join(FILE));
            write_new(&dir, &text).checked()?;
            assert!(same(&open(&dir, b"correct horse", 10).checked()?, &s));
            assert_eq!(open(&dir, b"correct horsf", 10).err(), Some(ProfileError::WrongPassword));
        }
        assert_eq!(network(&dir).checked()?, Network::Test);
        // a new profile never replaces one that is there
        let text = seal(&secrets(Network::Main, 32), b"other", 10).checked()?;
        assert_eq!(write_new(&dir, &text).err(), Some(ProfileError::Exists));
        assert!(open(&dir, b"correct horse", 10).is_ok());
        // a new password replaces the old one
        replace(&dir, &seal(&secrets(Network::Test, 32), b"next", 10).checked()?).checked()?;
        assert_eq!(open(&dir, b"correct horse", 10).err(), Some(ProfileError::WrongPassword));
        assert!(open(&dir, b"next", 10).is_ok());
        fs::remove_dir_all(&dir).checked()?;
        Ok(())
    }

    #[test]
    fn nothing_in_the_file_can_be_changed_without_the_password() -> TestResult {
        let dir = temp("bound")?;
        let s = secrets(Network::Test, 32);
        let text = seal(&s, b"pw", 11).checked()?;
        // the secrets are not in the file in any readable form
        for secret in [hex(&s.seed), hex(s.root.as_ref()), hex(s.guard_wrap.as_ref())] {
            assert!(!text.contains(&secret));
        }
        let put = |t: &str| fs::write(dir.join(FILE), t).checked();
        put(&text)?;
        assert!(open(&dir, b"pw", 10).is_ok());
        // the network in the clear is bound to the blob
        put(&text.replace("\"test\"", "\"main\""))?;
        assert_eq!(open(&dir, b"pw", 10).err(), Some(ProfileError::WrongPassword));
        // so is the cost of the key derivation
        put(&text.replace("\"log_n\": 11", "\"log_n\": 10"))?;
        assert_eq!(open(&dir, b"pw", 10).err(), Some(ProfileError::WrongPassword));
        // a file that asks for too little or too much work is refused unopened
        assert_eq!(open(&dir, b"pw", 11).err(), Some(ProfileError::Damaged("key derivation parameters")));
        put(&text.replace("\"log_n\": 11", "\"log_n\": 21"))?;
        assert_eq!(open(&dir, b"pw", 10).err(), Some(ProfileError::Damaged("key derivation parameters")));
        put(&text.replace("\"r\": 8", "\"r\": 1"))?;
        assert_eq!(open(&dir, b"pw", 10).err(), Some(ProfileError::Damaged("key derivation parameters")));
        // every byte of salt, nonce and blob matters
        let v: serde_json::Value = serde_json::from_str(&text).checked()?;
        for field in ["salt", "nonce", "sealed"] {
            let old = v.get(field).checked()?.as_str().checked()?;
            let flip = if old.starts_with('0') { "1" } else { "0" };
            let new = format!("{flip}{}", old.get(1..).checked()?);
            put(&text.replace(old, &new))?;
            assert_eq!(open(&dir, b"pw", 10).err(), Some(ProfileError::WrongPassword), "{field}");
        }
        // not a profile at all, an unknown field, an oversized file
        put("{}")?;
        assert_eq!(open(&dir, b"pw", 10).err(), Some(ProfileError::Damaged("not a profile")));
        put(&text.replacen('{', "{\"extra\": 1,", 1))?;
        assert_eq!(open(&dir, b"pw", 10).err(), Some(ProfileError::Damaged("not a profile")));
        put(&format!("{text}{}", " ".repeat(9000)))?;
        assert_eq!(open(&dir, b"pw", 10).err(), Some(ProfileError::Damaged("too large")));
        // passwords
        assert_eq!(seal(&s, b"", 10).err(), Some(ProfileError::BadInput("password length")));
        assert_eq!(seal(&s, &[b'a'; 1025], 10).err(), Some(ProfileError::BadInput("password length")));
        assert_eq!(seal(&secrets(Network::Test, 17), b"pw", 10).err(), Some(ProfileError::BadInput("seed length")));
        fs::remove_dir_all(&dir).checked()?;
        Ok(())
    }
}
