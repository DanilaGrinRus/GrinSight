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
    // Windows flushes a folder only through a handle that may write to it
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        OpenOptions::new().read(true).write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(if dir.as_os_str().is_empty() { Path::new(".") } else { dir })?
            .sync_all()?;
    }
    #[cfg(not(any(windows, unix)))]
    let _ = dir;
    Ok(())
}

const LIMIT: usize = 512;
// Records of one sender, waiting or already read. A contact that sends faster than confirmed
// time frees its records is refused at this number; the rest of the inbox stays for the others.
const SENDER_LIMIT: usize = 128;
// How long after its deadline an unread or unanswered message keeps its place when another needs
// it, in confirmed time. The sender was told it arrived, so the deadline itself (15 minutes) does
// not end the wait. The same week as a payment request through Nostr; a request for payment is
// not answered after it. While there is room nothing is removed: a conversation can be read later.
const UNANSWERED_KEPT: u64 = 7 * 24 * 60 * 60;
const RECORD_MAX: usize = MAX_FRAME + 128;

/// A directory of GlauxMail: for its owner only and not a link.
pub(super) fn private_mail_dir(path: &Path) -> io::Result<()> {
    #[cfg(not(unix))]
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    };
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let meta = std::fs::symlink_metadata(path)?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
            if !meta.is_dir() || meta.is_symlink() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            // Made by an earlier version with the rights of the day. A USB stick
            // may have no rights to change; the mail works there all the same.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o077 != 0 {
                    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
                }
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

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
impl Store {
    pub fn open(base: &Path, identity: GlauxIdentity) -> io::Result<Self> {
        let base = base.join("glaux-mail-v1");
        if let Some(profile) = base.parent() {
            fs::create_dir_all(profile)?;
        }
        private_mail_dir(&base)?;
        // The durable writes use tempfile's raw Win32 rename, which needs
        // the extended path spelling for deep profile folders.
        #[cfg(windows)]
        let base = base.canonicalize()?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
        }
        let lock = options.open(base.join("instance.lock"))?;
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
            private_mail_dir(dir)?;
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
                // The stored answer lives longer: while it is here, it counts
                // against its sender through this record.
                Ok(self.identity.authenticate(&bytes, false)?.deadline <= self.confirmed
                    && self.reply(&id)?.is_none_or(|e| e.expires_at <= self.confirmed))
            }
            Some("pending") => {
                let (_, bytes) = Self::read(path)?;
                if hash(&bytes) != id {
                    return Err(bad());
                }
                Ok(self.lapsed(&id, self.identity.authenticate(&bytes, false)?.deadline))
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
    /// Remove one record that may go. What was dealt with goes first; a
    /// message nobody has read or answered only when there is nothing else.
    fn make_room(&self, held: &mut [PathBuf]) -> io::Result<bool> {
        held.sort_by_key(|path| path.extension().is_some_and(|ext| ext == "pending"));
        for path in held.iter() {
            if self.confirmed > 0 && self.reclaimable(path).unwrap_or(false) {
                self.persist_floor()?;
                fs::remove_file(path)?;
                return Ok(true);
            }
        }
        Ok(false)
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
        let mut held = fs::read_dir(dir)?.map(|entry| Ok(entry?.path())).collect::<io::Result<Vec<_>>>()?;
        if self.make_room(&mut held)? {
            return sync_dir(dir);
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
        if self.make_room(&mut held)? {
            return sync_dir(&self.inbox);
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
    // A stored answer, or one that cannot be read now, keeps its message open:
    // that same answer has to go out again.
    fn lapsed(&self, id: &[u8; 32], deadline: u64) -> bool {
        self.confirmed_expiry(deadline.saturating_add(UNANSWERED_KEPT))
            && self.reply(id).is_ok_and(|reply| reply.is_none())
    }
    /// Until when a message that waits is answered at all.
    pub fn answered_until(&self, id: &[u8; 32]) -> io::Result<Option<u64>> {
        Ok(self.checked_inbox(id, "pending")?.map(|mail| mail.deadline.saturating_add(UNANSWERED_KEPT)))
    }
    fn archive_dir(&self, id: &[u8; 32]) -> PathBuf {
        self.inbox.join("archive").join(hex(id))
    }
    fn move_to_archive(&self, id: &[u8; 32]) -> io::Result<()> {
        let dir = self.archive_dir(id);
        private_mail_dir(&self.inbox.join("archive"))?;
        private_mail_dir(&dir)?;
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
    // Nobody can answer or decline the mail of a removed contact. As `done` it
    // still refuses a replay, and its place is freed after its deadline.
    pub fn retire(&self, removed: impl Fn(&[u8; 32]) -> bool) -> io::Result<()> {
        for id in self.ids_with_extension("pending")? {
            // One unreadable record must not keep the others waiting.
            let Ok(Some(mail)) = self.checked_inbox(&id, "pending") else {
                continue;
            };
            if removed(&mail.from) {
                self.done(&id)?;
            }
        }
        Ok(())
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

// Read without the store lock, which the running mailbox of this wallet holds.
pub(super) fn waiting_from(
    inbox: &Path,
    me: &GlauxIdentity,
    from: impl Fn(&[u8; 32]) -> bool,
) -> io::Result<bool> {
    let entries = match fs::read_dir(inbox) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        entries => entries?,
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|s| s.to_str()) != Some("pending") {
            continue;
        }
        let bytes = match Store::read(&path) {
            Ok((_, bytes)) => bytes,
            // Finished meanwhile, or damaged and so nobody's message.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::InvalidData
                ) =>
            {
                continue
            }
            Err(e) => return Err(e),
        };
        if me.authenticate(&bytes, false).is_ok_and(|mail| from(&mail.from)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn parse_id(name: &str) -> Option<[u8; 32]> {
    crate::profile::unhex(name)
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

    #[cfg(unix)]
    #[test]
    fn mail_directories_are_private_and_a_link_is_refused() -> io::Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let mode = |path: &Path| -> io::Result<u32> { Ok(fs::metadata(path)?.permissions().mode() & 0o777) };
        let receiver = GlauxIdentity::from_profile_root(&[18; 32])?;
        let base = tempfile::tempdir()?;
        let mail = base.path().join("glaux-mail-v1");
        // as an earlier version left it
        fs::create_dir(&mail)?;
        fs::set_permissions(&mail, fs::Permissions::from_mode(0o755))?;
        drop(Store::open(base.path(), receiver.clone())?);
        for dir in [mail.clone(), mail.join("inbox"), mail.join("replies")] {
            assert_eq!(mode(&dir)?, 0o700, "{}", dir.display());
        }
        assert_eq!(mode(&mail.join("instance.lock"))?, 0o600);

        let linked = tempfile::tempdir()?;
        symlink(&mail, linked.path().join("glaux-mail-v1"))?;
        assert!(Store::open(linked.path(), receiver).is_err());
        Ok(())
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
    fn stored_v2_mail_outlives_a_change_of_its_contact_channel() -> io::Result<()> {
        use crate::contact_v2::GlauxData;
        use fly_paycore_bridge::{ContactChannel, PersonRoutes};

        let base = tempfile::tempdir()?;
        let sender = GlauxIdentity::from_profile_root(&[23; 32])?;
        let receiver = GlauxIdentity::from_profile_root(&[24; 32])?;
        let peer = GlauxPeer {
            key: receiver.key(),
            recipient: receiver.recipient(),
            endpoint: Some(SocketAddr::from(([127, 0, 0, 1], 1234))),
            i2p: None,
            also: Vec::new(),
            signal: None,
        };
        let peer = checked_contact(&sender, &peer).map_err(io::Error::other)?;
        let (person, owner) = ([3; 32], [4; 32]);
        let message = |deadline: u64, text: &[u8]| -> io::Result<Vec<u8>> {
            let body = GlauxData::seal(&sender, 1, person, owner, [5; 16], text)
                .map_err(io::Error::other)?;
            sender.data_at(&peer, deadline, &body)
        };
        let bind = |id: [u8; 32], active: bool| {
            let mut routes = PersonRoutes::default();
            assert!(routes.bind(
                sender.key(),
                ContactChannel {
                    owner,
                    network: 1,
                    encryption: [9; 32],
                    destination: None,
                    i2p_only: false,
                    id,
                    glaux: true,
                    active,
                    checked: false,
                    moved: !active,
                    address: None,
                }
            ));
            receiver.set_person_routes(&routes);
        };
        bind(person, true);
        let mut store = Store::open(base.path(), receiver.clone())?;
        let (read, waiting) = (message(900, b"read")?, message(5000, b"waiting")?);
        let (read_id, waiting_id) = (hash(&read), hash(&waiting));
        store.accept(&read_id, 900, &read)?;
        store.done(&read_id)?;
        store.accept(&waiting_id, 5000, &waiting)?;
        store.note_time(901);
        // switched off, moved to another identity, and no longer in the book
        for change in 0..3 {
            match change {
                0 => bind(person, false),
                1 => bind([6; 32], false),
                _ => receiver.set_person_routes(&PersonRoutes::default()),
            }
            let (id, entry) = store.next(None)?.ok_or_else(bad)?;
            assert_eq!(id, waiting_id);
            assert_eq!(entry.ok_or_else(bad)?.body.as_slice(), b"waiting");
            assert!(!store.damaged_inbox());
            assert!(store.reclaimable(&store.record(&read_id, "done"))?);
        }
        // Rewriting the stored bytes is still found.
        fs::write(store.record(&waiting_id, "pending"), &read)?;
        assert!(matches!(store.next(None)?, Some((_, None))));
        assert!(store.damaged_inbox());
        Ok(())
    }

    #[test]
    fn unanswered_mail_gives_up_its_place_a_week_after_its_deadline() -> io::Result<()> {
        fn offered(store: &mut Store) -> io::Result<Vec<[u8; 32]>> {
            let (mut found, mut after) = (Vec::new(), None);
            while let Some((id, entry)) = store.next(after.as_ref())? {
                if entry.is_some() {
                    found.push(id);
                }
                after = Some(id);
            }
            Ok(found)
        }
        let contact = |from: &GlauxIdentity, to: &GlauxIdentity| {
            let peer = GlauxPeer {
                key: to.key(),
                recipient: to.recipient(),
                endpoint: Some(SocketAddr::from(([127, 0, 0, 1], 1234))),
                i2p: None,
                also: Vec::new(),
                signal: None,
            };
            checked_contact(from, &peer).map_err(io::Error::other)
        };
        let base = tempfile::tempdir()?;
        let sender = GlauxIdentity::from_profile_root(&[25; 32])?;
        let receiver = GlauxIdentity::from_profile_root(&[26; 32])?;
        let to = contact(&sender, &receiver)?;
        let mut store = Store::open(base.path(), receiver.clone())?;
        let mut sent = Vec::new();
        for n in 0..SENDER_LIMIT {
            let mail = sender.data_at(&to, 500, format!("S1 {n}").as_bytes())?;
            let id = hash(&mail);
            store.accept(&id, 500, &mail)?;
            sent.push((id, mail));
        }
        let answered = sent.first().ok_or_else(bad)?.0;
        let reply = receiver.data(&contact(&receiver, &sender)?, "S2")?;
        store.save_reply(&answered, &reply)?;

        let end = UNANSWERED_KEPT.saturating_add(500);
        let later = end.saturating_add(100);
        let fresh = sender.data_at(&to, later, b"a new S1")?;
        store.note_time(end.saturating_sub(1));
        assert_eq!(store.answered_until(&answered)?, Some(end));
        assert!(store.accept(&hash(&fresh), later, &fresh).is_err(), "nothing gives up its place yet");
        store.note_time(end);
        assert_eq!(offered(&mut store)?.len(), SENDER_LIMIT, "while there is room it can still be read");
        assert_eq!(store.reply(&answered)?.ok_or_else(bad)?.event_id, reply.event_id);
        assert!(!store.damaged_inbox() && !store.retrying_inbox());

        store.accept(&hash(&fresh), later, &fresh)?;
        let left = offered(&mut store)?;
        assert_eq!(left.len(), SENDER_LIMIT);
        assert!(left.contains(&answered) && left.contains(&hash(&fresh)));
        drop(store);
        // One old record is gone. The saved floor refuses it as well.
        let store = Store::open(base.path(), receiver)?;
        for (id, mail) in &sent {
            assert!(store.accept(id, 500, mail).is_err());
        }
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
}
