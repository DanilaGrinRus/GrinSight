//! Protect the book, issue counter and private introduction queue together.
//! A new generation is staged first. Only the profile replacement activates it.
use super::*;
use super::{book::Row, queue::Exchange};
use crate::profile::{self, Lease};
use chacha20poly1305::{
    aead::{Aead, Payload},
    KeyInit, XChaCha20Poly1305,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};

pub(crate) const STAGING: &str = "contact-v2-pending.box";
pub(crate) const ACTIVE: &str = "contact-v2.box";
/// The same bytes once more: a disk fault or a scanner that takes the one file
/// away must not close a wallet whose coins are whole.
pub(crate) const SECOND: &str = "contact-v2.bak";
const LIMIT: usize = 8 * 1024 * 1024;

// Gate session creation and Android resume. A v1 profile must never open
// an orphaned book left between staging and profile publication.
pub(crate) fn check_active(
    lease: &Lease,
    profile: &profile::OpenProfile,
) -> Result<(fly_paycore_bridge::PersonRoutes, Option<Display>)> {
    let Some(generation) = profile.contact_generation() else {
        return Ok(Default::default());
    };
    let book = read_active(lease, &profile.secrets, generation)?;
    book.validate()?;
    let display = Display::new(
        &profile.secrets,
        Vault::new(&profile.secrets, book.owner, Some(generation))?,
    )?;
    Ok((book.routes()?, Some(display)))
}

/// Give the profile a book of its own while the password is here, so that
/// nothing about contacts asks for it later.
pub(crate) fn prepare(lease: &Lease, password: &[u8], minimum: u8, expected: (Network, [u8; 16])) -> Result<()> {
    with_display(lease, password, minimum, expected, true, None, present::hold_place)
}

pub(super) fn read_active(lease: &Lease, secrets: &Secrets, generation: Key) -> Result<Book> {
    let owner = Identity::from_profile(secrets)?;
    let vault = Vault::new(secrets, owner.id(), Some(generation))?;
    Ok(vault.load_active(lease.contact_directory())?.book)
}

fn put(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = tempfile::Builder::new().prefix(".contacts-").tempfile_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(name)).map(|_| ()).map_err(|failed| failed.error)
}

fn sealed_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    File::open(path)?.take(8_388_609).read_to_end(&mut raw)?;
    Ok(raw)
}

