//! Replies kept until a relay has taken them.
//!
//! A reply to an incoming payment is sealed once and must be resent exactly
//! as it was, across restarts. The payment core cannot keep it (receiving
//! without state writes nothing to its journal), so it lives here: one small
//! file per incoming message, encrypted with a key the host supplies, under
//! a name that reveals nothing about the message it answers.
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// Maximum number of active replies. Retired request IDs are replay guards.
pub const MAX_REPLIES: usize = 512;
/// How many of them one contact may take, so that no contact leaves the others without a reply.
pub const MAX_REPLIES_PER_CONTACT: usize = 128;
/// Largest stored reply: two keys, a deadline and one envelope.
pub const MAX_REPLY_LEN: usize = 72 + fly_nostr::nostr::contact_session::MAX_ENVELOPE_JSON;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const SUFFIX: &str = ".reply";
const AAD_V2: &[u8] = b"fly stored reply v2";
const AAD: &[u8] = b"fly stored reply v3";
const FLOOR_FILE: &str = "confirmed-expiry";
const RETIRED: &str = "expired";
const LETTERS_FILE: &str = "letters-taken";
/// Letters remembered as taken until their time at the relays is over.
const MAX_LETTERS: usize = 4096;
const LETTER_RECORD: usize = 24;

/// Why a reply could not be stored.
#[derive(Debug)]
pub enum StoreError {
    /// The limit of stored replies is reached, for all or for this contact.
    Full,
    /// The file system refused.
    Io(io::ErrorKind),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_replies_to_unlimited_requests_do_not_exhaust_live_capacity() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let key = [23; 32];
        let mut store = ReplyStore::open(directory.path(), key)?;
        let record = StoredReply { contact: [24; 32], deadline: 80, envelope: "synthetic".into() };
        for n in 0..MAX_REPLIES {
            let mut id = [0; 32];
            id[..8].copy_from_slice(&u64::try_from(n)?.to_le_bytes());
            let mut record = record.clone();
            record.contact[0] = u8::try_from(n / MAX_REPLIES_PER_CONTACT)?;
            store.put_for_request(&id, &record, None).map_err(|e| io::Error::other(format!("{e:?}")))?;
        }
        assert!(store.is_full()?);
        store.reclaim_confirmed(81)?;
        drop(store);
        let reopened = ReplyStore::open(directory.path(), key)?;
        assert!(!reopened.is_full()?, "expired answers still occupy every active reply slot");
        assert_eq!(reopened.expiry_floor(), 81);
        let marker = reopened.get(&[0; 32])?.ok_or_else(invalid)?;
        assert_eq!((marker.contact[1], marker.deadline, marker.envelope.as_str()), (24, 0, RETIRED));
        assert!(matches!(reopened.put(&[0; 32], &record), Err(StoreError::Io(io::ErrorKind::AlreadyExists))));
        let new = StoredReply { deadline: 130, ..record };
        reopened.put_for_request(&[9; 32], &new, Some(115)).map_err(|e| io::Error::other(format!("{e:?}")))?;
        assert_eq!(reopened.get(&[9; 32])?, Some(new));
        Ok(())
    }

    #[test]
    fn letters_taken_are_remembered_until_the_relays_let_them_go() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let mut store = ReplyStore::open(directory.path(), [31; 32])?;
        store.take_letter(&[1; 32], 100, 10)?;
        store.take_letter(&[2; 32], 200, 10)?;
        drop(store);
        let mut store = ReplyStore::open(directory.path(), [31; 32])?;
        assert!(store.letter_taken(&[1; 32]) && store.letter_taken(&[2; 32]) && !store.letter_taken(&[3; 32]));
        store.take_letter(&[3; 32], 300, 150)?;
        assert!(!store.letter_taken(&[1; 32]) && store.letter_taken(&[2; 32]));
        let file = directory.path().join(LETTERS_FILE);
        assert!(!fs::read(&file)?.windows(32).any(|part| part == [2; 32]), "the file names no letter");
        // a damaged list never stops the mailbox
        let mut bytes = fs::read(&file)?;
        if let Some(last) = bytes.last_mut() { *last ^= 1; }
        fs::write(&file, bytes)?;
        let mut store = ReplyStore::open(directory.path(), [31; 32])?;
        assert!(!store.letter_taken(&[2; 32]));
        store.take_letter(&[2; 32], 300, 150)?;
        assert!(ReplyStore::open(directory.path(), [31; 32])?.letter_taken(&[2; 32]));
        Ok(())
    }

    #[test]
    fn one_contact_does_not_take_the_room_of_the_others() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let mut store = ReplyStore::open(directory.path(), [29; 32])?;
        let reply = |contact| StoredReply { contact: [contact; 32], deadline: 80, envelope: "synthetic".into() };
        let id = |n: usize| -> Result<[u8; 32], std::num::TryFromIntError> {
            let mut id = [0; 32];
            id[..8].copy_from_slice(&u64::try_from(n)?.to_le_bytes());
            Ok(id)
        };
        for n in 0..MAX_REPLIES_PER_CONTACT {
            store.put_for_request(&id(n)?, &reply(1), Some(90)).map_err(|e| io::Error::other(format!("{e:?}")))?;
        }
        let next = id(MAX_REPLIES_PER_CONTACT)?;
        assert!(matches!(store.put_for_request(&next, &reply(1), Some(90)), Err(StoreError::Full)));
        assert!(!store.is_full()?, "the store itself has room");
        store.put_for_request(&[7; 32], &reply(2), Some(90)).map_err(|e| io::Error::other(format!("{e:?}")))?;
        store.put_for_request(&[8; 32], &StoredReply::refusal([1; 32]), Some(90)).map_err(|e| io::Error::other(format!("{e:?}")))?;
        // counted from the files again after a restart, and free once the week is over
        drop(store);
        store = ReplyStore::open(directory.path(), [29; 32])?;
        assert!(matches!(store.put_for_request(&next, &reply(1), Some(90)), Err(StoreError::Full)));
        store.reclaim_confirmed(90)?;
        store.put_for_request(&next, &reply(1), Some(190)).map_err(|e| io::Error::other(format!("{e:?}")))?;
        // and so are requests that name no end of their own
        for n in 0..MAX_REPLIES_PER_CONTACT {
            store.put_for_request(&id(MAX_REPLIES_PER_CONTACT + 1 + n)?, &reply(3), None).map_err(|e| io::Error::other(format!("{e:?}")))?;
        }
        assert!(matches!(store.put_for_request(&[9; 32], &reply(3), None), Err(StoreError::Full)));
        store.reclaim_confirmed(100)?;
        store.put_for_request(&[9; 32], &reply(3), None).map_err(|e| io::Error::other(format!("{e:?}")))?;
        Ok(())
    }

    #[test]
    fn confirmed_expiry_requires_both_deadlines_and_survives_reopen() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let key = [17; 32];
        let mut store = ReplyStore::open(directory.path(), key)?;
        let record = StoredReply { contact: [21; 32], deadline: 40, envelope: "synthetic".into() };
        let id = [11; 32];
        let unbounded = [12; 32];
        let put = |id, request_deadline| store.put_for_request(id, &record, request_deadline)
            .map_err(|e| io::Error::other(format!("{e:?}")));
        put(&id, Some(50))?;
        put(&unbounded, None)?;
        store.reclaim_confirmed(40)?;
        assert_eq!(store.get(&id)?, Some(record.clone()));
        assert_eq!(store.expiry_floor(), 0);
        store.reclaim_confirmed(50)?;
        assert_eq!(store.get(&id)?, None);
        assert_eq!(store.get(&unbounded)?, Some(record));
        drop(store);
        let reopened = ReplyStore::open(directory.path(), key)?;
        assert_eq!(reopened.expiry_floor(), 50);
        assert_eq!(reopened.get(&id)?, None);
        Ok(())
    }

    #[test]
    fn legacy_response_is_readable_and_retained_without_its_request_deadline() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let key = [9; 32];
        let id = [3; 32];
        let contact = [4; 32];
        let deadline = 10u64;
        let envelope = "legacy synthetic reply";
        let mut plain = Zeroizing::new(id.to_vec());
        plain.extend_from_slice(&contact);
        plain.extend_from_slice(&deadline.to_le_bytes());
        plain.extend_from_slice(envelope.as_bytes());
        let cipher = XChaCha20Poly1305::new((&key).into());
        let nonce = [5; NONCE_LEN];
        let sealed = cipher.encrypt((&nonce).into(), Payload { msg: &plain, aad: AAD_V2 })
            .map_err(|_| invalid())?;
        let mut encoded = nonce.to_vec();
        encoded.extend_from_slice(&sealed);
        let mut store = ReplyStore::open(directory.path(), key)?;
        fs::write(store.path(&id), encoded)?;
        store.reclaim_confirmed(100)?;
        assert_eq!(store.get(&id)?, Some(StoredReply { contact, deadline, envelope: envelope.into() }));
        Ok(())
    }

    // A plain `File::open` of a directory is refused on Windows, so the
    // flush after a rename used to be skipped there without a word.
    #[test]
    fn directory_flush_after_rename_succeeds_on_this_platform() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let store = ReplyStore::open(&scratch.path().join("replies"), [27; 32])?;
        sync_dir(&store.dir)?;
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn reply_store_persists_under_deep_windows_directory() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let parent = scratch.path().join("a".repeat(100)).join("b".repeat(100)).join("c".repeat(100));
        let dir = parent.join("replies");
        let key = [24; 32];
        let id = [25; 32];
        let mut store = ReplyStore::open(&dir, key)?;
        let reply = StoredReply { contact: [26; 32], deadline: 40, envelope: "synthetic".into() };
        store.put_for_request(&id, &reply, Some(50))
            .map_err(|error| io::Error::other(format!("{error:?}")))?;
        assert_eq!(store.get(&id)?, Some(reply));
        store.reclaim_confirmed(50)?;
        assert_eq!(ReplyStore::open(&dir, key)?.expiry_floor(), 50);
        Ok(())
    }
}

