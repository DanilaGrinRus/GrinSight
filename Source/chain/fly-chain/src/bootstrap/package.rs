//! GSHPACK1: eight magic/version bytes, two u32 lengths in network byte
//! order, then the unchanged checkpoint JSON and the unchanged GSHP1 proof.
use super::export::{self, CheckpointInfo, CheckpointKind, VerifiedPair, PROOF};
use super::invalid;
use crate::PointKind;
use fly_chain_headers::{chain::HeaderChain, checkpoint, proof, write_header, Net};
use fly_paycore_chain_port::Tip;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"GSHPACK1";
const HEADER_SIZE: u64 = 16;
pub(crate) const FILE_START_REFUSED: &str = "a starting point from a file is not accepted";

fn read_count(reader: &mut File, limit: usize) -> io::Result<usize> {
    let mut word = [0; 4];
    reader.read_exact(&mut word)?;
    usize::try_from(u32::from_be_bytes(word)).ok()
        .filter(|&n| n > 0 && n <= limit)
        .ok_or_else(|| invalid("invalid checkpoint package length"))
}

pub(super) fn read_file(net: Net, file: &Path) -> io::Result<VerifiedPair> {
    if file.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("json")) {
        return VerifiedPair::read(net, file, &file.with_file_name(PROOF));
    }
    if !fs::metadata(file)?.is_file() {
        return Err(invalid("expected a checkpoint package file"));
    }
    let mut reader = File::open(file)?;
    let mut magic = [0; 8];
    reader.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(invalid("unsupported checkpoint package format or version"));
    }
    let point_len = read_count(&mut reader, checkpoint::MAX_RECORD_LEN)?;
    let proof_len = read_count(&mut reader, proof::MAX_PROOF)?;
    let expected = HEADER_SIZE.checked_add(point_len as u64).and_then(|n| n.checked_add(proof_len as u64));
    if Some(reader.metadata()?.len()) != expected {
        return Err(invalid("checkpoint package size differs from its header"));
    }
    let mut point = vec![0; point_len];
    let mut history = vec![0; proof_len];
    reader.read_exact(&mut point)?;
    reader.read_exact(&mut history)?;
    if reader.read(&mut [0])? != 0 {
        return Err(invalid("unexpected data after checkpoint package"));
    }
    VerifiedPair::verify(net, point, history)
}

fn write_package(pair: &VerifiedPair, destination: &Path) -> io::Result<CheckpointInfo> {
    write_checked_package(pair, destination, || Ok(()))
}

fn write_checked_package(pair: &VerifiedPair, destination: &Path, before_publish: impl FnOnce() -> io::Result<()>) -> io::Result<CheckpointInfo> {
    let folder = destination.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(folder)?;
    staged.write_all(MAGIC)?;
    for length in [pair.point.len(), pair.history.len()] {
        let n = u32::try_from(length).map_err(|_| invalid("checkpoint package is too large"))?;
        staged.write_all(&n.to_be_bytes())?;
    }
    staged.write_all(&pair.point)?;
    staged.write_all(&pair.history)?;
    staged.as_file().sync_all()?;
    before_publish()?;
    staged.persist_noclobber(destination).map_err(|err| err.error)?;
    fly_chain_headers::chain::sync_directory(folder)?;
    Ok(pair.info)
}

/// Export a byte-exact verified pair as one file, without overwriting an existing file.
pub fn pack_checkpoint(net: Net, point: &Path, history: &Path, destination: &Path) -> io::Result<CheckpointInfo> {
    write_package(&VerifiedPair::read(net, point, history)?, destination)
}

fn outside(root: &Path, destination: &Path) -> io::Result<()> {
    let parent = destination.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if parent.canonicalize()?.starts_with(root.canonicalize()?) {
        return Err(invalid("choose a destination outside the wallet chain directory"));
    }
    Ok(())
}

/// A stopped profile can export its independently published genesis sample.
/// Extending any other starting point requires a live confirmed selection.
pub fn pack_profile_checkpoint(net: Net, root: &Path, destination: &Path) -> io::Result<Option<CheckpointInfo>> {
    outside(root, destination)?;
    if !fly_paycore_chain_port::bootstrap::selected(root, net.tag())? && !super::has_autonomous_state(root)? {
        return Ok(None);
    }
    export::published_genesis_pair(net, root)?.map(|pair| write_package(&pair, destination)).transpose()
}

