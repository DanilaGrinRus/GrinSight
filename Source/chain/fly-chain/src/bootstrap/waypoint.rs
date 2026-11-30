//! A waypoint pins a previously checked block without replacing the recipient's start.
use super::export::{self, CheckpointInfo, CheckpointKind, VerifiedPair, POINT, PROOF};
use super::{compact, invalid};
use fly_chain_headers::{chain::sync_directory, checkpoint, write_header, Net};
use fly_paycore_chain_port::Tip;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

use fly_paycore_chain_port::bootstrap::WAYPOINT_DIRECTORY as WAYPOINT;
const PREVIOUS: &str = "waypoint-v1.previous";
const BAD: &str = "waypoint-v1.bad";

#[derive(Debug)]
struct DifferentStart;
impl std::fmt::Display for DifferentStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("checkpoint was made from a different starting point")
    }
}
impl std::error::Error for DifferentStart {}
fn foreign() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, DifferentStart)
}

/// The program can distinguish a valid file for another start from a damaged proof.
pub fn checkpoint_from_other_start(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|cause| cause.is::<DifferentStart>())
}

/// Read the built-in start for the detached comparison tool.
fn recipient_start(net: Net, root: &Path) -> io::Result<Vec<u8>> {
    if fly_paycore_chain_port::bootstrap::selected(root, net.tag())? || super::has_autonomous_state(root)? {
        return Err(foreign());
    }
    if compact::exists(&root.join(super::owned::OWNED))? {
        return Err(foreign());
    }
    if cfg!(feature = "test-net") && net == Net::Automated {
        return export::read_limited(&root.join(crate::TEST_START_FILE), checkpoint::MAX_RECORD_LEN);
    }
    fly_chain_headers::baked_point(net).map(|baked| baked.record.to_vec()).ok_or_else(foreign)
}

fn require_base(net: Net, pair: &VerifiedPair, record: &[u8]) -> io::Result<()> {
    let start = checkpoint::check(record, net).map_err(|_| invalid("invalid recipient start"))?;
    require_header(pair, &start)
}

pub(super) fn require_header(pair: &VerifiedPair, start: &checkpoint::Start) -> io::Result<()> {
    if write_header(&start.anchor).as_ref() != Some(&pair.base_header) {
        return Err(foreign());
    }
    Ok(())
}

pub(super) fn check_recipient(net: Net, root: &Path, pair: &VerifiedPair) -> io::Result<()> {
    if pair.info.kind == CheckpointKind::Extended {
        require_base(net, pair, &recipient_start(net, root)?)?;
    }
    Ok(())
}

fn read(net: Net, dir: &Path) -> io::Result<VerifiedPair> {
    if !fs::symlink_metadata(dir)?.file_type().is_dir() {
        return Err(invalid("invalid waypoint directory"));
    }
    let pair = VerifiedPair::read(net, &dir.join(POINT), &dir.join(PROOF))?;
    if pair.info.kind != CheckpointKind::Extended {
        return Err(invalid("expected a verified extension"));
    }
    Ok(pair)
}

pub(super) fn install_locked(net: Net, root: &Path, pair: &VerifiedPair) -> io::Result<CheckpointInfo> {
    if pair.info.kind != CheckpointKind::Extended {
        return Err(invalid("expected a waypoint"));
    }
    let target = root.join(WAYPOINT);
    if compact::exists(&target)? {
        if read(net, &target)?.info == pair.info {
            return Ok(pair.info);
        }
        return Err(invalid("remove the installed waypoint before choosing another"));
    }
    let stage = tempfile::Builder::new().prefix(".waypoint-").tempdir_in(root)?;
    for (name, bytes) in [(POINT, &pair.point), (PROOF, &pair.history)] {
        let mut file = File::create_new(stage.path().join(name))?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    sync_directory(stage.path())?;
    fs::rename(stage.path(), &target)?;
    sync_directory(root)?;
    Ok(pair.info)
}

fn archive_locked(root: &Path, group: &str) -> io::Result<()> {
    let target = root.join(WAYPOINT);
    if !compact::exists(&target)? {
        return Ok(());
    }
    let previous = root.join(group);
    fs::create_dir_all(&previous)?;
    let slot = tempfile::Builder::new().prefix("previous-").tempdir_in(&previous)?.keep();
    fs::rename(target, slot.join(WAYPOINT))?;
    for dir in [slot.as_path(), previous.as_path(), root] {
        sync_directory(dir)?;
    }
    Ok(())
}

/// Preserve the complete pair and any match marker in a retired generation.
pub fn archive_waypoint(root: &Path) -> io::Result<()> {
    let _lock = export::import_lock(root)?;
    archive_locked(root, PREVIOUS)
}

fn repairable(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::InvalidData
            | io::ErrorKind::NotFound
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::NotADirectory
    )
}

pub(crate) fn startup_waypoint(net: Net, root: &Path, record: &[u8]) -> io::Result<Option<Tip>> {
    let dir = root.join(WAYPOINT);
    if !compact::exists(&dir)? {
        return Ok(None);
    }
    let _lock = export::import_lock(root)?;
    if !compact::exists(&dir)? {
        return Ok(None);
    }
    match read(net, &dir) {
        Ok(pair) => match require_base(net, &pair, record) {
            Ok(()) => Ok(Some(Tip { height: pair.info.height, hash: pair.info.hash })),
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
                archive_locked(root, PREVIOUS)?;
                Ok(None)
            }
            Err(e) => Err(e),
        },
        Err(e) if repairable(&e) => {
            if let Ok(bytes) = export::read_limited(&dir.join(POINT), checkpoint::MAX_RECORD_LEN) {
                if matches!(checkpoint::check(&bytes, net), Err(checkpoint::CheckError::Network)) {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "waypoint belongs to another network"));
                }
            }
            archive_locked(root, BAD)?;
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// The marker is informational. On every reopen or reorg the live chain must independently match.
pub(crate) fn mark_waypoint_matched(net: Net, root: &Path, expected: Tip) -> io::Result<()> {
    let _lock = export::import_lock(root)?;
    let directory = root.join(WAYPOINT);
    let bytes = export::read_limited(&directory.join(POINT), checkpoint::MAX_RECORD_LEN)?;
    let record = checkpoint::check(&bytes, net).map_err(|_| invalid("invalid installed waypoint"))?;
    if record.height() != expected.height || record.hash() != expected.hash {
        return Err(invalid("waypoint changed before recording the match"));
    }
    super::atomic(&directory, "matched", &expected.hash)
}
