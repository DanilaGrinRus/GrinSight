//! There is no finished `base.gszkr` yet, so nothing here shows an honest
//! point being accepted. The receipt of the point is the one part that is
//! missing: the journal below is put together from the real Mainnet files of
//! block 4,149,868, and everything after the receipt is checked on it.
use super::*;
use bincode::Options;
use flate2::{write::ZlibEncoder, Compression};
use risc0_zkvm::{FakeReceipt, InnerReceipt, Receipt, ReceiptClaim};
use std::io::Write;

const M3: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4149868.gsz");
const M5: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4149868.gskpoint");
const M51: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4149868.gsk51");
const M6: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4149868.gsrpoint");
/// The real point at block 2 on RISC Zero 3.2.0, of another program.
const BLOCK_2: &[u8] = include_bytes!("../tests/data/Grin-Mainnet-2-r0-320.gsz");
const BLOCK_2_IMAGE: [u8; 32] = [
    107, 159, 78, 66, 175, 144, 176, 98, 102, 21, 87, 236, 128, 148, 120, 174, 0, 244, 151, 44, 126, 49, 232, 3, 117,
    99, 191, 187, 123, 206, 212, 85,
];

struct Parts {
    said: [u8; SAID],
    headers: Vec<u8>,
    outputs: Vec<u8>,
}

fn framed(bytes: &[u8]) -> Vec<u8> {
    [&u32::try_from(bytes.len()).unwrap().to_be_bytes(), bytes].concat()
}

/// Container and what follows it, in a file `magic 8 | length 4 | container | rest`.
fn container(file: &[u8]) -> (&[u8], &[u8]) {
    let mut rest = &file[8..];
    (field(&mut rest).unwrap(), rest)
}

fn mainnet() -> Parts {
    let (header, context) = container(M3);
    let endpoint = &header[8 + 152..8 + 264];
    let (kernels, peaks) = container(M5);
    let sum = &kernels[8 + 145 + 40..8 + 145 + 73];
    let mut rest = &M51[8..];
    field(&mut rest).unwrap();
    let history = &field(&mut rest).unwrap()[264..];
    let (ranges, outputs) = container(M6);
    let state = &ranges[8 + 184..8 + 328];
    assert_eq!(&history[..112], endpoint);
    Parts {
        said: array(&[history, sum, state].concat()).unwrap(),
        headers: [framed(context.strip_prefix(b"GRINCTX1").unwrap()), peaks[1..].to_vec()].concat(),
        outputs: outputs.to_vec(),
    }
}

fn bound(parts: &Parts) -> Result<BasePoint, Refused> {
    BasePoint::bind([7; 32], &parts.said, &parts.headers, &parts.outputs)
}

fn journal(tag: &[u8; 8], image: [u8; 32], said: &[u8; SAID]) -> Vec<u8> {
    [&tag[..], &image, said].concat()
}

fn pack(receipt: &[u8], parts: &Parts) -> Vec<u8> {
    let all = [receipt, &parts.headers, &parts.outputs];
    let mut out = [b"GSZKR001".as_slice(), &[3, 1, 1, 1]].concat();
    for part in all {
        out.extend(u32::try_from(part.len()).unwrap().to_be_bytes());
    }
    let mut zip = ZlibEncoder::new(out, Compression::fast());
    for part in all {
        zip.write_all(part).unwrap();
    }
    sealed(zip.finish().unwrap())
}

fn sealed(mut data: Vec<u8>) -> Vec<u8> {
    data.extend(Sha256::digest(&data));
    data
}

fn encode(receipt: &Receipt) -> Vec<u8> {
    bincode::DefaultOptions::new().with_fixint_encoding().serialize(receipt).unwrap()
}

/// A real receipt of another program, carrying a journal it was not made for.
fn borrowed(journal: Vec<u8>) -> Vec<u8> {
    let mut receipt: Receipt =
        bincode::DefaultOptions::new().with_fixint_encoding().deserialize(&container(BLOCK_2).0[8 + 264..]).unwrap();
    receipt.journal.bytes = journal;
    encode(&receipt)
}

fn refused(file: &[u8]) -> Refused {
    BasePoint::open(file).err().expect("the file was taken")
}

#[test]
fn a_receipt_of_risc_zero_3_2_verifies_only_for_its_own_program() {
    let receipt = Succinct::decode(&container(BLOCK_2).0[8 + 264..]).unwrap();
    assert!(receipt.verify(BLOCK_2_IMAGE).is_ok());
    assert!(receipt.verify(IMAGE).is_err());
}