pub(crate) fn pack_genesis_on(
    net: Net,
    root: &Path,
    chain: &HeaderChain,
    destination: &Path,
    before_publish: impl FnOnce() -> io::Result<()>,
) -> io::Result<CheckpointInfo> {
    outside(root, destination)?;
    let pair = export::published_genesis_pair_on(net, root, Some(chain))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no published genesis checkpoint on this branch"))?;
    write_checked_package(&pair, destination, before_publish)
}

pub(crate) fn extension_proof_available(net: Net, root: &Path, kind: PointKind) -> bool {
    if net == Net::Test && proof::baked_history(net).is_none() {
        return false;
    }
    if cfg!(feature = "test-net") && net == Net::Automated {
        return matches!(kind, PointKind::Development | PointKind::Release | PointKind::ReleaseAfterRetirement)
            && root.join("start.history").is_file();
    }
    kind.built_in() && proof::baked_history(net).is_some()
}

/// Called on the chain owner thread. A concurrent replacement of a start or
/// history cannot make the sender export a record for a different sampled base.
pub(crate) fn pack_extension(
    root: &Path,
    chain: &HeaderChain,
    confirmed: Option<Tip>,
    destination: &Path,
    before_publish: impl FnOnce() -> io::Result<()>,
) -> io::Result<CheckpointInfo> {
    outside(root, destination)?;
    let net = chain.net();
    net.enter();
    let tip = chain.tip();
    if confirmed != Some(Tip { height: tip.height, hash: tip.hash }) {
        return Err(invalid("export needs a selected tip and confirmed time"));
    }
    if net == Net::Test && proof::baked_history(net).is_none() {
        return Err(invalid("this network has no built-in history proof"));
    }
    let height = crate::node::archive_height(tip.height);
    let header = chain.header_at(height)?.ok_or_else(|| invalid("archive header is not available"))?;
    let stamp = u64::try_from(header.timestamp.timestamp()).map_err(|_| invalid("invalid archive timestamp"))?;
    let record = chain
        .waypoint_record_at(height, stamp)?
        .ok_or_else(|| invalid("archive is too close to the starting point"))?;
    let history = if cfg!(feature = "test-net") && net == Net::Automated {
        export::read_limited(&root.join("start.history"), proof::MAX_PROOF)?
    } else {
        proof::baked_history(net).ok_or_else(|| invalid("no proof for this starting point"))?.to_vec()
    };
    let pair = VerifiedPair::verify(net, record, history)?;
    if pair.info.kind != CheckpointKind::Extended
        || write_header(&chain.start().anchor).as_ref() != Some(&pair.base_header)
    {
        return Err(invalid("checkpoint is not a verified extension of this start"));
    }
    super::waypoint::check_recipient(net, root, &pair)?;
    write_checked_package(&pair, destination, before_publish)
}

fn read_waypoint(
    net: Net, file: &Path, history: Option<&Path>, expected_id: Option<&str>,
) -> io::Result<VerifiedPair> {
    let pair = match history {
        Some(path) => VerifiedPair::read(net, file, path),
        None => read_file(net, file),
    }?;
    if pair.info.kind != CheckpointKind::Extended {
        return Err(invalid(FILE_START_REFUSED));
    }
    if expected_id.is_some_and(|id| pair.info.identifier() != id) {
        return Err(invalid("checkpoint changed after preview"));
    }
    Ok(pair)
}

/// Verify a comparison point and its built-in base without changing the chain folder.
pub fn preview_checkpoint(
    net: Net,
    root: &Path,
    file: &Path,
    history: Option<&Path>,
) -> io::Result<CheckpointInfo> {
    let pair = read_waypoint(net, file, history, None)?;
    super::waypoint::check_recipient(net, root, &pair)?;
    Ok(pair.info)
}

