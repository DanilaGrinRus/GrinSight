//! Untrusted local M5 suffix. Position comes from H, not from disk. No
//! persisted flag, excess or frontier can complete the verification.
use super::{checked_count, BlockHeader, Frontier, Stop, TxKernel, BATCH};
use crate::node::rolling::KERNELS;
use fly_chain_headers::hash_bytes;
use grin_core::ser::{self, ProtocolVersion};
use std::{
    fs::{self, File},
    io::{self, BufReader, Read},
    path::Path,
};

const LIMIT: u64 = 64 * 1024 * 1024;
fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
pub(super) fn prefix(h: &BlockHeader, a: &BlockHeader) -> [u8; 72] {
    let mut b = [0; 72];
    b[..8].copy_from_slice(b"GSKSUF01");
    b[8..40].copy_from_slice(&hash_bytes(h));
    b[40..].copy_from_slice(&hash_bytes(a));
    b
}
pub(super) struct Reader {
    input: BufReader<File>,
    pending: Vec<TxKernel>,
}
impl Reader {
    pub(super) fn open(dir: &Path, h: &BlockHeader, a: &BlockHeader) -> io::Result<Self> {
        let path = dir.join(KERNELS);
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_file() || meta.len() > LIMIT {
            return Err(invalid());
        }
        let mut input = BufReader::new(File::open(path)?);
        let mut tag = [0; 72];
        input.read_exact(&mut tag)?;
        if tag != prefix(h, a) {
            return Err(invalid());
        }
        Ok(Self {
            input,
            pending: Vec::new(),
        })
    }
    fn kernel(&mut self) -> io::Result<TxKernel> {
        let mut n = [0];
        self.input.read_exact(&mut n)?;
        let mut bytes = [0; 255];
        let src = bytes.get_mut(..usize::from(n[0])).ok_or_else(invalid)?;
        self.input.read_exact(src)?;
        let mut b = &src[..];
        let k = ser::deserialize(
            &mut b,
            ProtocolVersion::local(),
            ser::DeserializationMode::default(),
        )
        .map_err(|_| invalid())?;
        if !b.is_empty() {
            return Err(invalid());
        }
        Ok(k)
    }
    fn end(&mut self) -> io::Result<()> {
        if self.input.read(&mut [0])? != 0 {
            return Err(invalid());
        }
        Ok(())
    }
    pub(super) fn advance(
        &mut self,
        prev: &Frontier,
        a: &BlockHeader,
        headers: impl FnMut(u64) -> io::Result<Option<BlockHeader>>,
    ) -> Result<Frontier, Stop> {
        let left = checked_count(a)?
            .checked_sub(prev.leaves)
            .ok_or(Stop::Invalid("m5_size"))?;
        let count = usize::try_from(left.min(BATCH as u64)).map_err(|_| Stop::Invalid("m5_size"))?;
        while self.pending.len() < count {
            let k = self.kernel().map_err(|_| Stop::Invalid("m5_data"))?;
            self.pending.push(k);
        }
        if left == count as u64 {
            self.end().map_err(|_| Stop::Invalid("m5_size"))?
        }
        // Preserve a batch across transient header/disk errors.
        let next = prev.apply_batch(a, &self.pending, headers)?;
        self.pending.clear();
        Ok(next)
    }
}

#[cfg(feature = "gs11")]
pub(in crate::node) use writer::Suffix;
#[cfg(feature = "gs11")]
mod writer {
    use super::*;
    use crate::node::kernel_history::{Requests, KERNEL_SEGMENT_HEIGHT};
    use crate::node::Node;
    use fly_chain_state::compact::Snapshot;
    use grin_core::core::pmmr;
    use std::{
        io::{BufWriter, Write},
        path::PathBuf,
    };
    use tempfile::NamedTempFile;

    pub(in crate::node) struct Suffix {
        origin: BlockHeader,
        source: Option<(PathBuf, BlockHeader)>,
        prefix: Frontier,
    }

    impl Node {
        pub(in crate::node) fn kernel_suffix(&self, base: &BlockHeader) -> Option<Suffix> {
            let pair = self.active_boundary()?;
            let origin = pair.header().clone();
            let source = if origin.height < base.height {
                let gap = self.history_kernels.gap.as_ref()?;
                if !gap.status.ready || !gap.matches(&origin, base) {
                    return None;
                }
                Some((gap.requests.root.clone(), gap.source.clone()))
            } else {
                None
            };
            let prefix = Frontier::new(
                &origin,
                pair.kernels(),
                pair.peaks(),
                pair.raw_excess()?,
                self.follow.as_ref()?.header(),
            )
            .ok()?;
            Some(Suffix {
                origin,
                source,
                prefix,
            })
        }
    }
    impl Suffix {
        pub(in crate::node) fn write(
            self,
            dir: &Path,
            dest: &Path,
            snap: &Snapshot,
            stop: &dyn Fn() -> bool,
        ) -> io::Result<NamedTempFile> {
            let old = snap.base();
            let h = &self.origin;
            let a = snap.header();
            let first = self.prefix.leaves;
            let cut = pmmr::n_leaves(old.kernel_mmr_size);
            let end = pmmr::n_leaves(a.kernel_mmr_size);
            let mut file = crate::node::rolling::pending(dest, "gs11-kernels.pending")?;
            let mut sink = BufWriter::new(&mut file);
            sink.write_all(&prefix(h, a))?;
            let mut bytes = 72u64;
            let mut tree = self.prefix.tree;
            let mut push = |k: &TxKernel| -> io::Result<()> {
                if stop() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                tree.push_leaf(k).map_err(|_| invalid())?;
                let raw = ser::ser_vec(k, ProtocolVersion::local()).map_err(|_| invalid())?;
                let n = u8::try_from(raw.len()).map_err(|_| invalid())?;
                bytes = bytes.checked_add(u64::from(n).saturating_add(1)).ok_or_else(invalid)?;
                if bytes > LIMIT {
                    return Err(invalid());
                }
                sink.write_all(&[n])?;
                sink.write_all(&raw)
            };
            if let Some((root, source)) = self.source {
                if let Ok(mut prior) = Reader::open(dir, h, old) {
                    for _ in first..cut {
                        push(&prior.kernel()?)?;
                    }
                    prior.end()?;
                } else {
                    let req = Requests::new(root);
                    let mut at = first;
                    while at < cut {
                        let index = at >> KERNEL_SEGMENT_HEIGHT;
                        let segment = req.read(&source, index).ok_or_else(invalid)?;
                        let offset = at.checked_sub(index << KERNEL_SEGMENT_HEIGHT).ok_or_else(invalid)?;
                        let skip = usize::try_from(offset).map_err(|_| invalid())?;
                        let count = usize::try_from(cut.saturating_sub(at)).map_err(|_| invalid())?;
                        let before = at;
                        for (_, k) in segment.leaf_iter().skip(skip).take(count) {
                            push(k)?;
                            at = at.checked_add(1).ok_or_else(invalid)?;
                        }
                        if before == at {
                            return Err(invalid());
                        }
                    }
                }
            }
            if snap.appended().len() as u64 != end.checked_sub(cut).ok_or_else(invalid)? {
                return Err(invalid());
            }
            for k in snap
                .appended()
                .iter()
                .skip(usize::try_from(first.saturating_sub(cut)).map_err(|_| invalid())?)
            {
                push(k)?;
            }
            if tree.size() != a.kernel_mmr_size || tree.root() != a.kernel_root {
                return Err(invalid());
            }
            sink.flush()?;
            drop(sink);
            file.as_file().sync_all()?;
            Ok(file)
        }
    }
}
