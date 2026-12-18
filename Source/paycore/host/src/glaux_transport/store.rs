use super::*;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::path::PathBuf;

#[cfg(test)]
thread_local! { static FAIL_SYNC: Cell<bool> = const { Cell::new(false) }; }

// File::sync_all protects the bytes. The directory entry must also survive
// reboot before we acknowledge admission, including retries of a failed sync.
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(test)]
    if FAIL_SYNC.get() {
        return Err(io::Error::other("directory sync failed"));
    }
    #[cfg(unix)]
    File::open(if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    })?
    .sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

const LIMIT: usize = 512;
// Records of one sender, waiting or already read. A contact that sends faster than confirmed
// time frees its records is refused at this number; the rest of the inbox stays for the others.
const SENDER_LIMIT: usize = 128;
const RECORD_MAX: usize = MAX_FRAME + 128;

pub(super) struct Store {
    inbox: PathBuf,
    replies: PathBuf,
    identity: GlauxIdentity,
    confirmed: u64,
    persisted: Cell<u64>,
    // The floor file is there and cannot be read. See `note_time`.
    floor_lost: bool,
    // Who sent each stored record, found once per record by authenticating it.
    senders: RefCell<BTreeMap<[u8; 32], [u8; 32]>>,
    damaged: BTreeSet<[u8; 32]>,
    retry_bad: VecDeque<[u8; 32]>,
    retry_pending: BTreeSet<[u8; 32]>,
    _lock: File,
}
fn private_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(bad()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(path)?;
        }
        Err(e) => return Err(e),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

