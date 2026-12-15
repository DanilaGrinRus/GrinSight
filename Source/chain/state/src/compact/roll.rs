//! Local-only rolling. Consume the old cover once, coalescing only subtrees
//! that became fully spent. The result still has to pass decode_stream.
use super::*;
use grin_core::core::TxKernel;
use std::io::{BufReader, BufWriter, Seek, Write};
use std::path::Path;

pub(crate) const LIMIT: u64 = MAX_BYTES as u64;

/// Immutable in-memory continuation of a verified archive.
pub struct Snapshot {
    pub(crate) base: BlockHeader,
    pub(crate) header: BlockHeader,
    pub(crate) bitmap: Bitmap,
    pub(crate) rangeproofs: Builder,
    pub(crate) kernels: Builder,
    pub(crate) ids: Vec<OutputIdentifier>,
    pub(crate) new_kernels: Vec<TxKernel>,
}

struct Cover<'a> {
    reader: Reader<&'a mut dyn Read>,
    // The segment spool contains hashes even for unspent positions.
    live: Option<std::vec::IntoIter<(u64, OutputIdentifier)>>,
}
impl Cover<'_> {
    fn node(&mut self) -> io::Result<(u64, Hash)> {
        Ok((
            u64::from_be_bytes(self.reader.take()?),
            Hash::from_vec(&self.reader.take::<32>()?),
        ))
    }
    fn spent(&mut self, pos: u64, width: u64) -> io::Result<Hash> {
        if self.live.is_some() {
            export::spent(pos, width, &mut || self.node())
        } else {
            Ok(Hash::from_vec(&self.reader.take::<32>()?))
        }
    }
    fn id(&mut self, pos: u64) -> io::Result<OutputIdentifier> {
        if let Some(live) = &mut self.live {
            let (index, id) = live.next().ok_or_else(invalid)?;
            if index != pos || self.node()? != (pos, id.hash_with_index(pos)) {
                return Err(invalid());
            }
            Ok(id)
        } else {
            let features = match self.reader.take::<1>()? {
                [0] => OutputFeatures::Plain,
                [1] => OutputFeatures::Coinbase,
                _ => return Err(invalid()),
            };
            Ok(OutputIdentifier::new(
                features,
                &Commitment(self.reader.take()?),
            ))
        }
    }
}

