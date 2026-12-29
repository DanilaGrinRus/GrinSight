//! Writes `points/main.history`, the sampled proof of history of the starting
//! point of mainnet, from a framed dump of all headers from genesis on (the
//! format of `fly-history`). The dump is not trusted: every header is checked
//! in order by the rules of the network, and the last one has to be the record.
//!
//!     cargo run --release --example make_history -- HEADERS RECORD HISTORY AROUND FORK START
//!
//! AROUND gets the headers from 20 below the point to 80 above it, for the
//! tests (`tests/mainnet/after-main-point.bin`); FORK the peaks before the first
//! fork of mainnet and the headers around it (`tests/mainnet/first-fork.bin`).
//! START is the record again, made from genesis: RECORD comes from a chain that
//! began at an earlier point and names it, and a built-in point is its own start.
use fly_chain_headers::{checkpoint, genesis::GenesisVerifier, proof, read_header, write_header, Net};
use grin_core::core::BlockHeader;
use std::cell::RefCell;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::time::{SystemTime, UNIX_EPOCH};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn framed(input: &mut impl Read) -> Res<(BlockHeader, u64)> {
    let mut size = [0; 2];
    input.read_exact(&mut size)?;
    let mut raw = vec![0; usize::from(u16::from_be_bytes(size))];
    input.read_exact(&mut raw)?;
    let length = u64::try_from(raw.len())?.checked_add(2).ok_or("a long header")?;
    Ok((read_header(&raw).ok_or("a header cannot be read")?, length))
}

fn frame(out: &mut Vec<u8>, header: &BlockHeader) -> Res<()> {
    let raw = write_header(header).ok_or("a header cannot be written")?;
    out.extend_from_slice(&u16::try_from(raw.len())?.to_be_bytes());
    out.extend_from_slice(&raw);
    Ok(())
}

fn hex(hash: &[u8]) -> String { hash.iter().map(|byte| format!("{byte:02x}")).collect() }

fn main() -> Res<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [headers, record, history, around, fork, fresh] = args.as_slice() else { return Err("give HEADERS RECORD HISTORY AROUND FORK START".into()) };
    let net = Net::Main;
    net.enter();
    let record = std::fs::read(record)?;
    let mut named: serde_json::Value = serde_json::from_slice(&record)?;
    let made = named["release_time"].as_u64().ok_or("no time in the record")?;
    let start = checkpoint::check(&record, net).map_err(|_| "the record does not pass its check")?;
    let end = start.height();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();

    let mut input = BufReader::with_capacity(1 << 20, File::open(headers)?);
    let mut offsets = Vec::new();
    let mut offset = 0u64;
    let mut verified = GenesisVerifier::new(net).map_err(|e| format!("{e:?}"))?;
    let mut near = Vec::new();
    let (mut fork_peaks, mut fork_run) = (Vec::new(), Vec::new());
    for height in 0..=end.saturating_add(80) {
        let (header, length) = framed(&mut input)?;
        offsets.push(offset);
        offset = offset.saturating_add(length);
        if height == 262_080 {
            for hash in verified.peaks().hashes() { fork_peaks.extend_from_slice(hash.as_bytes()); }
        }
        if (262_025..=262_087).contains(&height) { frame(&mut fork_run, &header)?; }
        if height == 0 {
            verified.check_genesis(&header).map_err(|e| format!("{e:?}"))?;
        } else {
            verified.push(&header, now).map_err(|e| format!("height {height}: {e:?}"))?;
        }
        if height == end && write_header(verified.tip()) != write_header(&start.anchor) {
            return Err("the chain of the dump does not pass through the record".into());
        }
        if height == end {
            let own = verified.record(made).ok_or("no record can be made")?;
            named.as_object_mut().ok_or("the record is not an object")?.remove("base");
            if serde_json::from_slice::<serde_json::Value>(&own)? != named { return Err("the record from genesis is another one".into()); }
            let own_start = checkpoint::check(&own, net).map_err(|_| "the record from genesis does not pass its check")?;
            if own_start.claimed_origin_height() != end { return Err("the record is not its own start".into()); }
            std::fs::write(fresh, &own)?;
            println!("record: the same from genesis, {} bytes", own.len());
        }
        if height.saturating_add(20) >= end {
            frame(&mut near, &header)?;
        }
        if height % 500_000 == 0 { println!("verified {height}"); }
    }
    println!("verified {} headers from genesis, {} above the record", verified.tip().height, verified.tip().height.saturating_sub(end));

    let source = RefCell::new((input, u64::MAX));
    let header_at = |height: u64| {
        let at = *offsets.get(usize::try_from(height).ok()?)?;
        let mut source = source.borrow_mut();
        if source.1 != at { source.0.seek(SeekFrom::Start(at)).ok()?; }
        let (header, length) = framed(&mut source.0).ok()?;
        source.1 = at.checked_add(length)?;
        Some(header)
    };
    let made = proof::build(&header_at, end, net, proof::POINTS).ok_or("the proof cannot be made")?;
    let raw = proof::write(&made, net).ok_or("the proof cannot be written")?;
    match proof::check_for(&start, &raw) {
        proof::History::Sampled(passed) => println!("proof: height={} hash={} points={} bytes={}", passed.height, hex(&passed.hash), passed.points, raw.len()),
        other => return Err(format!("the proof does not pass its check: {other:?}").into()),
    }
    std::fs::write(history, &raw)?;
    std::fs::write(around, &near)?;
    std::fs::write(fork, [fork_peaks, fork_run].concat())?;
    Ok(())
}
