//! The release point built into the wallet, opened and damaged: every header
//! of its context has to carry its own proof of work.
use fly_chain_headers::{hash_bytes, read_header, Net};
use gpu_point::{
    resume::{PointError, VerifiedPoint},
    store::Store,
};
use grin_core::core::BlockHeader;
use std::{error::Error, ops::Range, time::Instant};

type TestResult = Result<(), Box<dyn Error>>;

const POINT: &[u8] = include_bytes!("../../history-verify/tests/data/GrinSight-Mainnet-4134220.gsz");
const HEIGHT: u64 = 4_134_220;
const WORK: u64 = 2_379_604_204_609_307;

/// Where the fields a header hash does not cover lie in an encoded header:
/// after version, height, timestamp, previous hash and previous root.
const FIELDS: [(&str, Range<usize>); 6] = [
    ("output_root", 82..114),
    ("range_proof_root", 114..146),
    ("kernel_root", 146..178),
    ("total_kernel_offset", 178..210),
    ("output_mmr_size", 210..218),
    ("kernel_mmr_size", 218..226),
];

fn bytes(range: Range<usize>) -> Result<&'static [u8], Box<dyn Error>> {
    Ok(POINT.get(range).ok_or("the point is shorter than its layout")?)
}

/// The encoded headers of the context, oldest first, as ranges of the file.
fn context_headers() -> Result<Vec<Range<usize>>, Box<dyn Error>> {
    let receipt = usize::try_from(u32::from_be_bytes(bytes(8..12)?.try_into()?))?;
    let mut at = 12 + receipt;
    assert_eq!(bytes(at..at + 8)?, b"GRINCTX1");
    let counts = bytes(at + 8..at + 10)?;
    let peaks = usize::from(*counts.first().ok_or("peaks")?);
    let count = usize::from(*counts.get(1).ok_or("headers")?);
    at += 10 + 32 * peaks;
    let mut headers = Vec::with_capacity(count);
    for _ in 0..count {
        let len = usize::from(u16::from_be_bytes(bytes(at..at + 2)?.try_into()?));
        headers.push(at + 2..at + 2 + len);
        at += 2 + len;
    }
    assert_eq!(at, POINT.len());
    Ok(headers)
}

fn header(point: &[u8], range: &Range<usize>) -> Result<BlockHeader, Box<dyn Error>> {
    Net::Main.enter();
    Ok(read_header(point.get(range.clone()).ok_or("header range")?).ok_or("header")?)
}

