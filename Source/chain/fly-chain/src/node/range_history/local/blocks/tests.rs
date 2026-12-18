//! The same collector handles the archived Mainnet vector and incomplete
//! synthetic final blocks. Synthetic bodies are not consensus fixtures.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::*;
use fly_chain_headers::Net;
use grin_core::{
    core::{Output, OutputFeatures, TxKernel},
    ser::{self, DeserializationMode},
};
use grin_util::secp::pedersen::{Commitment, RangeProof};
use std::{env, fs, path::PathBuf};

fn fixture(n: u64, count: u8) -> (BlockHeader, Block) {
    Net::Main.enter();
    let r = BlockHeader {
        height: 10,
        output_mmr_size: pos(n),
        kernel_mmr_size: pos(11),
        ..Default::default()
    };
    let mut block = Block::with_header(BlockHeader {
        height: 11,
        prev_hash: r.hash(),
        output_mmr_size: pos(n + u64::from(count)),
        kernel_mmr_size: pos(12),
        ..Default::default()
    });
    for i in 1..=count {
        let mut proof = RangeProof::zero();
        proof.plen = SINGLE_BULLET_PROOF_SIZE;
        proof.proof[0] = i;
        let features = if i == 1 {
            OutputFeatures::Coinbase
        } else {
            OutputFeatures::Plain
        };
        block.body.outputs.push(Output::new(
            features,
            Commitment::from_vec(vec![i; 33]),
            proof,
        ));
    }
    block.body.outputs.sort_unstable();
    block.body.kernels.push(TxKernel::empty());
    (r, block)
}

#[test]
fn last_block_crosses_end() {
    let (r, block) = fixture(13, 5);
    let a = &block.header;
    let plan =
        |output, proof| ArchiveBlocks::new(&r, a, output, proof, |_| Some(a.clone())).unwrap();
    let left = (12, 14);
    let wide = (8, 16);
    let absent = (13, 13);
    let xs = block.outputs();
    let x = xs[0].identifier.hash_with_index(pos(13));
    let y = xs[0].proof.hash_with_index(pos(13));
    let x2 = (
        xs[1].identifier.hash_with_index(pos(14)),
        xs[2].identifier.hash_with_index(pos(15)),
    )
        .hash_with_index(pos(14) + 2);
    let y2 = (
        xs[1].proof.hash_with_index(pos(14)),
        xs[2].proof.hash_with_index(pos(15)),
    )
        .hash_with_index(pos(14) + 2);
    for (out, proof, expected) in [
        (left, wide, (vec![x], vec![y, y2])),
        (wide, left, (vec![x, x2], vec![y])),
        (left, absent, (vec![x], vec![])),
        (absent, wide, (vec![], vec![y, y2])),
    ] {
        let mut job = plan(out, proof);
        assert_eq!(job.needed(), Ok(Some((a.height, a.hash()))));
        // S is in the middle of this block. Even errors after S must fail.
        let mut bad = block.clone();
        bad.body.outputs.swap(3, 4);
        assert_eq!(job.push(&bad), Err("m6_block_body"));
        bad = block.clone();
        bad.body.outputs.pop();
        assert_eq!(job.push(&bad), Err("m6_block_body"));
        bad = block.clone();
        bad.body.outputs[4].proof.plen -= 1;
        assert_eq!(job.push(&bad), Err("m6_block_body"));
        bad = block.clone();
        bad.header.kernel_root = Hash::from_vec(&[7; 32]);
        assert_eq!(job.push(&bad), Err("m6_block_header"));
        assert_eq!(job.needed(), Ok(Some((a.height, a.hash()))));
        job.push(&block).unwrap();
        assert_eq!(job.needed(), Ok(None));
        assert_eq!(job.push(&block), Err("m6_block_extra"));
        assert_eq!(job.finish().unwrap(), expected);
    }
}

