//! Debug loopback builds have no HTTPS client, DNS or socket here.
//! In the two-process test, the harness supplies an empty storage directory
//! beside its private copy of fly-board. Never create it or use a profile.
use super::{Photo, SharedTor};
#[cfg(test)]
use fly_paycore_board_pipe::MAX_PHOTOS;
#[cfg(test)]
use std::{collections::VecDeque, sync::Mutex};

#[cfg(test)]
static BLOBS: Mutex<VecDeque<(Photo, Vec<u8>)>> = Mutex::new(VecDeque::new());

#[cfg(test)]
pub(super) fn put(_: Option<&SharedTor>, photo: &Photo, data: &[u8]) -> Option<()> {
    let mut store = BLOBS.lock().ok()?;
    store.retain(|(p, _)| p != photo);
    if store.len() >= MAX_PHOTOS.saturating_mul(2) {
        store.pop_front();
    }
    store.push_back((photo.clone(), data.to_vec()));
    Some(())
}

#[cfg(test)]
pub(super) fn get(_: Option<&SharedTor>, photo: &Photo) -> Option<Vec<u8>> {
    let store = BLOBS.lock().ok()?;
    store
        .iter()
        .find(|(p, _)| p == photo)
        .map(|(_, data)| data.clone())
}

#[cfg(not(test))]
fn path(photo: &Photo) -> Option<std::path::PathBuf> {
    if !photo.valid() {
        return None;
    }
    let executable = std::env::current_exe().ok()?.canonicalize().ok()?;
    let root = executable.parent()?;
    let dir = root.join("board-test-photos");
    if !root.file_name()?.to_str()?.starts_with("board-restart-")
        || !root.join("board-test-port").is_file()
        || !dir.symlink_metadata().ok()?.is_dir()
        || dir.canonicalize().ok()? != dir
    {
        return None;
    }
    Some(dir.join(super::digest(photo.url().as_bytes())))
}

#[cfg(not(test))]
pub(super) fn put(_: Option<&SharedTor>, photo: &Photo, data: &[u8]) -> Option<()> {
    use std::io::Write;
    let name = path(photo)?;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(name)
    {
        Ok(mut file) => file.write_all(data).ok(),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            (get(None, photo)?.as_slice() == data).then_some(())
        }
        Err(_) => None,
    }
}

#[cfg(not(test))]
pub(super) fn get(_: Option<&SharedTor>, photo: &Photo) -> Option<Vec<u8>> {
    use std::io::Read;
    let name = path(photo)?;
    if !name.symlink_metadata().ok()?.is_file() || name.canonicalize().ok()? != name {
        return None;
    }
    let max = u64::try_from(super::MAX_PHOTO_BYTES)
        .ok()?
        .saturating_add(1);
    let mut data = Vec::new();
    std::fs::File::open(name)
        .ok()?
        .take(max)
        .read_to_end(&mut data)
        .ok()?;
    Some(data)
}
