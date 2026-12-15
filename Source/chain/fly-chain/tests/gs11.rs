//! Read only the public GS-11 fixture. No profile, network or wallet.
#![cfg(feature = "gs11")]
use fly_chain_headers::{chain::HeaderChain, Net};
use fly_chain_state::{
    advance::{Check, Live, Maturity},
    compact, tally,
};
use grin_core::{
    core::Block,
    ser::{self, ProtocolVersion},
};
use grin_util::secp::pedersen::Commitment;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
    time::Instant,
};

const START: u64 = 4_119_840;
const STEP: u64 = 10_080;
const TIP: u64 = 4_150_298;
const EXPECT: [&str; 3] = [
    "0ac9f33cca08b2b995bd37767aeed8c603c19959e7fb004c64cb5b8275d79140",
    "337b63f66871154cca9c7e6bc58f88089df5932126d95f951ca97bd0d61cbc58",
    "e6ee5be9d269fcab8457229133c3699faef7c14a81f93546bd0a2afb620851d3",
];
fn bad() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn block(input: &mut dyn Read) -> io::Result<Block> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let n = u32::from_be_bytes(len) as usize;
    if !(1..=8_388_608).contains(&n) {
        return Err(bad());
    }
    let mut raw = vec![0; n];
    input.read_exact(&mut raw)?;
    let mut bytes = &raw[..];
    let b = ser::deserialize(
        &mut bytes,
        ProtocolVersion::local(),
        ser::DeserializationMode::Full,
    )
    .map_err(|_| bad())?;
    if !bytes.is_empty() {
        return Err(bad());
    }
    Ok(b)
}
fn apply(l: &mut Live, b: &Block, c: &HeaderChain) -> io::Result<()> {
    let h = c.header_at(b.header.height)?.ok_or_else(bad)?;
    let m = Maturity::try_at(h.height, |i| c.header_at(i))?;
    l.apply(b, &h, Check::Arrived, m)
        .map_err(|e| io::Error::other(format!("{} {e:?}", h.height)))?;
    l.forget_before(fly_chain_state::blocks::UNDO_KEPT);
    Ok(())
}
fn verify(l: &Live, k: Commitment) -> io::Result<()> {
    let v = l
        .unspent_between(0, u64::MAX)
        .into_iter()
        .map(|(_, c, _)| Commitment(c))
        .collect::<Vec<_>>();
    let u = tally::sum_outputs(&v, 4).map_err(|_| bad())?;
    tally::compare_raw(l.header(), u, k).map_err(|_| bad())
}
fn open(path: &Path, h: &grin_core::core::BlockHeader) -> io::Result<Live> {
    let f = File::open(path)?;
    let len = f.metadata()?.len() as usize;
    Live::new(compact::decode_stream(
        h,
        BufReader::with_capacity(131072, f),
        len,
        &|| false,
    )?)
    .ok_or_else(bad)
}

fn memory(label: &str) {
    if cfg!(target_os = "android") {
        for path in ["/proc/self/status", "/proc/self/smaps_rollup"] {
            if let Ok(text) = fs::read_to_string(path) {
                for line in text.lines().filter(|l| {
                    ["VmRSS:", "VmHWM:", "Pss:"]
                        .iter()
                        .any(|k| l.starts_with(k))
                }) {
                    println!("{label} {line}");
                }
            }
        }
    }
}

