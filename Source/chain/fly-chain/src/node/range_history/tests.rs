use super::*;
use fly_paycore_chain_port::OutputFact;
use grin_core::core::hash::Hash;
use grin_rangeproof_verify::open_point;
use std::io;

#[test]
fn every_order_requires_actual_coverage() {
    for native in [false, true] {
        assert!(permitted(Policy::Optional, None, 8, native));
        assert!(!permitted(Policy::Damaged, Some(8), 8, native));
        assert!(!permitted(Policy::Required, None, 8, native));
        assert_eq!(permitted(Policy::Native, Some(8), 8, native), native);
        assert!(!permitted(Policy::Required, Some(7), 8, native));
        assert!(permitted(Policy::Required, Some(8), 8, native));
        // R > A can only be supplied by bind *after* L reaches R.
        assert!(permitted(Policy::Required, Some(9), 8, native));
    }
}

#[test]
fn optional_damage_is_reported_but_damaged_policy_never_downgrades() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    std::fs::write(root.join("range-pending-v1.gsrpoint"), b"bad")?;
    let open = Ranges::open(root);
    assert_eq!(open.policy, Policy::Optional);
    assert_eq!(open.reason, "m6_invalid");
    assert!(open.current.is_none() && open.staged.is_none() && open.bound.is_none());
    let config = root.join("range-policy-v1.txt");
    std::fs::write(&config, b"requi")?;
    assert_eq!(Ranges::open(root).policy, Policy::Damaged);
    std::fs::write(&config, b"required")?;
    assert_eq!(Ranges::open(root).policy, Policy::Required);
    std::fs::write(root.join("range-policy-v1.lock"), b"bad")?;
    assert_eq!(Ranges::open(root).policy, Policy::Damaged);
    std::fs::write(&config, b"optional")?;
    assert_eq!(Ranges::open(root).policy, Policy::Damaged);
    Ok(())
}

#[test]
fn synthetic_roots_need_the_exact_selected_header_and_bitmap(
) -> Result<(), Box<dyn std::error::Error>> {
    Net::Test.enter();
    let point = open_point(SAMPLE)?;
    let mut header = grin_core::genesis::genesis_test().header;
    header.version.0 = 3;
    header.height = 42;
    header.output_mmr_size = point.outputs().output_mmr_size();
    header.output_root = Hash::from_vec(&point.outputs().output_root());
    header.range_proof_root = Hash::from_vec(&point.outputs().range_proof_root());
    let candidate = Candidate {
        verify_ms: 0,
        net: Net::Test,
        tip: tip(&header),
        point,
        bytes: Vec::new(),
    };
    assert_eq!(candidate.check_header(Net::Test, &header), Ok(()));
    assert_eq!(candidate.check_header(Net::Main, &header), Err("m6_branch"));
    assert!(candidate
        .check_header(Net::Main, &grin_core::genesis::genesis_main().header)
        .is_err());
    let mut bad = header.clone();
    bad.height = 43;
    assert_eq!(candidate.check_header(Net::Test, &bad), Err("m6_branch"));
    bad = header.clone();
    bad.version.0 = 2;
    assert_eq!(
        candidate.check_header(Net::Test, &bad),
        Err("m6_header_version")
    );
    bad = header.clone();
    bad.output_mmr_size = 1;
    assert_eq!(
        candidate.check_header(Net::Test, &bad),
        Err("m6_header_roots")
    );
    bad = header.clone();
    bad.output_root = Hash::from_vec(&[7; 32]);
    assert_ne!(full_header(&header), full_header(&bad));
    assert_eq!(
        candidate.check_header(Net::Test, &bad),
        Err("m6_header_roots")
    );
    bad = header.clone();
    bad.range_proof_root = Hash::from_vec(&[7; 32]);
    assert_eq!(
        candidate.check_header(Net::Test, &bad),
        Err("m6_header_roots")
    );
    let mut bitmap = Bitmap::new();
    for leaf in 0..candidate.point.outputs().leaves() {
        if candidate.point.covers(leaf) {
            bitmap.add(u32::try_from(leaf)?);
        }
    }
    assert!(matches_bitmap(&candidate.point, &bitmap));
    let first = bitmap
        .minimum()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
    bitmap.remove(first);
    assert!(!matches_bitmap(&candidate.point, &bitmap));
    bitmap.add(u32::try_from(candidate.point.outputs().leaves())?);
    assert!(!matches_bitmap(&candidate.point, &bitmap));
    Ok(())
}

