//! App-private mail slots for the activity's public contact links. The
//! activity never supplies file names or native code to the Rust side.

use std::cell::OnceCell;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::PathBuf;

thread_local! {
    static PRIVATE_FILES: OnceCell<PathBuf> = const { OnceCell::new() };
}

pub(crate) fn init(path: PathBuf) {
    PRIVATE_FILES.with(|dir| { let _ = dir.set(path); });
}

pub(crate) fn take() -> Option<String> {
    PRIVATE_FILES.with(|dir| {
        let dir = dir.get()?;
        let taken = dir.join("contact-card-taking");
        // Rename atomically so a new intent cannot be removed by this read.
        fs::rename(dir.join("contact-card-open"), &taken).ok()?;
        let file = File::open(&taken);
        let _ = fs::remove_file(taken);
        let mut text = String::new();
        file.ok()?.take(u64::try_from(crate::contact_card::LINK_MAX).ok()?.saturating_add(1))
            .read_to_string(&mut text).ok()?;
        (text.len() <= crate::contact_card::LINK_MAX).then_some(text)
    })
}

pub(crate) fn share(link: &str) -> bool {
    // 0.5.0: the card's own text, no website
    if link.len() > crate::contact_card::LINK_MAX || !link.starts_with(crate::contact_card::APP) {
        return false;
    }
    PRIVATE_FILES.with(|dir| {
        let Some(dir) = dir.get() else { return false };
        let Ok(mut request) = tempfile::NamedTempFile::new_in(dir) else { return false };
        request.write_all(link.as_bytes()).is_ok()
            && request.persist(dir.join("contact-card-share")).is_ok()
    })
}