#[test]
fn the_real_parts_of_mainnet_agree_with_what_a_receipt_would_say() {
    let point = bound(&mainnet()).unwrap();
    assert_eq!((point.height(), point.hash(), point.work()), (CUT_HEIGHT, CUT_HASH, CUT_WORK));
    assert_eq!(point.header().kernel_mmr_size, 2 * point.kernels().count() - u64::from(point.kernels().count().count_ones()));
    assert_eq!(point.kernels().peaks().len(), point.kernels().count().count_ones() as usize);
    assert!(point.outputs().outputs().unspent() > 0);

    let own = point.header().clone();
    assert!(point.is_block(&own));
    // another branch: the same height, not the same block
    let mut other = own.clone();
    other.output_root = other.kernel_root;
    assert!(!point.is_block(&other));
    let mut other = own.clone();
    other.pow.proof.nonces[0] ^= 1;
    assert!(!point.is_block(&other));
    let mut other = own.clone();
    other.height += 1;
    assert!(!point.is_block(&other));

    let time = u64::try_from(own.timestamp.timestamp()).unwrap();
    assert!(!point.is_ahead(time - 300));
    assert!(point.is_ahead(time - 301));
}

#[test]
fn each_part_must_be_the_one_the_receipt_names() {
    let real = mainnet();
    let changed = |at: usize| {
        let mut parts = mainnet();
        parts.said[at] ^= 1;
        bound(&parts).err()
    };
    // end of history, digest of the header
    for at in [0, 7, 8, 39, 47, 48, 79, 80, 111, 112, 143] {
        assert_eq!(changed(at), Some(Refused::Headers), "said {at}");
    }
    // kernels: count, size, root, digest of the peaks, form of the sum
    for at in [151, 159, 160, 191, 192, 223] {
        assert_eq!(changed(at), Some(Refused::Kernels), "said {at}");
    }
    let mut parts = mainnet();
    parts.said[224] = 0;
    assert_eq!(bound(&parts).err(), Some(Refused::Kernels));
    // outputs: count, three roots, unspent, digest of the state
    for at in [264, 265, 297, 329, 361, 368, 369, 400] {
        assert_eq!(changed(at), Some(Refused::Outputs), "said {at}");
    }
    // a changed last byte of the context, of the peaks, of the body and of the bitmap
    let (context, body) = (container_end(&real.headers), container_end(&real.outputs));
    for (at, why) in [(context - 1, Refused::Headers), (context, Refused::Kernels), (real.headers.len() - 1, Refused::Kernels)] {
        let mut parts = mainnet();
        parts.headers[at] ^= 1;
        assert_eq!(bound(&parts).err(), Some(why), "headers {at}");
    }
    for at in [body - 1, body, real.outputs.len() - 1] {
        let mut parts = mainnet();
        parts.outputs[at] ^= 0x80;
        assert_eq!(bound(&parts).err(), Some(Refused::Outputs), "outputs {at}");
    }
    // one byte more or less, or nothing at all
    for (more, less) in [(true, false), (false, true), (false, false)] {
        let change = |bytes: &mut Vec<u8>| match (more, less) {
            (true, _) => bytes.push(0),
            (_, true) => drop(bytes.pop()),
            _ => bytes.clear(),
        };
        let mut parts = mainnet();
        change(&mut parts.headers);
        assert!(bound(&parts).is_err());
        let mut parts = mainnet();
        change(&mut parts.outputs);
        assert_eq!(bound(&parts).err(), Some(Refused::Outputs));
    }
}

fn container_end(bytes: &[u8]) -> usize {
    4 + u32::from_be_bytes(*bytes.first_chunk().unwrap()) as usize
}

