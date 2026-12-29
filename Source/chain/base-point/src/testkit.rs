//! Points without a proof, for tests only: real Mainnet parts of block
//! 4,149,868 under a receipt that does not belong to them. The product build
//! has neither this module nor a way to skip the receipt.
use crate::*;
pub use gpu_point::CUT_HEIGHT;
use bincode::Options;
use flate2::{write::ZlibEncoder, Compression};
use risc0_zkvm::Receipt;
use std::io::Write;

/// A file that is right in everything but its proof. `mark` makes another
/// file of the same point.
pub fn unproved_file(mark: u8) -> Vec<u8> {
    let parts = mainnet();
    let mut receipt = borrowed(journal(TAG, IMAGE, &parts.said));
    receipt[12] ^= mark;
    pack(&receipt, &parts)
}

/// As [`BasePoint::open`], but the proof itself is not looked at.
pub fn open_unproved(file: &[u8]) -> Result<BasePoint, Refused> {
    let [receipt, headers, outputs] = file::unpack(file)?;
    let receipt = Succinct::decode(&receipt).map_err(|_| Refused::Receipt)?;
    let said = named(receipt.journal())?;
    BasePoint::bind(Sha256::digest(file).into(), &said, &headers, &outputs)
}

pub const M3: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4149868.gsz");
pub const M5: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4149868.gskpoint");
pub const M51: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4149868.gsk51");
pub const M6: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4149868.gsrpoint");
/// The real point at block 2 on RISC Zero 3.2.0, of another program.
pub const BLOCK_2: &[u8] = include_bytes!("../tests/data/Grin-Mainnet-2-r0-320.gsz");
pub const BLOCK_2_IMAGE: [u8; 32] = [
    107, 159, 78, 66, 175, 144, 176, 98, 102, 21, 87, 236, 128, 148, 120, 174, 0, 244, 151, 44, 126, 49, 232, 3, 117,
    99, 191, 187, 123, 206, 212, 85,
];

pub struct Parts {
    pub said: [u8; SAID],
    pub headers: Vec<u8>,
    pub outputs: Vec<u8>,
}

pub fn framed(bytes: &[u8]) -> Vec<u8> {
    [&u32::try_from(bytes.len()).unwrap().to_be_bytes(), bytes].concat()
}

/// Container and what follows it, in a file `magic 8 | length 4 | container | rest`.
pub fn container(file: &[u8]) -> (&[u8], &[u8]) {
    let mut rest = &file[8..];
    (field(&mut rest).unwrap(), rest)
}

pub fn mainnet() -> Parts {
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

pub fn journal(tag: &[u8; 8], image: [u8; 32], said: &[u8; SAID]) -> Vec<u8> {
    [&tag[..], &image, said].concat()
}

pub fn pack(receipt: &[u8], parts: &Parts) -> Vec<u8> {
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

pub fn sealed(mut data: Vec<u8>) -> Vec<u8> {
    data.extend(Sha256::digest(&data));
    data
}

pub fn encode(receipt: &Receipt) -> Vec<u8> {
    bincode::DefaultOptions::new().with_fixint_encoding().serialize(receipt).unwrap()
}

/// A real receipt of another program, carrying a journal it was not made for.
pub fn borrowed(journal: Vec<u8>) -> Vec<u8> {
    let mut receipt: Receipt =
        bincode::DefaultOptions::new().with_fixint_encoding().deserialize(&container(BLOCK_2).0[8 + 264..]).unwrap();
    receipt.journal.bytes = journal;
    encode(&receipt)
}
