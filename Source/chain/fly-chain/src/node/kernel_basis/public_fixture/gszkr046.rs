//! Extend both independent states through the first block after the v2 kit.
use super::*;
use crate::node::range_history::{Candidate, Ranges};
use std::io::{BufReader, Seek, SeekFrom};

const FIRST: u64 = 4_140_001;
const END: u64 = 4_149_904;
const POINTS: [(u64, u64); 3] = [(T, 354152), (END - 2, 354184), (END - 1, 354185)];

pub(super) fn extend(
    week: PathBuf,
    chain: &mut HeaderChain,
    paired: &mut Blocks,
    plain: &mut Blocks,
) {
    let mut input = BufReader::new(fs::File::open(week).unwrap());
    for height in FIRST..=END {
        let mut len = [0; 4];
        input.read_exact(&mut len).unwrap();
        let len = u32::from_be_bytes(len);
        assert!((1..=8_388_608).contains(&len));
        if height <= T {
            input.seek(SeekFrom::Current(i64::from(len))).unwrap();
            continue;
        }
        let mut bytes = vec![0; len as usize];
        input.read_exact(&mut bytes).unwrap();
        let mut data = bytes.as_slice();
        let block: Block = ser::deserialize(
            &mut data,
            ProtocolVersion::local(),
            DeserializationMode::Full,
        )
        .unwrap();
        assert!(data.is_empty());
        assert_eq!(block.header.height, height);
        if height == T + 1 {
            assert_eq!(paired.live().header(), &block.header);
        } else {
            chain
                .offer(std::slice::from_ref(&block.header), NOW)
                .unwrap();
            assert_eq!(chain.tip_header(), &block.header);
            paired
                .add(
                    &block,
                    &block.header,
                    Maturity::at(height, |h| chain.header_at(h).unwrap()),
                )
                .unwrap();
        }
        plain
            .add(
                &block,
                &block.header,
                Maturity::at(height, |h| chain.header_at(h).unwrap()),
            )
            .unwrap();
        assert_eq!(paired.live().roots(), plain.live().roots());
    }
    paired.sync().unwrap();
    plain.sync().unwrap();
    assert!(
        paired.live().unspent_between(0, u64::MAX) == plain.live().unspent_between(0, u64::MAX)
    );
    let (u, k) = paired.live().tally().unwrap().raw();
    assert_eq!(independent_sum(plain, 4), u);
    stock_check(plain, k);
    println!("GSZKR next block {END} matched stock sums, roots and all live outputs");
}

pub(super) fn receipts(kit: PathBuf, chain: &HeaderChain, follow: &crate::follow::Follow) {
    assert_eq!(follow.header().height, END);
    for (h, count) in POINTS {
        let base = kit
            .join("points")
            .join(h.to_string())
            .join(format!("GrinSight-Mainnet-{h}"));
        let [m3, m5, m51, m6] = ["gsz", "gskpoint", "gsk51", "gsrpoint"]
            .map(|suffix| fs::read(base.with_extension(suffix)).unwrap());
        let pair = VerifiedPair::verify_history(&m3, &m51, NOW).unwrap();
        assert_eq!(pair.export_bytes().1, m5.as_slice());
        let selected = chain.header_at(h).unwrap().unwrap();
        assert_eq!(pair.header(), &selected);
        let sum = follow.live().tally_at(h).unwrap();
        assert_eq!(sum.header(), &selected);
        assert_eq!(pair.raw_excess(), Some(sum.raw().1));
        let map = follow.live().bitmap_at(h).unwrap();
        assert_eq!(map.cardinality(), count);
        let candidate = Candidate::remote(&selected, &m6).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("range-policy-v1.txt"), "required").unwrap();
        let mut ranges = Ranges::open(root);
        assert!(!ranges.ready(chain, Some(follow)));
        ranges.receive(candidate, &selected, chain, follow).unwrap();
        assert_eq!(
            ranges.public_bytes(&selected, chain, follow),
            Some(m6.as_slice())
        );
        drop(ranges);
        let mut reopen = Ranges::open(root);
        assert!(!reopen.ready(chain, Some(follow)));
        reopen.tick(chain, follow, &mut crate::old::Old::new(), Instant::now());
        assert!(reopen.ready(chain, Some(follow)));
        let base = chain.header_at(H).unwrap().unwrap();
        let earlier = Candidate::remote(
            &base,
            include_bytes!("../../GrinSight-Mainnet-4149868.gsrpoint"),
        )
        .unwrap();
        assert_eq!(
            reopen.receive(earlier, &base, chain, follow),
            Err("m6_newer")
        );
        assert_eq!(
            reopen.public_bytes(&selected, chain, follow),
            Some(m6.as_slice())
        );
        println!("GSZKR {h} {} verified local header, kernel sum, bitmap={count}, reopen and tail through {END}", std::str::from_utf8(&m6[..8]).unwrap());
    }
}
