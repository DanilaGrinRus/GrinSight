//! Restart cache of public rangeproof segments. Every disk hit is authenticated
//! against the active archive header and bitmap by the same path as a peer reply.
use grin_core::{
    core::{hash::Hash, Segment, SegmentIdentifier},
    ser::{self, ProtocolVersion},
};
use grin_util::secp::pedersen::RangeProof;
use grin_util::ToHex;
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

pub(crate) struct Cache {
    directory: PathBuf,
    available: std::collections::HashSet<(u8, u64)>,
}

fn prefix(hash: Hash) -> String {
    hash.as_bytes().to_hex() + "-"
}

impl Cache {
    pub fn new(root: &Path) -> Self {
        Self {
            directory: root.join("scan-segments-v1"),
            available: Default::default(),
        }
    }

    fn path(&self, hash: Hash, id: SegmentIdentifier) -> PathBuf {
        self.directory
            .join(format!("{}{}-{}.rp", prefix(hash), id.height, id.idx))
    }

    pub fn has(&self, id: SegmentIdentifier) -> bool {
        self.available.contains(&(id.height, id.idx))
    }

    pub fn load(&self, hash: Hash, id: SegmentIdentifier) -> Option<Segment<RangeProof>> {
        let path = self.path(hash, id);
        let mut file = fs::File::open(&path).ok()?;
        // Even a dense height-12 segment is under 4 MiB at the current proof size.
        const LIMIT: u64 = 8 << 20;
        let mut bytes = Vec::new();
        (&mut file).take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > LIMIT {
            return None;
        }
        let mut rest = bytes.as_slice();
        let segment: Segment<RangeProof> =
            ser::deserialize(&mut rest, ProtocolVersion::local(), ser::DeserializationMode::default()).ok()?;
        (rest.is_empty() && segment.id() == id).then_some(segment)
    }

    pub fn save(&mut self, hash: Hash, id: SegmentIdentifier, bytes: &[u8]) -> io::Result<()> {
        fs::create_dir_all(&self.directory)?;
        let path = self.path(hash, id);
        // tempfile renames via Win32 directly, which stops at 260 characters unless
        // the path is spelled out in full; see `kernel_history`
        #[cfg(windows)]
        let (directory, path) = {
            let full = fs::canonicalize(&self.directory)?;
            let path = full.join(path.file_name().ok_or_else(|| io::Error::other("missing segment name"))?);
            (full, path)
        };
        #[cfg(not(windows))]
        let directory = &self.directory;
        let mut stage = tempfile::Builder::new()
            .prefix("scan-")
            .rand_bytes(12)
            .suffix(".part")
            .tempfile_in(directory)?;
        stage.write_all(bytes)?;
        stage.persist(path)?;
        self.available.insert((id.height, id.idx));
        Ok(())
    }

    pub fn discard(&mut self, hash: Hash, id: SegmentIdentifier) {
        self.available.remove(&(id.height, id.idx));
        let _ = fs::remove_file(self.path(hash, id));
    }

    pub fn clear_except(&mut self, keep: Option<Hash>) -> io::Result<()> {
        self.available.clear();
        let entries = match fs::read_dir(&self.directory) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        let keep = keep.map(prefix);
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !entry.file_type()?.is_file() {
                continue;
            }
            // A killed process can leave its unpublished temporary file behind.
            if name.strip_prefix("scan-").and_then(|s| s.strip_suffix(".part"))
                .is_some_and(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_alphanumeric())) {
                fs::remove_file(entry.path())?;
                continue;
            }
            let Some((archive, rest)) = name.split_once('-') else {
                continue;
            };
            if archive.len() != 64 || !archive.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let Some((height, index)) = rest.strip_suffix(".rp").and_then(|s| s.split_once('-')) else {
                continue;
            };
            let (Ok(height @ (11 | 12)), Ok(index)) = (height.parse::<u8>(), index.parse::<u64>()) else {
                continue;
            };
            if keep.as_ref().is_some_and(|k| name.starts_with(k)) {
                self.available.insert((height, index));
            } else {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }
}

/// A portable folder can lie deep: the cache must work there too, not only seem to.
#[cfg(test)]
#[test]
fn a_deep_folder_keeps_its_segments() -> io::Result<()> {
    let base = tempfile::tempdir()?;
    let deep = (0..5).fold(base.path().to_path_buf(), |path, _| path.join("d".repeat(60)));
    let id = SegmentIdentifier { height: 11, idx: 3 };
    let mut cache = Cache::new(&deep);
    cache.save(Hash::default(), id, b"proofs")?;
    assert!(cache.has(id) && fs::read(cache.path(Hash::default(), id))? == b"proofs");
    // written over, as after a second download
    cache.save(Hash::default(), id, b"again")?;
    assert_eq!(fs::read(cache.path(Hash::default(), id))?, b"again");
    Ok(())
}