#[test]
fn span_link_and_limits_fail_closed() {
    let (r, b) = fixture(13, 5);
    let h = &b.header;
    let plan = |span| ArchiveBlocks::new(&r, h, span, (13, 13), |_| Some(h.clone()));
    for span in [(13, 13), (13, 14), (11, 14), (11, 15), (15, 12), (0, 32)] {
        assert!(plan(span).is_err());
    }
    let valid = (8, 16);
    assert_eq!(plan(valid).unwrap().finish(), Err("m6_block_incomplete"));
    assert!(ArchiveBlocks::new(&r, h, valid, valid, |_| None).is_err());
    let mut wrong = h.clone();
    wrong.prev_hash = Hash::from_vec(&[2; 32]);
    assert!(ArchiveBlocks::new(&r, h, valid, valid, |_| Some(wrong.clone())).is_err());
    let mut job = plan(valid).unwrap();
    job.bytes = MAX_BYTES;
    assert_eq!(job.needed(), Err("m6_block_budget"));
    let mut job = plan(valid).unwrap();
    job.started = Instant::now().checked_sub(MAX_TIME).unwrap();
    assert_eq!(job.push(&b), Err("m6_block_budget"));
    let mut too_many = h.clone();
    too_many.output_mmr_size = pos(1024);
    too_many.kernel_mmr_size = pos(1024);
    too_many.height = 1000;
    let mut prev = r.clone();
    let capped = ArchiveBlocks::new(&r, &too_many, (0, 512), (13, 13), |height| {
        prev = BlockHeader {
            height,
            prev_hash: prev.hash(),
            output_mmr_size: pos(prev.output_mmr_count() + 1),
            kernel_mmr_size: pos(prev.kernel_mmr_count() + 1),
            ..Default::default()
        };
        Some(prev.clone())
    });
    assert!(matches!(capped, Err("m6_block_budget")));
}

#[test]
#[ignore = "GSZKR_047_KIT with m6-boundary public Mainnet vectors"]
fn historical_suffix() {
    Net::Main.enter();
    let dir = PathBuf::from(env::var_os("GSZKR_047_KIT").unwrap()).join("m6-boundary");
    let raw = fs::read(dir.join("headers.bin")).unwrap();
    let headers = raw
        .chunks_exact(415)
        .map(|b| fly_chain_headers::read_header(b).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(headers.len(), 34);
    let r = &headers[23];
    assert_eq!(r.height, 3_631_283);
    let archive =
        fly_chain_headers::read_header(&fs::read(dir.join("archive.header")).unwrap()).unwrap();
    let span = (8_774_144, 8_774_176);
    let mut work = ArchiveBlocks::new(r, &archive, span, span, |height| {
        headers.iter().find(|h| h.height == height).cloned()
    })
    .unwrap();
    let mut count = 0;
    while let Some((height, hash)) = work.needed().unwrap() {
        let raw = fs::read(dir.join("blocks").join(format!("{height}.block"))).unwrap();
        let mut bytes = raw.as_slice();
        let b: Block = ser::deserialize(
            &mut bytes,
            ProtocolVersion::local(),
            DeserializationMode::Full,
        )
        .unwrap();
        assert!(bytes.is_empty());
        assert_eq!(hash, b.hash());
        work.push(&b).unwrap();
        count += 1;
    }
    assert_eq!(count, 9);
    assert_eq!(work.bytes(), 11286);
    let (out, rp) = work.finish().unwrap();
    assert_eq!((out.len(), rp.len()), (2, 2));
    let mut witness = Vec::new();
    for (x, y) in out.iter().zip(rp) {
        witness.extend_from_slice(x.as_bytes());
        witness.extend_from_slice(y.as_bytes());
    }
    assert_eq!(witness, fs::read(dir.join("proof-128.bin")).unwrap());
    println!("R={} Mainnet suffix: {count} historical blocks, 11286 bytes, 2+2 hashes, 128 bytes, no historical M6 assumed",r.height);
}
