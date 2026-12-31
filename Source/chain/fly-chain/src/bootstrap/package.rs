//! GSHPACK1: eight magic/version bytes, two u32 lengths in network byte
//! order, then the unchanged checkpoint JSON and the unchanged GSHP1 proof.
use super::export::{self, CheckpointInfo, VerifiedPair, PROOF};
use super::invalid;
use fly_chain_headers::{chain::HeaderChain, checkpoint, proof, Net};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"GSHPACK1";
const HEADER_SIZE: u64 = 16;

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
