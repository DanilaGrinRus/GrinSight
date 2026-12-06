//! Heights and hashes along the selected chain of mainnet that split the
//! download from genesis into parts for several peers. A hint proves
//! nothing: every header is still checked in order, and a part whose end
//! does not meet its hint is thrown away and fetched in order like any other.
use crate::Net;

const MAGIC: &[u8; 8] = b"GSHINTS1";
const ENTRY: usize = 40;
/// More than any file made by `make_hints`; a longer one is not read.
const MAX_HINTS: usize = 4096;

/// The hints compiled into this crate for `net`.
pub fn baked(net: Net) -> Option<&'static [u8]> {
    (net == Net::Main).then_some(include_bytes!("../points/main.hints").as_slice())
}

/// `(height, hash)` pairs in rising height, or nothing for a file that is
/// not exactly that.
pub fn read(raw: &[u8]) -> Option<Vec<(u64, [u8; 32])>> {
    let body = raw.strip_prefix(MAGIC)?;
    if body.is_empty() || body.len() % ENTRY != 0 || body.len() / ENTRY > MAX_HINTS {
        return None;
    }
    let mut out = Vec::with_capacity(body.len() / ENTRY);
    let mut last = 0;
    for entry in body.as_chunks::<ENTRY>().0 {
        let (height, hash) = entry.split_at(8);
        let height = u64::from_le_bytes(height.try_into().ok()?);
        if height <= last {
            return None;
        }
        last = height;
        out.push((height, hash.try_into().ok()?));
    }
    Some(out)
}

/// The file `read` takes back; the pairs are put in rising height.
pub fn write(mut hints: Vec<(u64, [u8; 32])>) -> Vec<u8> {
    hints.sort_unstable();
    hints.dedup_by_key(|hint| hint.0);
    let mut out = Vec::with_capacity(hints.len().saturating_mul(ENTRY).saturating_add(MAGIC.len()));
    out.extend_from_slice(MAGIC);
    for (height, hash) in hints {
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&hash);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{baked, read, write, MAGIC};
    use crate::Net;

    #[test]
    fn the_file_reads_back_and_a_damaged_one_is_refused() {
        let raw = write(vec![(20, [2; 32]), (10, [1; 32]), (20, [3; 32])]);
        assert_eq!(read(&raw).map(|hints| hints.iter().map(|hint| hint.0).collect::<Vec<_>>()), Some(vec![10, 20]));
        let mut cut = raw.clone();
        cut.pop();
        assert!(read(&cut).is_none());
        assert!(read(MAGIC).is_none());
        assert!(read(b"GSHINTS2").is_none());
        // the same height twice, written without `write`: not in rising order
        let mut unordered = MAGIC.to_vec();
        for hash in [[1; 32], [2; 32]] {
            unordered.extend_from_slice(&30u64.to_le_bytes());
            unordered.extend_from_slice(&hash);
        }
        assert!(read(&unordered).is_none());
    }

    #[test]
    fn mainnet_carries_its_hints_up_to_the_built_in_point() {
        let hints = baked(Net::Main).and_then(read).unwrap_or_default();
        assert_eq!(hints.len(), 421);
        let point = crate::baked_point(Net::Main).and_then(|point| crate::checkpoint::check(point.record, Net::Main).ok());
        assert_eq!(hints.last().copied(), point.map(|start| (start.height(), start.hash())));
        assert!(baked(Net::Test).is_none());
    }

    /// The parts of the way from genesis are the same as when they were read
    /// from the proof of history: the start from genesis is split as before.
    #[cfg(feature = "history-proof")]
    #[test]
    fn the_hints_are_the_ends_of_the_answers_of_the_proof() {
        use crate::{hash_bytes, proof};
        Net::Main.enter();
        let samples = proof::baked_history(Net::Main).and_then(|raw| proof::read(raw, Net::Main));
        let mut from_proof: Vec<(u64, [u8; 32])> = samples
            .iter()
            .flat_map(|samples| samples.answers.iter().filter_map(|answer| answer.run.last()).chain(std::iter::once(&samples.point)))
            .filter(|header| header.height > 0)
            .map(|header| (header.height, hash_bytes(header)))
            .collect();
        from_proof.sort_unstable();
        from_proof.dedup();
        assert_eq!(from_proof.len(), 421);
        assert_eq!(baked(Net::Main).and_then(read), Some(from_proof));
    }
}
