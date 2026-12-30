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
use crate::checked::{Checked, TestResult};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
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
const CONTACT_VERSION: u32 = 2;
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
    /// The owner has not written the words down yet. The wallet opens, and
    /// takes no money until then. An earlier version does not open it.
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
    ::hex::encode(bytes)
}

/// Profiles and mailbox filenames use canonical lowercase hex.
pub(crate) fn decode_lower_hex(text: &[u8], out: &mut [u8]) -> Option<()> {
    if text.iter().any(u8::is_ascii_uppercase) {
        return None;
    }
    ::hex::decode_to_slice(text, out).ok()
}

/// Exactly `digits` lowercase hex digits, the only form in which ids and
/// digests are written. `digits` counts characters, not the bytes they encode.
pub(crate) fn is_lower_hex(text: &str, digits: usize) -> bool {
    text.len() == digits && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let mut out = [0; N];
    decode_lower_hex(text.as_bytes(), &mut out)?;
    Some(out)
}

fn unhex_vec(text: &str, max: usize) -> Option<Vec<u8>> {
    if text.len() & 1 == 1 || text.len() / 2 > max {
        return None;
    }
    let mut out = vec![0; text.len() / 2];
    decode_lower_hex(text.as_bytes(), &mut out)?;
    Some(out)
}

/// What is in the clear and bound to the blob.
fn bound(version: u32, network: Network, log_n: u8, salt: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(FORMAT.as_bytes());
    out.push(0);
    out.extend_from_slice(&version.to_le_bytes());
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
        // A new wallet of 12 or 18 words waits for its backup too
        [1] => true,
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
    seal_profile(secrets, password, log_n, None)
}

