//! Linearize the queue check with TCP, punched UDP and I2P workers.
//! The host's wallet queue already serializes processing and listener changes.
use super::*;
use std::fs;
use zeroize::Zeroizing;

static ACTIVE: Mutex<BTreeMap<[u8; 32], usize>> = Mutex::new(BTreeMap::new());

pub(super) struct Activity([u8; 32]);

impl Activity {
    pub(super) fn start(me: &GlauxIdentity) -> io::Result<Self> {
        let mut all = ACTIVE.lock().map_err(|_| bad())?;
        let key = me.key();
        let count = all.entry(key).or_default();
        *count = count.checked_add(1).ok_or_else(bad)?;
        Ok(Self(key))
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        if let Ok(mut all) = ACTIVE.lock() {
            if let Some(count) = all.get_mut(&self.0) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    all.remove(&self.0);
                }
            }
        }
    }
}

fn queue_empty(dir: &Path) -> Result<(), String> {
    const ERROR: &str = "mail:queue";
    let base = dir.join("glaux-mail-v1");
    match fs::symlink_metadata(&base) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(meta) if meta.is_dir() => {}
        _ => return Err(ERROR.into()),
    }
    for (folder, completed) in [("inbox", "done"), ("replies", "reply")] {
        let dir = base.join(folder);
        if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return Err(ERROR.into());
        }
        for entry in fs::read_dir(&dir).map_err(|_| ERROR)? {
            let entry = entry.map_err(|_| ERROR)?;
            let kind = entry.file_type().map_err(|_| ERROR)?;
            let name = entry.file_name();
            if folder == "inbox" && kind.is_dir() && name == "archive" {
                continue;
            }
            let (id, ext) = name
                .to_str()
                .and_then(|s| s.rsplit_once('.'))
                .ok_or(ERROR)?;
            if !kind.is_file()
                || id.len() != 64
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return Err(ERROR.into());
            }
            if folder == "inbox" && matches!(ext, "pending" | "bad") {
                return Err(format!("mail:{id}"));
            }
            if ext != completed {
                return Err(ERROR.into());
            }
        }
    }
    Ok(())
}

pub(crate) struct Keys {
    pub(crate) signing: Zeroizing<[u8; 32]>,
    pub(crate) encryption: Zeroizing<[u8; 32]>,
    pub(crate) destination: Option<Zeroizing<Vec<u8>>>,
}

pub(crate) fn snapshot_keys(root: &[u8; 32], dir: &Path) -> Result<Keys, String> {
    let keys = crypto::DerivedKeys::derive(root).map_err(|_| "invalid:glaux")?;
    let id = ed25519_dalek::SigningKey::from_bytes(&keys.signing)
        .verifying_key()
        .to_bytes();
    // No transport lock is held here. Workers enter before storing a frame
    // or starting an outbound task. Never wait for a network operation.
    let all = ACTIVE.lock().map_err(|_| "mail:queue")?;
    if all.contains_key(&id) {
        return Err("mail:active".into());
    }
    queue_empty(dir)?;
    // SAM publishes a destination atomically and never overwrites it.
    let destination = sam::load(dir, &keys.storage)
        .and_then(|key| key.map(|s| sam::decode(&s)).transpose())
        .map_err(|_| "invalid:glaux")?;
    drop(all);
    Ok(Keys {
        signing: keys.signing,
        encryption: keys.encryption,
        destination,
    })
}

pub(crate) fn valid_destination(raw: &[u8]) -> bool {
    sam::private_destination(raw).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_mail_checks_workers_and_pending_but_not_cached_replies(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let root = [207; 32];
        let identity = GlauxIdentity::from_profile_root(&root)?;
        let active = Activity::start(&identity)?;
        assert_eq!(
            snapshot_keys(&root, dir.path()).err().as_deref(),
            Some("mail:active")
        );
        drop(active);
        let base = dir.path().join("glaux-mail-v1");
        let inbox = base.join("inbox");
        let replies = base.join("replies");
        fs::create_dir_all(&inbox)?;
        fs::create_dir_all(&replies)?;
        let id = "ab".repeat(32);
        fs::write(inbox.join(format!("{id}.done")), [])?;
        fs::write(replies.join(format!("{id}.reply")), [])?;
        let keys = snapshot_keys(&root, dir.path())?;
        assert!(keys.destination.is_none());
        assert_eq!(
            ed25519_dalek::SigningKey::from_bytes(&keys.signing)
                .verifying_key()
                .to_bytes(),
            identity.key()
        );
        for ext in ["pending", "bad"] {
            let path = inbox.join(format!("{id}.{ext}"));
            fs::write(&path, [])?;
            assert_eq!(
                snapshot_keys(&root, dir.path()).err(),
                Some(format!("mail:{id}"))
            );
            fs::remove_file(path)?;
        }
        fs::write(inbox.join("not-a-safe-id.pending"), [])?;
        assert_eq!(
            snapshot_keys(&root, dir.path()).err().as_deref(),
            Some("mail:queue")
        );
        Ok(())
    }
}
