use super::{
    headers::{checked, read_one, Chunk},
    kernels::{leaves, Boundary, Frontier, Recent},
    replay::Pieces,
    *,
};
use crate::node::{
    kernel_basis::public_fixture::{frame, selected, A, NOW},
    kernel_history::valid_segment,
    zerorisk::{OLD_M3, OLD_M5, RELEASE_KERNELS, RELEASE_RECEIPT},
};
use fly_chain_headers::genesis::GenesisVerifier;
use fly_chain_state::mmr::Builder;
use grin_chain::pibd_params::KERNEL_SEGMENT_HEIGHT;
use grin_core::{
    core::{
        block::HeaderVersion,
        hash::Hashed,
        pmmr::{self, ReadablePMMR},
        transaction::{FeeFields, KernelFeatures, NRDRelativeHeight},
        Block, SegmentIdentifier,
    },
    ser::{self, DeserializationMode, ProtocolVersion},
};
use grin_p2p::msg::SegmentResponse;
use grin_util::secp::{key::PublicKey, pedersen::Commitment, ContextFlag, Secp256k1};
use std::{
    env,
    io::{BufReader, Read},
};

type Test = std::result::Result<(), Box<dyn std::error::Error>>;

fn genesis_kernel() -> TxKernel {
    Net::Main.enter();
    grin_core::genesis::genesis_main()
        .kernels()
        .first()
        .copied()
        .unwrap_or_else(TxKernel::empty)
}

#[test]
fn native_policy_is_sticky_and_receipts_do_not_claim_coverage() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let policy = Policy::open(root)?;
    assert_eq!(policy, Policy::Receipt);
    let nothing = Status::waiting(policy);
    assert!(nothing.ready);
    assert_eq!(nothing.report()["complete"], false);
    assert!(nothing.report()["roots_height"].is_null());
    fs::write(root.join(ENROLL), b"")?;
    assert_eq!(Policy::open(root)?, Policy::Native { individual: false });
    fs::remove_file(root.join(ENROLL))?;
    assert!(!Status::waiting(Policy::open(root)?).ready);
    fs::write(root.join(INDIVIDUAL), b"")?;
    assert_eq!(Policy::open(root)?, Policy::Native { individual: true });
    fs::remove_file(root.join(INDIVIDUAL))?;
    assert_eq!(Policy::open(root)?, Policy::Native { individual: true });
    let other = tempfile::tempdir()?;
    fs::write(other.path().join(REQUIRED), b"")?;
    assert_eq!(Native::new(other.path()).policy, Policy::Storage);
    assert!(!Status::waiting(Policy::Storage).ready);
    Ok(())
}