impl Store {
    pub fn open(base: &Path, identity: GlauxIdentity) -> io::Result<Self> {
        let base = base.join("glaux-mail-v1");
        private_dir(&base)?;
        // The durable writes use tempfile's raw Win32 rename, which needs
        // the extended path spelling for deep profile folders.
        #[cfg(windows)]
        let base = base.canonicalize()?;
        let mut lock_options = OpenOptions::new();
        lock_options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            lock_options.mode(0o600);
        }
        let lock_path = base.join("instance.lock");
        if matches!(fs::symlink_metadata(&lock_path), Ok(meta) if !meta.is_file()) {
            return Err(bad());
        }
        let lock = lock_options.open(&lock_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            lock.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        lock.try_lock()
            .map_err(|_| io::Error::other("GlauxMail storage is already in use"))?;
        let mut store = Self {
            inbox: base.join("inbox"),
            replies: base.join("replies"),
            identity,
            confirmed: 0,
            persisted: Cell::new(0),
            floor_lost: false,
            senders: RefCell::new(BTreeMap::new()),
            damaged: BTreeSet::new(),
            retry_bad: VecDeque::new(),
            retry_pending: BTreeSet::new(),
            _lock: lock,
        };
        for dir in [&store.inbox, &store.replies] {
            private_dir(dir)?;
            // The lock covers the full lifetime of all writers in this directory.
            for entry in fs::read_dir(dir)? {
                let e = entry?;
                if e.file_name().to_string_lossy().starts_with("glx-part-")
                    && e.file_type()?.is_file()
                {
                    fs::remove_file(e.path())?;
                }
            }
        }
        sync_dir(&store.inbox)?;
        sync_dir(&store.replies)?;
        sync_dir(&base)?;
        sync_dir(base.parent().ok_or_else(bad)?)?;
        let floor = base.join("admission-floor");
        match File::open(floor) {
            Ok(mut f) => match store.read_floor(&mut f) {
                Ok(time) => {
                    store.confirmed = time;
                    store.persisted.set(time);
                }
                // Neither an error for ever nor "no floor": the mailbox opens
                // and admits nothing until confirmed time is known again.
                Err(_) => store.floor_lost = true,
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        for id in store.ids_with_extension("bad")? {
            store.review_bad(id);
        }
        Ok(store)
    }
    fn read_floor(&self, f: &mut File) -> io::Result<u64> {
        let mut buf = [0u8; 40];
        f.read_exact(&mut buf)?;
        if f.read(&mut [0u8; 1])? != 0 {
            return Err(bad());
        }
        let (time, tag) = buf.split_first_chunk::<8>().ok_or_else(bad)?;
        let time = u64::from_be_bytes(*time);
        self.floor_mac(time)?.verify_slice(tag).map_err(|_| bad())?;
        Ok(time)
    }
    pub fn note_time(&mut self, time: u64) {
        if self.floor_lost {
            // The lost floor was an earlier reading of this same confirmed
            // time. The next reading replaces it, and admission resumes only
            // once that reading is on disk in place of the damaged file.
            if time > 0 {
                self.confirmed = self.confirmed.max(time);
                self.floor_lost = self.persist_floor().is_err();
            }
            return;
        }
        self.confirmed = self.confirmed.max(time);
    }
    pub fn confirmed_expiry(&self, expires: u64) -> bool {
        self.confirmed > 0 && expires <= self.confirmed
    }
    pub fn terminal_expiry(&self, expires: u64) -> io::Result<bool> {
        let expired = self.confirmed_expiry(expires);
        if expired {
            self.persist_floor()?;
        }
        Ok(expired)
    }
    pub fn damaged_inbox(&self) -> bool {
        !self.damaged.is_empty()
    }
    pub fn retrying_inbox(&self) -> bool {
        !self.retry_pending.is_empty() || !self.retry_bad.is_empty()
    }
    pub fn inbox_status(&self, scan_failed: bool) -> (bool, Option<&'static str>) {
        let issue = if scan_failed || self.retrying_inbox() {
            Some("inbox_read_retry")
        } else if self.damaged_inbox() {
            Some("damaged_inbox")
        } else {
            None
        };
        (self.damaged_inbox(), issue)
    }
    fn floor_mac(&self, time: u64) -> io::Result<Hmac<Sha256>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.identity.storage_key.as_ref())
            .map_err(|_| bad())?;
        mac.update(b"GlauxMail confirmed admission floor v1");
        mac.update(&time.to_be_bytes());
        Ok(mac)
    }
    fn persist_floor(&self) -> io::Result<()> {
        if self.persisted.get() >= self.confirmed {
            return Ok(());
        }
        let base = self.inbox.parent().ok_or_else(bad)?;
        let mut tmp = tempfile::NamedTempFile::new_in(base)?;
        tmp.write_all(&self.confirmed.to_be_bytes())?;
        tmp.write_all(&self.floor_mac(self.confirmed)?.finalize().into_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(base.join("admission-floor"))
            .map_err(|e| e.error)?;
        sync_dir(base)?;
        self.persisted.set(self.confirmed);
        Ok(())
    }
    fn reclaimable(&self, path: &Path) -> io::Result<bool> {
        let Some(id) = path.file_stem().and_then(|s| s.to_str()).and_then(parse_id) else {
            return Ok(false);
        };
        match path.extension().and_then(|s| s.to_str()) {
            Some("done") => {
                let (_, bytes) = Self::read(path)?;
                if hash(&bytes) != id {
                    return Err(bad());
                }
                Ok(self.identity.authenticate(&bytes, false)?.deadline <= self.confirmed)
            }
            Some("reply")
                if !self.record(&id, "pending").try_exists()?
                    && !self.record(&id, "bad").try_exists()? =>
            {
                Ok(self
                    .reply(&id)?
                    .is_some_and(|e| e.expires_at <= self.confirmed))
            }
            _ => Ok(false),
        }
    }
    fn room(&self, dir: &Path) -> io::Result<()> {
        let mut occupied = 0usize;
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if !matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("pending" | "done" | "reply" | "bad")
            ) {
                continue;
            }
            occupied = occupied.saturating_add(1);
        }
        if occupied < LIMIT {
            return Ok(());
        }
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if self.confirmed > 0 && self.reclaimable(&path).unwrap_or(false) {
                self.persist_floor()?;
                fs::remove_file(path)?;
                sync_dir(dir)?;
                return Ok(());
            }
        }
        Err(io::Error::other("GlauxMail queue full"))
    }
    // Room for one more record of this sender. As in `room`, a record leaves
    // only when confirmed time has passed its deadline and the floor is saved.
    fn sender_room(&self, from: &[u8; 32]) -> io::Result<()> {
        let mut held = Vec::new();
        {
            let mut senders = self.senders.borrow_mut();
            let mut present = BTreeSet::new();
            for entry in fs::read_dir(&self.inbox)? {
                let path = entry?.path();
                if !matches!(path.extension().and_then(|s| s.to_str()), Some("pending" | "done")) {
                    continue;
                }
                let Some(id) = path.file_stem().and_then(|s| s.to_str()).and_then(parse_id) else {
                    continue;
                };
                present.insert(id);
                let sender = match senders.get(&id) {
                    Some(sender) => *sender,
                    None => {
                        // A record that cannot be read now is nobody's here.
                        // The limit of the whole inbox still counts it.
                        let Ok(mail) = Self::read(&path).and_then(|(_, bytes)| self.identity.authenticate(&bytes, false)) else {
                            continue;
                        };
                        senders.insert(id, mail.from);
                        mail.from
                    }
                };
                if sender == *from {
                    held.push(path);
                }
            }
            senders.retain(|id, _| present.contains(id));
        }
        if held.len() < SENDER_LIMIT {
            return Ok(());
        }
        for path in held {
            if self.confirmed > 0 && self.reclaimable(&path).unwrap_or(false) {
                self.persist_floor()?;
                fs::remove_file(path)?;
                return sync_dir(&self.inbox);
            }
        }
        Err(io::Error::other("GlauxMail queue full"))
    }
    fn write(&self, path: &Path, expires: u64, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > RECORD_MAX {
            return Err(bad());
        }
        let dir = path.parent().ok_or_else(bad)?;
        self.room(dir)?;
        let mut t = tempfile::Builder::new()
            .prefix("glx-part-")
            .tempfile_in(dir)?;
        t.write_all(&expires.to_be_bytes())?;
        t.write_all(bytes)?;
        t.as_file().sync_all()?;
        t.persist_noclobber(path).map_err(|e| e.error)?;
        sync_dir(dir)
    }
    fn read(path: &Path) -> io::Result<(u64, Vec<u8>)> {
        let mut file = File::open(path)?;
        let mut deadline = [0; 8];
        file.read_exact(&mut deadline)?;
        let mut data = Vec::new();
        file.take((RECORD_MAX + 1) as u64).read_to_end(&mut data)?;
        if data.len() > RECORD_MAX {
            return Err(bad());
        }
        Ok((u64::from_be_bytes(deadline), data))
    }
    fn record(&self, id: &[u8; 32], ext: &str) -> PathBuf {
        self.inbox.join(hex(id)).with_extension(ext)
    }
    pub fn accept(&self, id: &[u8; 32], expires: u64, cipher: &[u8]) -> io::Result<()> {
        if self.floor_lost || expires <= self.confirmed || self.record(id, "bad").try_exists()? {
            return Err(bad());
        }
        for ext in ["pending", "done"] {
            let path = self.record(id, ext);
            if path.try_exists()? {
                let (stored_until, data) = Self::read(&path)?;
                return if data == cipher && stored_until == expires {
                    sync_dir(&self.inbox)
                } else {
                    Err(bad())
                };
            }
        }
        let from = self.identity.authenticate(cipher, false)?.from;
        self.sender_room(&from)?;
        self.write(&self.record(id, "pending"), expires, cipher)?;
        self.senders.borrow_mut().insert(*id, from);
        Ok(())
    }
    fn ids_with_extension(&self, ext: &str) -> io::Result<BTreeSet<[u8; 32]>> {
        let mut ids = BTreeSet::new();
        for f in fs::read_dir(&self.inbox)? {
            let path = f?.path();
            if path.extension().and_then(|s| s.to_str()) != Some(ext) {
                continue;
            }
            if let Some(id) = path.file_stem().and_then(|s| s.to_str()).and_then(parse_id) {
                ids.insert(id);
            }
        }
        Ok(ids)
    }
    // A filesystem error leaves the entry untouched. Only a complete read can
    // establish corruption; authentication here is entirely in memory.
    fn checked_inbox(&self, id: &[u8; 32], ext: &str) -> io::Result<Option<crypto::Opened>> {
        let file = File::open(self.record(id, ext))?;
        let mut bytes = Vec::new();
        const LIMIT_BYTES: usize = RECORD_MAX + 8 + 1;
        file.take(LIMIT_BYTES as u64).read_to_end(&mut bytes)?;
        let Some((_, cipher)) = bytes.split_first_chunk::<8>() else {
            return Ok(None);
        };
        if cipher.len() > RECORD_MAX || hash(cipher) != *id {
            return Ok(None);
        }
        Ok(self
            .identity
            .authenticate(cipher, false)
            .ok()
            .filter(|m| std::str::from_utf8(&m.body).is_ok()))
    }
    fn move_record(&self, id: &[u8; 32], from: &str, to: &str) -> io::Result<()> {
        let target = self.record(id, to);
        if target.try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "GlauxMail inbox record already exists",
            ));
        }
        fs::rename(self.record(id, from), target)?;
        sync_dir(&self.inbox)
    }
    fn review_bad(&mut self, id: [u8; 32]) {
        let result = self.checked_inbox(&id, "bad").and_then(|entry| {
            if entry.is_some() {
                self.move_record(&id, "bad", "pending")?;
            }
            Ok(entry.is_none())
        });
        self.damaged.remove(&id);
        match result {
            Ok(true) => {
                self.damaged.insert(id);
            }
            Ok(false) => {}
            Err(_) => {
                self.retry_bad.push_back(id);
            }
        }
    }
    pub fn retry_quarantine(&mut self) {
        if let Some(id) = self.retry_bad.pop_front() {
            self.review_bad(id);
        }
    }
    pub fn next(
        &mut self,
        after: Option<&[u8; 32]>,
    ) -> io::Result<Option<([u8; 32], Option<crypto::Opened>)>> {
        let ids = self.ids_with_extension("pending")?;
        self.retry_pending.retain(|id| ids.contains(id));
        let Some(id) = ids.into_iter().find(|id| after.is_none_or(|a| id > a)) else {
            return Ok(None);
        };
        let checked = self.checked_inbox(&id, "pending").and_then(|entry| {
            if entry.is_none() {
                self.move_record(&id, "pending", "bad")?;
                self.damaged.insert(id);
            }
            Ok(entry)
        });
        self.retry_pending.remove(&id);
        match checked {
            Ok(entry) => Ok(Some((id, entry))),
            Err(_) => {
                self.retry_pending.insert(id);
                Ok(Some((id, None)))
            }
        }
    }
    fn archive_dir(&self, id: &[u8; 32]) -> PathBuf {
        self.inbox.join("archive").join(hex(id))
    }
    fn move_to_archive(&self, id: &[u8; 32]) -> io::Result<()> {
        let dir = self.archive_dir(id);
        private_dir(&dir)?;
        let archived = tempfile::Builder::new()
            .prefix("copy-")
            .tempdir_in(&dir)?
            .keep();
        let moved = fs::rename(self.record(id, "bad"), archived.join("record.bad"));
        if moved.is_err() {
            let _ = fs::remove_dir(&archived);
        }
        moved?;
        sync_dir(&archived)?;
        sync_dir(&dir)?;
        sync_dir(dir.parent().ok_or_else(bad)?)?;
        sync_dir(&self.inbox)
    }
    pub fn archive_damaged(&mut self) -> io::Result<usize> {
        // Recheck even records that failed an older build. Never archive an
        // unreadable file or replace a previous archived copy of the same ID.
        let ids = self.ids_with_extension("bad")?;
        let mut count = 0usize;
        let mut move_error = None;
        self.retry_bad.clear();
        self.damaged.clear();
        for id in ids {
            self.review_bad(id);
            if !self.damaged.contains(&id) {
                continue;
            }
            match self.move_to_archive(&id) {
                Ok(()) => {
                    self.damaged.remove(&id);
                    count = count.saturating_add(1);
                }
                Err(e) => move_error = Some(e),
            }
        }
        match (count, move_error) {
            (0, Some(e)) => Err(e),
            _ => Ok(count),
        }
    }
    pub fn owns(&self, id: &[u8; 32]) -> io::Result<bool> {
        for ext in ["pending", "done", "bad"] {
            if self.record(id, ext).try_exists()? {
                return Ok(true);
            }
        }
        if self.archive_dir(id).try_exists()? {
            return Ok(true);
        }
        self.replies
            .join(hex(id))
            .with_extension("reply")
            .try_exists()
    }
    pub fn pending(&self, id: &[u8; 32]) -> io::Result<Vec<u8>> {
        Self::read(&self.record(id, "pending")).map(|(_, c)| c)
    }
    pub fn done(&self, id: &[u8; 32]) -> io::Result<()> {
        if self.record(id, "done").try_exists()? {
            return sync_dir(&self.inbox);
        }
        self.move_record(id, "pending", "done")
    }
    fn reply_mac(&self, id: &[u8; 32], expires: u64, bytes: &[u8]) -> io::Result<Hmac<Sha256>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.identity.storage_key.as_ref())
            .map_err(|_| bad())?;
        mac.update(id);
        mac.update(&expires.to_be_bytes());
        mac.update(bytes);
        Ok(mac)
    }
    pub fn reply(&self, id: &[u8; 32]) -> io::Result<Option<Envelope>> {
        let path = self.replies.join(hex(id)).with_extension("reply");
        let (expires_at, bytes) = match Self::read(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            o => o?,
        };
        let (tag, bytes) = bytes.split_first_chunk::<32>().ok_or_else(bad)?;
        self.reply_mac(id, expires_at, bytes)?
            .verify_slice(tag)
            .map_err(|_| bad())?;
        let (_, cipher) = bytes
            .strip_prefix(fly_paycore_mailbox::GLAUX_ENVELOPE_MAGIC)
            .and_then(|b| b.split_first_chunk::<32>())
            .ok_or_else(bad)?;
        sync_dir(&self.replies)?;
        Ok(Some(Envelope {
            event_id: hash(cipher),
            bytes: bytes.to_vec(),
            expires_at,
        }))
    }
    pub fn save_reply(&self, id: &[u8; 32], reply: &Envelope) -> io::Result<()> {
        let tag = self
            .reply_mac(id, reply.expires_at, &reply.bytes)?
            .finalize()
            .into_bytes();
        let mut bytes = tag.to_vec();
        bytes.extend_from_slice(&reply.bytes);
        self.write(
            &self.replies.join(hex(id)).with_extension("reply"),
            reply.expires_at,
            &bytes,
        )
    }
}