struct Limited<W>(W, u64);
impl<W: Write> Write for Limited<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() as u64 > self.1 {
            return Err(invalid());
        }
        let count = self.0.write(data)?;
        self.1 = self.1.saturating_sub(count as u64);
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Snapshot {
    /// Starting header of the checked journal.
    pub fn base(&self) -> &BlockHeader {
        &self.base
    }
    /// Destination header.
    pub fn header(&self) -> &BlockHeader {
        &self.header
    }
    /// Exact append-only kernel suffix for independent verification after restart.
    pub fn appended(&self) -> &[TxKernel] {
        &self.new_kernels
    }
    /// Verify that the decoder returned precisely the frozen live set.
    pub fn matches(&self, state: &State) -> bool {
        state.header == self.header && state.bitmap.as_bitmap().is_ok_and(|map| map == self.bitmap)
    }

    /// Replay the standard PIBD collector once. Spool its ordered intermediate
    /// nodes to an anonymous scratch file instead of retaining millions of hashes.
    pub fn from_segments(
        &self,
        dir: &Path,
        scratch: &mut (impl Write + Read + Seek),
        out: impl Write,
        stop: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        let mut spool = BufWriter::with_capacity(131072, &mut *scratch);
        let state = export::collect(dir, &self.base, stop, |(pos, hash)| {
            spool.write_all(&pos.to_be_bytes())?;
            spool.write_all(hash.as_bytes())
        })?;
        spool.flush()?;
        drop(spool);
        scratch.rewind()?;
        let mut file = BufReader::with_capacity(131072, scratch);
        let old = state.bitmap.as_bitmap().map_err(|_| invalid())?;
        let cover = Cover {
            reader: Reader(&mut file),
            live: Some(state.unspent.into_iter()),
        };
        self.merge(cover, &old, out, stop)
    }

    /// Stream an already opened base from the same generation. Every changed
    /// byte must still yield the selected target roots after writing and decoding.
    pub fn from_compact(
        &self,
        source: impl Read,
        out: impl Write,
        stop: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        let mut file = BufReader::with_capacity(131072, source.take(LIMIT.saturating_add(1)));
        let mut src = Reader(&mut file as &mut dyn Read);
        let (count, n) = sizes(&self.base)?;
        if src.take::<48>()?.as_slice() != prefix(&self.base) {
            return Err(invalid());
        }
        let old = src.bitmap(count, n)?;
        src.peaks(self.base.output_mmr_size, self.base.range_proof_root)?;
        src.peaks(self.base.kernel_mmr_size, self.base.kernel_root)?;
        self.merge(
            Cover {
                reader: src,
                live: None,
            },
            &old,
            out,
            stop,
        )
    }

    fn merge(
        &self,
        mut src: Cover<'_>,
        old: &Bitmap,
        out: impl Write,
        stop: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        let h = &self.header;
        let (leaves, len) = sizes(h)?;
        if stop()
            || self.bitmap.cardinality() > MAX_LIVE
            || self
                .base
                .output_mmr_count()
                .checked_add(self.ids.len() as u64)
                != Some(leaves)
            || self.rangeproofs.size() != h.output_mmr_size
            || self.rangeproofs.root() != h.range_proof_root
            || self.kernels.size() != h.kernel_mmr_size
            || self.kernels.root() != h.kernel_root
        {
            return Err(invalid());
        }
        let mut dst = Limited(BufWriter::with_capacity(131072, out), LIMIT);
        dst.write_all(&prefix(h))?;
        let mut bits = vec![0u8; len];
        for i in self.bitmap.iter() {
            *bits.get_mut((i >> 3) as usize).ok_or_else(invalid)? |= 0x80 >> (i & 7);
        }
        dst.write_all(&bits)?;
        drop(bits);
        for tree in [&self.rangeproofs, &self.kernels] {
            for (_, hash) in tree.peaks() {
                dst.write_all(hash.as_bytes())?;
            }
        }
        let mut old = old.iter().peekable();
        let mut current = self.bitmap.iter().peekable();
        let mut start = 0u64;
        for peak in pmmr::peaks(h.output_mmr_size) {
            let width = 1u64
                .checked_shl(
                    u32::try_from(pmmr::bintree_postorder_height(peak)).map_err(|_| invalid())?,
                )
                .ok_or_else(invalid)?;
            self.visit(
                start,
                width,
                Some(&mut dst),
                &mut src,
                &mut old,
                &mut current,
                stop,
            )?;
            start = start.checked_add(width).ok_or_else(invalid)?;
        }
        if start != leaves
            || old.next().is_some()
            || current.next().is_some()
            || src.live.as_mut().is_some_and(|it| it.next().is_some())
            || src.reader.0.read(&mut [0])? != 0
        {
            return Err(invalid());
        }
        dst.flush()
    }

    #[allow(clippy::too_many_arguments)]
    fn visit(
        &self,
        start: u64,
        width: u64,
        mut out: Option<&mut dyn Write>,
        src: &mut Cover<'_>,
        old: &mut std::iter::Peekable<impl Iterator<Item = u32>>,
        current: &mut std::iter::Peekable<impl Iterator<Item = u32>>,
        stop: &dyn Fn() -> bool,
    ) -> io::Result<Option<Hash>> {
        if stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let end = start.checked_add(width).ok_or_else(invalid)?;
        let now = current.peek().is_some_and(|i| u64::from(*i) < end);
        let before = old.peek().is_some_and(|i| u64::from(*i) < end);
        let base = self.base.output_mmr_count();
        let top = pmmr::insertion_to_pmmr_index(start)
            .checked_add(width.saturating_sub(1).saturating_mul(2))
            .ok_or_else(invalid)?;
        let hash = if end <= base && !before {
            if now {
                return Err(invalid());
            }
            src.spent(top, width)?
        } else if width == 1 {
            let id = if start < base {
                if old.next().map(u64::from) != Some(start) {
                    return Err(invalid());
                }
                src.id(top)?
            } else {
                *self
                    .ids
                    .get(usize::try_from(start.saturating_sub(base)).map_err(|_| invalid())?)
                    .ok_or_else(invalid)?
            };
            if now {
                if current.next().map(u64::from) != Some(start) {
                    return Err(invalid());
                }
                let dst = out.ok_or_else(invalid)?;
                dst.write_all(&[u8::from(id.is_coinbase())])?;
                dst.write_all(&id.commit.0)?;
                return Ok(None);
            }
            id.hash_with_index(top)
        } else {
            let half = width >> 1;
            let right = start.checked_add(half).ok_or_else(invalid)?;
            if now {
                let dst = out.as_mut().ok_or_else(invalid)?;
                self.visit(start, half, Some(*dst), src, old, current, stop)?;
                self.visit(right, half, Some(*dst), src, old, current, stop)?;
                return Ok(None);
            }
            let a = self
                .visit(start, half, None, src, old, current, stop)?
                .ok_or_else(invalid)?;
            let b = self
                .visit(right, half, None, src, old, current, stop)?
                .ok_or_else(invalid)?;
            (a, b).hash_with_index(top)
        };
        if let Some(dst) = out {
            dst.write_all(hash.as_bytes())?;
            Ok(None)
        } else {
            Ok(Some(hash))
        }
    }
}
