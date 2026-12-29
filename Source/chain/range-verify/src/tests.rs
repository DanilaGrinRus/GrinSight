use super::*;

/// The outputs of a simulated tree, out of a point file of the earlier format:
/// `tag 8 | length 4 | tag 8, journal 328, receipt | length 4 | body | bitmap`.
/// The receipt is of RISC Zero 3.1.0 and is not looked at.
const SAMPLE: &[u8] = include_bytes!("../fixtures/SYNTHETIC-1088.gsrpoint");

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sample() -> ([u8; STATE], &'static [u8], &'static [u8]) {
    let mut reader = Reader(&SAMPLE[8..]);
    let container = reader.field(4 << 20).unwrap();
    let state = container[8 + 40 + STATE..8 + 40 + 2 * STATE].try_into().unwrap();
    (state, reader.field(MAX_BODY).unwrap(), reader.0)
}

#[test]
fn the_parts_of_a_simulated_tree_agree_with_its_state() {
    let (state, body, bitmap) = sample();
    let point = Continuation::from_authenticated(state, body, bitmap).unwrap();
    let out = point.outputs();
    assert_eq!((out.leaves(), out.unspent(), out.output_mmr_size()), (8704, 1088, 17406));
    assert_eq!(hex(&out.output_root()), "d3f48c8a52fb997ea52097ec9327e652ffa42f9af196359f0485d4e85b100c1e");
    assert_eq!(hex(&out.range_proof_root()), "566700e1930cf0980f050e6079be655c071ccb72d3ffbb915aaad3698ba9fa51");
    assert_eq!((0..out.leaves()).filter(|leaf| point.covers(*leaf)).count(), 1088);
    assert!(!point.covers(out.leaves()) && !point.covers(u64::MAX));
}

#[test]
fn no_byte_of_the_parts_can_change_and_none_can_be_missing() {
    let (state, body, bitmap) = sample();
    let refused = |state: &[u8], body: &[u8], bitmap: &[u8]| {
        Continuation::from_authenticated(state.try_into().unwrap(), body, bitmap).is_err()
    };
    for (which, bytes) in [state.as_slice(), body, bitmap].into_iter().enumerate() {
        for at in [0, 7, 8, 40, 72, 104, 111, bytes.len() / 2, bytes.len() - 1] {
            let mut parts = [state.to_vec(), body.to_vec(), bitmap.to_vec()];
            parts[which][at] ^= 1;
            assert!(refused(&parts[0], &parts[1], &parts[2]), "part {which}, byte {at}");
        }
    }
    for (body, bitmap) in [(&body[1..], bitmap), (&body[..body.len() - 1], bitmap), (body, &bitmap[1..]), (&[], bitmap), (body, &[])] {
        assert!(refused(&state, body, bitmap));
    }
    assert!(refused(&state, &[body, &[0]].concat(), bitmap) && refused(&state, body, &[bitmap, &[0]].concat()));
    // no leaves, and more unspent ones than there are
    for (at, count) in [(0, 0u64), (0, u64::MAX), (104, 8705)] {
        let mut state = state;
        state[at..at + 8].copy_from_slice(&count.to_be_bytes());
        assert!(refused(&state, body, bitmap));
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
        let peaks = check_parts(&state, body, bitmap).unwrap();
        let n = state.leaves().count_ones() as usize;
        assert_eq!(peaks.outputs.as_flattened(), &body[16..16 + n * 32]);
        assert_eq!(peaks.proofs.as_flattened(), &body[16 + n * 32..16 + n * 64]);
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