fn parse_id(name: &str) -> Option<[u8; 32]> {
    if name.len() != 64 || !name.is_ascii() {
        return None;
    }
    let mut bytes = [0; 32];
    for (slot, pair) in bytes.iter_mut().zip(name.as_bytes().chunks_exact(2)) {
        *slot = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    (hex(&bytes) == name).then_some(bytes)
}

#[cfg(test)]
mod inbox_recovery_tests {
    use super::*;

    fn message(receiver: &GlauxIdentity) -> io::Result<Vec<u8>> {
        let sender = GlauxIdentity::from_profile_root(&[17; 32])?;
        let peer = GlauxPeer {
            key: receiver.key(),
            recipient: receiver.recipient(),
            endpoint: Some(SocketAddr::from(([127, 0, 0, 1], 1234))),
            i2p: None,
            also: Vec::new(),
            signal: None,
        };
        let peers = contacts(&sender, vec![peer]).map_err(io::Error::other)?;
        sender.data_at(
            peers.get(&receiver.key()).ok_or_else(bad)?,
            500,
            b"original reply",
        )
    }

    #[test]
    fn a_visible_record_after_failed_directory_sync_is_not_yet_acknowledged() -> io::Result<()> {
        let base = tempfile::tempdir()?;
        let receiver = GlauxIdentity::from_profile_root(&[18; 32])?;
        let body = message(&receiver)?;
        let id = hash(&body);
        let store = Store::open(base.path(), receiver)?;
        FAIL_SYNC.set(true);
        let first = store.accept(&id, 500, &body);
        let retry = store.accept(&id, 500, &body);
        FAIL_SYNC.set(false);
        assert!(first.is_err() && retry.is_err());
        assert_eq!(store.pending(&id)?, body);
        store.accept(&id, 500, &body)?;
        store.done(&id)?;
        store.accept(&id, 500, &body)?;
        assert!(!store.record(&id, "pending").try_exists()?);
        Ok(())
    }

    #[test]
    fn read_failure_keeps_the_admitted_record_pending_for_a_later_poll() -> io::Result<()> {
        let base = tempfile::tempdir()?;
        let receiver = GlauxIdentity::from_profile_root(&[18; 32])?;
        let body = message(&receiver)?;
        let id = hash(&body);
        let mut store = Store::open(base.path(), receiver)?;
        store.accept(&id, 500, &body)?;
        let pending = store.record(&id, "pending");
        let held = base.path().join("held");
        fs::rename(&pending, &held)?;
        fs::create_dir(&pending)?; // Directory entry exists, but reading its bytes fails.
        assert!(matches!(store.next(None)?, Some((seen, None)) if seen == id));
        assert!(store.retrying_inbox());
        assert!(!store.record(&id, "bad").try_exists()?);
        fs::remove_dir(&pending)?;
        fs::rename(held, &pending)?;
        store.accept(&id, 500, &body)?;
        let (_, restored) = store.next(None)?.ok_or_else(bad)?;
        assert_eq!(restored.ok_or_else(bad)?.body.as_slice(), b"original reply");
        assert!(!store.retrying_inbox());
        Ok(())
    }

    #[test]
    fn reopen_recovers_valid_bad_records_and_archives_only_authenticated_corruption(
    ) -> io::Result<()> {
        let base = tempfile::tempdir()?;
        let receiver = GlauxIdentity::from_profile_root(&[19; 32])?;
        let cipher = message(&receiver)?;
        let id = hash(&cipher);
        let broken = [22; 32];
        let store = Store::open(base.path(), receiver.clone())?;
        store.accept(&id, 500, &cipher)?;
        store.move_record(&id, "pending", "bad")?;
        fs::write(store.record(&broken, "bad"), b"original damaged bytes")?;
        drop(store);
        let mut store = Store::open(base.path(), receiver)?;
        assert!(store.record(&id, "pending").is_file());
        assert!(store.damaged_inbox());
        for i in 0..LIMIT.saturating_sub(2) {
            fs::write(store.inbox.join(format!("{i:064x}.pending")), [])?;
        }
        assert!(store.room(&store.inbox).is_err());
        assert_eq!(store.archive_damaged()?, 1);
        assert!(store.room(&store.inbox).is_ok());
        assert!(!store.damaged_inbox());
        assert!(store.owns(&broken)?);
        let copy = fs::read_dir(store.archive_dir(&broken))?
            .next()
            .ok_or_else(bad)??;
        assert_eq!(
            fs::read(copy.path().join("record.bad"))?,
            b"original damaged bytes"
        );
        assert_eq!(store.pending(&id)?, cipher);
        assert_eq!(store.archive_damaged()?, 0);
        Ok(())
    }

    #[test]
    fn archive_leaves_temporarily_unreadable_legacy_bad_in_place_then_retries() -> io::Result<()> {
        let base = tempfile::tempdir()?;
        let receiver = GlauxIdentity::from_profile_root(&[20; 32])?;
        let cipher = message(&receiver)?;
        let id = hash(&cipher);
        let store = Store::open(base.path(), receiver.clone())?;
        store.accept(&id, 500, &cipher)?;
        let legacy = store.record(&id, "bad");
        let held = base.path().join("held");
        fs::rename(store.record(&id, "pending"), &held)?;
        fs::create_dir(&legacy)?;
        drop(store);
        let mut store = Store::open(base.path(), receiver)?;
        assert!(store.retrying_inbox());
        assert_eq!(store.archive_damaged()?, 0);
        assert!(!store.damaged_inbox());
        assert!(!store.archive_dir(&id).try_exists()?);
        fs::remove_dir(&legacy)?;
        fs::rename(held, &legacy)?;
        store.retry_quarantine();
        assert!(!store.retrying_inbox());
        assert_eq!(store.pending(&id)?, cipher);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn store_creates_private_directories_and_lock_file() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir()?;
        let receiver = GlauxIdentity::from_profile_root(&[21; 32])?;
        let store = Store::open(base.path(), receiver)?;
        let root = base.path().join("glaux-mail-v1");
        for dir in [&root, &store.inbox, &store.replies] {
            let mode = fs::symlink_metadata(dir)?.permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "expected 0700 on {}", dir.display());
        }
        let lock_mode = fs::symlink_metadata(root.join("instance.lock"))?.permissions().mode() & 0o777;
        assert_eq!(lock_mode, 0o600);
        Ok(())
    }
}