#[test]
fn native_batch_checks_the_first_leaf_and_rejects_one_damaged_proof() -> io::Result<()> {
    let damaged = || io::Error::from(io::ErrorKind::InvalidData);
    let fact = |block: grin_core::core::Block| -> io::Result<OutputFact> {
        let output = block.outputs().first().ok_or_else(damaged)?;
        output.verify_proof().map_err(|_| damaged())?;
        let proof = output.proof();
        Ok(OutputFact {
            commit: output.commitment().0,
            proof: proof.proof.get(..proof.plen).ok_or_else(damaged)?.to_vec(),
            pos: 0,
            coinbase: true,
        })
    };
    Net::Main.enter();
    let a = fact(grin_core::genesis::genesis_main())?;
    Net::Test.enter();
    let b = fact(grin_core::genesis::genesis_test())?;
    assert!(native::verify(&[a.clone(), b.clone()]));
    let mut changed = b.clone();
    *changed.proof.get_mut(200).ok_or_else(damaged)? ^= 1;
    assert!(!native::verify(&[a.clone(), changed]));
    let mut changed = b.clone();
    changed.proof.pop();
    assert!(!native::verify(&[a.clone(), changed]));
    let mut changed = b;
    changed.commit = a.commit;
    assert!(!native::verify(&[a, changed]));
    assert!(!native::verify(&[]));
    Ok(())
}