fn differences(a: &BlockHeader, b: &BlockHeader) -> [bool; 6] {
    [
        a.output_root != b.output_root,
        a.range_proof_root != b.range_proof_root,
        a.kernel_root != b.kernel_root,
        a.total_kernel_offset != b.total_kernel_offset,
        a.output_mmr_size != b.output_mmr_size,
        a.kernel_mmr_size != b.kernel_mmr_size,
    ]
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn clock_after(point: &VerifiedPoint) -> Result<u64, Box<dyn Error>> {
    Ok(u64::try_from(point.tip().timestamp.timestamp())? + 600)
}

#[test]
fn the_release_point_opens_to_its_endpoint() -> TestResult {
    let point = VerifiedPoint::open(POINT).map_err(|error| error.to_string())?;
    let endpoint = point.endpoint();
    assert_eq!((endpoint.height(), endpoint.total_work()), (HEIGHT, WORK));
    let hash = hex(&endpoint.header_hash());
    assert!(hash.starts_with("000210900ccc") && hash.ends_with("c3fb"), "{hash}");
    assert_eq!((point.tip().height, hash_bytes(point.tip())), (HEIGHT, endpoint.header_hash()));
    assert_eq!(context_headers()?.len(), 62);
    Ok(())
}

/// One byte changed in each field a header hash does not cover, in the
/// oldest header of the context, one in the middle, the one before the
/// endpoint and the endpoint itself.
#[test]
fn a_context_header_changed_outside_its_hash_is_refused() -> TestResult {
    let headers = context_headers()?;
    let mut accepted = Vec::new();
    for index in [0, 30, 60, 61] {
        let range = headers.get(index).ok_or("context header")?;
        let original = header(POINT, range)?;
        for (number, (name, field)) in FIELDS.iter().enumerate() {
            let mut changed = POINT.to_vec();
            *changed.get_mut(range.start + field.end - 1).ok_or("field")? ^= 1;
            // the change is in that field alone and the header keeps its hash
            let read = header(&changed, range)?;
            let mut want = [false; 6];
            *want.get_mut(number).ok_or("field number")? = true;
            assert_eq!(differences(&original, &read), want, "{name}");
            assert_eq!(hash_bytes(&read), hash_bytes(&original), "{name}");
            match VerifiedPoint::open(&changed) {
                Err(PointError::Context) => {}
                Err(other) => return Err(format!("header {index} {name}: {other}").into()),
                Ok(_) => accepted.push(format!("header {index} {name}")),
            }
        }
    }
    assert!(accepted.is_empty(), "opened all the same: {accepted:?}");
    Ok(())
}

/// 300 single bits changed anywhere in the file, the same ones on every run.
#[test]
fn no_single_changed_bit_opens() -> TestResult {
    let mut state = 0x4753_5a52_0041_3422_u64;
    let mut next = || {
        // SplitMix64
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let bits = u64::try_from(POINT.len())? * 8;
    let context = context_headers()?.first().ok_or("context")?.start;
    let mut accepted = Vec::new();
    let mut in_context = 0;
    for _ in 0..300 {
        let bit = usize::try_from(next() % bits)?;
        let mut changed = POINT.to_vec();
        *changed.get_mut(bit / 8).ok_or("bit")? ^= 1 << (bit % 8);
        in_context += usize::from(bit / 8 >= context);
        if VerifiedPoint::open(&changed).is_ok() {
            accepted.push(bit);
        }
    }
    assert!(in_context >= 10, "only {in_context} of the changes fell into the context headers");
    assert!(accepted.is_empty(), "{} changed bits opened all the same: {accepted:?}", accepted.len());
    Ok(())
}

/// A wallet's own point written right at the endpoint carries the three
/// newest headers of the context byte for byte, and a point with one of
/// them changed is neither installed nor written from.
#[test]
fn a_point_written_at_the_endpoint_carries_the_context_headers() -> TestResult {
    let headers = context_headers()?;
    let now = clock_after(&VerifiedPoint::open(POINT).map_err(|error| error.to_string())?)?;
    let root = tempfile::tempdir()?;
    let mut store = Store::open(root.path())?;
    store.install_at(POINT, now)?;
    let record = store.anchor(now)?.verified_start_record().ok_or("no record at the endpoint")?;
    let record = String::from_utf8(record)?;
    let mut want = Vec::new();
    for index in [61, 60, 59] {
        let raw = bytes(headers.get(index).ok_or("context header")?.clone())?;
        want.push(format!("[{}]", raw.iter().map(u8::to_string).collect::<Vec<_>>().join(",")));
    }
    let want = format!("\"context\":[{}]", want.join(","));
    assert!(record.contains(&want), "the record does not hold the headers of the context as they are");

    for index in [59, 60] {
        let range = headers.get(index).ok_or("context header")?;
        let mut changed = POINT.to_vec();
        *changed.get_mut(range.start + 113).ok_or("output root")? ^= 1;
        let other = tempfile::tempdir()?;
        assert!(Store::open(other.path())?.install_at(&changed, now).is_err(), "header {index}");
    }
    Ok(())
}

/// A profile that already holds the point - both generations of it - opens
/// as before.
#[test]
fn a_stored_point_opens_again() -> TestResult {
    let now = clock_after(&VerifiedPoint::open(POINT).map_err(|error| error.to_string())?)?;
    let root = tempfile::tempdir()?;
    let mut store = Store::open(root.path())?;
    store.install_at(POINT, now)?;
    store.install_at(POINT, now)?;
    drop(store);
    for name in ["point-a.gspoint", "point-b.gspoint"] {
        assert_eq!(std::fs::read(root.path().join(name))?, POINT, "{name}");
    }
    let mut store = Store::open(root.path())?;
    assert_eq!(store.active()?.endpoint().height(), HEIGHT);
    assert_eq!(store.anchor(now)?.point().tip().height, HEIGHT);
    Ok(())
}

/// How long the point takes to open and how much of that the proofs of work
/// of its context are. Run by hand: `--release -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn opening_time() -> TestResult {
    fn median(mut run: impl FnMut() -> TestResult) -> Result<f64, Box<dyn Error>> {
        let mut times = Vec::new();
        for _ in 0..15 {
            let start = Instant::now();
            run()?;
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        Ok(*times.get(times.len() / 2).ok_or("no runs")?)
    }
    let open = median(|| VerifiedPoint::open(POINT).map(drop).map_err(|error| error.to_string().into()))?;
    let headers = context_headers()?.iter().map(|range| header(POINT, range)).collect::<Result<Vec<_>, _>>()?;
    let pow = median(|| {
        for header in &headers {
            grin_core::pow::verify_size(header).map_err(|error| format!("{error:?}"))?;
        }
        Ok(())
    })?;
    println!("TIME open_ms={open:.1} context_pow_ms={pow:.1} headers={}", headers.len());
    Ok(())
}