/// A stored reply: who it is for and the sealed envelope as JSON text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredReply {
    /// Contact the reply goes to.
    pub contact: [u8; 32],
    /// Unix second after which the reply is not published any more.
    pub deadline: u64,
    /// The sealed envelope, exactly as it must be published.
    pub envelope: String,
}

impl StoredReply {
    // A zero publication deadline can never be sent, including by older readers.
    pub(crate) fn refusal(contact: [u8; 32]) -> Self {
        Self { contact, deadline: 0, envelope: "declined".into() }
    }

    pub(crate) fn declined(&self) -> bool {
        self.deadline == 0 && self.envelope == "declined"
    }
}

/// Encrypted, create-only storage of replies in one directory.
pub struct ReplyStore {
    dir: PathBuf,
    key: Zeroizing<[u8; 32]>,
    expiry_floor: u64,
    /// Live replies by contact. The files are sealed, so they are counted
    /// once, when first needed, and again after some were let go.
    live: std::cell::RefCell<Option<std::collections::HashMap<[u8; 32], usize>>>,
    /// Letters that were read, by a name that says nothing about them, and until when a relay may return them.
    letters: std::collections::BTreeMap<[u8; 16], u64>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "stored reply cannot be read")
}

// The flush after a rename. The record itself is already written and
// flushed; some volumes refuse to flush a folder (a removable drive with
// another file system, some network mounts). A refusal does not stop the
// reply, as it did not before: failing here would leave a stored reply
// that is never sent.
fn settle_dir(dir: &Path) {
    let _ = sync_dir(dir);
}