#[test]
#[ignore = "read-only public GRINRPD1 dump for the selected H1 header"]
fn public_m6_native_h1() -> Result<(), Box<dyn std::error::Error>> {
    use crate::node::zerorisk::{VerifiedPair, RELEASE_KERNELS, RELEASE_RECEIPT};
    use fly_chain_state::{chunks::Chunks, mmr::Builder};
    use grin_core::{
        core::{pmmr, OutputFeatures, OutputIdentifier},
        ser::PMMRIndexHashable,
    };
    use grin_util::secp::{
        constants::SINGLE_BULLET_PROOF_SIZE,
        pedersen::{Commitment, RangeProof},
    };
    use sha2::{Digest, Sha256};
    use std::{
        fs::File,
        io::{BufReader, Read},
        sync::mpsc,
        thread,
    };

    const EARLY: u64 = 1_516_976;
    const WORKERS: usize = 4;
    let began = Instant::now();
    let pair = VerifiedPair::open(RELEASE_RECEIPT, RELEASE_KERNELS, 2_000_000_000)?;
    let header = pair.header();
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let path = std::env::var_os("GRINSIGHT_M6_PUBLIC").ok_or_else(invalid)?;
    let mut reader = BufReader::new(File::open(path)?);
    let mut digest = Sha256::new();
    let mut read = |out: &mut [u8]| -> io::Result<()> {
        reader.read_exact(out)?;
        digest.update(out);
        Ok(())
    };
    let mut prefix = [0; 122];
    read(&mut prefix)?;
    let mut fields = b"GRINRPD1".to_vec();
    fields.extend_from_slice(&header.height.to_be_bytes());
    fields.extend_from_slice(&hash_bytes(header));
    fields.extend_from_slice(&header.version.0.to_be_bytes());
    fields.extend_from_slice(&header.output_mmr_size.to_be_bytes());
    fields.extend_from_slice(header.output_root.as_bytes());
    fields.extend_from_slice(header.range_proof_root.as_bytes());
    assert_eq!(prefix.as_slice(), fields.as_slice());
    let mut bitmap = Bitmap::new();
    let (mut outputs, mut proofs) = (Builder::new(), Builder::new());
    let (mut ordinary, mut coinbase, mut early_leaves) = (0u64, 0u64, 0u64);
    let mut leaves = 0u64;
    let mut pruned = 0u64;
    let mut part = Vec::with_capacity(1024);
    let checked = thread::scope(|scope| -> io::Result<u64> {
        let mut senders = Vec::new();
        let mut jobs = Vec::new();
        for _ in 0..WORKERS {
            let (sender, receiver) = mpsc::sync_channel::<Vec<OutputFact>>(1);
            senders.push(sender);
            jobs.push(scope.spawn(move || -> io::Result<u64> {
                let mut count = 0u64;
                for facts in receiver {
                    if !native::verify(&facts) {
                        return Err(invalid());
                    }
                    count =
                        count.saturating_add(u64::try_from(facts.len()).map_err(|_| invalid())?);
                }
                Ok(count)
            }));
        }
        let mut queue = senders.iter().cycle();
        while leaves < header.output_mmr_count() {
            let mut tag = [0; 2];
            read(&mut tag)?;
            match tag {
                [0, feature @ 0..=1] => {
                    let mut commit = [0; 33];
                    read(&mut commit)?;
                    let mut proof = RangeProof::zero();
                    let data = proof
                        .proof
                        .get_mut(..SINGLE_BULLET_PROOF_SIZE)
                        .ok_or_else(invalid)?;
                    read(data)?;
                    let bytes = data.to_vec();
                    proof.plen = SINGLE_BULLET_PROOF_SIZE;
                    let kind = if feature == 1 {
                        OutputFeatures::Coinbase
                    } else {
                        OutputFeatures::Plain
                    };
                    let output = OutputIdentifier::new(kind, &Commitment(commit));
                    let pos = outputs.push_leaf(&output).map_err(|_| invalid())?;
                    if pos != proofs.push_leaf(&proof).map_err(|_| invalid())?
                        || pos != pmmr::insertion_to_pmmr_index(leaves)
                    {
                        return Err(invalid());
                    }
                    if leaves < EARLY {
                        if feature == 1 {
                            coinbase = coinbase.saturating_add(1);
                        } else {
                            ordinary = ordinary.saturating_add(1);
                        }
                    }
                    if leaves < 262_079 {
                        early_leaves = early_leaves.saturating_add(1);
                    }
                    bitmap.add(u32::try_from(leaves).map_err(|_| invalid())?);
                    part.push(OutputFact {
                        pos,
                        commit,
                        proof: bytes,
                        coinbase: feature == 1,
                    });
                    if part.len() == 1024 {
                        queue
                            .next()
                            .ok_or_else(invalid)?
                            .send(std::mem::take(&mut part))
                            .map_err(|_| invalid())?;
                    }
                    leaves = leaves.checked_add(1).ok_or_else(invalid)?;
                }
                [1, height] => {
                    let width = 1u64.checked_shl(u32::from(height)).ok_or_else(invalid)?;
                    if !leaves.is_multiple_of(width) {
                        return Err(invalid());
                    }
                    leaves = leaves
                        .checked_add(width)
                        .filter(|n| *n <= header.output_mmr_count())
                        .ok_or_else(invalid)?;
                    let pos = outputs
                        .size()
                        .checked_add(width.saturating_mul(2).saturating_sub(2))
                        .ok_or_else(invalid)?;
                    let mut hash = [0; 32];
                    read(&mut hash)?;
                    outputs
                        .push_subtree(pos, Hash::from_vec(&hash))
                        .map_err(|_| invalid())?;
                    read(&mut hash)?;
                    proofs
                        .push_subtree(pos, Hash::from_vec(&hash))
                        .map_err(|_| invalid())?;
                    pruned = pruned.saturating_add(1);
                }
                _ => return Err(invalid()),
            }
        }
        if !part.is_empty() {
            queue
                .next()
                .ok_or_else(invalid)?
                .send(std::mem::take(&mut part))
                .map_err(|_| invalid())?;
        }
        drop(senders);
        let mut checked = 0u64;
        for job in jobs {
            checked = checked.saturating_add(job.join().map_err(|_| invalid())??);
        }
        Ok(checked)
    })?;
    assert_eq!(reader.read(&mut [0])?, 0);
    assert_eq!(
        format!("{:x}", digest.finalize()),
        "4e836c641c2b098b5edb1a23c99b7bf1e4f66c83fe1baed9234e9a08d3ef526d"
    );
    let chunks = u64::from(bitmap.maximum().ok_or_else(invalid)?)
        .saturating_add(1)
        .div_ceil(1024);
    let bitmap_root = Chunks::of(&bitmap, chunks).ok_or_else(invalid)?.root();
    assert_eq!(outputs.size(), header.output_mmr_size);
    assert_eq!(proofs.size(), header.output_mmr_size);
    assert_eq!(proofs.root(), header.range_proof_root);
    assert_eq!(
        (outputs.root(), bitmap_root).hash_with_index(outputs.size()),
        header.output_root
    );
    assert_eq!(bitmap.cardinality(), checked);
    assert_eq!((leaves, pruned, checked), (9_444_505, 1_072_935, 354_151));
    assert_eq!((ordinary, coinbase, early_leaves), (9_919, 958, 3_389));
    assert!(bitmap.contains(0));
    println!("native H={} PMMR + bitmap + SHA256 OK leaves={leaves} spent_subtrees={pruned} verified={checked} first_leaf=live pre-HF1 ordinary={ordinary} coinbase={coinbase} first_262079_leaves={early_leaves} workers={WORKERS} elapsed_ms={}",header.height,began.elapsed().as_millis());
    // An optional second input, never replaced by the synthetic receipt.
    // Supplying a path makes the comparison mandatory for this run.
    if let Some(path) = std::env::var_os("GRINSIGHT_M6_H1_POINT") {
        let mut data = Vec::new();
        let limit = u64::try_from(grin_rangeproof_verify::MAX_POINT_BYTES)?;
        File::open(path)?
            .take(limit.saturating_add(1))
            .read_to_end(&mut data)?;
        let candidate = Candidate {
            verify_ms: 0,
            net: Net::Main,
            tip: tip(header),
            point: open_point(&data)?,
            bytes: data,
        };
        assert_eq!(candidate.check_header(Net::Main, header), Ok(()));
        assert!(matches_bitmap(&candidate.point, &bitmap));
        println!(
            "M6 final point H={} verified against M3/M5 and native state sha256={:x}",
            header.height,
            Sha256::digest(&candidate.bytes)
        );
    } else {
        println!("M6 final point NOT VERIFIED (GRINSIGHT_M6_H1_POINT unset)");
    }
    Ok(())
}

