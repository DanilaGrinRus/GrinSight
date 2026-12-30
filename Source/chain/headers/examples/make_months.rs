//! Writes `paycore/chain-port/src/months.rs`: the first block of every month,
//! by which a restored wallet leaves out what is older than itself (ADR-088).
//!
//!     cargo run --release --example make_months -- MAIN TEST OUT
//!
//! MAIN is a framed dump of all headers of mainnet from genesis on (the format
//! of `fly-history`), TEST the headers of testnet as a node gives them, one JSON
//! object in a line, for the first block of each month, with the header before it
//! under `before`. Neither is trusted: the
//! work of every header that goes into the table is checked, and the work covers
//! the time and the size of the output set.
use fly_chain_headers::{read_header, Net};
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::{pmmr, BlockHeader, HeaderVersion};
use grin_core::pow::{verify_size, Difficulty, Proof, ProofOfWork};
use std::fmt::Write;
use std::fs::File;
use std::io::{BufReader, Read};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Year and month of a Unix time, as 202503.
fn month(time: i64) -> i64 {
    let days = time.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mp = (5 * (doe - (365 * yoe + yoe / 4 - yoe / 100)) + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2)) * 100 + m
}

/// A header of testnet, after the one before it is seen to be of an earlier month.
fn first_of_month(line: &str) -> Res<BlockHeader> {
    let v: serde_json::Value = serde_json::from_str(line)?;
    let (header, before) = (from_json(&v)?, from_json(&v["before"])?);
    verify_size(&before).map_err(|e| format!("before {}: {e:?}", header.height))?;
    if header.prev_hash != before.hash() || before.height + 1 != header.height
        || month(before.timestamp.timestamp()) >= month(header.timestamp.timestamp())
    {
        return Err(format!("{} is not the first block of its month", header.height).into());
    }
    Ok(header)
}

fn from_json(v: &serde_json::Value) -> Res<BlockHeader> {
    let text = |k: &str| v[k].as_str().ok_or_else(|| format!("no {k}"));
    let number = |k: &str| v[k].as_u64().ok_or_else(|| format!("no {k}"));
    let hash = |k: &str| -> Res<Hash> { Ok(Hash::from_hex(text(k)?).map_err(|_| "not a hash")?) };
    let mut header = BlockHeader {
        version: HeaderVersion(u16::try_from(number("version")?)?),
        height: number("height")?,
        prev_hash: hash("previous")?,
        prev_root: hash("prev_root")?,
        timestamp: text("timestamp")?.parse()?,
        output_root: hash("output_root")?,
        range_proof_root: hash("range_proof_root")?,
        kernel_root: hash("kernel_root")?,
        output_mmr_size: number("output_mmr_size")?,
        kernel_mmr_size: number("kernel_mmr_size")?,
        ..BlockHeader::default()
    };
    let offset = text("total_kernel_offset")?;
    let bytes: Vec<u8> = (0..32).map(|i| u8::from_str_radix(&offset[2 * i..2 * i + 2], 16)).collect::<Result<_, _>>()?;
    header.total_kernel_offset = grin_keychain_offset(&bytes);
    header.pow = ProofOfWork {
        total_difficulty: Difficulty::from_num(number("total_difficulty")?),
        secondary_scaling: u32::try_from(number("secondary_scaling")?)?,
        nonce: number("nonce")?,
        proof: Proof {
            edge_bits: u8::try_from(number("edge_bits")?)?,
            nonces: v["cuckoo_solution"].as_array().ok_or("no solution")?.iter().filter_map(serde_json::Value::as_u64).collect(),
        },
    };
    if header.hash().to_string().is_empty() || header.hash() != hash("hash")? { return Err("the hash is of another header".into()); }
    Ok(header)
}

/// The offset has the type of a crate this one does not name.
fn grin_keychain_offset<T: grin_core::ser::Readable>(bytes: &[u8]) -> T {
    grin_core::ser::deserialize_default(&mut &bytes[..]).expect("32 bytes")
}

fn table(name: &str, what: &str, net: Net, headers: &[BlockHeader], out: &mut String) -> Res<()> {
    writeln!(out, "\n/// {what}\npub(crate) const {name}: &[Mark] = &[")?;
    let (mut last, mut before, mut count) = (0, 0, 0);
    for header in headers {
        // testnet stood still for more than a month twice: no block, no mark
        if month(header.timestamp.timestamp()) <= before { continue; }
        before = month(header.timestamp.timestamp());
        count += 1;
        verify_size(header).map_err(|e| format!("{net:?} {}: {e:?}", header.height))?;
        let (m, leaves) = (month(header.timestamp.timestamp()), pmmr::n_leaves(header.output_mmr_size));
        if leaves <= last { return Err("the output set does not grow".into()); }
        last = leaves;
        let hash: Vec<String> = header.hash().as_bytes().iter().map(|b| format!("0x{b:02x}")).collect();
        writeln!(out, "    Mark {{ month: {m}, height: {}, leaves: {leaves}, hash: [{}] }},", header.height, hash.join(", "))?;
    }
    writeln!(out, "];")?;
    println!("{name}: {count} months, {} to {}", headers[0].height, headers[headers.len() - 1].height);
    Ok(())
}

fn main() -> Res<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [main, test, to] = args.as_slice() else { return Err("give MAIN TEST OUT".into()) };
    let mut out = String::from("//! The first block of every month. Made by `chain/headers/examples/make_months.rs`.\nuse crate::Mark;\n");

    Net::Main.enter();
    let mut input = BufReader::with_capacity(1 << 20, File::open(main)?);
    let (mut firsts, mut current, mut size) = (Vec::<BlockHeader>::new(), 0, [0u8; 2]);
    let (mut raw, mut previous) = (Vec::new(), None::<Hash>);
    let mut next = 0;
    while input.read_exact(&mut size).is_ok() {
        raw.resize(usize::from(u16::from_be_bytes(size)), 0);
        input.read_exact(&mut raw)?;
        let header = read_header(&raw).ok_or("a header cannot be read")?;
        if header.height != next || previous.is_some_and(|hash| header.prev_hash != hash) { return Err(format!("the dump breaks at {next}").into()); }
        (next, previous) = (next + 1, Some(header.hash()));
        let m = month(header.timestamp.timestamp());
        // genesis is no mark: nothing is older
        if header.height > 0 && m > current {
            if current != 0 { firsts.push(header); }
            current = m;
        }
    }
    table("MAIN", "Mainnet.", Net::Main, &firsts, &mut out)?;

    // the rules of testnet, before its headers are checked
    Net::Test.enter();
    let test: Vec<BlockHeader> = std::fs::read_to_string(test)?.lines().map(first_of_month).collect::<Res<_>>()?;
    table("TEST", "Testnet.", Net::Test, &test, &mut out)?;
    std::fs::write(to, out)?;
    Ok(())
}