fn seal_profile(
    secrets: &Secrets,
    password: &[u8],
    log_n: u8,
    generation: Option<[u8; 32]>,
) -> Result<String, ProfileError> {
    let mut salt = [0u8; 32];
    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut salt).map_err(|_| ProfileError::Rng)?;
    getrandom::getrandom(&mut nonce).map_err(|_| ProfileError::Rng)?;
    let key = derive(password, &salt, log_n)?;
    let legacy = encode(secrets)?;
    let (version, plain) = match generation {
        None => (VERSION, legacy),
        Some(id) => {
            let mut bytes = Zeroizing::new(Vec::with_capacity(192));
            bytes.extend_from_slice(&id);
            bytes.extend_from_slice(&legacy);
            (CONTACT_VERSION, bytes)
        }
    };
    let aad = bound(version, secrets.network, log_n, &salt);
    let sealed = XChaCha20Poly1305::new((&*key).into())
        .encrypt(
            (&nonce).into(),
            Payload {
                msg: plain.as_slice(),
                aad: &aad,
            },
        )
        .map_err(|_| ProfileError::Damaged("sealing"))?;
    let disk = OnDisk {
        format: FORMAT.to_string(),
        version,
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
    if disk.format != FORMAT || !matches!(disk.version, VERSION | CONTACT_VERSION) || disk.kdf != "scrypt" {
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

// Presentation hint only. The actual upgrade is guarded by the authenticated
// generation in the leased transaction, never by this cleartext field.
pub(crate) fn contact_upgrade_required(dir: &Path) -> Result<bool, ProfileError> {
    Ok(read(dir)?.version == VERSION)
}

/// Open the profile with `password`. A file that asks for less work than
/// `min_log_n` or for more than [`MAX_LOG_N`] is refused before any work.
pub fn open(dir: &Path, password: &[u8], min_log_n: u8) -> Result<Secrets, ProfileError> {
    Ok(open_profile(dir, password, min_log_n)?.secrets)
}

/// Carry authenticated format information through every password/backup rewrite.
pub(crate) struct OpenProfile {
    pub(crate) secrets: Secrets,
    generation: Option<[u8; 32]>,
    log_n: u8,
}

impl OpenProfile {
    pub(crate) fn contact_generation(&self) -> Option<[u8; 32]> {
        self.generation
    }
}

pub(crate) fn open_profile(dir: &Path, password: &[u8], min_log_n: u8) -> Result<OpenProfile, ProfileError> {
    let disk = read(dir)?;
    let network = Network::from_name(&disk.network).ok_or(ProfileError::Damaged("network"))?;
    if disk.log_n < min_log_n || disk.log_n > MAX_LOG_N || disk.r != SCRYPT_R || disk.p != SCRYPT_P {
        return Err(ProfileError::Damaged("key derivation parameters"));
    }
    let salt = unhex::<32>(&disk.salt).ok_or(ProfileError::Damaged("salt"))?;
    let nonce = unhex::<24>(&disk.nonce).ok_or(ProfileError::Damaged("nonce"))?;
    let sealed = unhex_vec(&disk.sealed, 512).ok_or(ProfileError::Damaged("blob"))?;
    let key = derive(password, &salt, disk.log_n)?;
    let aad = bound(disk.version, network, disk.log_n, &salt);
    let plain = Zeroizing::new(
        XChaCha20Poly1305::new((&*key).into())
            .decrypt(
                (&nonce).into(),
                Payload {
                    msg: sealed.as_slice(),
                    aad: &aad,
                },
            )
            .map_err(|_| ProfileError::WrongPassword)?,
    );
    let (generation, bytes) = match disk.version {
        CONTACT_VERSION => {
            let (id, bytes) = plain.split_first_chunk::<32>().ok_or(ProfileError::Damaged("contact generation"))?;
            (Some(*id), bytes)
        }
        VERSION => (None, plain.as_slice()),
        _ => return Err(ProfileError::Damaged("unknown format")),
    };
    let secrets = decode(bytes, network).ok_or(ProfileError::Damaged("content"))?;
    Ok(OpenProfile { secrets, generation, log_n: disk.log_n })
}

/// Exclusive use of the profile path, including its guard and journal.
/// The existing lock file is kept across removal and creation of wallets.
pub(crate) struct Lease {
    dir: PathBuf,
    _file: File,
}



impl Lease {
    pub(crate) fn contact_directory(&self) -> &Path {
        &self.dir
    }
    pub(crate) fn acquire(dir: &Path) -> Result<Self, ProfileError> {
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
        file.try_lock().map_err(|err| match err {
            fs::TryLockError::WouldBlock => ProfileError::Busy,
            fs::TryLockError::Error(error) => error.into(),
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

    fn replace(&self, text: &str) -> Result<(), ProfileError> {
        // The legacy raw replacement API has no authenticated generation.
        if read(&self.dir)?.version != VERSION {
            return Err(ProfileError::BadInput("contact profile requires reseal"));
        }
        self.write(text, true)
    }

    pub(crate) fn reseal(
        &self,
        profile: &OpenProfile,
        password: &[u8],
        log_n: u8,
    ) -> Result<(), ProfileError> {
        let text = Zeroizing::new(seal_profile(
            &profile.secrets, password, log_n.max(profile.log_n), profile.generation,
        )?);
        if profile.generation.is_some() {
            check_file(&self.dir.join(FILE))?;
            self.write(&text, true)?;
            self.sync_publication()?;
        } else {
            self.replace(&text)?;
        }
        Ok(())
    }

    /// Called only after user confirmation and durable staging of a verified v2 contact.
    /// No RPC entry point until the contact store can validate the generation at unlock.
    pub(crate) fn activate_contact_v2(
        &self,
        password: &[u8],
        min_log_n: u8,
        network: Network,
        instance: [u8; 16],
        generation: [u8; 32],
    ) -> Result<(), ProfileError> {
        let mut current = open_profile(&self.dir, password, min_log_n)?;
        if current.secrets.network != network || current.secrets.instance != instance {
            return Err(ProfileError::Damaged("open profile differs"));
        }
        if let Some(active) = current.generation {
            return if active == generation {
                self.sync_publication()
            } else {
                Err(ProfileError::BadInput("contact generation already active"))
            };
        }
        current.generation = Some(generation);
        self.reseal(&current, password, current.log_n)?;
        let published = open_profile(&self.dir, password, current.log_n)?;
        if published.generation != current.generation || encode(&published.secrets)? != encode(&current.secrets)? {
            return Err(ProfileError::Damaged("contact upgrade verification"));
        }
        Ok(())
    }

    fn sync_publication(&self) -> Result<(), ProfileError> {
        #[cfg(unix)]
        File::open(&self.dir)?.sync_all()?;
        #[cfg(windows)]
        OpenOptions::new().write(true).open(self.dir.join(FILE))?.sync_all()?;
        Ok(())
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
        if replace {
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
        for name in ["last-ui-failure", "password-change-pending", crate::contact_v2::STAGING, crate::contact_v2::ACTIVE, crate::contact_v2::SECOND, TMP, FILE] {
            match fs::remove_file(self.dir.join(name)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        // The choice of the connection goes with the wallet, but only from its
        // own folder: the one next to it may serve other wallets.
        if let Some(route) = crate::connection::path(&self.dir).filter(|route| route.parent() == Some(self.dir.as_path())) {
            match fs::remove_file(route) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }
}

/// Publish a new encrypted profile file without replacing an existing file.
pub fn write_new(dir: &Path, text: &str) -> Result<(), ProfileError> {
    Lease::acquire(dir)?.write_new(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_canonical_hex_within_the_size_limit() {
        assert_eq!(unhex::<2>("09af"), Some([9, 175]));
        assert_eq!(unhex_vec("09af", 2), Some(vec![9, 175]));
        assert_eq!(unhex_vec("09af", 1), None);
        assert_eq!(unhex::<3>("09af"), None);
        for bad in ["09AF", "09Af", "09ag", "09+1", "09 1", "09é", "09a"] {
            assert_eq!(unhex::<2>(bad), None);
            assert_eq!(unhex_vec(bad, 2), None);
        }
    }

    #[test]
    fn lower_hex_has_the_exact_number_of_digits_and_no_other_character() {
        assert!(is_lower_hex("0123456789abcdef", 16));
        // one short, one long, uppercase, past the last digit, two bytes of one character
        for bad in ["09a", "09af0", "09AF", "09aF", "09ag", "09 a", "09é", ""] {
            assert!(!is_lower_hex(bad, 4), "{bad}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn vault_publication_and_replacement_support_deep_windows_paths() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("a".repeat(130)).join("b".repeat(130));
        fs::create_dir_all(&dir)?;
        let s = secrets(Network::Test, 16);
        let old = seal(&s, b"old", 10).map_err(|_| io::Error::other("seal"))?;
        let new = seal(&s, b"new", 10).map_err(|_| io::Error::other("seal"))?;
        write_new(&dir, &old).map_err(|_| io::Error::other("publish"))?;
        Lease::acquire(&dir).and_then(|lease| lease.replace(&new)).map_err(|_| io::Error::other("replace"))?;
        assert_eq!(fs::read_to_string(dir.join(FILE))?, new);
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

    // Frozen acceptance gate in 34df7682, profile.rs::read. This models the
    // pre-KDF decision only. It is not a substitute for running the old host.
    fn legacy_header_accepted(text: &str) -> TestResult<bool> {
        let disk: OnDisk = serde_json::from_str(text).checked()?;
        Ok(disk.format == "grinsight-fly-profile" && disk.version == 1 && disk.kdf == "scrypt")
    }

    #[test]
    #[ignore = "requires an isolated 0.5.5 Testnet copy and explicit test credentials"]
    fn activate_testnet_copy_for_legacy_contact_v2_check() -> TestResult {
        let dir = PathBuf::from(std::env::var_os("GS_TEST_PROFILE_V2").checked()?);
        let password = Zeroizing::new(std::env::var("GS_TEST_PASSWORD_V2")
            .map_err(|_| "missing test password")?);
        if !dir.is_absolute() || !dir.ends_with("data/profile")
            || network(&dir).checked()? != Network::Test
        {
            return Err("expected an absolute path to a Testnet data/profile copy".into());
        }
        let lease = Lease::acquire(&dir).checked()?;
        let before = open(&dir, password.as_bytes(), 10).checked()?;
        assert_eq!(before.network, Network::Test);
        lease.activate_contact_v2(password.as_bytes(), 10, Network::Test, before.instance, [7; 32]).checked()?;
        drop(lease);
        let after = open_profile(&dir, password.as_bytes(), 10).checked()?;
        assert!(same(&before, &after.secrets));
        assert_eq!(after.generation, Some([7; 32]));
        assert!(!legacy_header_accepted(&fs::read_to_string(dir.join(FILE)).checked()?)?);
        Ok(())
    }

    #[test]
    fn contact_upgrade_requires_password_and_matching_session() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let lease = Lease::acquire(dir.path()).checked()?;
        let mut s = secrets(Network::Test, 32);
        let legacy = seal(&s, b"pw", 10).checked()?;
        lease.write_new(&legacy).checked()?;
        assert!(legacy_header_accepted(&legacy)?);
        let upgrade = |password: &[u8], network, instance| {
            lease.activate_contact_v2(password, 10, network, instance, [9; 32])
        };
        assert_eq!(upgrade(b"wrong", s.network, s.instance), Err(ProfileError::WrongPassword));
        assert!(upgrade(b"pw", Network::Main, s.instance).is_err());
        assert!(upgrade(b"pw", s.network, [0; 16]).is_err());
        let file = dir.path().join(FILE);
        assert_eq!(fs::read_to_string(&file).checked()?, legacy);
        s.backup_pending = true;
        let pending = seal(&s, b"pw", 10).checked()?;
        lease.replace(&pending).checked()?;
        // The words are not written down yet: contacts work, and it is not forgotten
        upgrade(b"pw", s.network, s.instance).checked()?;
        assert_ne!(fs::read_to_string(file).checked()?, pending);
        assert!(open(dir.path(), b"pw", 10).checked()?.backup_pending);
        Ok(())
    }

    #[test]
    fn contact_upgrade_survives_reopen_password_change_and_retry() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let s = secrets(Network::Test, 16);
        let file = dir.path().join(FILE);
        let lease = Lease::acquire(dir.path()).checked()?;
        lease.write_new(&seal(&s, b"pw", 11).checked()?).checked()?;
        let id = [7; 32];
        lease.activate_contact_v2(b"pw", 10, s.network, s.instance, id).checked()?;
        drop(lease);

        let lease = Lease::acquire(dir.path()).checked()?;
        let published = fs::read_to_string(&file).checked()?;
        assert!(!legacy_header_accepted(&published)?);
        assert_eq!(read(dir.path()).checked()?.version, 2);
        assert!(lease.replace(&seal(&s, b"pw", 11).checked()?).is_err());
        lease.activate_contact_v2(b"pw", 10, s.network, s.instance, id).checked()?;
        assert!(lease.activate_contact_v2(b"pw", 10, s.network, s.instance, [8; 32]).is_err());
        assert!(lease.activate_contact_v2(b"wrong", 10, s.network, s.instance, id).is_err());
        assert_eq!(fs::read_to_string(&file).checked()?, published);
        let opened = open_profile(dir.path(), b"pw", 11).checked()?;
        assert!(same(&s, &opened.secrets));
        assert_eq!(opened.generation, Some(id));
        lease.reseal(&opened, b"changed", 10).checked()?;
        drop(lease);

        assert_eq!(open(dir.path(), b"pw", 10).err(), Some(ProfileError::WrongPassword));
        let reopened = open_profile(dir.path(), b"changed", 11).checked()?;
        assert!(same(&s, &reopened.secrets));
        assert_eq!(reopened.generation, Some(id));
        let mut disk = read(dir.path()).checked()?;
        assert_eq!(disk.version, 2);
        assert!(!legacy_header_accepted(&fs::read_to_string(&file).checked()?)?);
        disk.version = 1;
        fs::write(&file, serde_json::to_vec(&disk).checked()?).checked()?;
        assert_eq!(open(dir.path(), b"changed", 10).err(), Some(ProfileError::WrongPassword));
        disk.version = 3;
        fs::write(&file, serde_json::to_vec(&disk).checked()?).checked()?;
        assert_eq!(open(dir.path(), b"changed", 10).err(), Some(ProfileError::Damaged("unknown format")));
        Ok(())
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
        Lease::acquire(&dir).checked()?.replace(&seal(&secrets(Network::Test, 32), b"next", 10).checked()?).checked()?;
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
