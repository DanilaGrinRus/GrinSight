//! Offline proof benchmark for the synthetic files emitted by the stage-zero
//! runner. Its flat index and offsets are fixture files, with no consensus
//! check or profile format. Never use them in a wallet.
use fly_chain_headers::{hash_bytes, proof, read_header, Net, MAX_HEADER_LEN};
use grin_core::{
    core::{hash::Hash, pmmr, BlockHeader},
    ser::PMMRIndexHashable,
};
use std::{
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
    time::Instant,
};

const BUFFER: usize = 1 << 20;
const ROW_SIZE: u64 = 72;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn header(reader: &mut impl Read) -> io::Result<(BlockHeader, u64)> {
    let mut size = [0u8; 2];
    reader.read_exact(&mut size)?;
    let size = u16::from_be_bytes(size);
    let mut raw = [0u8; MAX_HEADER_LEN];
    let record = raw
        .get_mut(..usize::from(size))
        .ok_or_else(|| invalid("bad header length"))?;
    reader.read_exact(record)?;
    let head = read_header(record).ok_or_else(|| invalid("malformed fixture header"))?;
    Ok((head, u64::from(size).saturating_add(2)))
}

fn prepare(journal: &Path, count: u64, index: &Path, offsets: &Path) -> io::Result<()> {
    let mut reader = BufReader::with_capacity(BUFFER, File::open(journal)?);
    let mut index = BufWriter::with_capacity(BUFFER, File::create_new(index)?);
    let mut offsets = BufWriter::with_capacity(BUFFER, File::create_new(offsets)?);
    let mut offset = 0u64;
    for height in 0..count {
        let (head, length) = header(&mut reader)?;
        offsets.write_all(&offset.to_be_bytes())?;
        offset = offset
            .checked_add(length)
            .ok_or_else(|| invalid("journal offset overflow"))?;
        index.write_all(&hash_bytes(&head))?;
        index.write_all(&head.total_difficulty().to_num().to_be_bytes())?;
        index.write_all(
            head.hash_with_index(pmmr::insertion_to_pmmr_index(height))
                .as_bytes(),
        )?;
    }
    index.flush()?;
    offsets.flush()
}

fn seek_header(
    reader: &mut impl Seek,
    offsets: &mut (impl Read + Seek),
    height: u64,
) -> io::Result<()> {
    let offset = height
        .checked_mul(8)
        .ok_or_else(|| invalid("header offset overflow"))?;
    offsets.seek(SeekFrom::Start(offset))?;
    let mut bytes = [0u8; 8];
    offsets.read_exact(&mut bytes)?;
    reader.seek(SeekFrom::Start(u64::from_be_bytes(bytes)))?;
    Ok(())
}

fn build(journal: &Path, count: u64, index_path: &Path, offsets: &Path) -> io::Result<()> {
    let started = Instant::now();
    let mut index = BufReader::with_capacity(BUFFER, File::open(index_path)?);
    let mut reader = BufReader::with_capacity(BUFFER, File::open(journal)?);
    let mut offsets = BufReader::new(File::open(offsets)?);
    let previous = count
        .checked_sub(2)
        .ok_or_else(|| invalid("too few headers"))?;
    seek_header(&mut reader, &mut offsets, previous)?;
    let (last, _) = header(&mut reader)?;
    let (point, _) = header(&mut reader)?;
    let mut next = 0u64;
    let streamed = proof::build_indexed(
        &point,
        &last,
        Net::Main,
        proof::POINTS,
        |height| {
            if height != next {
                let offset = height
                    .checked_mul(ROW_SIZE)
                    .ok_or_else(|| invalid("index offset overflow"))?;
                index.seek(SeekFrom::Start(offset))?;
            }
            next = height
                .checked_add(1)
                .ok_or_else(|| invalid("index cursor overflow"))?;
            let mut hash = [0u8; 32];
            let mut work = [0u8; 8];
            let mut leaf = [0u8; 32];
            index.read_exact(&mut hash)?;
            index.read_exact(&mut work)?;
            index.read_exact(&mut leaf)?;
            Ok(proof::IndexedHeader {
                hash,
                total_work: u64::from_be_bytes(work),
                leaf: Hash::from_vec(&leaf),
            })
        },
        |from, to| {
            seek_header(&mut reader, &mut offsets, from)?;
            (from..=to)
                .map(|_| header(&mut reader).map(|(head, _)| head))
                .collect()
        },
        || false,
    )?;
    let builder_ms = started.elapsed().as_millis();
    let bytes = proof::write(&streamed, Net::Main)
        .ok_or_else(|| invalid("cannot encode streamed proof"))?;
    let elapsed_ms = started.elapsed().as_millis();
    // This output must come from the stage-zero revision, which still used
    // the full-tree builder. The benchmark does not re-create or overwrite it.
    let expected = fs::read(journal.with_extension("synthetic-gshp1"))?;
    if bytes != expected {
        return Err(invalid("streamed GSHP1 differs from stage zero"));
    }
    println!(
        "{}",
        serde_json::json!({"headers":count, "index_bytes":fs::metadata(index_path)?.len(),
            "proof_build_ms":builder_ms,"proof_and_write_ms":elapsed_ms, "equal":true, "gshp1_bytes":bytes.len()}),
    );
    Ok(())
}

fn main() -> io::Result<()> {
    Net::Main.enter();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [mode, journal, count, index, offsets] = args.as_slice() else {
        return Err(invalid("usage: indexed_genesis_bench <prepare|build> <stage-zero journal> <rows> <index> <fixture offsets>"));
    };
    let count = count
        .to_str()
        .ok_or_else(|| invalid("missing row count"))?
        .parse::<u64>()
        .map_err(io::Error::other)?;
    let (journal, index, offsets) = (Path::new(journal), Path::new(index), Path::new(offsets));
    match mode.to_str() {
        Some("prepare") => prepare(journal, count, index, offsets),
        Some("build") => build(journal, count, index, offsets),
        _ => Err(invalid("unknown benchmark mode")),
    }
}
