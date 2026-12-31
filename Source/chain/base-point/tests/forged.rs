//! Forgeries of the point that is built into the wallet, with every length and
//! checksum put right: only the receipt, and what it names, can refuse them.
use base_point::{BasePoint, Refused};
use flate2::{write::ZlibEncoder, Compression};
use sha2::{Digest, Sha256};
use std::{fs, io::{Read, Write}, path::Path};

fn built_in() -> Vec<u8> {
    fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../fly-chain/point/base.gszkr")).expect("the point of the wallet is part of the tree")
}

fn parts(file: &[u8]) -> [Vec<u8>; 3] {
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&file[24..file.len() - 32]).read_to_end(&mut raw).unwrap();
    let mut at = 0;
    std::array::from_fn(|n| {
        let len = u32::from_be_bytes(file[12 + n * 4..16 + n * 4].try_into().unwrap()) as usize;
        at += len;
        raw[at - len..at].to_vec()
    })
}

fn file(head: &[u8], parts: &[Vec<u8>; 3]) -> Vec<u8> {
    let mut out = head[..12].to_vec();
    for part in parts {
        out.extend(u32::try_from(part.len()).unwrap().to_be_bytes());
    }
    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::fast());
    zlib.write_all(&parts.concat()).unwrap();
    out.extend(zlib.finish().unwrap());
    let sum = Sha256::digest(&out);
    out.extend(sum);
    out
}

fn replaced(part: &[u8], from: &[u8], to: &[u8]) -> (Vec<u8>, usize) {
    let (mut out, mut n) = (part.to_vec(), 0);
    for at in 0..=out.len().saturating_sub(from.len()) {
        if out[at..].starts_with(from) {
            out[at..at + to.len()].copy_from_slice(to);
            n += 1;
        }
    }
    (out, n)
}

#[test]
fn a_forged_point_with_right_checksums_is_rejected() {
    let good = built_in();
    let whole = parts(&good);
    let point = BasePoint::open(&file(&good, &whole)).expect("packed anew and not changed");
    let mut forged = Vec::new();
    // one bit anywhere: the receipt, the headers and kernels, the outputs
    for (n, part) in whole.iter().enumerate() {
        for step in 0..12 {
            let at = 8 + (part.len() - 16) * step / 11;
            let mut parts = whole.clone();
            parts[n][at] ^= 1;
            forged.push((format!("part {n}, byte {at}"), parts));
        }
    }
    // another height or twice the work, wherever the file says them
    for (what, from, to) in [
        ("height", point.height(), point.height() + 1),
        ("work", point.work(), point.work() * 2),
    ] {
        let mut found = 0;
        let parts = whole.clone().map(|part| {
            let (part, n) = replaced(&part, &from.to_be_bytes(), &to.to_be_bytes());
            found += n;
            part
        });
        assert!(found > 0, "{what} is not in the file");
        forged.push((what.into(), parts));
    }
    for (what, parts) in forged {
        let why = BasePoint::open(&file(&good, &parts)).map(|_| ()).expect_err(&what);
        println!("{what}: {why}");
        assert!(!matches!(why, Refused::File), "{what}: the frame is right, the content is not");
    }
}