/// Install the exact previewed comparison point for a built-in start.
pub fn apply_checkpoint(
    net: Net,
    root: &Path,
    file: &Path,
    history: Option<&Path>,
    kind: &str,
    id: &str,
) -> io::Result<CheckpointInfo> {
    if kind != CheckpointKind::Extended.name() {
        return Err(invalid(FILE_START_REFUSED));
    }
    let pair = read_waypoint(net, file, history, Some(id))?;
    super::waypoint::check_recipient(net, root, &pair)?;
    fs::create_dir_all(root)?;
    let _lock = export::import_lock(root)?;
    super::waypoint::check_recipient(net, root, &pair)?;
    super::waypoint::install_locked(net, root, &pair)
}

pub(crate) fn preview_waypoint(
    net: Net, file: &Path, history: Option<&Path>, live_start: &checkpoint::Start,
) -> io::Result<CheckpointInfo> {
    let pair = read_waypoint(net, file, history, None)?;
    super::waypoint::require_header(&pair, live_start)?;
    Ok(pair.info)
}

pub(crate) fn apply_waypoint(
    net: Net,
    root: &Path,
    file: &Path,
    history: Option<&Path>,
    expected_id: &str,
    live_start: &checkpoint::Start,
) -> io::Result<Tip> {
    let pair = read_waypoint(net, file, history, Some(expected_id))?;
    super::waypoint::require_header(&pair, live_start)?;
    let _lock = export::import_lock(root)?;
    let info = super::waypoint::install_locked(net, root, &pair)?;
    Ok(Tip { height: info.height, hash: info.hash })
}

#[cfg(all(test, feature = "history-proof"))]
#[test]
fn floonet_without_a_release_proof_cannot_export_an_extension() {
    let unused = Path::new(".");
    assert!(!extension_proof_available(Net::Test, unused, PointKind::Release));
    assert!(extension_proof_available(Net::Main, unused, PointKind::Release));
    assert!(!extension_proof_available(Net::Main, unused, PointKind::Own));
}

#[cfg(all(test, feature = "test-net"))]
mod tests {
    use super::*;
    use crate::bootstrap::checked::{Checked, CheckedError, TestResult};
    use crate::bootstrap::waypoint::{
        archive_waypoint, checkpoint_from_other_start, mark_waypoint_matched, startup_waypoint,
    };
    use fly_chain_headers::{hash_bytes, testkit::TestChain};
    use fly_chain_state::testkit::Source;