#[test]
#[ignore = "requires GRINSIGHT_GS11_PUBLIC containing the authenticated public replay"]
fn gs11_public_three_intervals() -> io::Result<()> {
    Net::Main.enter();
    let start = Instant::now();
    let src = PathBuf::from(std::env::var_os("GRINSIGHT_GS11_PUBLIC").ok_or_else(bad)?);
    let dir = tempfile::tempdir()?;
    fs::copy(src.join("headers.dat"), dir.path().join("headers.dat"))?;
    let (chain, opened) = HeaderChain::open(
        dir.path(),
        Net::Main,
        fly_chain_headers::baked_point(Net::Main)
            .ok_or_else(bad)?
            .record,
    )
    .map_err(|e| io::Error::other(format!("{e:?}")))?;
    assert_eq!(opened.cut_bytes, 0);
    assert_eq!(chain.tip().height, TIP);
    let mut k = Commitment(
        fs::read(src.join("base.sum"))?
            .try_into()
            .map_err(|_| bad())?,
    );
    let mut file = src.join("base.bin");
    let mut live = open(&file, &chain.header_at(START)?.ok_or_else(bad)?)?;
    verify(&live, k)?;
    let mut input: Box<dyn Read> = Box::new(io::empty());
    for (index, hash) in EXPECT.iter().enumerate() {
        memory("before");
        let height = START + STEP * (1 + index as u64);
        let h = chain.header_at(height)?.ok_or_else(bad)?;
        let end = TIP.min(height + 2880);
        let mut tail = Vec::new();
        let mut sum = None;
        for n in live.header().height + 1..=end {
            if (n - START - 1) % STEP == 0 {
                assert_eq!(input.read(&mut [0])?, 0);
                let i = (n - START - 1) / STEP + 1;
                let name = if i == 4 {
                    "extra.bin".into()
                } else {
                    format!("week{i}.bin")
                };
                input = Box::new(BufReader::new(File::open(src.join(name))?));
            }
            let b = block(&mut input)?;
            assert_eq!(b.header.height, n);
            apply(&mut live, &b, &chain)?;
            k = tally::extend_kernel(k, &b.kernels().iter().map(|v| v.excess).collect::<Vec<_>>())
                .map_err(|_| bad())?;
            if n == height {
                sum = Some(k);
            }
            if n > height {
                tail.push(b)
            }
            if n % 2000 == 0 {
                println!("verified {n} elapsed_ms={}", start.elapsed().as_millis())
            }
        }
        if index == 0 {
            let old = live.header().clone();
            let roots = live.roots();
            let bitmap = live.bitmap().clone();
            let undo = 1440;
            for _ in 0..undo {
                assert!(live.undo());
            }
            assert!(live.archive_snapshot(&old).is_none());
            assert!(live.archive_snapshot(&h).is_some());
            let mut wrong = h.clone();
            wrong.prev_hash = old.prev_hash;
            assert!(live.archive_snapshot(&wrong).is_none());
            for b in &tail[tail.len() - undo..] {
                apply(&mut live, b, &chain)?;
            }
            assert_eq!(live.roots(), roots);
            assert_eq!(live.bitmap(), &bitmap);
            assert_eq!(live.header(), &old);
            println!("undo_and_reapply={undo} restored={}", old.height);
        }
        let now = Instant::now();
        let frozen = live.archive_snapshot(&h).ok_or_else(bad)?;
        assert_eq!(frozen.base().height, height - STEP);
        let next = dir.path().join(format!("{height}.bin"));
        let mut sink = File::create_new(&next)?;
        frozen.from_compact(File::open(&file)?, &mut sink, &|| false)?;
        sink.sync_all()?;
        drop(sink);
        let write = now.elapsed();
        if index == 0 {
            let size = fs::metadata(&next)?.len() as usize;
            assert!(frozen
                .from_compact(File::open(&file)?, io::sink(), &|| true)
                .is_err());
            assert!(compact::decode_stream(&h, File::open(&next)?, size, &|| true).is_err());
            assert!(compact::decode_stream(&h, io::empty(), size, &|| false).is_err());
        }
        let mut reader = File::open(&next)?;
        let mut sha = Sha256::new();
        io::copy(&mut reader, &mut sha)?;
        assert_eq!(&format!("{:x}", sha.finalize()), hash);
        let mut candidate = open(&next, &h)?;
        assert_eq!(candidate.bitmap(), &live.bitmap_at(height).ok_or_else(bad)?);
        verify(&candidate, sum.ok_or_else(bad)?)?;
        let checked = now.elapsed();
        for b in &tail {
            apply(&mut candidate, b, &chain)?;
        }
        assert_eq!(candidate.header(), live.header());
        assert_eq!(candidate.roots(), live.roots());
        assert_eq!(candidate.bitmap(), live.bitmap());
        assert!(candidate.unspent_between(0, u64::MAX) == live.unspent_between(0, u64::MAX));
        verify(&candidate, k)?;
        let deep = fly_chain::node::archive_height(end) >= height;
        assert!(fly_chain::node::archive_height(height + 2879) < height);
        assert_eq!(fly_chain::node::archive_height(height + 2880), height);
        memory("both");
        assert_eq!(deep, index < 2);
        println!("candidate={height} tip={end} deep={deep} bytes={} write_ms={} read_and_sum_ms={} tail_and_compare_ms={} utxo={} sha={hash}",fs::metadata(&next)?.len(),write.as_millis(),(checked-write).as_millis(),(now.elapsed()-checked).as_millis(),candidate.unspent_count());
        if deep {
            live = candidate;
            file = next;
        } else {
            drop(candidate)
        }
        drop(frozen);
        drop(tail);
        memory("after");
    }
    assert_eq!(input.read(&mut [0])?, 0);
    Ok(())
}