#[test]
fn the_journal_names_one_program_and_reaches_the_known_block() {
    let said = mainnet().said;
    assert_eq!(named(&journal(TAG, IMAGE, &said)), Ok(said));
    assert_eq!(named(&journal(UNBALANCED, IMAGE, &said)), Err(Refused::Unbalanced));
    assert_eq!(named(&journal(b"GSFUL002", IMAGE, &said)), Err(Refused::Journal));
    let mut image = IMAGE;
    image[31] ^= 1;
    assert_eq!(named(&journal(TAG, image, &said)), Err(Refused::Program));
    let whole = journal(TAG, IMAGE, &said);
    assert_eq!(named(&whole[..JOURNAL - 1]), Err(Refused::Journal));
    assert_eq!(named(&[whole, vec![0]].concat()), Err(Refused::Journal));
    let with = |height: u64, work: u64, hash: u8| {
        let mut said = said;
        said[..8].copy_from_slice(&height.to_be_bytes());
        said[40..48].copy_from_slice(&work.to_be_bytes());
        said[8] ^= hash;
        named(&journal(TAG, IMAGE, &said)).map(|_| ())
    };
    assert_eq!(with(CUT_HEIGHT + 1, CUT_WORK + 1, 1), Ok(()));
    for (height, work, hash) in [
        (CUT_HEIGHT, CUT_WORK, 1),
        (CUT_HEIGHT, CUT_WORK + 1, 0),
        (CUT_HEIGHT + 1, CUT_WORK, 0),
        (CUT_HEIGHT - 1, CUT_WORK + 1, 0),
        (0, 0, 0),
    ] {
        assert_eq!(with(height, work, hash), Err(Refused::Floor));
    }
}

#[test]
fn no_receipt_of_another_kind_or_program_opens_a_file() {
    let parts = mainnet();
    let right = journal(TAG, IMAGE, &parts.said);
    // everything is right but the proof itself
    assert_eq!(refused(&pack(&borrowed(right.clone()), &parts)), Refused::Proof);
    // an honest receipt of another program with its own journal
    assert_eq!(refused(&pack(&container(BLOCK_2).0[8 + 264..], &parts)), Refused::Journal);
    assert_eq!(refused(&pack(&borrowed(journal(UNBALANCED, IMAGE, &parts.said)), &parts)), Refused::Unbalanced);
    assert_eq!(refused(&pack(&borrowed(journal(TAG, BLOCK_2_IMAGE, &parts.said)), &parts)), Refused::Program);
    // a receipt of RISC Zero 3.1.0 in the new frame
    assert_eq!(refused(&pack(&container(M3).0[8 + 264..], &parts)), Refused::Journal);
    // the kind that dev mode makes
    let claim = ReceiptClaim::ok(IMAGE, right.clone());
    let fake = Receipt::new(InnerReceipt::Fake(FakeReceipt::new(claim)), right.clone());
    assert_eq!(refused(&pack(&encode(&fake), &parts)), Refused::Receipt);
    let mut long = borrowed(right);
    long.push(0);
    assert_eq!(refused(&pack(&long, &parts)), Refused::Receipt);
    assert_eq!(refused(&pack(&long[..long.len() - 2], &parts)), Refused::Receipt);
    // a number that is not a field element makes the library panic
    let mut wild = borrowed(journal(TAG, IMAGE, &parts.said));
    let words = usize::try_from(u64::from_le_bytes(*wild[4..].first_chunk().unwrap())).unwrap();
    wild[12..12 + 4 * words].fill(0xff);
    assert!(matches!(refused(&pack(&wild, &parts)), Refused::Receipt | Refused::Proof));
}

#[test]
fn points_of_risc_zero_3_1_are_named_as_such() {
    for old in [M3, M5, M51, M6, b"GRINRPT2".as_slice()] {
        assert_eq!(refused(old), Refused::Retired);
    }
}

#[test]
fn a_damaged_file_is_refused_before_its_receipt() {
    let small = Parts { said: [0; SAID], headers: b"headers".to_vec(), outputs: b"outputs".to_vec() };
    let good = pack(b"receipt", &small);
    // whole, and then without a receipt in it
    assert_eq!(refused(&good), Refused::Receipt);
    for at in 0..good.len() {
        for bit in 0..8 {
            let mut bad = good.clone();
            bad[at] ^= 1 << bit;
            assert_eq!(refused(&bad), Refused::File, "byte {at}");
        }
        assert_eq!(refused(&good[..at]), Refused::File, "cut at {at}");
    }
    assert_eq!(refused(&[&good[..], &[0]].concat()), Refused::File);
    assert_eq!(refused(&vec![0; MAX_FILE + 1]), Refused::File);
    // the checksum is right, the rest is not
    let data = &good[..good.len() - 32];
    for (at, value) in [(7, b'2'), (8, 1), (8, 2), (9, 2), (10, 2), (11, 0), (15, 0), (15, 8), (12, 1), (23, 6), (23, 8)] {
        let mut bad = data.to_vec();
        bad[at] = value;
        assert_eq!(refused(&sealed(bad)), Refused::File, "byte {at}");
    }
    assert_eq!(refused(&sealed([data, &[0]].concat())), Refused::File);
    assert_eq!(refused(&sealed(data[..data.len() - 1].to_vec())), Refused::File);
}