    #[test]
    fn extended_export_and_import_preserve_the_recipient_start_and_bind_the_preview() -> TestResult {
        let net = Net::Automated;
        let files = tempfile::tempdir().checked()?;
        let first = tempfile::tempdir().checked()?;
        let second = tempfile::tempdir().checked()?;
        let headers = Source::thin(50).headers();
        let all = TestChain::from_headers(headers.clone());
        let base = all.record(20);
        let proof =
            proof::build(&|h| headers.get(usize::try_from(h).ok()?).cloned(), 20, net, proof::POINTS).checked()?;
        let history = proof::write(&proof, net).checked()?;
        for root in [first.path(), second.path()] {
            fs::write(root.join(crate::TEST_START_FILE), &base).checked()?;
            fs::write(root.join("start.history"), &history).checked()?;
        }
        let (mut chain, _) = HeaderChain::open(first.path(), net, &base).checked()?;
        chain.offer(all.after(20), u64::MAX).checked()?;
        let tip = Tip { height: chain.tip().height, hash: chain.tip().hash };
        let file = files.path().join("own.gshp");
        assert!(pack_extension(first.path(), &chain, None, &file, || Ok(())).is_err());
        assert!(pack_extension(first.path(), &chain, Some(Tip { hash: [1; 32], ..tip }), &file, || Ok(())).is_err());
        assert!(pack_extension(first.path(), &chain, Some(tip), &file, || Err(invalid("tip expired"))).is_err());
        assert!(!file.exists());
        let published = pack_extension(first.path(), &chain, Some(tip), &file, || Ok(())).checked()?;
        let expected_height = crate::node::archive_height(tip.height);
        let header = chain.header_at(expected_height).checked()?.checked()?;
        assert_eq!(
            (published.kind, published.height, published.hash),
            (CheckpointKind::Extended, expected_height, hash_bytes(&header))
        );
        let pair = read_file(net, &file).checked()?;
        assert_eq!(
            checkpoint::check(&pair.point, net).checked()?.release_time,
            u64::try_from(header.timestamp.timestamp()).checked()?
        );
        assert_eq!(crate::check_exported_pair(net, &file).checked()?, published);

        let recipient = second.path();
        assert_eq!(preview_checkpoint(net, recipient, &file, None).checked()?, published);
        // Another valid start on the very same chain must not pass either check.
        fs::write(recipient.join(crate::TEST_START_FILE), all.record(18)).checked()?;
        assert!(checkpoint_from_other_start(&preview_checkpoint(net, recipient, &file, None).checked_error()?));
        assert!(checkpoint_from_other_start(
            &apply_checkpoint(net, recipient, &file, None, "extended", &published.identifier()).checked_error()?
        ));
        assert!(!recipient.join("waypoint-v1").exists());
        fs::write(recipient.join(crate::TEST_START_FILE), &base).checked()?;
        assert!(apply_checkpoint(net, recipient, &file, None, "sampled", &published.identifier()).is_err());
        assert!(apply_checkpoint(net, recipient, &file, None, "extended", &"0".repeat(64)).is_err());
        let other_start = checkpoint::check(&all.record(18), net).checked()?;
        let changed = apply_waypoint(net, recipient, &file, None, &published.identifier(), &other_start).checked_error()?;
        assert!(checkpoint_from_other_start(&changed));
        let installed = apply_waypoint(net, recipient, &file, None, &published.identifier(), chain.start()).checked()?;
        assert!(!recipient.join(export::IMPORT).exists(), "installing a waypoint changed the start");
        assert_eq!(crate::starting_point(net, recipient).checked()?.record, base);
        assert_eq!(startup_waypoint(net, recipient, &base).checked()?, Some(installed));
        assert!(mark_waypoint_matched(net, recipient, Tip { hash: [3; 32], ..installed }).is_err());
        mark_waypoint_matched(net, recipient, installed).checked()?;
        assert_eq!(fs::read(recipient.join("waypoint-v1/matched")).checked()?, installed.hash);
        archive_waypoint(recipient).checked()?;
        assert_eq!(startup_waypoint(net, recipient, &base).checked()?, None);
        assert_eq!(fs::read_dir(recipient.join("waypoint-v1.previous")).checked()?.count(), 1);

        apply_waypoint(net, recipient, &file, None, &published.identifier(), chain.start()).checked()?;
        fs::write(recipient.join("waypoint-v1/history.proof"), b"broken").checked()?;
        assert_eq!(startup_waypoint(net, recipient, &base).checked()?, None);
        assert_eq!(fs::read_dir(recipient.join("waypoint-v1.bad")).checked()?.count(), 1);
        assert_eq!(crate::starting_point(net, recipient).checked()?.record, base);

        // The independently verified sample stays available as an export.
        let sampled = files.path().join("from-genesis.gshp");
        pack_checkpoint(
            net,
            &first.path().join(crate::TEST_START_FILE),
            &first.path().join("start.history"),
            &sampled,
        )
        .checked()?;
        let sample = read_file(net, &sampled).checked()?;
        assert_eq!(sample.info.kind, CheckpointKind::Sampled);
        let refused = preview_checkpoint(net, recipient, &sampled, None).checked_error()?;
        assert_eq!(refused.to_string(), FILE_START_REFUSED);

        let older = tempfile::tempdir().checked()?;
        let (mut previous, _) = HeaderChain::open(older.path(), net, &all.record(14)).checked()?;
        previous.offer(all.after(14), u64::MAX).checked()?;
        let nested = previous.record_at(20, 1).checked()?.checked()?;
        assert_eq!(checkpoint::check(&nested, net).checked()?.track.target(), 14);
        let nested_dir = tempfile::tempdir().checked()?;
        fs::write(nested_dir.path().join(crate::TEST_START_FILE), &nested).checked()?;
        fs::write(nested_dir.path().join("start.history"), sample.history).checked()?;
        let (mut from_nested, _) = HeaderChain::open(nested_dir.path(), net, &nested).checked()?;
        from_nested.offer(all.after(20), u64::MAX).checked()?;
        let result =
            pack_extension(nested_dir.path(), &from_nested, Some(tip), &files.path().join("nested.gshp"), || {
                Ok(())
            })
            .checked()?;
        assert_eq!(result, published);
        Ok(())
    }
}
