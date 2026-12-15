use super::*;

const SAMPLE: &[u8] = include_bytes!("../fixtures/SYNTHETIC-1088.gsrpoint");

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn local_pins_and_real_succinct_on_a_simulated_tree() {
    assert_eq!(
        hex(&JOIN_IMAGE),
        "3406cc9b92ab4932bc30b5e1f6a7b474c13e320a88a1954bee3d2185b56ac90e"
    );
    assert_eq!(
        include_bytes!("../fixtures/chain-genesis.expected")[8..8 + STATE],
        empty_state()
    );
    let point = open_point(SAMPLE).unwrap();
    let out = point.outputs();
    assert_eq!(
        (out.leaves(), out.unspent(), out.output_mmr_size()),
        (8704, 1088, 17406)
    );
    assert_eq!(
        hex(&out.output_root()),
        "d3f48c8a52fb997ea52097ec9327e652ffa42f9af196359f0485d4e85b100c1e"
    );
    assert_eq!(
        hex(&out.range_proof_root()),
        "566700e1930cf0980f050e6079be655c071ccb72d3ffbb915aaad3698ba9fa51"
    );
    assert_eq!((0..out.leaves()).filter(|i| point.covers(*i)).count(), 1088);
    assert!(!point.covers(out.leaves()));
    assert!(!point.covers(u64::MAX));
}

#[test]
fn malformed_framing_no_extra_bytes_no_fake_claims() {
    for n in [0, 1, 7, 8, 11, 12, 13, 48, SAMPLE.len() - 1] {
        assert!(open_point(&SAMPLE[..n]).is_err(), "truncated at {n}");
    }
    let mut tail = SAMPLE.to_vec();
    tail.push(0);
    assert!(open_point(&tail).is_err());
    let len = u32::from_be_bytes(SAMPLE[8..12].try_into().unwrap()) as usize;
    let receipt = 12 + 8 + JOURNAL;
    let body = 12 + len;
    for off in [
        0,
        8,
        12,
        20,
        28,
        60,
        60 + STATE,
        receipt,
        receipt + 1000,
        body,
        body + 4,
        body + 20,
        SAMPLE.len() - 1,
    ] {
        let mut bad = SAMPLE.to_vec();
        bad[off] ^= 1;
        assert!(open_point(&bad).is_err(), "corrupted at {off}");
    }
    let mut container = SAMPLE[12..body].to_vec();
    container.push(0);
    assert!(verify(&container).is_err());
    for tag in [0u32, 2, 3, u32::MAX] {
        let mut bad = SAMPLE.to_vec();
        bad[receipt..receipt + 4].copy_from_slice(&tag.to_le_bytes());
        assert!(matches!(open_point(&bad), Err(VerifyError::Proof(_))));
    }
    for off in [8, body, 60 + STATE, receipt + 4] {
        let mut bad = SAMPLE.to_vec();
        bad[off..off + 8].fill(0xff);
        assert!(open_point(&bad).is_err());
    }
}

#[test]
fn continuation_is_checked_even_with_its_digest_recomputed() {
    for data in [
        include_bytes!("../fixtures/parts-empty-chunks.bin").as_slice(),
        include_bytes!("../fixtures/parts-two-chunks.bin").as_slice(),
    ] {
        let mut reader = Reader(data);
        let state = VerifiedOutputs(reader.take(STATE).unwrap().try_into().unwrap());
        let body = reader.field(MAX_BODY).unwrap();
        let bitmap = reader.0;
        check_parts(&state, body, bitmap).unwrap();
        let n = state.leaves().count_ones() as usize;
        for off in [
            0,
            8,
            16,
            16 + n * 32,
            16 + n * 64,
            24 + n * 64,
            body.len() - 129,
            body.len() - 1,
        ] {
            let mut bad = body.to_vec();
            bad[off] ^= 1;
            let mut altered = state.clone();
            altered.0[112..].copy_from_slice(&hash(&[STATE_DOMAIN, &bad]));
            assert!(
                check_parts(&altered, &bad, bitmap).is_err(),
                "changed continuation byte {off}"
            );
        }
        let mut changed = bitmap.to_vec();
        changed[0] ^= 0x80;
        assert!(check_parts(&state, body, &changed).is_err());
        let first = (0..state.leaves())
            .find(|i| bitmap[(*i / 8) as usize] & (0x80 >> (*i % 8)) != 0)
            .unwrap();
        let other = (0..state.leaves())
            .find(|i| bitmap[(*i / 8) as usize] & (0x80 >> (*i % 8)) == 0)
            .unwrap();
        let mut swapped = bitmap.to_vec();
        for i in [first, other] {
            swapped[(i / 8) as usize] ^= 0x80 >> (i % 8);
        }
        assert!(check_parts(&state, body, &swapped).is_err());
    }
}

#[test]
#[ignore = "requires the three release ELF directories, not receipt manifests"]
fn local_program_ids() {
    for (var, file, expected) in [
        (
            "GRINSIGHT_M3_PROGRAMS",
            "batch.elf",
            "0cd51b0b486a33b4cb633b157b92838f1bfa2bb0f3a33d6efb1bea4503755639",
        ),
        (
            "GRINSIGHT_M3_PROGRAMS",
            "join.elf",
            "8a6b7979c2d26e891a41c7fed254e5785f6421e21c406496266e7b4e7c277cf7",
        ),
        (
            "GRINSIGHT_M5_PROGRAMS",
            "kernel_batch.elf",
            "10ba3852650842e3759fdb1f04f57b6e528411e5dfbc733f18e63ae273e4ed93",
        ),
        (
            "GRINSIGHT_M5_PROGRAMS",
            "kernel_join.elf",
            "c3f405d060510ae6edef2f804c67393a397aff24cdad36c5365749ab4a26a956",
        ),
        (
            "GRINSIGHT_M6_PROGRAMS",
            "rangeproof_leaf.elf",
            "d0c3220c6e37e7095706be8dc56674a5629955653b589df164602f46d5674b36",
        ),
        (
            "GRINSIGHT_M6_PROGRAMS",
            "rangeproof_join.elf",
            "3406cc9b92ab4932bc30b5e1f6a7b474c13e320a88a1954bee3d2185b56ac90e",
        ),
    ] {
        let path = std::path::PathBuf::from(std::env::var_os(var).expect(var)).join(file);
        let actual = risc0_zkvm::compute_image_id(&std::fs::read(&path).unwrap()).unwrap();
        println!("{file} image={actual}");
        assert_eq!(actual.to_string(), expected);
    }
}
