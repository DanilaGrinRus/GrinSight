//! Offline synthetic benchmark. The files are deliberately invalid for
//! consensus and are never put in a profile. Run with `--features testkit`.
use fly_chain_headers::{
    genesis::GenesisVerifier, peaks::Peaks, proof, read_header, write_header, Net, MAX_HEADER_LEN,
};
use grin_core::core::hash::Hashed;
use grin_core::core::BlockHeader;
use grin_core::pow::Difficulty;
use std::cell::RefCell;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const BUFFER: usize = 1 << 20;
const MAX_ROWS: u64 = 4_200_000;

fn error(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn serialize(header: &BlockHeader) -> io::Result<Vec<u8>> {
    write_header(header).ok_or_else(|| error("cannot encode header"))
}

/// Generate a linked history and its real Grin PMMR roots without mining.
/// Write the Mainnet genesis first so old replay reaches an actual PoW check.
fn generate(path: &Path, rows: u64) -> io::Result<()> {
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let mut writer = BufWriter::with_capacity(BUFFER, file);
    let mut peaks = Peaks::empty();
    let mut header = grin_core::genesis::genesis_main().header;
    let mut total_work = header.total_difficulty().to_num();
    let started = Instant::now();
    for height in 0..rows {
        if height > 0 {
            let previous = header.hash();
            let step = 64_000u64.saturating_add(height % 257);
            total_work = total_work
                .checked_add(step)
                .ok_or_else(|| error("work overflow"))?;
            let first_nonce = height
                .checked_mul(64)
                .ok_or_else(|| error("nonce overflow"))?;
            header.version = grin_core::consensus::header_version(height);
            header.height = height;
            header.timestamp = header
                .timestamp
                .checked_add_signed(chrono::Duration::seconds(60))
                .ok_or_else(|| error("timestamp overflow"))?;
            header.prev_hash = previous;
            header.prev_root = peaks.root();
            header.pow.nonce = height;
            header.pow.total_difficulty = Difficulty::from_num(total_work);
            header.pow.proof.edge_bits = if header.version.0 < 5 { 29 } else { 32 };
            for (nonce, synthetic) in header.pow.proof.nonces.iter_mut().zip(first_nonce..) {
                *nonce = synthetic;
            }
        }
        peaks
            .append(&header)
            .map_err(|_| error("cannot append header"))?;
        let raw = serialize(&header)?;
        let size = u16::try_from(raw.len()).map_err(io::Error::other)?;
        writer.write_all(&size.to_be_bytes())?;
        writer.write_all(&raw)?;
    }
    writer.flush()?;
    writer.get_ref().sync_all()?;
    emit(
        "generate",
        rows,
        fs::metadata(path)?.len(),
        started.elapsed(),
        0,
    );
    Ok(())
}

fn read_record(
    reader: &mut impl Read,
    raw: &mut [u8; MAX_HEADER_LEN],
) -> io::Result<(BlockHeader, u64)> {
    let mut prefix = [0u8; 2];
    reader.read_exact(&mut prefix)?;
    let count = u16::from_be_bytes(prefix);
    let frame = raw
        .get_mut(..usize::from(count))
        .ok_or_else(|| error("header length"))?;
    reader.read_exact(frame)?;
    let header = read_header(frame).ok_or_else(|| error("cannot decode header"))?;
    let length = u64::from(count).saturating_add(2);
    Ok((header, length))
}

/// Same disk access strategy as e790a47: record offsets during the
/// sequential scan, then read the selected runs by height.
fn build(path: &Path, rows: u64) -> io::Result<()> {
    let started = Instant::now();
    let mut reader = BufReader::with_capacity(BUFFER, File::open(path)?);
    let mut offsets = Vec::<u64>::new();
    let mut next = 0;
    let mut position = 0;
    let mut bytes = [0u8; MAX_HEADER_LEN];
    let load = RefCell::new(|height: u64| {
        let index = usize::try_from(height).ok()?;
        let sequential = index == offsets.len();
        let offset = if sequential {
            next
        } else {
            *offsets.get(index)?
        };
        if position != offset {
            reader.seek(SeekFrom::Start(offset)).ok()?;
        }
        let (header, length) = read_record(&mut reader, &mut bytes).ok()?;
        position = offset.checked_add(length)?;
        if sequential {
            offsets.push(offset);
            next = position;
        }
        Some(header)
    });
    let point_height = rows.checked_sub(1).ok_or_else(|| error("no point"))?;
    let proof = proof::build(
        &|h| load.borrow_mut()(h),
        point_height,
        Net::Main,
        proof::POINTS,
    )
    .ok_or_else(|| error("old GSHP1 builder failed"))?;
    let builder_time = started.elapsed();
    let encoded =
        proof::write(&proof, Net::Main).ok_or_else(|| error("serialize synthetic GSHP1"))?;
    let elapsed = started.elapsed();
    let mut proof_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path.with_extension("synthetic-gshp1"))?;
    proof_file.write_all(&encoded)?;
    println!(
        "{}",
        serde_json::json!({"mode":"build","headers":rows,
        "journal_bytes":fs::metadata(path)?.len(),"elapsed_ms":elapsed.as_millis(),
        "proof_build_ms":builder_time.as_millis(),"synthetic_proof_bytes":encoded.len()})
    );
    Ok(())
}