#[test]
fn native_publication_rejects_partial_coverage_and_a_changed_generation() -> Test {
    let pair = VerifiedPair::open(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    let archive = pair.header().clone();
    let mut job = Job {
        pair: pair.clone(),
        archive: archive.clone(),
        generation: 3,
        status: Arc::new(Mutex::new(Status::waiting(Policy::Native {
            individual: false,
        }))),
        cancel: Arc::new(AtomicBool::new(false)),
        inbox: mpsc::sync_channel(1).1,
        pending: None,
        ended: false,
        retry: None,
        storage_pause: None,
    };
    assert!(job.matches(&pair, &archive, 3));
    assert!(!job.matches(&pair, &archive, 4));
    let replacement = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    assert!(!job.matches(&replacement, &archive, 3));
    let mut different = archive.clone();
    different.kernel_root = Hash::default();
    assert_eq!(different.hash(), archive.hash());
    assert!(!job.matches(&pair, &different, 3));
    let mut status = job.snapshot();
    status.headers = Some(archive.height);
    status.kernels = pair.kernels();
    status.roots = archive.height.checked_sub(1);
    status.m5 = true;
    *job.status.lock().map_err(|_| "status")? = status;
    job.finish(Ok(()), Instant::now());
    assert!(!job.snapshot().ready);
    status.roots = Some(archive.height);
    status.m5 = false;
    *job.status.lock().map_err(|_| "status")? = status;
    job.finish(Ok(()), Instant::now());
    assert!(!job.snapshot().ready);
    status.m5 = true;
    *job.status.lock().map_err(|_| "status")? = status;
    job.finish(Err(Failure("native_storage")), Instant::now());
    assert!(!job.snapshot().ready);
    assert!(job.retry.is_some());
    job.finish(Ok(()), Instant::now());
    assert!(job.snapshot().ready);
    assert_eq!(job.snapshot().report()["complete"], true);
    Ok(())
}

#[test]
fn native_wrong_interior_root_fails_at_that_height_with_unchanged_final_leaves() -> Test {
    let k = genesis_kernel();
    let genesis = grin_core::genesis::genesis_main().header;
    let mut tree = Builder::new();
    let mut rows: Vec<BlockHeader> = Vec::new();
    for height in 0..4 {
        let mut row = genesis.clone();
        row.height = height;
        if let Some(prev) = rows.last() {
            row.prev_hash = prev.hash();
            if let Some(nonce) = row.pow.proof.nonces.first_mut() {
                *nonce = height;
            }
        }
        tree.push_leaf(&k).map_err(|_| "leaf")?;
        row.kernel_mmr_size = tree.size();
        row.kernel_root = tree.root();
        rows.push(row);
    }
    let mut good = Frontier::default();
    for row in &rows {
        good.apply(row.clone(), &[k], false)?;
    }
    let mut seal = Boundary {
        header: rows.last().ok_or("no tip")?.clone(),
        count: 4,
        peaks: tree.hashes(),
        excess: good.flush()?,
    };
    good.seal(&seal)?;
    seal.count = 3;
    assert_eq!(good.seal(&seal), Err(Failure("native_m5")));
    seal.count = 4;
    seal.peaks.clear();
    assert_eq!(good.seal(&seal), Err(Failure("native_m5")));
    seal.peaks = tree.hashes();
    seal.excess = k.excess;
    assert_eq!(good.seal(&seal), Err(Failure("native_sum")));
    let original = rows.get(2).ok_or("missing intermediate")?.hash();
    let interior = rows.get_mut(2).ok_or("missing intermediate")?;
    interior.kernel_root = genesis.kernel_root;
    assert_eq!(
        interior.hash(),
        original,
        "a Grin header hash alone is insufficient"
    );
    let mut candidate = Frontier::default();
    let mut rejected = None;
    for row in rows {
        let height = row.height;
        if let Err(why) = candidate.apply(row, &[k], false) {
            rejected = Some((height, why));
            break;
        }
    }
    assert_eq!(rejected, Some((2, Failure("native_root"))));
    assert_eq!(candidate.tip.as_ref().map(|h| h.height), Some(1));
    Ok(())
}

#[test]
fn native_bad_signatures_order_sizes_and_cache_changes_fail_closed() -> Test {
    Net::Main.enter();
    let g = grin_core::genesis::genesis_main();
    let k = genesis_kernel();
    let mut bad = k;
    bad.excess_sig = grin_core::genesis::genesis_test()
        .kernels()
        .first()
        .ok_or("missing kernel")?
        .excess_sig;
    for individual in [true, false] {
        assert_eq!(
            Frontier::default().apply(g.header.clone(), &[bad], individual),
            Err(Failure("native_signature"))
        );
        let mut pair = [k, bad];
        pair.sort();
        let mut header = g.header.clone();
        header.kernel_mmr_size = 3;
        assert_eq!(
            Frontier::default().apply(header.clone(), &pair, individual),
            Err(Failure("native_signature"))
        );
        pair.reverse();
        assert_eq!(
            Frontier::default().apply(header, &pair, individual),
            Err(Failure("native_order"))
        );
    }
    for size in [0, 2, u64::MAX] {
        assert_eq!(leaves(size), Err(Failure("native_size")));
    }
    assert_eq!(
        Frontier::default().apply(g.header.clone(), &[], false),
        Err(Failure("native_size"))
    );
    let root = tempfile::tempdir()?;
    let path = root.path().join("1.headers");
    let chunk = Chunk::save(path.clone(), std::slice::from_ref(&g.header))?;
    assert_eq!(chunk.replay()?, vec![g.header.clone()]);
    let mut alt = g.header;
    alt.kernel_mmr_size = 3;
    Chunk::save(path.clone(), &[alt])?;
    assert!(matches!(
        chunk.replay(),
        Err(Failure("native_cache_changed"))
    ));
    fs::write(path, [0, 33, 1])?;
    assert!(chunk.replay().is_err());
    Ok(())
}

#[test]
fn native_nrd_network_activation_height_interval_and_position() -> Test {
    let mut kernel = genesis_kernel();
    kernel.features = KernelFeatures::NoRecentDuplicate {
        fee: FeeFields::zero(),
        relative_height: NRDRelativeHeight::new(7).map_err(|_| "nrd")?,
    };
    let mut h = BlockHeader {
        version: HeaderVersion(4),
        height: 100,
        ..Default::default()
    };
    let mut index = Recent::default();
    let version = ProtocolVersion::local();
    let bytes = ser::ser_vec(&kernel, version).map_err(|_| "wire")?;
    let decode = || {
        ser::deserialize::<TxKernel, _>(
            &mut bytes.as_slice(),
            version,
            DeserializationMode::default(),
        )
    };
    assert!(decode().is_err());
    assert_eq!(
        index.check(&h, 1, &kernel),
        Err(Failure("native_nrd_disabled"))
    );
    Net::Test.enter();
    assert!(decode().is_ok());
    h.version = HeaderVersion(3);
    assert_eq!(
        index.check(&h, 1, &kernel),
        Err(Failure("native_nrd_disabled"))
    );
    h.version = HeaderVersion(4);
    index.check(&h, 1, &kernel)?;
    assert_eq!(
        index.check(&h, 2, &kernel),
        Err(Failure("native_nrd_interval"))
    );
    h.height = 106;
    assert_eq!(
        index.check(&h, 2, &kernel),
        Err(Failure("native_nrd_interval"))
    );
    h.height = 107;
    assert_eq!(
        index.check(&h, 1, &kernel),
        Err(Failure("native_nrd_interval"))
    );
    index.check(&h, 2, &kernel)?;
    kernel.features = KernelFeatures::HeightLocked {
        fee: FeeFields::zero(),
        lock_height: 108,
    };
    assert_eq!(
        index.check(&h, 3, &kernel),
        Err(Failure("native_lock_height"))
    );
    h.height = 108;
    index.check(&h, 3, &kernel)?;
    assert!(NRDRelativeHeight::new(0).is_err());
    assert!(NRDRelativeHeight::new(NRDRelativeHeight::MAX.saturating_add(1)).is_err());
    Ok(())
}

#[test]
fn native_authenticated_segments_split_mid_block_and_reject_reordering() -> Test {
    let kernel = genesis_kernel();
    let mut backend = pmmr::VecBackend::new();
    let mut mmr = pmmr::PMMR::new(&mut backend);
    for _ in 0..2053 {
        mmr.push(&kernel).map_err(|_| "push")?;
    }
    let header = BlockHeader {
        kernel_mmr_size: mmr.unpruned_size(),
        kernel_root: mmr.root().map_err(|_| "root")?,
        ..Default::default()
    };
    let readonly = mmr.readonly_pmmr();
    let fetch = |idx| {
        let segment = Segment::from_pmmr(
            SegmentIdentifier {
                height: KERNEL_SEGMENT_HEIGHT,
                idx,
            },
            &readonly,
            false,
        )
        .map_err(|_| Failure("segment"))?;
        assert!(valid_segment(&segment, &header));
        Ok(segment)
    };
    let mut pieces = Pieces::default();
    assert!(matches!(
        pieces.take(1, |_| fetch(1)),
        Err(Failure("native_segment"))
    ));
    assert_eq!(pieces.next, 0);
    assert_eq!(pieces.take(1792, fetch)?.len(), 1792);
    assert_eq!(pieces.take(257, fetch)?.len(), 257);
    assert_eq!(pieces.next, 2049);
    assert_eq!(
        pieces
            .take(4, |_| Err(Failure("unexpected download")))?
            .len(),
        4
    );
    assert_eq!(pieces.next, 2053);
    Ok(())
}

fn path(name: &str) -> std::result::Result<PathBuf, String> {
    env::var_os(name)
        .map(PathBuf::from)
        .ok_or_else(|| format!("set {name}"))
}

#[test]
#[ignore = "public h1604.dump, h1604.headers and Mainnet-1604.gskpoint"]
fn native_public_early() -> Test {
    Net::Main.enter();
    let dir = path("GRINSIGHT_M35_EARLY")?;
    let raw = fs::read(dir.join("h1604.dump"))?;
    assert_eq!(raw.get(..8), Some(b"GRINKD01".as_slice()));
    let mut input = raw.get(88..).ok_or("short dump")?;
    assert_eq!(input.len(), 195168);
    let mut file = BufReader::new(fs::File::open(dir.join("h1604.headers"))?);
    let mut verifier = GenesisVerifier::new(Net::Main).map_err(|_| "genesis")?;
    let mut individual = Frontier::default();
    let mut grouped = Frontier::default();
    let mut source = Vec::new();
    for height in 0..=1604 {
        let h = read_one(&mut file)?;
        assert_eq!(h.height, height);
        if height == 0 {
            verifier.check_genesis(&h).map_err(|_| "wrong genesis")?;
        } else {
            verifier
                .push(&h, NOW)
                .map_err(|e| format!("header {height} {e:?}"))?;
        }
        let mut kernels = Vec::new();
        for _ in 0..individual.needed(&h)? {
            kernels.push(
                ser::deserialize(
                    &mut input,
                    ProtocolVersion(1),
                    DeserializationMode::default(),
                )
                .map_err(|_| "kernel")?,
            );
        }
        individual.apply(h.clone(), &kernels, true)?;
        grouped.apply(h.clone(), &kernels, false)?;
        source.push((h, kernels));
    }
    assert!(input.is_empty());
    assert_eq!(file.read(&mut [0; 1])?, 0);
    let point = grin_kernel_verify::open_point(&fs::read(dir.join("Mainnet-1604.gskpoint"))?)
        .map_err(|e| format!("point {e:?}"))?;
    let secp = Secp256k1::with_caps(ContextFlag::Commit);
    let key = PublicKey::from_slice(&secp, &point.kernels.sum()).map_err(|_| "sum key")?;
    let expected = Boundary {
        header: verifier.tip().clone(),
        count: point.kernels.kernels(),
        peaks: point.peaks.iter().map(|p| Hash::from_vec(p)).collect(),
        excess: Commitment::from_pubkey(&secp, &key).map_err(|_| "commitment")?,
    };
    assert_eq!(expected.header.kernel_root.as_bytes(), point.kernels.root());
    individual.seal(&expected)?;
    grouped.seal(&expected)?;
    assert_eq!(individual.count, 1712);
    assert_eq!(grouped.peaks(), individual.peaks());
    early_replay(expected, &source)?;
    println!("Mainnet 0..1604 GenesisVerifier, 1605 kernel roots, 1712 signatures individual and grouped, M5 peaks and excess match");
    Ok(())
}

// Use the real native worker with a synthetic transport, including a cold
// start, a bad peer, a restart under another A and a damaged input. H is
// supplied by the preceding independent genesis pass, not a mock receipt.
fn early_replay(target: Boundary, source: &Blocks) -> Test {
    let dir = tempfile::tempdir()?;
    let genesis = GenesisVerifier::new(Net::Main).map_err(|_| "genesis")?;
    let first = &source.get(1).ok_or("missing first block")?.0;
    let mut wrong = first.clone();
    wrong.kernel_root = Hash::default();
    assert_eq!(wrong.hash(), first.hash());
    assert!(matches!(
        checked(
            &genesis,
            std::slice::from_ref(first),
            NOW,
            &wrong,
            &target.header
        ),
        Err(Failure("native_fork"))
    ));
    assert_eq!(genesis.tip().height, 0);
    let mut backend = pmmr::VecBackend::new();
    let mut mmr = pmmr::PMMR::new(&mut backend);
    for (_, ks) in source {
        for kernel in ks {
            mmr.push(kernel).map_err(|_| "leaf")?;
        }
    }
    let segment: Segment<TxKernel> = Segment::from_pmmr(
        SegmentIdentifier {
            height: KERNEL_SEGMENT_HEIGHT,
            idx: 0,
        },
        &mmr.readonly_pmmr(),
        false,
    )
    .map_err(|_| "segment")?;
    assert!(valid_segment(&segment, &target.header));
    let key: String = fly_chain_headers::hash_bytes(&target.header)
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect();
    let root = cache(dir.path());
    let path = root
        .join("segments")
        .join(format!("{}-{key}", target.header.height))
        .join("0.kernel");
    let bytes = ser::ser_vec(&segment, ProtocolVersion::local()).map_err(|_| "serialize")?;
    for (phase, arch) in [(0, 1604), (1, 1500), (2, 1604)] {
        if phase == 2 {
            fs::write(root.join("headers/1.headers"), [0, 1, 4])?;
            fs::write(&path, [0])?;
        }
        let (send, inbox) = mpsc::sync_channel(1);
        let status = Arc::new(Mutex::new(Status::waiting(Policy::Native {
            individual: true,
        })));
        let work = Work {
            root: root.clone(),
            target: target.clone(),
            archive: source.get(arch).ok_or("archive")?.0.clone(),
            individual: true,
            send,
            cancel: Arc::new(AtomicBool::new(false)),
            status: status.clone(),
        };
        let worker = thread::spawn(move || work.run());
        let mut asked = 0;
        let mut downloads = 0;
        let mut tail = 0;
        let bad_address = SocketAddr::from(([127, 0, 0, 1], 11));
        let alternate = SocketAddr::from(([127, 0, 0, 1], 12));
        loop {
            let need = match inbox.recv_timeout(Duration::from_secs(30)) {
                Ok(item) => item,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(e) => return Err(e.into()),
            };
            match need {
                Need::Headers {
                    first,
                    locator,
                    avoid,
                    reply,
                } => {
                    asked += 1;
                    assert!(asked <= 6);
                    let start = usize::try_from(first)?;
                    let mut rows: Vec<_> = source
                        .iter()
                        .skip(start)
                        .take(512)
                        .map(|r| r.0.clone())
                        .collect();
                    assert_eq!(rows.first().ok_or("missing header")?.prev_hash, locator);
                    let (tx, rx) = mpsc::sync_channel(1);
                    reply
                        .try_send(Input::Transfer(rx))
                        .map_err(|_| "headers closed")?;
                    if asked == 1 {
                        rows.truncate(1);
                        if let Some(row) = rows.first_mut() {
                            row.kernel_mmr_size = 2;
                        }
                        tx.try_send(Some((bad_address, rows)))
                            .map_err(|_| "bad peer")?;
                    } else {
                        assert_eq!(avoid, Some(bad_address));
                        tx.try_send(Some((alternate, rows)))
                            .map_err(|_| "replacement peer")?;
                    }
                }
                Need::Segment { index, last, reply } => {
                    downloads += 1;
                    assert_eq!((index, last), (0, 0));
                    atomic(&path, &bytes)?;
                    let authentic = Requests::new(root.join("segments"))
                        .read(&target.header, index)
                        .ok_or("proof")?;
                    reply.try_send(authentic).map_err(|_| "segment closed")?;
                }
                Need::Blocks { first, last, reply } => {
                    let chunk: Blocks = source
                        .iter()
                        .skip(usize::try_from(first)?)
                        .take(32)
                        .cloned()
                        .collect();
                    assert_eq!(last, 1604);
                    assert!(!chunk.is_empty());
                    tail += chunk.len();
                    reply.try_send(Ok(chunk)).map_err(|_| "blocks closed")?;
                }
                _ => return Err("unexpected worker request".into()),
            }
        }
        worker.join().map_err(|_| "worker terminated")??;
        let seen = *status.lock().map_err(|_| "progress")?;
        assert_eq!(
            (seen.headers, seen.roots, seen.kernels, seen.m5),
            (Some(1604), Some(1604), 1712, true)
        );
        assert!(
            !seen.ready,
            "only the active node can authorize a worker's result"
        );
        assert_eq!(downloads, usize::from(phase != 1));
        assert_eq!(asked == 0, phase == 1);
        assert_eq!(tail, 1604usize.saturating_sub(arch));
    }
    Ok(())
}

// H0 ends part-way into the first available segment. Its complete *left*
// peaks are still intact because the segment starts at a multiple of 2048.
// This authenticates another 1094 raw signatures independently of H0's
// excess. They are never added a second time to the H0 -> H1 sum.
fn verify_overlap(
    old: &VerifiedPair,
    archive: &BlockHeader,
    headers: Option<&[BlockHeader]>,
) -> Test {
    let index = old.kernels() >> KERNEL_SEGMENT_HEIGHT;
    let start = index << KERNEL_SEGMENT_HEIGHT;
    let size = pmmr::insertion_to_pmmr_index(start);
    let peaks = old
        .peaks()
        .get(..pmmr::peaks(size).len())
        .ok_or("missing left peaks")?;
    let mut tree = Builder::from_peaks(size, peaks).ok_or("prefix peaks")?;
    let mut pieces = Pieces::default();
    pieces.next = start;
    let fetch = |idx| {
        let reply: SegmentResponse<TxKernel> = frame(27, idx);
        if reply.block_hash != archive.hash() || !valid_segment(&reply.segment, archive) {
            return Err(Failure("native_segment"));
        }
        Ok(reply.segment)
    };
    let count = old.kernels().checked_sub(start).ok_or("overlap size")?;
    assert_eq!(count, 1094);
    if let Some(headers) = headers {
        let (base, rows) = headers.split_first().ok_or("overlap headers")?;
        assert_eq!(base.height, 4_143_197);
        let mut pass = Frontier::test_interval(base.clone(), tree)?;
        for row in rows {
            let batch = pieces.take(pass.needed(row)?, fetch)?;
            pass.apply(row.clone(), &batch, true)?;
        }
        assert_eq!(pass.tip.as_ref(), Some(old.header()));
        assert_eq!(pass.peaks(), old.peaks());
        assert_eq!(rows.len(), 1022);
        println!("Mainnet 4143198..4144219: 1022 more per-block roots and 1094 individual signatures. Initial excess unknown.");
    } else {
        for kernel in pieces.take(usize::try_from(count)?, fetch)? {
            kernel.verify().map_err(|_| "overlap signature")?;
            tree.push_leaf(&kernel).map_err(|_| "overlap position")?;
        }
        assert_eq!(tree.hashes(), old.peaks());
        assert_eq!(tree.root(), old.header().kernel_root);
        println!("Mainnet leaves {start}..{} (exclusive): {count} individual signatures and the H0 peaks match", old.kernels());
    }
    assert_eq!(pieces.next, old.kernels());
    Ok(())
}

#[test]
#[ignore = "public GRINKD01 dump and complete headers through both pinned points"]
fn native_public_full_kernels() -> Test {
    Net::Main.enter();
    let dir = path("GRINSIGHT_NATIVE_FULL")?;
    let mut headers = BufReader::new(fs::File::open(dir.join("prefix.headers"))?);
    let mut dump = BufReader::new(fs::File::open(dir.join("kernels.dump"))?);
    let mut meta = [0; 88];
    dump.read_exact(&mut meta)?;
    assert_eq!(&meta[..8], b"GRINKD01");
    let mut pass = Frontier::default();
    let start = Instant::now();
    let mut kernels = Vec::new();
    for (m3, m5) in [(OLD_M3, OLD_M5), (RELEASE_RECEIPT, RELEASE_KERNELS)] {
        let point = Boundary::from_pair(&VerifiedPair::open(m3, m5, NOW)?)?;
        while pass.count < point.count {
            let header = read_one(&mut headers)?;
            kernels.clear();
            for _ in 0..pass.needed(&header)? {
                kernels.push(
                    ser::deserialize(
                        &mut dump,
                        ProtocolVersion(1),
                        DeserializationMode::default(),
                    )
                    .map_err(|_| "kernel")?,
                );
            }
            pass.apply(header, &kernels, true)?;
        }
        pass.seal(&point)?;
        println!("Mainnet from genesis: height={} roots, peaks, excess and {} individual signatures OK in {:?}",
            point.header.height, pass.count, start.elapsed());
    }
    let tip = pass.tip.ok_or("missing tip")?;
    assert_eq!(meta[8..16], tip.height.to_be_bytes());
    assert_eq!(meta[16..48], hash_bytes(&tip));
    assert_eq!(meta[48..56], tip.kernel_mmr_size.to_be_bytes());
    assert_eq!(&meta[56..88], tip.kernel_root.as_bytes());
    assert_eq!(dump.read(&mut [0])?, 0);
    assert_eq!(headers.read(&mut [0])?, 0);
    Ok(())
}

#[test]
#[ignore = "public M35 archive segments and consecutive blocks"]
fn native_public_tail() -> Test {
    let temp = tempfile::tempdir()?;
    let (old, chain) = selected(temp.path());
    let archive = chain.header_at(A)?.ok_or("archive")?;
    verify_overlap(&old, &archive, None)?;
    let old = Boundary::from_pair(&old)?;
    let next = Boundary::from_pair(&VerifiedPair::open(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?)?;
    let mut pieces = Pieces::default();
    pieces.next = old.count;
    let mut pass = Frontier::test_tail(&old)?;
    for height in old.header.height.saturating_add(1)..=next.header.height {
        let header = chain.header_at(height)?.ok_or("header")?;
        let kernels = if height <= A {
            pieces.take(pass.needed(&header)?, |index| {
                let reply: SegmentResponse<TxKernel> = frame(27, index);
                if reply.block_hash != archive.hash() || !valid_segment(&reply.segment, &archive) {
                    return Err(Failure("native_segment"));
                }
                Ok(reply.segment)
            })?
        } else {
            let block: Block = frame(10, height);
            assert_eq!(block.header, header);
            block.kernels().to_vec()
        };
        pass.apply(header, &kernels, true)?;
    }
    pass.seal(&next)?;
    assert_eq!(pieces.next.saturating_sub(old.count), 2433);
    assert_eq!(pass.count.saturating_sub(old.count), 6108);
    println!("Mainnet 4144219 (M5 start) -> 4149868: 5649 roots and 6108 individual kernel signatures, M5 peaks and excess match");
    Ok(())
}

#[test]
#[ignore = "release run over 1.72 GB of public Mainnet headers from genesis"]
fn native_public_headers() -> Test {
    Net::Main.enter();
    let old = VerifiedPair::open(OLD_M3, OLD_M5, NOW)?;
    let new = VerifiedPair::open(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    let mut verifier = GenesisVerifier::new(Net::Main).map_err(|_| "genesis")?;
    let mut overlap = Vec::new();
    let mut archive = None;
    let start = Instant::now();
    for (file, expected) in [
        (path("GRINSIGHT_M35_HEADERS")?, old.header()),
        (
            path("GRINSIGHT_M35_PUBLIC")?.join("after4144219.bin"),
            new.header(),
        ),
    ] {
        let mut input = BufReader::new(fs::File::open(file)?);
        if verifier.tip().height == 0 {
            verifier
                .check_genesis(&read_one(&mut input)?)
                .map_err(|_| "wrong genesis")?;
        }
        while verifier.tip().height < expected.height {
            let n = expected
                .height
                .saturating_sub(verifier.tip().height)
                .min(4096);
            let mut rows = Vec::new();
            for _ in 0..n {
                rows.push(read_one(&mut input)?);
            }
            verifier = checked(&verifier, &rows, NOW, old.header(), new.header())?;
            for row in rows {
                if (4_143_197..=old.header().height).contains(&row.height) {
                    overlap.push(row);
                } else if row.height == A {
                    archive = Some(row);
                }
            }
        }
        assert_eq!(verifier.tip(), expected);
        println!(
            "Mainnet GenesisVerifier through {} full M3 header match elapsed={:?}",
            expected.height,
            start.elapsed()
        );
    }
    verify_overlap(&old, &archive.ok_or("missing archive")?, Some(&overlap))
}
