//! A waypoint in a wallet's folder pins a checked block the chain has to pass.
//! None is made or installed now; one that is already there is followed, or archived.
use super::export::{self, CheckpointKind, VerifiedPair, POINT, PROOF};
use super::{compact, invalid};
use fly_chain_headers::{chain::sync_directory, checkpoint, write_header, Net};
use fly_paycore_chain_port::Tip;
use std::fs;
use std::io;
use std::path::Path;

use fly_paycore_chain_port::bootstrap::WAYPOINT_DIRECTORY as WAYPOINT;
const PREVIOUS: &str = "waypoint-v1.previous";
const BAD: &str = "waypoint-v1.bad";

/// Whether the pair was made from the start in `record`.
fn same_start(net: Net, pair: &VerifiedPair, record: &[u8]) -> io::Result<bool> {
    let start = checkpoint::check(record, net).map_err(|_| invalid("invalid recipient start"))?;
    Ok(write_header(&start.anchor).as_ref() == Some(&pair.base_header))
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
        Ok(pair) if same_start(net, &pair, record)? => {
            Ok(Some(Tip { height: pair.info.height, hash: pair.info.hash }))
        }
        Ok(_) => {
            archive_locked(root, PREVIOUS)?;
            Ok(None)
        }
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

#[cfg(all(test, feature = "test-net"))]
mod tests {
    use super::*;
    use crate::bootstrap::checked::{Checked, TestResult};
    use fly_chain_headers::{chain::HeaderChain, proof, testkit::TestChain};
    use fly_chain_state::testkit::Source;

    #[test]
    fn an_installed_waypoint_is_followed_or_archived_at_start() -> TestResult {
        let net = Net::Automated;
        let own = tempfile::tempdir().checked()?;
        let wallet = tempfile::tempdir().checked()?;
        let root = wallet.path();
        let headers = Source::thin(50).headers();
        let all = TestChain::from_headers(headers.clone());
        let base = all.record(20);
        let sample =
            proof::build(&|h| headers.get(usize::try_from(h).ok()?).cloned(), 20, net, proof::POINTS).checked()?;
        let history = proof::write(&sample, net).checked()?;
        let (mut chain, _) = HeaderChain::open(own.path(), net, &base).checked()?;
        chain.offer(all.after(20), u64::MAX).checked()?;
        let point = chain.record_at(30, 1).checked()?.checked()?;
        let tip = Tip { height: 30, hash: chain.hash_at(30).checked()? };
        // The folder as an earlier version left it.
        let install = || -> TestResult {
            fs::create_dir(root.join(WAYPOINT)).checked()?;
            fs::write(root.join(WAYPOINT).join(POINT), &point).checked()?;
            fs::write(root.join(WAYPOINT).join(PROOF), &history).checked()?;
            Ok(())
        };
        let archived = |group: &str| fs::read_dir(root.join(group)).map_or(0, Iterator::count);

        assert_eq!(startup_waypoint(net, root, &base).checked()?, None);
        install()?;
        assert_eq!(startup_waypoint(net, root, &base).checked()?, Some(tip));
        assert!(mark_waypoint_matched(net, root, Tip { hash: [3; 32], ..tip }).is_err());
        mark_waypoint_matched(net, root, tip).checked()?;
        assert_eq!(fs::read(root.join(WAYPOINT).join("matched")).checked()?, tip.hash);
        archive_waypoint(root).checked()?;
        assert_eq!(startup_waypoint(net, root, &base).checked()?, None);
        assert_eq!(archived(PREVIOUS), 1);

        // Another valid start on the very same chain archives it too.
        install()?;
        assert_eq!(startup_waypoint(net, root, &all.record(18)).checked()?, None);
        assert!(!root.join(WAYPOINT).exists());
        assert_eq!(archived(PREVIOUS), 2);

        install()?;
        fs::write(root.join(WAYPOINT).join(PROOF), b"broken").checked()?;
        assert_eq!(startup_waypoint(net, root, &base).checked()?, None);
        assert!(!root.join(WAYPOINT).exists());
        assert_eq!((archived(PREVIOUS), archived(BAD)), (2, 1));
        Ok(())
    }
}