/// Uses the same selected chain and recovered block journal as the sums gate.
pub(in crate::node) fn check_release_import(chain: &HeaderChain, follow: &Follow) {
    crate::node::gszkr::replay::check_range(chain, follow).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let context = root.join("range-pending-v1.txt");
    let slot = root.join("range-current-v1.bin");
    let r = crate::node::zerorisk::HEIGHT;
    let mut old = Old::new();
    for required in [false, true] {
        if required {
            std::fs::write(root.join("range-policy-v1.txt"), "required").unwrap();
        }
        let mut automatic = Ranges::for_node(root, Net::Main);
        assert_eq!(automatic.status(chain, Some(follow)).receipt_height, None);
        assert_eq!(automatic.ready(chain, Some(follow)), !required);
        assert!(automatic.heights().contains(&Some(r)));
        automatic.tick(chain, follow, &mut old, Instant::now());
        assert_eq!(
            automatic.status(chain, Some(follow)).receipt_height,
            Some(r)
        );
        assert!(automatic.ready(chain, Some(follow)));
        assert!(automatic.accepts_remote());
        assert!(!slot.exists() && !context.exists());
    }
    println!("M6 automatic compatible binding and required restart OK");
    let missing = Ranges::open(root);
    assert!(!missing.ready(chain, Some(follow)));
    std::fs::write(&context, "bundled-4149868").unwrap();
    let mut ranges = Ranges::open(root);
    assert!(!ranges.ready(chain, Some(follow)));
    let point = ranges.staged.as_ref().unwrap();
    assert_eq!(point.tip, tip(&chain.header_at(r).unwrap().unwrap()));
    let live = follow.live();
    let bitmap = live.bitmap_at(r).unwrap();
    assert_eq!(bitmap.cardinality(), 354151);
    // Same real map and receipt, modeled archive boundaries.
    assert_eq!(point.check_state(r, r, |_| Some(bitmap.clone())), Ok(()));
    assert_eq!(
        point.check_state(r + 1, r + 1, |_| Some(bitmap.clone())),
        Err("m6_before_archive")
    );
    assert_eq!(
        point.check_state(r - 1, r - 1, |_| None),
        Err("m6_waiting_blocks")
    );
    assert_eq!(
        point.check_state(r, r, |_| Some(live.bitmap().clone())),
        Err("m6_bitmap")
    );
    assert!(follow.base() < r);
    ranges.tick(chain, follow, &mut old, Instant::now());
    assert!(ranges.ready(chain, Some(follow)));
    assert_eq!(ranges.status(chain, Some(follow)).receipt_height, Some(r));
    assert!(ranges.may_roll(chain, Some(follow), r));
    assert!(!ranges.may_roll(chain, Some(follow), r + 1));
    std::fs::remove_file(context).unwrap();
    let mut restarted = Ranges::open(root);
    assert!(!restarted.ready(chain, Some(follow)));
    restarted.tick(chain, follow, &mut old, Instant::now());
    assert!(restarted.ready(chain, Some(follow)));
    let mut bytes = std::fs::read(&slot).unwrap();
    bytes[500] ^= 1;
    std::fs::write(&slot, bytes).unwrap();
    let mut corrupt = Ranges::for_node(root, Net::Main);
    corrupt.tick(chain, follow, &mut old, Instant::now());
    assert!(!corrupt.ready(chain, Some(follow)));
    assert_eq!(corrupt.status(chain, Some(follow)).reason, "m6_invalid");
    println!("M6 required R>A verified from actual journal, restart/rollback guard and corrupted seal OK");
}

#[test]
fn automatic_receipt_respects_network_manual_native_and_damage() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    assert!(Ranges::for_node(root, Net::Test).current.is_none());
    std::fs::write(root.join("range-pending-v1.txt"), "bad")?;
    assert!(Ranges::for_node(root, Net::Main).current.is_none());
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    std::fs::write(root.join("range-policy-v1.txt"), "native")?;
    assert!(Ranges::for_node(root, Net::Main).current.is_none());
    std::fs::write(root.join("range-policy-v1.txt"), "required")?;
    assert_eq!(Ranges::for_node(root, Net::Main).policy, Policy::Damaged);
    Ok(())
}