/// Parse and reserialize each frame as replay does. The synthetic work is
/// invalid, so this is just the measured lower bound of the open path.
fn decode(path: &Path, rows: u64) -> io::Result<()> {
    let started = Instant::now();
    let mut reader = BufReader::new(File::open(path)?);
    let mut bytes = [0u8; MAX_HEADER_LEN];
    let mut previous = None;
    for height in 0..rows {
        let (header, length) = read_record(&mut reader, &mut bytes)?;
        let actual_len = length.saturating_sub(2);
        let canonical = serialize(&header)?;
        let expected_len = usize::try_from(actual_len).map_err(io::Error::other)?;
        if Some(canonical.as_slice()) != bytes.get(..expected_len)
            || header.height != height
            || previous.is_some_and(|hash| header.prev_hash != hash)
        {
            return Err(error("broken fixture"));
        }
        previous = Some(header.hash());
    }
    std::hint::black_box(previous);
    let mut extra = [0u8; 1];
    if reader.read(&mut extra)? != 0 {
        return Err(error("extra frames"));
    }
    emit(
        "decode",
        rows,
        fs::metadata(path)?.len(),
        started.elapsed(),
        0,
    );
    Ok(())
}

fn emit(mode: &str, rows: u64, journal_bytes: u64, elapsed: Duration, proof_bytes: usize) {
    println!(
        "{}",
        serde_json::json!({"mode":mode,"headers":rows,"journal_bytes":journal_bytes,
        "elapsed_ms":elapsed.as_millis(),"synthetic_proof_bytes":proof_bytes})
    );
}

fn rejected_by_consensus(path: &Path, rows: u64) -> io::Result<()> {
    let started = Instant::now();
    let mut frames = BufReader::new(File::open(path)?);
    let mut bytes = [0u8; MAX_HEADER_LEN];
    let (genesis, _) = read_record(&mut frames, &mut bytes)?;
    let (first, _) = read_record(&mut frames, &mut bytes)?;
    let mut verifier = GenesisVerifier::new(Net::Main).map_err(|_| error("network genesis"))?;
    verifier
        .check_genesis(&genesis)
        .map_err(|_| error("mismatched genesis"))?;
    let rejection = verifier
        .push(&first, 2_000_000_000)
        .err()
        .ok_or_else(|| error("synthetic work passed unexpectedly"))?;
    println!(
        "{}",
        serde_json::json!({"mode":"reject","headers":rows,"height_rejected":first.height,
        "reason":format!("{rejection:?}"),"elapsed_ms":started.elapsed().as_millis()})
    );
    Ok(())
}

fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next().ok_or_else(|| error("missing mode"))?;
    let path = args.next().ok_or_else(|| error("missing path"))?;
    let rows = args
        .next()
        .and_then(|s| s.to_str()?.parse::<u64>().ok())
        .filter(|n| (4..=MAX_ROWS).contains(n))
        .ok_or_else(|| error("header count must be 4..=4200000"))?;
    if args.next().is_some() {
        return Err(error("extra arguments"));
    }
    Net::Main.enter();
    let path = Path::new(&path);
    match mode.to_str() {
        Some("generate") => generate(path, rows),
        Some("build") => build(path, rows),
        Some("decode") => decode(path, rows),
        Some("reject") => rejected_by_consensus(path, rows),
        _ => Err(error("mode must be generate, build, decode or reject")),
    }?;
    // Keep the process available long enough for the external sampler to
    // read the Windows lifetime peak after the timed operation returned.
    std::thread::sleep(Duration::from_millis(500));
    Ok(())
}