// Make a rename inside `dir` durable. Windows refuses a plain open of a
// directory; the handle needs write access and backup semantics to be flushed.
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x02000000;
        File::options()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)?
            .sync_all()?;
    }
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(any(windows, unix)))]
    let _ = dir;
    Ok(())
}

impl ReplyStore {
    /// Use `dir` (created if missing) with a storage key that must be the
    /// same on every start; it should come from the wallet's secrets.
    pub fn open(dir: &Path, key: [u8; 32]) -> io::Result<ReplyStore> {
        fs::create_dir_all(dir)?;
        // tempfile's Windows rename passes paths directly to MoveFileExW.
        #[cfg(windows)]
        let dir = dir.canonicalize()?;
        let mut store = ReplyStore {
            dir: dir.to_path_buf(),
            key: Zeroizing::new(key),
            expiry_floor: 0,
            live: std::cell::RefCell::new(None),
            letters: std::collections::BTreeMap::new(),
        };
        // Without this list a letter may be shown again; nothing else depends on it.
        store.letters = store.read_letters().unwrap_or_default();
        match File::open(dir.join(FLOOR_FILE)) {
            Ok(mut file) => {
                let mut record = [0; 40];
                file.read_exact(&mut record)?;
                if file.read(&mut [0; 1])? != 0 {
                    return Err(invalid());
                }
                let (time, tag) = record.split_first_chunk::<8>().ok_or_else(invalid)?;
                let floor = u64::from_le_bytes(*time);
                store.floor_mac(floor)?.verify_slice(tag).map_err(|_| invalid())?;
                store.expiry_floor = floor;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        Ok(store)
    }

    fn floor_mac(&self, time: u64) -> io::Result<Hmac<Sha256>> {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(self.key.as_ref()).map_err(|_| invalid())?;
        mac.update(b"GrinSight Nostr reply expiry floor v1");
        mac.update(&time.to_le_bytes());
        Ok(mac)
    }

    pub(crate) fn expiry_floor(&self) -> u64 {
        self.expiry_floor
    }

    fn persist_floor(&mut self, time: u64) -> io::Result<()> {
        if time <= self.expiry_floor {
            return Ok(());
        }
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir)?;
        temp.write_all(&time.to_le_bytes())?;
        temp.write_all(&self.floor_mac(time)?.finalize().into_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(self.dir.join(FLOOR_FILE)).map_err(|error| error.error)?;
        settle_dir(&self.dir);
        self.expiry_floor = time;
        Ok(())
    }

    fn letters_mac(&self, list: &[u8]) -> io::Result<Hmac<Sha256>> {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(self.key.as_ref()).map_err(|_| invalid())?;
        mac.update(b"GrinSight Nostr letters taken v1");
        mac.update(list);
        Ok(mac)
    }

    fn letter_name(&self, id: &[u8; 32]) -> io::Result<[u8; 16]> {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(self.key.as_ref()).map_err(|_| invalid())?;
        mac.update(b"GrinSight Nostr letter name v1");
        mac.update(id);
        mac.finalize().into_bytes().first_chunk::<16>().copied().ok_or_else(invalid)
    }

    fn read_letters(&self) -> io::Result<std::collections::BTreeMap<[u8; 16], u64>> {
        let limit = MAX_LETTERS.saturating_mul(LETTER_RECORD).saturating_add(32);
        let mut record = Vec::new();
        File::open(self.dir.join(LETTERS_FILE))?.take(u64::try_from(limit).map_err(|_| invalid())?).read_to_end(&mut record)?;
        let (tag, list) = record.split_first_chunk::<32>().ok_or_else(invalid)?;
        self.letters_mac(list)?.verify_slice(tag).map_err(|_| invalid())?;
        let (rows, rest) = list.as_chunks::<LETTER_RECORD>();
        if !rest.is_empty() { return Err(invalid()); }
        rows.iter().map(|row| {
            let (name, until) = row.split_first_chunk::<16>().ok_or_else(invalid)?;
            Ok((*name, u64::from_le_bytes(until.try_into().map_err(|_| invalid())?)))
        }).collect()
    }

    /// Whether this letter was read before, also before a restart.
    pub(crate) fn letter_taken(&self, id: &[u8; 32]) -> bool {
        !self.letters.is_empty() && self.letter_name(id).is_ok_and(|name| self.letters.contains_key(&name))
    }

    /// Remember a letter until the relays let it go.
    pub(crate) fn take_letter(&mut self, id: &[u8; 32], until: u64, now: u64) -> io::Result<()> {
        self.letters.retain(|_, end| *end > now);
        if self.letters.len() >= MAX_LETTERS {
            if let Some(first) = self.letters.iter().min_by_key(|(_, end)| **end).map(|(name, _)| *name) { self.letters.remove(&first); }
        }
        let name = self.letter_name(id)?;
        self.letters.insert(name, until);
        let list: Vec<u8> = self.letters.iter().flat_map(|(name, end)| name.iter().copied().chain(end.to_le_bytes())).collect();
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir)?;
        temp.write_all(&self.letters_mac(&list)?.finalize().into_bytes())?;
        temp.write_all(&list)?;
        temp.as_file().sync_all()?;
        temp.persist(self.dir.join(LETTERS_FILE)).map_err(|error| error.error)?;
        settle_dir(&self.dir);
        Ok(())
    }

    fn path(&self, incoming: &[u8; 32]) -> PathBuf {
        let mut h = Sha256::new();
        h.update(b"fly reply file name v1");
        h.update(self.key.as_ref());
        h.update(incoming);
        let digest = h.finalize();
        let mut name = String::new();
        for b in digest.iter().take(16) {
            name.push_str(&format!("{b:02x}"));
        }
        name.push_str(SUFFIX);
        self.dir.join(name)
    }

    fn open_file(&self, path: &Path) -> io::Result<([u8; 32], StoredReply, Option<u64>)> {
        let file = File::open(path)?;
        let limit = NONCE_LEN.saturating_add(MAX_REPLY_LEN).saturating_add(8).saturating_add(TAG_LEN).saturating_add(1);
        let mut buf = Vec::new();
        file.take(u64::try_from(limit).map_err(|_| invalid())?).read_to_end(&mut buf)?;
        let (nonce, sealed) = buf.split_first_chunk::<NONCE_LEN>().ok_or_else(invalid)?;
        let cipher = XChaCha20Poly1305::new((&*self.key).into());
        let decrypt = |aad| cipher.decrypt(nonce.into(), Payload { msg: sealed, aad });
        let (plain, has_request_deadline) = match decrypt(AAD) {
            Ok(plain) => (Zeroizing::new(plain), true),
            Err(_) => (Zeroizing::new(decrypt(AAD_V2).map_err(|_| invalid())?), false),
        };
        let (incoming, rest) = plain.split_first_chunk::<32>().ok_or_else(invalid)?;
        let (contact, rest) = rest.split_first_chunk::<32>().ok_or_else(invalid)?;
        let (deadline, rest) = rest.split_first_chunk::<8>().ok_or_else(invalid)?;
        let (request_deadline, envelope) = if has_request_deadline {
            let (time, envelope) = rest.split_first_chunk::<8>().ok_or_else(invalid)?;
            let time = u64::from_le_bytes(*time);
            ((time != 0).then_some(time), envelope)
        } else {
            (None, rest)
        };
        if envelope.len().saturating_add(72) > MAX_REPLY_LEN || envelope.is_empty() {
            return Err(invalid());
        }
        let envelope = std::str::from_utf8(envelope).map_err(|_| invalid())?.to_string();
        Ok((*incoming, StoredReply { contact: *contact, deadline: u64::from_le_bytes(*deadline), envelope }, request_deadline))
    }

    pub(crate) fn is_full(&self) -> io::Result<bool> {
        let mut n = 0usize;
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().ends_with(SUFFIX) {
                // Only authenticated terminal records are exempt. Avoid
                // opening full envelopes on the ordinary admission path.
                if entry.metadata()?.len() <= 128 {
                    let path = entry.path();
                    if let Ok((id, reply, None)) = self.open_file(&path) {
                        if self.path(&id) == path && reply.deadline == 0
                            && (reply.declined() || reply.envelope == RETIRED)
                        {
                            continue;
                        }
                    }
                }
                n = n.saturating_add(1);
                if n >= MAX_REPLIES {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Live replies kept for one contact.
    fn live_for(&self, contact: &[u8; 32]) -> io::Result<usize> {
        let mut live = self.live.borrow_mut();
        if live.is_none() {
            let mut counted = std::collections::HashMap::new();
            for entry in fs::read_dir(&self.dir)? {
                let path = entry?.path();
                if !path.to_string_lossy().ends_with(SUFFIX) { continue; }
                // A file that cannot be read counts in the total only.
                let Ok((_, reply, _)) = self.open_file(&path) else { continue };
                if reply.deadline == 0 { continue; }
                let n: &mut usize = counted.entry(reply.contact).or_default();
                *n = n.saturating_add(1);
            }
            *live = Some(counted);
        }
        Ok(live.as_ref().and_then(|counted| counted.get(contact)).copied().unwrap_or_default())
    }

    /// The reply stored for an incoming message, if any. A file that cannot
    /// be opened with this key is an error, not "nothing stored".
    pub fn get(&self, incoming: &[u8; 32]) -> io::Result<Option<StoredReply>> {
        let path = self.path(incoming);
        match self.open_file(&path) {
            Ok((stored_for, reply, _)) if stored_for == *incoming => Ok(Some(reply)),
            Ok(_) => Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Store the reply to an incoming message. An existing reply is never
    /// replaced: the call fails with `AlreadyExists`.
    pub fn put(&self, incoming: &[u8; 32], reply: &StoredReply) -> Result<(), StoreError> {
        self.put_for_request(incoming, reply, None)
    }

    pub(crate) fn put_for_request(&self, incoming: &[u8; 32], reply: &StoredReply, request_deadline: Option<u64>) -> Result<(), StoreError> {
        let io_err = |e: io::Error| StoreError::Io(e.kind());
        if reply.envelope.len().saturating_add(72) > MAX_REPLY_LEN || reply.envelope.is_empty() {
            return Err(StoreError::Io(io::ErrorKind::InvalidInput));
        }
        let path = self.path(incoming);
        if path.exists() {
            return Err(StoreError::Io(io::ErrorKind::AlreadyExists));
        }
        // A refusal takes no room of a live reply and is kept at the limit too.
        if reply.declined() {
            return self.write_record(incoming, reply, request_deadline, false);
        }
        if self.is_full().map_err(io_err)? || self.live_for(&reply.contact).map_err(io_err)? >= MAX_REPLIES_PER_CONTACT {
            return Err(StoreError::Full);
        }
        self.write_record(incoming, reply, request_deadline, false)?;
        if let Some(counted) = self.live.borrow_mut().as_mut() {
            let n = counted.entry(reply.contact).or_default();
            *n = n.saturating_add(1);
        }
        Ok(())
    }

    fn write_record(&self, incoming: &[u8; 32], reply: &StoredReply, request_deadline: Option<u64>, retire: bool) -> Result<(), StoreError> {
        let io_err = |e: io::Error| StoreError::Io(e.kind());
        let path = self.path(incoming);
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::getrandom(&mut nonce).map_err(|_| StoreError::Io(io::ErrorKind::Other))?;
        let mut plain = Zeroizing::new(incoming.to_vec());
        plain.extend_from_slice(&reply.contact);
        plain.extend_from_slice(&reply.deadline.to_le_bytes());
        plain.extend_from_slice(&request_deadline.unwrap_or(0).to_le_bytes());
        plain.extend_from_slice(reply.envelope.as_bytes());
        let cipher = XChaCha20Poly1305::new((&*self.key).into());
        let sealed = cipher
            .encrypt((&nonce).into(), Payload { msg: plain.as_slice(), aad: AAD })
            .map_err(|_| StoreError::Io(io::ErrorKind::Other))?;
        let mut f = tempfile::NamedTempFile::new_in(&self.dir).map_err(io_err)?;
        f.write_all(&nonce).map_err(io_err)?;
        f.write_all(&sealed).map_err(io_err)?;
        f.as_file().sync_all().map_err(io_err)?;
        if retire {
            f.persist(path).map_err(|error| io_err(error.error))?;
        } else {
            f.persist_noclobber(path).map_err(|error| io_err(error.error))?;
        }
        settle_dir(&self.dir);
        Ok(())
    }

    /// Forget a reply only when both authenticated lifetimes have ended.
    /// Save the admission floor before unlinking to reject stale redelivery
    /// even after restart. An unlimited request keeps a durable replay guard.
    pub(crate) fn reclaim_confirmed(&mut self, time: u64) -> io::Result<()> {
        let pressure = self.is_full()?;
        self.live_for(&[0; 32])?;
        let held = self.live.borrow_mut().take().unwrap_or_default();
        for entry in fs::read_dir(&self.dir)? {
            let path = entry?.path();
            if !path.to_string_lossy().ends_with(SUFFIX) {
                continue;
            }
            let Ok((id, reply, deadline)) = self.open_file(&path) else { continue };
            if self.path(&id) != path || time < reply.deadline { continue; }
            match deadline {
                Some(end) if time >= end => {
                    self.persist_floor(time)?;
                    fs::remove_file(path)?;
                }
                // Room is needed in the store, or by this very contact.
                None if (pressure || held.get(&reply.contact).is_some_and(|n| *n >= MAX_REPLIES_PER_CONTACT)) && time > 0 && reply.deadline > 0 => {
                    // Preserve the ID even if the original never expires.
                    // A zero deadline also makes old readers refuse publication.
                    self.persist_floor(time)?;
                    let marker = StoredReply { contact: reply.contact, deadline: 0, envelope: RETIRED.into() };
                    self.write_record(&id, &marker, None, true).map_err(|_| io::Error::other("could not retire stored reply"))?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}