/// Freeze a candidate, then mine a competing, heavier branch with Grin.
/// Neither height equality nor a complete compact file authenticates a fork.
#[cfg(feature = "test-net")]
#[test]
fn gs11_branch_change_invalidates_frozen_candidate() -> io::Result<()> {
    use fly_chain_state::{archive::Wanted, store::Store, testkit::Source};
    fn extend(live: &mut Live, source: &Source) -> io::Result<()> {
        for block in source.blocks.iter().skip(live.header().height as usize + 1) {
            let m = Maturity::at(block.header.height, |i| {
                source.blocks.get(i as usize).map(|b| b.header.clone())
            });
            live.apply(block, &block.header, Check::Arrived, m)
                .map_err(|_| bad())?;
        }
        Ok(())
    }
    let mut source = Source::thin(40);
    let tmp = tempfile::tempdir()?;
    let base = source.archive();
    let mut store = Store::begin(tmp.path(), base).map_err(|_| bad())?;
    while !matches!(store.wanted(), Wanted::Nothing) {
        source.serve_store(&mut store).map_err(|_| bad())?;
    }
    let mut live = Live::new(store.finish().ok_or_else(bad)?).ok_or_else(bad)?;
    extend(&mut live, &source)?;
    let losing = source.blocks[30].header.clone();
    let frozen = live.archive_snapshot(&losing).ok_or_else(bad)?;
    source.branch(29, 22);
    while live.header().height > 29 {
        assert!(live.undo())
    }
    assert!(live.archive_snapshot(&losing).is_none());
    extend(&mut live, &source)?;
    let winner = source.archive();
    assert_eq!(winner.height, losing.height);
    assert_ne!(winner, losing);
    assert!(live.archive_snapshot(&losing).is_none());
    let mut bytes = Vec::new();
    frozen.from_segments(
        tmp.path(),
        &mut io::Cursor::new(Vec::new()),
        &mut bytes,
        &|| false,
    )?;
    assert!(compact::decode(&winner, &bytes, &|| false).is_err());
    let next = live.archive_snapshot(&winner).ok_or_else(bad)?;
    struct Full;
    impl io::Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::StorageFull.into())
        }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }
    let failure = next.from_segments(tmp.path(), &mut io::Cursor::new(Vec::new()), Full, &|| false);
    assert!(matches!(failure, Err(e) if e.kind() == io::ErrorKind::StorageFull));
    let cancel = next.from_segments(tmp.path(), &mut io::Cursor::new(Vec::new()), io::sink(), &|| true);
    assert!(cancel.is_err());
    let mut good = Vec::new();
    next.from_segments(
        tmp.path(),
        &mut io::Cursor::new(Vec::new()),
        &mut good,
        &|| false,
    )?;
    assert!(compact::decode(&losing, &good, &|| false).is_err());
    let verified = compact::decode_stream(&winner, &good[..], good.len(), &|| false)?;
    assert_eq!(verified.unspent, source.collect().unspent);
    assert_eq!(
        verified.unspent,
        compact::decode(&winner, &good, &|| false)?.unspent
    );
    let mut recovered = Live::new(verified).ok_or_else(bad)?;
    extend(&mut recovered, &source)?;
    assert_eq!(live.roots(), recovered.roots());
    assert!(live.unspent_between(0, u64::MAX) == recovered.unspent_between(0, u64::MAX));
    live.forget_before(2);
    assert!(live.archive_snapshot(&winner).is_none());
    Ok(())
}