/// Written after the first one, and never instead of it. Without it the wallet
/// goes on as before: the next opening writes it.
fn keep_second(dir: &Path) {
    let Ok(bytes) = sealed_bytes(&dir.join(ACTIVE)) else { return };
    if bytes.len() > LIMIT || sealed_bytes(&dir.join(SECOND)).is_ok_and(|second| second == bytes) { return; }
    if put(dir, SECOND, &bytes).is_err() {
        // one of an earlier state must not come back
        let _ = std::fs::remove_file(dir.join(SECOND));
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Persisted {
    #[serde(default)]
    cards: present::Cards,
    version: u8,
    last_issue: u64,
    rows: Vec<Row>,
    queue: Vec<Exchange>,
}

struct Vault {
    owner: Key,
    network: Network,
    /// Of a profile in force, not of one being staged.
    generation: bool,
    cipher: XChaCha20Poly1305,
    aad: Vec<u8>,
}

impl Vault {
    fn new(s: &Secrets, owner: Key, generation: Option<Key>) -> Result<Self> {
        let mut binding = b"GrinSight/contact-store/v2\0".to_vec();
        binding.push(net(s.network)?);
        binding.extend_from_slice(&s.instance);
        binding.extend_from_slice(&owner);
        if let Some(g) = generation {
            binding.extend_from_slice(&g);
        }
        let mut key = Zeroizing::new([0u8; 32]);
        Hkdf::<Sha256>::new(Some(b"GrinSight/contact-store/v2"), s.root.as_ref())
            .expand(&binding, key.as_mut())
            .map_err(|_| "contact store key")?;
        Ok(Self {
            owner,
            network: s.network,
            generation: generation.is_some(),
            cipher: XChaCha20Poly1305::new((&*key).into()),
            aad: binding,
        })
    }

    /// The book in force. If its file is gone or does not open, the second one
    /// takes its place. A file that only cannot be read now is left alone.
    fn load_active(&self, dir: &Path) -> Result<Draft> {
        let path = dir.join(ACTIVE);
        let failed = match self.load(&path, true) {
            Ok(draft) => {
                keep_second(dir);
                return Ok(draft);
            }
            Err(failed) => failed,
        };
        let gone = matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
        if !gone && !["short contact store", "damaged contact store", "contact store format"].contains(&failed) {
            return Err(failed);
        }
        let Ok(draft) = self.load(&dir.join(SECOND), true) else { return Err(failed) };
        sealed_bytes(&dir.join(SECOND)).and_then(|bytes| put(dir, ACTIVE, &bytes)).map_err(|_| failed)?;
        fly_debug_log::dlog!(Host, Info, "contacts: the second copy took the place of the first");
        Ok(draft)
    }

    fn load(&self, path: &Path, required: bool) -> Result<Draft> {
        let exists = match profile::file_kind(path) {
            Ok(true) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => false,
            _ => return Err("missing or invalid contact store"),
        };
        let mut book = Book {
            owner: self.owner,
            network: self.network,
            rows: Vec::new(),
        };
        if !exists {
            return Ok(Draft {
                cards: Default::default(),
                book,
                queue: vec![],
                last_issue: 0,
            });
        }
        let mut raw = Vec::new();
        File::open(path)
            .map_err(|_| "open contacts")?
            .take(8_388_609)
            .read_to_end(&mut raw)
            .map_err(|_| "read contacts")?;
        if raw.len() > LIMIT {
            return Err("contact store too large");
        }
        let (nonce, body) = raw.split_first_chunk::<24>().ok_or("short contact store")?;
        let plaintext = Zeroizing::new(
            self.cipher
                .decrypt(
                    nonce.into(),
                    Payload {
                        msg: body,
                        aad: &self.aad,
                    },
                )
                .map_err(|_| "damaged contact store")?,
        );
        let data: Persisted =
            serde_json::from_slice(&plaintext).map_err(|_| "contact store format")?;
        data.cards
            .validate(self.network, self.owner, data.last_issue)?;
        if data.version != 2 || required == (data.rows.is_empty() && data.cards.empty()) {
            return Err("wrong contact store generation");
        }
        book.rows = data.rows;
        Ok(Draft {
            cards: data.cards,
            book,
            queue: data.queue,
            last_issue: data.last_issue,
        })
    }

    fn publish(&self, dir: &Path, path: &Path, draft: Draft) -> Result<()> {
        draft
            .cards
            .validate(self.network, self.owner, draft.last_issue)?;
        let persisted = Persisted {
            cards: draft.cards,
            version: 2,
            rows: draft.book.rows,
            last_issue: draft.last_issue,
            queue: draft.queue,
        };
        let plaintext =
            Zeroizing::new(serde_json::to_vec(&persisted).map_err(|_| "contact encoding")?);
        if plaintext.len() > LIMIT.saturating_sub(40) {
            return Err("contact store full");
        }
        let mut nonce = [0; 24];
        getrandom::getrandom(&mut nonce).map_err(|_| "contact encryption nonce")?;
        let sealed = self
            .cipher
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg: &plaintext,
                    aad: &self.aad,
                },
            )
            .map_err(|_| "contact encryption")?;
        let mut file = tempfile::Builder::new()
            .prefix(".contacts-")
            .tempfile_in(dir)
            .map_err(|_| "stage contacts")?;
        file.write_all(&nonce)
            .and_then(|_| file.write_all(&sealed))
            .and_then(|_| file.as_file().sync_all())
            .map_err(|_| "sync contacts")?;
        let persisted = file.persist(path).map_err(|_| "publish contacts")?;
        persisted.sync_all().map_err(|_| MAY_HAVE_COMMITTED)?;
        #[cfg(unix)]
        File::open(dir)
            .and_then(|f| f.sync_all())
            .map_err(|_| MAY_HAVE_COMMITTED)?;
        Ok(())
    }
}

pub(super) const MAY_HAVE_COMMITTED: &str = "uncertain contact commit";

/// Run a local operation with the profile closed. A caller must explicitly
/// consent to the v2 barrier when committing the first contact. The running
/// host uses the same logic with its existing exclusive lease.
pub fn transaction<T>(
    dir: &Path,
    password: &[u8],
    minimum: u8,
    expected: (Network, [u8; 16]),
    allow_activation: bool,
    operation: impl FnOnce(&Identity, &mut Draft) -> Result<T>,
) -> Result<T> {
    let lease = Lease::acquire(dir).map_err(|_| "profile is busy")?;
    with_lease(
        &lease,
        password,
        minimum,
        expected,
        allow_activation,
        |keys, draft| operation(&keys.identity, draft),
    )
}

pub(super) fn with_lease<T>(
    lease: &Lease,
    password: &[u8],
    minimum: u8,
    expected: (Network, [u8; 16]),
    allow_activation: bool,
    operation: impl FnOnce(&Keys, &mut Draft) -> Result<T>,
) -> Result<T> {
    with_display(
        lease,
        password,
        minimum,
        expected,
        allow_activation,
        None,
        operation,
    )
}

/// What signs a card and answers a request. Derived at unlock and dropped with
/// the lock. No words, no root of the profile and no key of a coin: whoever had
/// these could name themselves the owner to a contact, and spend nothing.
pub(crate) struct Keys {
    pub(super) identity: Identity,
    pub(super) glaux: crate::glaux_transport::GlauxIdentity,
    pub(super) network: Network,
    pub(super) instance: [u8; 16],
    account: u32,
}

impl Keys {
    fn new(s: &Secrets) -> Result<Self> {
        Ok(Self {
            identity: Identity::from_profile(s)?,
            glaux: crate::glaux_transport::GlauxIdentity::from_profile_root(&s.root)
                .map_err(|_| "GlauxMail unavailable")?,
            network: s.network,
            instance: s.instance,
            account: s.account,
        })
    }
}

/// The per-generation store cipher and the keys of the cards survive unlock.
pub(crate) struct Display {
    vault: Vault,
    pub(super) glaux: (String, String),
    keys: Keys,
}
impl Display {
    fn new(s: &Secrets, vault: Vault) -> Result<Self> {
        let keys = Keys::new(s)?;
        Ok(Self {
            vault,
            glaux: (keys.glaux.public(), keys.glaux.recipient()),
            keys,
        })
    }
    pub(super) fn operation(&self, card: &Card) -> String {
        use sha2::Digest;
        hex::encode(
            Sha256::new()
                .chain_update(b"GrinSight/presentation/v2")
                .chain_update(&self.vault.aad)
                .chain_update(self.keys.account.to_be_bytes())
                .chain_update(card.bytes())
                .finalize(),
        )
    }
    pub(super) fn read(&self, lease: &Lease) -> Result<Draft> {
        self.vault
            .load(&lease.contact_directory().join(ACTIVE), true)
    }
    pub(super) fn persist(&self, lease: &Lease, draft: Draft) -> Result<()> {
        let dir = lease.contact_directory();
        self.vault.publish(dir, &dir.join(ACTIVE), draft)?;
        keep_second(dir);
        Ok(())
    }
}

/// The book is read, changed and written under one lock. It is not waited for
/// without end: the window may hold it while it asks the worker, and the worker
/// takes people by itself.
#[allow(clippy::disallowed_methods, reason = "the other holder is a thread of this program, not a deadline")]
fn held(display: &std::sync::Mutex<Option<Display>>) -> Result<std::sync::MutexGuard<'_, Option<Display>>> {
    for _ in 0..40 {
        match display.try_lock() {
            Ok(lock) => return Ok(lock),
            Err(std::sync::TryLockError::Poisoned(_)) => return Err("display unavailable"),
            Err(std::sync::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(25)),
        }
    }
    Err("contacts are busy")
}

/// The same with no password: the keys of the window that is unlocked now.
pub(super) fn unlocked<T>(
    lease: &Lease,
    display: &std::sync::Mutex<Option<Display>>,
    expected: (Network, [u8; 16]),
    operation: impl FnOnce(&Keys, &mut Draft) -> Result<T>,
) -> Result<T> {
    let lock = held(display)?;
    let open = lock.as_ref().ok_or(CLOSED)?;
    if (open.keys.network, open.keys.instance) != expected {
        return Err("wrong session");
    }
    let mut draft = open.read(lease)?;
    let output = operation(&open.keys, &mut draft)?;
    if draft.book.owner != open.vault.owner
        || draft.book.network != open.vault.network
        || (draft.book.rows.is_empty() && draft.cards.empty())
    {
        return Err("wrong contact book");
    }
    open.persist(lease, draft)?;
    Ok(output)
}

/// The window is locked, or the profile has no book of its own yet.
pub(super) const CLOSED: &str = "contact book is closed";

pub(super) fn with_display<T>(
    lease: &Lease,
    password: &[u8],
    minimum: u8,
    expected: (Network, [u8; 16]),
    allow_activation: bool,
    display: Option<&std::sync::Mutex<Option<Display>>>,
    operation: impl FnOnce(&Keys, &mut Draft) -> Result<T>,
) -> Result<T> {
    let mut lock = display.map(held).transpose()?;
    let dir = lease.contact_directory();
    let opened =
        profile::open_profile(dir, password, minimum).map_err(|_| "profile authentication")?;
    let s = &opened.secrets;
    if (s.network, s.instance) != expected {
        return Err("wrong session");
    }
    let keys = Keys::new(s)?;
    let owner = &keys.identity;
    let generation = opened.contact_generation();
    let vault = Vault::new(s, owner.id(), generation)?;
    let path = dir.join(if generation.is_some() {
        ACTIVE
    } else {
        STAGING
    });
    let mut draft = if generation.is_some() { vault.load_active(dir)? } else { vault.load(&path, false)? };
    let output = operation(&keys, &mut draft)?;
    if draft.book.owner != owner.id()
        || draft.book.network != s.network
        || (generation.is_some() && draft.book.rows.is_empty() && draft.cards.empty())
    {
        return Err("wrong contact book");
    }
    let active_vault =
        if generation.is_none() && (!draft.book.rows.is_empty() || !draft.cards.empty()) {
            if !allow_activation {
                return Err("profile upgrade consent required");
            }
            let mut id = [0; 32];
            getrandom::getrandom(&mut id).map_err(|_| "generation entropy")?;
            let next = Vault::new(s, owner.id(), Some(id))?;
            let active = dir.join(ACTIVE);
            next.publish(dir, &active, draft)?;
            next.load(&active, true)?.book.validate()?;
            lease
                .activate_contact_v2(password, minimum, s.network, s.instance, id)
                .map_err(|_| MAY_HAVE_COMMITTED)?;
            next
        } else {
            vault.publish(dir, &path, draft)?;
            vault
        };
    if active_vault.generation { keep_second(dir); }
    if let Some(open) = lock.as_mut() {
        **open = Some(Display::new(s, active_vault)?);
    }
    Ok(output)
}
